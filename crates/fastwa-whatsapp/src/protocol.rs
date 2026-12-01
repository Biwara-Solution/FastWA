use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::channels::ChannelInfo;
use fastwa_core::domain::{ChatId, MessageId, MessageRef, SessionName};
use fastwa_core::groups::{ChatAction, GroupInfo, GroupSetting, ParticipantOp, ParticipantResult};
use fastwa_core::media::SpoolFiles;
use fastwa_core::port::{
    AccountProtocol, FailureReason, GroupMember, GroupProtocol, GroupRole, Me, MediaDownloader,
    MediaRef, Outbound, OutboundMedia, PresenceState, Protocol, ProtocolError, ProtocolEvent,
    Redacted, SessionProxies, SignalState, Spool, SpoolId,
};
use fastwa_core::sync::locked;
use tokio::sync::mpsc;
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::{Bot, BotHandle, Client, Event, EventDelivery, EventKind, wa};
use whatsapp_rust::proto_helpers::MessageBuilderExt;
use whatsapp_rust::store::Backend;
use whatsapp_rust::wacore::iq::devices::RemoveCompanionDeviceSpec;
use whatsapp_rust::wacore::net::WHATSAPP_WEB_WS_URL;
use whatsapp_rust::{
    ClientError, GroupCreateOptions, GroupDescription, GroupParticipant, GroupParticipantOptions,
    GroupSubject, IqError, Jid, JoinGroupResult, MemberAddMode, MemberShareHistoryMode,
    MembershipApprovalMode, PreviousDescription, RevokeType, SendError, SendOptions,
    StatusSendOptions,
};

use crate::backend::SessionBackend;
use crate::chat::{chat_id, jid};
use crate::content::{key_of, message_of, participant_of};
use crate::events::{ends_connection, identity, map_event};
use crate::groups::{channel_of, ids_of, info_of, results_of};
use crate::inbound::{Inbound, InboundHook};
use crate::media::{ClientDownloader, SpoolSource, media_type, message_for, stage_encrypted};
use crate::proxy::ProxyEndpoint;
use crate::transport::{Dialer, SessionTransport, TcpDialer};

const EVENT_QUEUE: usize = 256;
const UNLINK_WAIT: Duration = Duration::from_secs(10);
pub const CALL_DEADLINE: Duration = Duration::from_secs(30);
pub const UPLOAD_DEADLINE: Duration = Duration::from_secs(120);

pub async fn within<T>(
    limit: Duration,
    call: impl std::future::Future<Output = Result<T, ProtocolError>>,
) -> Result<T, ProtocolError> {
    tokio::time::timeout(limit, call)
        .await
        .unwrap_or_else(|_| Err(ProtocolError::Failed("the call took too long".into())))
}
const WATCHED: [EventKind; 28] = [
    EventKind::PinUpdate,
    EventKind::MarkChatAsReadUpdate,
    EventKind::DeleteChatUpdate,
    EventKind::ContactUpdate,
    EventKind::PushNameUpdate,
    EventKind::LabelEditUpdate,
    EventKind::LabelAssociationUpdate,
    EventKind::GroupUpdate,
    EventKind::IncomingCall,
    EventKind::CallEndedElsewhere,
    EventKind::ArchiveUpdate,
    EventKind::UndecryptableMessage,
    EventKind::Connected,
    EventKind::Disconnected,
    EventKind::LoggedOut,
    EventKind::PairingQrCode,
    EventKind::PairingCode,
    EventKind::PairError,
    EventKind::PairingQrCodesExhausted,
    EventKind::ClientOutdated,
    EventKind::Messages,
    EventKind::Receipt,
    EventKind::ServerAck,
    EventKind::Presence,
    EventKind::ChatPresence,
    EventKind::TemporaryBan,
    EventKind::ConnectFailure,
    EventKind::StreamReplaced,
];

fn classify(error: &(dyn Error + 'static)) -> Option<ProtocolError> {
    if let Some(IqError::ServerError { code, .. }) = error.downcast_ref() {
        return Some(ProtocolError::Refused { code: *code });
    }
    let not_connected = matches!(
        error.downcast_ref(),
        Some(IqError::NotConnected | IqError::Disconnected(_))
    ) || matches!(
        error.downcast_ref(),
        Some(ClientError::NotConnected | ClientError::NotLoggedIn)
    ) || matches!(error.downcast_ref(), Some(SendError::NotLoggedIn));
    not_connected.then_some(ProtocolError::NotConnected)
}

#[must_use]
pub fn failure(error: &(dyn Error + 'static)) -> ProtocolError {
    std::iter::successors(Some(error), |&link| link.source())
        .find_map(classify)
        .unwrap_or_else(|| ProtocolError::Failed("request failed".into()))
}

fn group_unreadable() -> ProtocolError {
    ProtocolError::Failed("the group could not be read".into())
}

pub(crate) fn own_identity(client: &Client) -> Option<Me> {
    identity(client.pn().as_ref(), &client.push_name())
}

async fn forward(event: &Event, client: &Arc<Client>, events: &mpsc::Sender<ProtocolEvent>) {
    for mapped in map_event(event) {
        let mapped = match mapped {
            ProtocolEvent::Connected(_) => ProtocolEvent::Connected(own_identity(client)),
            other => other,
        };
        let ends = ends_connection(&mapped);
        if events.send(mapped).await.is_err() {
            return;
        }
        if ends {
            let client = Arc::clone(client);
            tokio::spawn(async move { client.disconnect().await });
        }
    }
}

async fn unlink(client: &Client, wait: Duration) -> Result<(), ProtocolError> {
    let Some(jid) = client.pn() else {
        return Ok(());
    };
    if client.wait_for_connected(wait).await.is_err() {
        tracing::warn!("the device was not unlinked: the session is not connected");
        return Err(ProtocolError::Failed(
            "could not reach whatsapp to unlink the device".into(),
        ));
    }
    client
        .execute(RemoveCompanionDeviceSpec::new(&jid))
        .await
        .map_err(|error| {
            tracing::warn!(error = %failure(&error), "the device was not unlinked");
            ProtocolError::Failed("could not unlink the device".into())
        })?;
    tracing::info!("the device was unlinked");
    Ok(())
}

pub(crate) fn member(participant: &GroupParticipant) -> Option<GroupMember> {
    let pn = participant
        .phone_number
        .as_ref()
        .or_else(|| participant.jid.is_pn().then_some(&participant.jid));
    let role = if participant.is_super_admin() {
        GroupRole::Superadmin
    } else if participant.is_admin() {
        GroupRole::Admin
    } else {
        GroupRole::Participant
    };
    Some(GroupMember {
        id: chat_id(&participant.jid)?,
        pn: pn.and_then(chat_id),
        role,
    })
}

enum Route {
    Direct,
    Proxy(ProxyEndpoint, ureq::Agent),
    Unreachable,
}

pub struct WhatsappProtocol {
    state: Arc<dyn SignalState>,
    inbound: Option<Inbound>,
    proxies: Arc<dyn SessionProxies>,
    dialer: Arc<dyn Dialer>,
    websocket_url: Option<String>,
    unlink_wait: Duration,
    running: Mutex<HashMap<SessionName, BotHandle>>,
}

impl WhatsappProtocol {
    #[must_use]
    pub fn new<S>(store: Arc<S>) -> Self
    where
        S: SignalState + SessionProxies + 'static,
    {
        Self {
            state: store.clone(),
            proxies: store,
            dialer: Arc::new(TcpDialer),
            inbound: None,
            websocket_url: None,
            unlink_wait: UNLINK_WAIT,
            running: Mutex::default(),
        }
    }

    #[must_use]
    pub fn with_dialer(mut self, dialer: Arc<dyn Dialer>) -> Self {
        self.dialer = dialer;
        self
    }

    #[must_use]
    pub fn with_websocket_url(mut self, url: String) -> Self {
        self.websocket_url = Some(url);
        self
    }

    #[must_use]
    pub fn with_unlink_wait(mut self, wait: Duration) -> Self {
        self.unlink_wait = wait;
        self
    }

    #[must_use]
    pub fn with_inbound(mut self, inbound: Inbound) -> Self {
        self.inbound = Some(inbound);
        self
    }

    fn client(&self, session: &SessionName) -> Result<Arc<Client>, ProtocolError> {
        locked(&self.running)
            .get(session)
            .map(BotHandle::client)
            .ok_or(ProtocolError::NotConnected)
    }

    fn backend(&self, session: &SessionName) -> Arc<dyn Backend> {
        Arc::new(SessionBackend::new(
            Arc::clone(&self.state),
            session.clone(),
        ))
    }

    fn route(&self, session: &SessionName) -> Result<Route, ProtocolError> {
        let stored = self
            .proxies
            .proxy(session)
            .map_err(|_| ProtocolError::Failed("could not read the session proxy".into()))?;
        let Some(stored) = stored else {
            return Ok(Route::Direct);
        };
        let route = ProxyEndpoint::parse(stored.expose())
            .and_then(|endpoint| endpoint.agent().map(|agent| (endpoint, agent)))
            .map_or(Route::Unreachable, |(endpoint, agent)| {
                Route::Proxy(endpoint, agent)
            });
        Ok(route)
    }

    async fn build(
        &self,
        session: &SessionName,
        events: mpsc::Sender<ProtocolEvent>,
        route: Route,
    ) -> Result<Bot, ProtocolError> {
        let url = self
            .websocket_url
            .clone()
            .unwrap_or_else(|| WHATSAPP_WEB_WS_URL.to_owned());
        let (endpoint, http) = match route {
            Route::Proxy(endpoint, agent) => (Some(endpoint), UreqHttpClient::with_agent(agent)),
            Route::Direct | Route::Unreachable => (None, UreqHttpClient::new()),
        };
        let transport =
            SessionTransport::new(url, endpoint, Arc::clone(&self.dialer), events.clone());
        let watched: Vec<EventKind> = WATCHED
            .into_iter()
            .filter(|kind| self.inbound.is_none() || *kind != EventKind::Messages)
            .collect();
        let mut builder = Bot::builder()
            .with_backend_arc(self.backend(session))
            .with_transport_factory(transport)
            .with_http_client(http)
            .skip_history_sync()
            .with_event_delivery(EventDelivery::Ordered {
                capacity: EVENT_QUEUE,
            })
            .on_event_for(&watched, move |event, client| {
                let events = events.clone();
                async move { forward(&event, &client, &events).await }
            });
        if let Some(inbound) = &self.inbound {
            builder = builder
                .with_inbound_durability_hook(InboundHook::new(session.clone(), inbound.clone()));
        }
        builder
            .build()
            .await
            .map_err(|_| ProtocolError::Failed("could not build the whatsapp client".into()))
    }
}

#[async_trait]
impl Protocol for WhatsappProtocol {
    async fn start(
        &self,
        session: &SessionName,
    ) -> Result<mpsc::Receiver<ProtocolEvent>, ProtocolError> {
        self.stop(session).await?;
        let (sender, receiver) = mpsc::channel(EVENT_QUEUE);
        let route = self.route(session)?;
        if matches!(route, Route::Unreachable) {
            let _ = sender.try_send(ProtocolEvent::Disconnected {
                reason: FailureReason::ProxyUnreachable,
            });
            return Ok(receiver);
        }
        let handle = self.build(session, sender, route).await?.spawn();
        locked(&self.running).insert(session.clone(), handle);
        Ok(receiver)
    }

    async fn stop(&self, session: &SessionName) -> Result<(), ProtocolError> {
        let handle = locked(&self.running).remove(session);
        if let Some(handle) = handle {
            handle.shutdown().await;
        }
        Ok(())
    }

    async fn logout(&self, session: &SessionName) -> Result<(), ProtocolError> {
        let unlinked = match self.client(session) {
            Ok(client) => unlink(&client, self.unlink_wait).await,
            Err(_) => Ok(()),
        };
        self.stop(session).await?;
        unlinked?;
        self.state.clear(session).await.map_err(|error| {
            tracing::warn!(%error, "could not clear the session state");
            ProtocolError::Failed("could not clear session state".into())
        })
    }

    async fn send_text(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        text: &str,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        within(CALL_DEADLINE, async move {
            client
                .send_message_with_options(
                    jid(chat),
                    wa::Message::text(text),
                    SendOptions::default().with_message_id(id.as_str()),
                )
                .await
                .map(drop)
                .map_err(|error| failure(&error))
        })
        .await
    }

    async fn send_media(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        media: &OutboundMedia,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let media_type = media_type(media.kind);
        let mut staged = SpoolFiles::new(Arc::clone(&media.spool));
        let staged_file = staged
            .create()
            .map_err(|_| ProtocolError::NotSent("could not stage the media".into()))?;
        let (spool, plain) = (Arc::clone(&media.spool), media.file);
        let info = tokio::task::spawn_blocking(move || {
            stage_encrypted(&spool, plain, staged_file, media_type)
        })
        .await
        .map_err(|_| ProtocolError::NotSent("could not stage the media".into()))??;
        let source = SpoolSource::new(Arc::clone(&media.spool), staged_file)
            .map_err(|_| ProtocolError::NotSent("could not stage the media".into()))?;
        let uploaded = within(UPLOAD_DEADLINE, async {
            client
                .upload_stream(source, info, media_type)
                .await
                .map_err(|_| ProtocolError::NotSent("could not upload the media".into()))
        })
        .await?;
        within(CALL_DEADLINE, async {
            client
                .send_message_with_options(
                    jid(chat),
                    message_for(media, uploaded),
                    SendOptions::default().with_message_id(id.as_str()),
                )
                .await
                .map(drop)
                .map_err(|error| failure(&error))
        })
        .await
    }

    async fn send_content(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        message: &Outbound,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        within(CALL_DEADLINE, async move {
            client
                .send_message_with_options(
                    jid(chat),
                    message_of(message, client.pn().as_ref()),
                    SendOptions::default().with_message_id(id.as_str()),
                )
                .await
                .map(drop)
                .map_err(|error| failure(&error))
        })
        .await
    }

    async fn send_poll(
        &self,
        session: &SessionName,
        chat: &ChatId,
        name: &str,
        options: &[String],
        selectable: u32,
    ) -> Result<MessageId, ProtocolError> {
        let (sent, _secret) = self
            .client(session)?
            .polls()
            .create(jid(chat), name, options, selectable)
            .await
            .map_err(|error| failure(&error))?;
        MessageId::try_from(sent.message_id)
            .map_err(|_| ProtocolError::Failed("poll id is not valid".into()))
    }

    async fn new_message_id(&self, session: &SessionName) -> Result<MessageId, ProtocolError> {
        MessageId::try_from(self.client(session)?.generate_message_id())
            .map_err(|_| ProtocolError::Failed("the message id is not valid".into()))
    }

    async fn react(
        &self,
        session: &SessionName,
        target: &MessageRef,
        emoji: &str,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .send_reaction(jid(&target.chat), key_of(target), emoji)
            .await
            .map(drop)
            .map_err(|error| failure(&error))
    }

    async fn star(
        &self,
        session: &SessionName,
        target: &MessageRef,
        star: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let actions = client.chat_actions();
        let (chat, participant) = (jid(&target.chat), participant_of(target));
        let outcome = if star {
            actions
                .star_message(
                    &chat,
                    participant.as_ref(),
                    target.id.as_str(),
                    target.from_me,
                )
                .await
        } else {
            actions
                .unstar_message(
                    &chat,
                    participant.as_ref(),
                    target.id.as_str(),
                    target.from_me,
                )
                .await
        };
        outcome.map_err(|error| failure(&error))
    }

    async fn download_media(
        &self,
        session: &SessionName,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError> {
        ClientDownloader(self.client(session)?)
            .download(media, spool, file)
            .await
    }

    async fn mark_seen(
        &self,
        session: &SessionName,
        chat: &ChatId,
        ids: &[MessageId],
    ) -> Result<(), ProtocolError> {
        let ids: Vec<&str> = ids.iter().map(MessageId::as_str).collect();
        let client = self.client(session)?;
        within(CALL_DEADLINE, async move {
            client
                .mark_as_read(&jid(chat), None, &ids)
                .await
                .map_err(|error| failure(error.as_ref()))
        })
        .await
    }

    async fn set_typing(
        &self,
        session: &SessionName,
        chat: &ChatId,
        typing: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let state = client.chatstate();
        let target = jid(chat);
        within(CALL_DEADLINE, async {
            if typing {
                state.send_composing(&target).await
            } else {
                state.send_paused(&target).await
            }
            .map_err(|error| failure(&error))
        })
        .await
    }

    async fn edit(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        text: &str,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        within(CALL_DEADLINE, async move {
            client
                .edit_message(jid(chat), id.as_str(), wa::Message::text(text))
                .await
                .map(drop)
                .map_err(|error| failure(&error))
        })
        .await
    }

    async fn delete(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        within(CALL_DEADLINE, async move {
            client
                .revoke_message(jid(chat), id.as_str(), RevokeType::Sender)
                .await
                .map_err(|error| failure(&error))
        })
        .await
    }

    async fn number_exists(
        &self,
        session: &SessionName,
        phone: &str,
    ) -> Result<Option<ChatId>, ProtocolError> {
        let client = self.client(session)?;
        let found = client
            .contacts()
            .is_on_whatsapp(&[Jid::pn(phone)])
            .await
            .map_err(|error| failure(&error))?
            .into_iter()
            .find(|result| result.is_registered);
        Ok(found.and_then(|result| {
            let number = match result.pn_jid {
                Some(pn) if result.jid.is_lid() => pn,
                _ => result.jid,
            };
            chat_id(&number)
        }))
    }

    async fn profile_picture_url(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<Option<String>, ProtocolError> {
        let client = self.client(session)?;
        let picture = client
            .contacts()
            .get_profile_picture(&jid(chat), false)
            .await
            .map_err(|error| failure(&error))?;
        Ok(picture.map(|picture| picture.url))
    }

    async fn lookup_lid(
        &self,
        session: &SessionName,
        id: &ChatId,
    ) -> Result<Option<ChatId>, ProtocolError> {
        let entry = self
            .client(session)?
            .get_lid_pn_entry(&jid(id))
            .await
            .map_err(|error| failure(error.as_ref()))?;
        let counterpart = entry.map(|entry| {
            if id.as_str().ends_with("@lid") {
                format!("{}@c.us", entry.phone_number)
            } else {
                format!("{}@lid", entry.lid)
            }
        });
        Ok(counterpart.and_then(|text| ChatId::try_from(text).ok()))
    }

    async fn subscribe_presence(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .presence()
            .subscribe(jid(chat))
            .await
            .map_err(|error| failure(&error))
    }

    async fn request_pair_code(
        &self,
        session: &SessionName,
        phone: &str,
    ) -> Result<Redacted, ProtocolError> {
        let code = self
            .client(session)?
            .pair_with_code(PairCodeOptions {
                phone_number: phone.to_owned(),
                ..PairCodeOptions::default()
            })
            .await
            .map_err(|error| failure(&error))?;
        let shown = code
            .split_at_checked(4)
            .map_or_else(|| code.clone(), |(head, tail)| format!("{head}-{tail}"));
        Ok(Redacted::new(shown))
    }
}

#[async_trait]
impl GroupProtocol for WhatsappProtocol {
    async fn group_create(
        &self,
        session: &SessionName,
        name: &str,
        participants: &[ChatId],
    ) -> Result<GroupInfo, ProtocolError> {
        let options = GroupCreateOptions::builder()
            .subject(name)
            .participants(
                ids_of(participants)
                    .into_iter()
                    .map(GroupParticipantOptions::new)
                    .collect(),
            )
            .build();
        let created = self
            .client(session)?
            .groups()
            .create_group(options)
            .await
            .map_err(|error| failure(&error))?;
        info_of(&created.metadata).ok_or_else(group_unreadable)
    }

    async fn group_list(&self, session: &SessionName) -> Result<Vec<GroupInfo>, ProtocolError> {
        let groups = self
            .client(session)?
            .groups()
            .get_participating()
            .await
            .map_err(|error| failure(&error))?;
        Ok(groups.values().filter_map(info_of).collect())
    }

    async fn group_get(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<GroupInfo, ProtocolError> {
        let metadata = self
            .client(session)?
            .groups()
            .get_metadata(&jid(group))
            .await
            .map_err(|error| failure(&error))?;
        info_of(&metadata).ok_or_else(group_unreadable)
    }

    async fn group_leave(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .groups()
            .leave(jid(group))
            .await
            .map_err(|error| failure(&error))
    }

    async fn group_set_subject(
        &self,
        session: &SessionName,
        group: &ChatId,
        subject: &str,
    ) -> Result<(), ProtocolError> {
        let subject = GroupSubject::new(subject)
            .map_err(|_| ProtocolError::NotSent("the subject is not valid".into()))?;
        self.client(session)?
            .groups()
            .set_subject(jid(group), subject)
            .await
            .map_err(|error| failure(&error))
    }

    async fn group_set_description(
        &self,
        session: &SessionName,
        group: &ChatId,
        description: &str,
    ) -> Result<(), ProtocolError> {
        let description = if description.is_empty() {
            None
        } else {
            Some(
                GroupDescription::new(description)
                    .map_err(|_| ProtocolError::NotSent("the description is not valid".into()))?,
            )
        };
        self.client(session)?
            .groups()
            .set_description(jid(group), description, PreviousDescription::Resolve)
            .await
            .map_err(|error| failure(&error))
    }

    async fn group_invite_code(
        &self,
        session: &SessionName,
        group: &ChatId,
        reset: bool,
    ) -> Result<Redacted, ProtocolError> {
        self.client(session)?
            .groups()
            .get_invite_link(jid(group), reset)
            .await
            .map(Redacted::new)
            .map_err(|error| failure(&error))
    }

    async fn group_join(&self, session: &SessionName, code: &str) -> Result<ChatId, ProtocolError> {
        let joined = self
            .client(session)?
            .groups()
            .join_with_invite_code(code)
            .await
            .map_err(|error| failure(&error))?;
        let (JoinGroupResult::Joined(group) | JoinGroupResult::PendingApproval(group)) = &joined;
        chat_id(group).ok_or_else(group_unreadable)
    }

    async fn group_join_info(
        &self,
        session: &SessionName,
        code: &str,
    ) -> Result<GroupInfo, ProtocolError> {
        let metadata = self
            .client(session)?
            .groups()
            .get_invite_info(code)
            .await
            .map_err(|error| failure(&error))?;
        info_of(&metadata).ok_or_else(group_unreadable)
    }

    async fn group_change_members(
        &self,
        session: &SessionName,
        group: &ChatId,
        op: ParticipantOp,
        ids: &[ChatId],
    ) -> Result<Vec<ParticipantResult>, ProtocolError> {
        let client = self.client(session)?;
        let groups = client.groups();
        let (group, ids) = (jid(group), ids_of(ids));
        let changed = match op {
            ParticipantOp::Add => groups.add_participants(group, &ids).await,
            ParticipantOp::Remove => groups.remove_participants(group, &ids).await,
            ParticipantOp::Promote => groups.promote_participants(group, &ids).await,
            ParticipantOp::Demote => groups.demote_participants(group, &ids).await,
        }
        .map_err(|error| failure(&error))?;
        Ok(results_of(changed))
    }

    async fn group_set(
        &self,
        session: &SessionName,
        group: &ChatId,
        setting: GroupSetting,
        value: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let groups = client.groups();
        let group = jid(group);
        match setting {
            GroupSetting::InfoAdminOnly => groups.set_locked(group, value).await,
            GroupSetting::MessagesAdminOnly => groups.set_announce(group, value).await,
            GroupSetting::MembersCanAdd => {
                let mode = if value {
                    MemberAddMode::AllMemberAdd
                } else {
                    MemberAddMode::AdminAdd
                };
                groups.set_member_add_mode(group, mode).await
            }
            GroupSetting::ShareHistory => {
                let mode = if value {
                    MemberShareHistoryMode::AllMemberShare
                } else {
                    MemberShareHistoryMode::AdminShare
                };
                groups.set_member_share_history_mode(&group, mode).await
            }
            GroupSetting::ApprovalRequired => {
                let mode = if value {
                    MembershipApprovalMode::On
                } else {
                    MembershipApprovalMode::Off
                };
                groups.set_membership_approval(group, mode).await
            }
        }
        .map_err(|error| failure(&error))
    }

    async fn group_join_requests(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<Vec<ChatId>, ProtocolError> {
        let requests = self
            .client(session)?
            .groups()
            .get_membership_requests(jid(group))
            .await
            .map_err(|error| failure(&error))?;
        Ok(requests
            .iter()
            .filter_map(|request| chat_id(&request.jid))
            .collect())
    }

    async fn group_decide_requests(
        &self,
        session: &SessionName,
        group: &ChatId,
        approve: bool,
        ids: &[ChatId],
    ) -> Result<Vec<ParticipantResult>, ProtocolError> {
        let client = self.client(session)?;
        let groups = client.groups();
        let (group, ids) = (jid(group), ids_of(ids));
        let changed = if approve {
            groups.approve_membership_requests(group, &ids).await
        } else {
            groups.reject_membership_requests(group, &ids).await
        }
        .map_err(|error| failure(&error))?;
        Ok(results_of(changed))
    }

    async fn group_picture_set(
        &self,
        session: &SessionName,
        group: &ChatId,
        image: Option<&[u8]>,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let groups = client.groups();
        match image {
            Some(bytes) => groups
                .set_profile_picture(jid(group), bytes.to_vec())
                .await
                .map(drop),
            None => groups.remove_profile_picture(jid(group)).await.map(drop),
        }
        .map_err(|error| failure(&error))
    }

    async fn group_tag(
        &self,
        session: &SessionName,
        group: &ChatId,
        tag: &str,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .groups()
            .update_member_label(jid(group), tag)
            .await
            .map_err(|error| failure(&error))
    }

    async fn group_participants(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<Vec<GroupMember>, ProtocolError> {
        let metadata = self
            .client(session)?
            .groups()
            .get_metadata(&jid(group))
            .await
            .map_err(|error| failure(&error))?;
        Ok(metadata.participants.iter().filter_map(member).collect())
    }
}

#[async_trait]
impl AccountProtocol for WhatsappProtocol {
    async fn profile_set_name(
        &self,
        session: &SessionName,
        name: &str,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .profile()
            .set_push_name(name)
            .await
            .map_err(|error| failure(&error))
    }

    async fn profile_set_about(
        &self,
        session: &SessionName,
        about: &str,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .profile()
            .set_status_text(about)
            .await
            .map_err(|error| failure(&error))
    }

    async fn profile_set_picture(
        &self,
        session: &SessionName,
        image: Option<&[u8]>,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let profile = client.profile();
        match image {
            Some(bytes) => profile.set_profile_picture(bytes.to_vec()).await.map(drop),
            None => profile.remove_profile_picture().await.map(drop),
        }
        .map_err(|error| failure(&error))
    }

    async fn set_presence(
        &self,
        session: &SessionName,
        chat: Option<&ChatId>,
        state: PresenceState,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        match (state, chat) {
            (PresenceState::Online, _) => client
                .presence()
                .set_available()
                .await
                .map_err(|error| failure(&error)),
            (PresenceState::Offline, _) => client
                .presence()
                .set_unavailable()
                .await
                .map_err(|error| failure(&error)),
            (_, None) => Err(ProtocolError::NotSent("a chat id is required".into())),
            (PresenceState::Typing, Some(chat)) => client
                .chatstate()
                .send_composing(&jid(chat))
                .await
                .map_err(|error| failure(&error)),
            (PresenceState::Recording, Some(chat)) => client
                .chatstate()
                .send_recording(&jid(chat))
                .await
                .map_err(|error| failure(&error)),
            (PresenceState::Paused, Some(chat)) => client
                .chatstate()
                .send_paused(&jid(chat))
                .await
                .map_err(|error| failure(&error)),
        }
    }

    async fn chat_action(
        &self,
        session: &SessionName,
        chat: &ChatId,
        action: ChatAction,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let actions = client.chat_actions();
        let target = jid(chat);
        match action {
            ChatAction::Archive => actions.archive_chat(&target, None).await,
            ChatAction::Unarchive => actions.unarchive_chat(&target, None).await,
            ChatAction::MarkRead => actions.mark_chat_as_read(&target, true, None).await,
            ChatAction::MarkUnread => actions.mark_chat_as_read(&target, false, None).await,
            ChatAction::Delete => actions.delete_chat(&target, false, None).await,
            ChatAction::Clear => actions.clear_chat(&target, false, false, None).await,
        }
        .map_err(|error| failure(&error))
    }

    async fn contact_block(
        &self,
        session: &SessionName,
        contact: &ChatId,
        block: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let blocking = client.blocking();
        let target = jid(contact);
        if block {
            blocking.block(&target).await
        } else {
            blocking.unblock(&target).await
        }
        .map_err(|error| failure(&error))
    }

    async fn contact_about(
        &self,
        session: &SessionName,
        contact: &ChatId,
    ) -> Result<Option<Redacted>, ProtocolError> {
        let target = jid(contact);
        let found = self
            .client(session)?
            .contacts()
            .get_user_info(std::slice::from_ref(&target))
            .await
            .map_err(|error| failure(&error))?;
        Ok(found
            .values()
            .find_map(|info| info.status.clone())
            .map(Redacted::new))
    }

    async fn contact_save(
        &self,
        session: &SessionName,
        contact: &ChatId,
        name: &str,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .chat_actions()
            .save_contact(&jid(contact), Some(name.to_owned()), None, false)
            .await
            .map_err(|error| failure(&error))
    }

    async fn channel_list(&self, session: &SessionName) -> Result<Vec<ChannelInfo>, ProtocolError> {
        let channels = self
            .client(session)?
            .newsletter()
            .list_subscribed()
            .await
            .map_err(|error| failure(&error))?;
        Ok(channels.iter().filter_map(channel_of).collect())
    }

    async fn channel_get(
        &self,
        session: &SessionName,
        channel: &ChatId,
    ) -> Result<ChannelInfo, ProtocolError> {
        let found = self
            .client(session)?
            .newsletter()
            .get_metadata(&jid(channel))
            .await
            .map_err(|error| failure(&error))?;
        channel_of(&found).ok_or_else(group_unreadable)
    }

    async fn channel_create(
        &self,
        session: &SessionName,
        name: &str,
        description: Option<&str>,
    ) -> Result<ChannelInfo, ProtocolError> {
        let created = self
            .client(session)?
            .newsletter()
            .create(name, description)
            .await
            .map_err(|error| failure(&error))?;
        channel_of(&created).ok_or_else(group_unreadable)
    }

    async fn channel_follow(
        &self,
        session: &SessionName,
        channel: &ChatId,
        follow: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let newsletter = client.newsletter();
        let target = jid(channel);
        if follow {
            newsletter.join(&target).await.map(drop)
        } else {
            newsletter.leave(&target).await
        }
        .map_err(|error| failure(&error))
    }

    async fn channel_mute(
        &self,
        session: &SessionName,
        channel: &ChatId,
        mute: bool,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .newsletter()
            .set_follower_mute(&jid(channel), mute)
            .await
            .map_err(|error| failure(&error))
    }

    async fn call_reject(
        &self,
        session: &SessionName,
        from: &ChatId,
        call_id: &str,
    ) -> Result<(), ProtocolError> {
        let peer = jid(from);
        self.client(session)?
            .voip()
            .reject_call(call_id, &peer, &peer)
            .await
            .map_err(|error| failure(&error))
    }

    async fn status_text(
        &self,
        session: &SessionName,
        text: &str,
        background_argb: u32,
        recipients: &[ChatId],
    ) -> Result<MessageId, ProtocolError> {
        let sent = self
            .client(session)?
            .status()
            .send_text(
                text,
                background_argb,
                wa::message::extended_text_message::FontType::SystemText,
                &ids_of(recipients),
                StatusSendOptions::default(),
            )
            .await
            .map_err(|error| failure(&error))?;
        MessageId::try_from(sent.message_id)
            .map_err(|_| ProtocolError::Failed("the message id is not valid".into()))
    }

    async fn status_delete(
        &self,
        session: &SessionName,
        id: &MessageId,
        recipients: &[ChatId],
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .status()
            .revoke(
                id.as_str().to_owned(),
                &ids_of(recipients),
                StatusSendOptions::default(),
            )
            .await
            .map(drop)
            .map_err(|error| failure(&error))
    }

    async fn label_save(
        &self,
        session: &SessionName,
        id: &str,
        name: &str,
        color: i32,
    ) -> Result<(), ProtocolError> {
        self.client(session)?
            .labels()
            .create_label(id, name, color)
            .await
            .map_err(|error| failure(&error))
    }

    async fn label_delete(&self, session: &SessionName, id: &str) -> Result<(), ProtocolError> {
        self.client(session)?
            .labels()
            .delete_label(id)
            .await
            .map_err(|error| failure(&error))
    }

    async fn label_chat(
        &self,
        session: &SessionName,
        label: &str,
        chat: &ChatId,
        on: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.client(session)?;
        let labels = client.labels();
        let target = jid(chat);
        if on {
            labels.add_chat_label(label, &target).await
        } else {
            labels.remove_chat_label(label, &target).await
        }
        .map_err(|error| failure(&error))
    }
}
