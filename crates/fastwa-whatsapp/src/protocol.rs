use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::media::SpoolFiles;
use fastwa_core::port::{
    FailureReason, Me, MediaDownloader, MediaRef, OutboundMedia, Protocol, ProtocolError,
    ProtocolEvent, Redacted, SessionProxies, SignalState, Spool, SpoolId,
};
use tokio::sync::mpsc;
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::{Bot, BotHandle, Client, Event, EventDelivery, EventKind, wa};
use whatsapp_rust::proto_helpers::MessageBuilderExt;
use whatsapp_rust::store::Backend;
use whatsapp_rust::wacore::iq::devices::RemoveCompanionDeviceSpec;
use whatsapp_rust::wacore::net::WHATSAPP_WEB_WS_URL;
use whatsapp_rust::{ClientError, IqError, Jid, RevokeType, SendError, SendOptions};

use crate::backend::SessionBackend;
use crate::chat::{chat_id, jid};
use crate::events::{ends_connection, identity, map_event};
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
const WATCHED: [EventKind; 16] = [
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

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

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
