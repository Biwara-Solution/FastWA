use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::channels::ChannelInfo;
use fastwa_core::domain::{ChatId, MessageId, MessageRef, SessionName, SessionStatus};
use fastwa_core::groups::{ChatAction, GroupInfo, GroupSetting, ParticipantOp, ParticipantResult};
use fastwa_core::media::MediaKind;
use fastwa_core::port::{
    Clock, Content, ConvertError, Converter, FailureReason, GroupMember, GroupRole, Idempotency,
    Me, MediaRef, Outbound, OutboundMedia, Outbox, OutboxEntry, OutboxEvent, PresenceState,
    Protocol, ProtocolError, ProtocolEvent, Redacted, Reservation, ResourceStats, ResourceUsage,
    SendKey, SendRecord, SendState, SessionRecord, SessionStore, Spool, SpoolError, SpoolId,
    StateOp, StatsError, StoreError, UnixMillis,
};
use tokio::sync::{mpsc, watch};

#[allow(clippy::missing_panics_doc)]
#[must_use]
pub fn fixture_me() -> Me {
    Me {
        id: ChatId::try_from("628000000001@c.us").unwrap(),
        push_name: Redacted::new("Toko Contoh".to_owned()),
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub const GROUP_ID: &str = "120363000000000001@g.us";

#[allow(clippy::missing_panics_doc)]
#[must_use]
pub fn fixture_group() -> GroupInfo {
    GroupInfo {
        id: ChatId::try_from(GROUP_ID).unwrap(),
        subject: Redacted::new("Team".to_owned()),
        description: Redacted::new("Daily".to_owned()),
        members: vec![
            GroupMember {
                id: ChatId::try_from("628000000001@c.us").unwrap(),
                pn: None,
                role: GroupRole::Superadmin,
            },
            GroupMember {
                id: ChatId::try_from("628000000002@c.us").unwrap(),
                pn: None,
                role: GroupRole::Participant,
            },
        ],
        enabled: vec![GroupSetting::InfoAdminOnly, GroupSetting::MembersCanAdd],
    }
}

pub const CHANNEL_ID: &str = "120363111111111111@newsletter";

#[allow(clippy::missing_panics_doc)]
#[must_use]
pub fn fixture_channel() -> ChannelInfo {
    ChannelInfo {
        id: ChatId::try_from(CHANNEL_ID).unwrap(),
        name: Redacted::new("Promo".to_owned()),
        description: Redacted::new("Weekly deals".to_owned()),
        subscribers: 42,
        verified: false,
        role: Some("OWNER".to_owned()),
        invite: Some("0029VaFake".to_owned()),
        picture: None,
        preview: None,
    }
}

fn summary(message: &Outbound) -> String {
    let mut text = match &message.content {
        Content::Text(text) => format!("text {}", text.expose()),
        Content::Location {
            latitude,
            longitude,
            title,
        } => format!(
            "location {latitude} {longitude} {}",
            title.as_ref().map_or("", Redacted::expose)
        ),
        Content::LinkPreview {
            text, url, title, ..
        } => format!("preview {} {url} {}", text.expose(), title.expose()),
        Content::Contacts(contacts) => format!(
            "contacts {}",
            contacts
                .iter()
                .map(|contact| format!(
                    "{}|{}",
                    contact.display_name.expose(),
                    contact.vcard.expose()
                ))
                .collect::<Vec<_>>()
                .join(";")
        ),
    };
    if let Some(reply) = &message.quote.reply_to {
        let _ = write!(text, " reply {} {} {}", reply.from_me, reply.chat, reply.id);
    }
    if !message.quote.mentions.is_empty() {
        let mentions: Vec<&str> = message.quote.mentions.iter().map(ChatId::as_str).collect();
        let _ = write!(text, " mentions {}", mentions.join(" "));
    }
    text
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Start(SessionName),
    StartDropped(SessionName),
    Stop(SessionName),
    Logout(SessionName),
    SendText {
        session: SessionName,
        chat: ChatId,
        id: MessageId,
    },
    SendMedia {
        session: SessionName,
        chat: ChatId,
        id: MessageId,
    },
    SendContent {
        session: SessionName,
        chat: ChatId,
        id: MessageId,
        summary: String,
    },
    Group {
        session: SessionName,
        action: String,
    },
    Account {
        session: SessionName,
        action: String,
    },
    SendPoll {
        session: SessionName,
        chat: ChatId,
        name: String,
        options: Vec<String>,
        selectable: u32,
    },
    React {
        session: SessionName,
        target: MessageRef,
        emoji: String,
    },
    Star {
        session: SessionName,
        target: MessageRef,
        star: bool,
    },
    DownloadMedia {
        session: SessionName,
    },
    MarkSeen {
        session: SessionName,
        chat: ChatId,
        ids: Vec<MessageId>,
    },
    SetTyping {
        session: SessionName,
        chat: ChatId,
        typing: bool,
    },
    Edit {
        session: SessionName,
        chat: ChatId,
        id: MessageId,
    },
    Delete {
        session: SessionName,
        chat: ChatId,
        id: MessageId,
    },
    NumberExists {
        session: SessionName,
        phone: String,
    },
    ProfilePictureUrl {
        session: SessionName,
        chat: ChatId,
    },
    LookupLid {
        session: SessionName,
        id: ChatId,
    },
    GroupParticipants {
        session: SessionName,
        group: ChatId,
    },
    SubscribePresence {
        session: SessionName,
        chat: ChatId,
    },
    RequestPairCode {
        session: SessionName,
        phone: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMedia {
    pub kind: MediaKind,
    pub mimetype: String,
    pub file_name: Option<String>,
    pub caption: Option<String>,
    pub bytes: Vec<u8>,
    pub thumbnail: Option<Vec<u8>>,
    pub seconds: Option<u32>,
}

pub struct FakeProtocol {
    script: Vec<ProtocolEvent>,
    calls: Mutex<Vec<Call>>,
    media: Mutex<Vec<SentMedia>>,
    served_media: Mutex<HashMap<String, Vec<u8>>>,
    known_numbers: Mutex<HashMap<String, ChatId>>,
    picture_url: Mutex<Option<String>>,
    lids: Mutex<HashMap<String, ChatId>>,
    groups: Mutex<HashMap<String, Vec<GroupMember>>>,
    refuse_code: Mutex<Option<u16>>,
    pair_code: Mutex<String>,
    keep_open: AtomicBool,
    logout_fails: AtomicBool,
    discard_calls: AtomicBool,
    text_sends: AtomicU64,
    open_events: Mutex<HashMap<SessionName, mpsc::Sender<ProtocolEvent>>>,
    start_gate: watch::Sender<bool>,
    stop_gate: watch::Sender<bool>,
    starts_in_flight: AtomicUsize,
    peak_starts_in_flight: AtomicUsize,
}

impl FakeProtocol {
    #[must_use]
    pub fn new(script: Vec<ProtocolEvent>) -> Self {
        Self {
            script,
            calls: Mutex::new(Vec::new()),
            media: Mutex::new(Vec::new()),
            served_media: Mutex::new(HashMap::new()),
            known_numbers: Mutex::new(HashMap::new()),
            picture_url: Mutex::new(None),
            lids: Mutex::new(HashMap::new()),
            groups: Mutex::new(HashMap::new()),
            refuse_code: Mutex::new(None),
            pair_code: Mutex::new("ABCD-EFGH".to_owned()),
            keep_open: AtomicBool::new(false),
            logout_fails: AtomicBool::new(false),
            discard_calls: AtomicBool::new(false),
            text_sends: AtomicU64::new(0),
            open_events: Mutex::new(HashMap::new()),
            start_gate: watch::channel(true).0,
            stop_gate: watch::channel(true).0,
            starts_in_flight: AtomicUsize::new(0),
            peak_starts_in_flight: AtomicUsize::new(0),
        }
    }

    pub fn keep_events_open(&self) {
        self.keep_open.store(true, Ordering::SeqCst);
    }

    pub fn fail_logout(&self) {
        self.logout_fails.store(true, Ordering::SeqCst);
    }

    pub fn discard_calls(&self) {
        self.discard_calls.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn text_sends(&self) -> u64 {
        self.text_sends.load(Ordering::SeqCst)
    }

    pub async fn emit(&self, session: &SessionName, event: ProtocolEvent) {
        let sender = locked(&self.open_events).get(session).cloned();
        if let Some(sender) = sender {
            let _ = sender.send(event).await;
        }
    }

    #[must_use]
    pub fn has_unread_events(&self, session: &SessionName) -> bool {
        locked(&self.open_events)
            .get(session)
            .is_some_and(|sender| sender.capacity() < sender.max_capacity())
    }

    pub fn set_pair_code(&self, code: &str) {
        code.clone_into(&mut locked(&self.pair_code));
    }

    pub fn hold_starts(&self) {
        self.start_gate.send_replace(false);
    }

    pub fn release_starts(&self) {
        self.start_gate.send_replace(true);
    }

    pub fn hold_stops(&self) {
        self.stop_gate.send_replace(false);
    }

    pub fn release_stops(&self) {
        self.stop_gate.send_replace(true);
    }

    #[must_use]
    pub fn starts_in_flight(&self) -> usize {
        self.starts_in_flight.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn peak_starts_in_flight(&self) -> usize {
        self.peak_starts_in_flight.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn calls(&self) -> Vec<Call> {
        locked(&self.calls).clone()
    }

    pub fn serve_media(&self, direct_path: &str, bytes: &[u8]) {
        locked(&self.served_media).insert(direct_path.to_owned(), bytes.to_vec());
    }

    #[must_use]
    pub fn media(&self) -> Vec<SentMedia> {
        locked(&self.media).clone()
    }

    pub fn know_number(&self, phone: &str, chat: ChatId) {
        locked(&self.known_numbers).insert(phone.to_owned(), chat);
    }

    pub fn set_picture_url(&self, url: &str) {
        *locked(&self.picture_url) = Some(url.to_owned());
    }

    pub fn know_lid(&self, id: &ChatId, counterpart: ChatId) {
        locked(&self.lids).insert(id.as_str().to_owned(), counterpart);
    }

    pub fn know_group(&self, group: &ChatId, members: Vec<GroupMember>) {
        locked(&self.groups).insert(group.as_str().to_owned(), members);
    }

    pub fn refuse_every_call_with(&self, code: u16) {
        *locked(&self.refuse_code) = Some(code);
    }

    fn account_call(&self, session: &SessionName, action: String) -> Result<(), ProtocolError> {
        self.record(Call::Account {
            session: session.clone(),
            action,
        })
    }

    fn group_call(&self, session: &SessionName, action: String) -> Result<(), ProtocolError> {
        self.record(Call::Group {
            session: session.clone(),
            action,
        })
    }

    fn record(&self, call: Call) -> Result<(), ProtocolError> {
        if !self.discard_calls.load(Ordering::SeqCst) {
            locked(&self.calls).push(call);
        }
        match *locked(&self.refuse_code) {
            Some(code) => Err(ProtocolError::Refused { code }),
            None => Ok(()),
        }
    }
}

struct StartWatch<'a> {
    protocol: &'a FakeProtocol,
    session: &'a SessionName,
    finished: bool,
}

impl Drop for StartWatch<'_> {
    fn drop(&mut self) {
        if !self.finished {
            locked(&self.protocol.calls).push(Call::StartDropped(self.session.clone()));
        }
    }
}

#[async_trait]
impl Protocol for FakeProtocol {
    async fn start(
        &self,
        session: &SessionName,
    ) -> Result<mpsc::Receiver<ProtocolEvent>, ProtocolError> {
        self.record(Call::Start(session.clone()))?;
        let in_flight = self.starts_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_starts_in_flight
            .fetch_max(in_flight, Ordering::SeqCst);
        let mut waiting = StartWatch {
            protocol: self,
            session,
            finished: false,
        };
        let _ = self.start_gate.subscribe().wait_for(|open| *open).await;
        waiting.finished = true;
        self.starts_in_flight.fetch_sub(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(self.script.len().max(16));
        for event in &self.script {
            sender
                .try_send(event.clone())
                .map_err(|error| ProtocolError::Failed(error.to_string()))?;
        }
        if self.keep_open.load(Ordering::SeqCst) {
            locked(&self.open_events).insert(session.clone(), sender);
        }
        Ok(receiver)
    }

    async fn stop(&self, session: &SessionName) -> Result<(), ProtocolError> {
        self.record(Call::Stop(session.clone()))?;
        let _ = self.stop_gate.subscribe().wait_for(|open| *open).await;
        Ok(())
    }

    async fn logout(&self, session: &SessionName) -> Result<(), ProtocolError> {
        self.record(Call::Logout(session.clone()))?;
        if self.logout_fails.load(Ordering::SeqCst) {
            return Err(ProtocolError::Failed("could not unlink the device".into()));
        }
        Ok(())
    }

    async fn send_text(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        _text: &str,
    ) -> Result<(), ProtocolError> {
        self.text_sends.fetch_add(1, Ordering::SeqCst);
        self.record(Call::SendText {
            session: session.clone(),
            chat: chat.clone(),
            id: id.clone(),
        })
    }

    async fn send_content(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        message: &Outbound,
    ) -> Result<(), ProtocolError> {
        self.record(Call::SendContent {
            session: session.clone(),
            chat: chat.clone(),
            id: id.clone(),
            summary: summary(message),
        })
    }

    async fn send_poll(
        &self,
        session: &SessionName,
        chat: &ChatId,
        name: &str,
        options: &[String],
        selectable: u32,
    ) -> Result<MessageId, ProtocolError> {
        self.record(Call::SendPoll {
            session: session.clone(),
            chat: chat.clone(),
            name: name.to_owned(),
            options: options.to_vec(),
            selectable,
        })?;
        Ok(MessageId::try_from("3EB0POLLFAKE000001").unwrap())
    }

    async fn group_create(
        &self,
        session: &SessionName,
        name: &str,
        participants: &[ChatId],
    ) -> Result<GroupInfo, ProtocolError> {
        self.group_call(session, format!("create {name} {}", participants.len()))?;
        Ok(fixture_group())
    }

    async fn group_list(&self, session: &SessionName) -> Result<Vec<GroupInfo>, ProtocolError> {
        self.group_call(session, "list".to_owned())?;
        Ok(vec![fixture_group()])
    }

    async fn group_get(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<GroupInfo, ProtocolError> {
        self.group_call(session, format!("get {group}"))?;
        Ok(fixture_group())
    }

    async fn group_leave(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<(), ProtocolError> {
        self.group_call(session, format!("leave {group}"))
    }

    async fn group_set_subject(
        &self,
        session: &SessionName,
        group: &ChatId,
        subject: &str,
    ) -> Result<(), ProtocolError> {
        self.group_call(session, format!("subject {group} {subject}"))
    }

    async fn group_set_description(
        &self,
        session: &SessionName,
        group: &ChatId,
        description: &str,
    ) -> Result<(), ProtocolError> {
        self.group_call(session, format!("description {group} {description}"))
    }

    async fn group_invite_code(
        &self,
        session: &SessionName,
        group: &ChatId,
        reset: bool,
    ) -> Result<Redacted, ProtocolError> {
        self.group_call(session, format!("invite {group} reset={reset}"))?;
        Ok(Redacted::new(
            "https://chat.whatsapp.com/FAKECODE".to_owned(),
        ))
    }

    async fn group_join(&self, session: &SessionName, code: &str) -> Result<ChatId, ProtocolError> {
        self.group_call(session, format!("join {code}"))?;
        Ok(ChatId::try_from(GROUP_ID).unwrap())
    }

    async fn group_join_info(
        &self,
        session: &SessionName,
        code: &str,
    ) -> Result<GroupInfo, ProtocolError> {
        self.group_call(session, format!("join-info {code}"))?;
        Ok(fixture_group())
    }

    async fn group_change_members(
        &self,
        session: &SessionName,
        group: &ChatId,
        op: ParticipantOp,
        ids: &[ChatId],
    ) -> Result<Vec<ParticipantResult>, ProtocolError> {
        self.group_call(session, format!("{op:?} {group} {}", ids.len()))?;
        Ok(ids
            .iter()
            .map(|id| ParticipantResult {
                id: id.clone(),
                error: None,
            })
            .collect())
    }

    async fn group_set(
        &self,
        session: &SessionName,
        group: &ChatId,
        setting: GroupSetting,
        value: bool,
    ) -> Result<(), ProtocolError> {
        self.group_call(session, format!("set {setting:?} {group} {value}"))
    }

    async fn group_join_requests(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<Vec<ChatId>, ProtocolError> {
        self.group_call(session, format!("requests {group}"))?;
        Ok(vec![ChatId::try_from("628000000003@c.us").unwrap()])
    }

    async fn group_decide_requests(
        &self,
        session: &SessionName,
        group: &ChatId,
        approve: bool,
        ids: &[ChatId],
    ) -> Result<Vec<ParticipantResult>, ProtocolError> {
        self.group_call(session, format!("decide {group} {approve} {}", ids.len()))?;
        Ok(ids
            .iter()
            .map(|id| ParticipantResult {
                id: id.clone(),
                error: None,
            })
            .collect())
    }

    async fn profile_set_name(
        &self,
        session: &SessionName,
        name: &str,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("name {name}"))
    }

    async fn profile_set_about(
        &self,
        session: &SessionName,
        about: &str,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("about {about}"))
    }

    async fn profile_set_picture(
        &self,
        session: &SessionName,
        image: Option<&[u8]>,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("picture {}", image.map_or(0, <[u8]>::len)))
    }

    async fn set_presence(
        &self,
        session: &SessionName,
        chat: Option<&ChatId>,
        state: PresenceState,
    ) -> Result<(), ProtocolError> {
        self.account_call(
            session,
            format!("presence {state:?} {}", chat.map_or("-", ChatId::as_str)),
        )
    }

    async fn chat_action(
        &self,
        session: &SessionName,
        chat: &ChatId,
        action: ChatAction,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("chat {action:?} {chat}"))
    }

    async fn contact_block(
        &self,
        session: &SessionName,
        contact: &ChatId,
        block: bool,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("block {contact} {block}"))
    }

    async fn contact_about(
        &self,
        session: &SessionName,
        contact: &ChatId,
    ) -> Result<Option<Redacted>, ProtocolError> {
        self.account_call(session, format!("about-of {contact}"))?;
        Ok(Some(Redacted::new("Hey there".to_owned())))
    }

    async fn contact_save(
        &self,
        session: &SessionName,
        contact: &ChatId,
        name: &str,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("save {contact} {name}"))
    }

    async fn channel_list(&self, session: &SessionName) -> Result<Vec<ChannelInfo>, ProtocolError> {
        self.account_call(session, "channels".to_owned())?;
        Ok(vec![fixture_channel()])
    }

    async fn channel_get(
        &self,
        session: &SessionName,
        channel: &ChatId,
    ) -> Result<ChannelInfo, ProtocolError> {
        self.account_call(session, format!("channel {channel}"))?;
        Ok(fixture_channel())
    }

    async fn channel_create(
        &self,
        session: &SessionName,
        name: &str,
        description: Option<&str>,
    ) -> Result<ChannelInfo, ProtocolError> {
        self.account_call(
            session,
            format!("channel-create {name} {}", description.unwrap_or("-")),
        )?;
        Ok(fixture_channel())
    }

    async fn channel_follow(
        &self,
        session: &SessionName,
        channel: &ChatId,
        follow: bool,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("follow {channel} {follow}"))
    }

    async fn channel_mute(
        &self,
        session: &SessionName,
        channel: &ChatId,
        mute: bool,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("mute {channel} {mute}"))
    }

    async fn call_reject(
        &self,
        session: &SessionName,
        from: &ChatId,
        call_id: &str,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("reject-call {from} {call_id}"))
    }

    async fn new_message_id(&self, session: &SessionName) -> Result<MessageId, ProtocolError> {
        self.account_call(session, "new-id".to_owned())?;
        Ok(MessageId::try_from("3EB0NEWID000000001").unwrap())
    }

    async fn status_text(
        &self,
        session: &SessionName,
        text: &str,
        background_argb: u32,
        recipients: &[ChatId],
    ) -> Result<MessageId, ProtocolError> {
        self.account_call(
            session,
            format!("status {text} {background_argb:08x} {}", recipients.len()),
        )?;
        Ok(MessageId::try_from("3EB0STATUS00000001").unwrap())
    }

    async fn status_delete(
        &self,
        session: &SessionName,
        id: &MessageId,
        recipients: &[ChatId],
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("status-delete {id} {}", recipients.len()))
    }

    async fn group_picture_set(
        &self,
        session: &SessionName,
        group: &ChatId,
        image: Option<&[u8]>,
    ) -> Result<(), ProtocolError> {
        self.account_call(
            session,
            format!("group-picture {group} {}", image.map_or(0, <[u8]>::len)),
        )
    }

    async fn group_tag(
        &self,
        session: &SessionName,
        group: &ChatId,
        tag: &str,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("group-tag {group} {tag}"))
    }

    async fn label_save(
        &self,
        session: &SessionName,
        id: &str,
        name: &str,
        color: i32,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("label {id} {name} {color}"))
    }

    async fn label_delete(&self, session: &SessionName, id: &str) -> Result<(), ProtocolError> {
        self.account_call(session, format!("label-delete {id}"))
    }

    async fn label_chat(
        &self,
        session: &SessionName,
        label: &str,
        chat: &ChatId,
        on: bool,
    ) -> Result<(), ProtocolError> {
        self.account_call(session, format!("label-chat {label} {chat} {on}"))
    }

    async fn react(
        &self,
        session: &SessionName,
        target: &MessageRef,
        emoji: &str,
    ) -> Result<(), ProtocolError> {
        self.record(Call::React {
            session: session.clone(),
            target: target.clone(),
            emoji: emoji.to_owned(),
        })
    }

    async fn star(
        &self,
        session: &SessionName,
        target: &MessageRef,
        star: bool,
    ) -> Result<(), ProtocolError> {
        self.record(Call::Star {
            session: session.clone(),
            target: target.clone(),
            star,
        })
    }

    async fn send_media(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        media: &OutboundMedia,
    ) -> Result<(), ProtocolError> {
        let mut bytes = Vec::new();
        media
            .spool
            .reader_from(media.file, 0)
            .and_then(|mut reader| {
                reader
                    .read_to_end(&mut bytes)
                    .map_err(|error| SpoolError::Failed(error.to_string()))
            })
            .map_err(|error| ProtocolError::Failed(error.to_string()))?;
        locked(&self.media).push(SentMedia {
            kind: media.kind,
            mimetype: media.mimetype.clone(),
            file_name: media.file_name.clone(),
            caption: media.caption.as_ref().map(|text| text.expose().to_owned()),
            bytes,
            thumbnail: media.thumbnail.clone(),
            seconds: media.seconds,
        });
        self.record(Call::SendMedia {
            session: session.clone(),
            chat: chat.clone(),
            id: id.clone(),
        })
    }

    async fn download_media(
        &self,
        session: &SessionName,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError> {
        self.record(Call::DownloadMedia {
            session: session.clone(),
        })?;
        let bytes = locked(&self.served_media)
            .get(&media.direct_path)
            .cloned()
            .ok_or_else(|| ProtocolError::Failed("the media did not verify".into()))?;
        spool
            .append(file, &bytes)
            .and_then(|()| spool.finish(file).map(drop))
            .map_err(|error| ProtocolError::Failed(error.to_string()))
    }

    async fn mark_seen(
        &self,
        session: &SessionName,
        chat: &ChatId,
        ids: &[MessageId],
    ) -> Result<(), ProtocolError> {
        self.record(Call::MarkSeen {
            session: session.clone(),
            chat: chat.clone(),
            ids: ids.to_vec(),
        })
    }

    async fn set_typing(
        &self,
        session: &SessionName,
        chat: &ChatId,
        typing: bool,
    ) -> Result<(), ProtocolError> {
        self.record(Call::SetTyping {
            session: session.clone(),
            chat: chat.clone(),
            typing,
        })
    }

    async fn edit(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        _text: &str,
    ) -> Result<(), ProtocolError> {
        self.record(Call::Edit {
            session: session.clone(),
            chat: chat.clone(),
            id: id.clone(),
        })
    }

    async fn delete(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
    ) -> Result<(), ProtocolError> {
        self.record(Call::Delete {
            session: session.clone(),
            chat: chat.clone(),
            id: id.clone(),
        })
    }

    async fn number_exists(
        &self,
        session: &SessionName,
        phone: &str,
    ) -> Result<Option<ChatId>, ProtocolError> {
        self.record(Call::NumberExists {
            session: session.clone(),
            phone: phone.to_owned(),
        })?;
        Ok(locked(&self.known_numbers).get(phone).cloned())
    }

    async fn profile_picture_url(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<Option<String>, ProtocolError> {
        self.record(Call::ProfilePictureUrl {
            session: session.clone(),
            chat: chat.clone(),
        })?;
        Ok(locked(&self.picture_url).clone())
    }

    async fn lookup_lid(
        &self,
        session: &SessionName,
        id: &ChatId,
    ) -> Result<Option<ChatId>, ProtocolError> {
        self.record(Call::LookupLid {
            session: session.clone(),
            id: id.clone(),
        })?;
        Ok(locked(&self.lids).get(id.as_str()).cloned())
    }

    async fn group_participants(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<Vec<GroupMember>, ProtocolError> {
        self.record(Call::GroupParticipants {
            session: session.clone(),
            group: group.clone(),
        })?;
        Ok(locked(&self.groups)
            .get(group.as_str())
            .cloned()
            .unwrap_or_default())
    }

    async fn subscribe_presence(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<(), ProtocolError> {
        self.record(Call::SubscribePresence {
            session: session.clone(),
            chat: chat.clone(),
        })
    }

    async fn request_pair_code(
        &self,
        session: &SessionName,
        phone: &str,
    ) -> Result<Redacted, ProtocolError> {
        self.record(Call::RequestPairCode {
            session: session.clone(),
            phone: phone.to_owned(),
        })?;
        Ok(Redacted::new(locked(&self.pair_code).clone()))
    }
}

type Identity = (Option<Me>, Option<FailureReason>);

#[derive(Default)]
pub struct FakeSessionStore {
    records: Mutex<BTreeMap<String, SessionRecord>>,
    identities: Mutex<BTreeMap<String, Identity>>,
    status_history: Mutex<Vec<SessionStatus>>,
    failing_writes: AtomicUsize,
}

impl FakeSessionStore {
    pub fn fail_next_writes(&self, count: usize) {
        self.failing_writes.store(count, Ordering::SeqCst);
    }

    fn refuse_if_asked(&self) -> Result<(), StoreError> {
        if self.failing_writes.load(Ordering::SeqCst) > 0 {
            self.failing_writes.fetch_sub(1, Ordering::SeqCst);
            return Err(StoreError::Failed("write refused".into()));
        }
        Ok(())
    }

    #[must_use]
    pub fn status_history(&self) -> Vec<SessionStatus> {
        locked(&self.status_history).clone()
    }
}

#[async_trait]
impl SessionStore for FakeSessionStore {
    async fn put(&self, record: &SessionRecord) -> Result<(), StoreError> {
        locked(&self.records).insert(record.name.as_str().to_owned(), record.clone());
        Ok(())
    }

    async fn get(&self, name: &SessionName) -> Result<Option<SessionRecord>, StoreError> {
        Ok(locked(&self.records).get(name.as_str()).cloned())
    }

    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError> {
        Ok(locked(&self.records).values().cloned().collect())
    }

    async fn set_status(
        &self,
        name: &SessionName,
        status: SessionStatus,
    ) -> Result<(), StoreError> {
        self.refuse_if_asked()?;
        match locked(&self.records).get_mut(name.as_str()) {
            Some(record) => {
                record.status = status;
                locked(&self.status_history).push(status);
                Ok(())
            }
            None => Err(StoreError::Failed("no such session".into())),
        }
    }

    async fn set_config(&self, name: &SessionName, config: &str) -> Result<(), StoreError> {
        match locked(&self.records).get_mut(name.as_str()) {
            Some(record) => {
                config.clone_into(&mut record.config);
                Ok(())
            }
            None => Err(StoreError::Failed("no such session".into())),
        }
    }

    async fn set_me(&self, name: &SessionName, me: Option<&Me>) -> Result<(), StoreError> {
        locked(&self.identities)
            .entry(name.as_str().to_owned())
            .or_default()
            .0 = me.cloned();
        Ok(())
    }

    async fn set_reason(
        &self,
        name: &SessionName,
        reason: Option<FailureReason>,
    ) -> Result<(), StoreError> {
        locked(&self.identities)
            .entry(name.as_str().to_owned())
            .or_default()
            .1 = reason;
        Ok(())
    }

    async fn identity(
        &self,
        name: &SessionName,
    ) -> Result<(Option<Me>, Option<FailureReason>), StoreError> {
        Ok(locked(&self.identities)
            .get(name.as_str())
            .cloned()
            .unwrap_or_default())
    }

    async fn delete(&self, name: &SessionName) -> Result<(), StoreError> {
        locked(&self.records).remove(name.as_str());
        locked(&self.identities).remove(name.as_str());
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeOutbox {
    entries: Mutex<Vec<OutboxEntry>>,
    dead: Mutex<Vec<OutboxEntry>>,
    released: Mutex<Vec<String>>,
    failing_releases: AtomicUsize,
    next_id: AtomicU64,
}

impl FakeOutbox {
    pub fn fail_next_releases(&self, count: usize) {
        self.failing_releases.store(count, Ordering::SeqCst);
    }

    #[must_use]
    pub fn released(&self) -> Vec<String> {
        locked(&self.released).clone()
    }

    #[must_use]
    pub fn dead_letters(&self) -> Vec<OutboxEntry> {
        locked(&self.dead).clone()
    }

    #[must_use]
    pub fn pending(&self) -> Vec<OutboxEntry> {
        locked(&self.entries).clone()
    }
}

#[async_trait]
impl Outbox for FakeOutbox {
    async fn commit(
        &self,
        _session: &SessionName,
        _ops: Vec<StateOp>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        for event in events {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            locked(&self.entries).push(OutboxEntry {
                id,
                event,
                attempts: 0,
                due_at: now,
                enqueued_at: now,
            });
        }
        Ok(())
    }

    async fn commit_held(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<(OutboxEvent, bool)>,
        now: UnixMillis,
    ) -> Result<Vec<String>, StoreError> {
        let keys = events.iter().map(|(event, _)| event.key.clone()).collect();
        let events = events.into_iter().map(|(event, _)| event).collect();
        self.commit(session, ops, events, now).await?;
        Ok(keys)
    }

    async fn release(
        &self,
        _session: &SessionName,
        key: &str,
        _body: Redacted,
        _now: UnixMillis,
    ) -> Result<(), StoreError> {
        if self.failing_releases.load(Ordering::SeqCst) > 0 {
            self.failing_releases.fetch_sub(1, Ordering::SeqCst);
            return Err(StoreError::Failed("release refused".into()));
        }
        locked(&self.released).push(key.to_owned());
        Ok(())
    }

    async fn due(
        &self,
        now: UnixMillis,
        per_session: usize,
    ) -> Result<Vec<OutboxEntry>, StoreError> {
        Ok(locked(&self.entries)
            .iter()
            .filter(|entry| entry.due_at <= now)
            .take(per_session)
            .cloned()
            .collect())
    }

    async fn compact(
        &self,
        _delivered_before: UnixMillis,
        _cap_bytes: u64,
    ) -> Result<u64, StoreError> {
        Ok(0)
    }

    async fn delivered(&self, id: u64, _now: UnixMillis) -> Result<(), StoreError> {
        locked(&self.entries).retain(|entry| entry.id != id);
        Ok(())
    }

    async fn retry_at(&self, id: u64, at: UnixMillis) -> Result<(), StoreError> {
        if let Some(entry) = locked(&self.entries)
            .iter_mut()
            .find(|entry| entry.id == id)
        {
            entry.attempts += 1;
            entry.due_at = at;
        }
        Ok(())
    }

    async fn dead_letter(&self, id: u64) -> Result<(), StoreError> {
        let mut entries = locked(&self.entries);
        if let Some(position) = entries.iter().position(|entry| entry.id == id) {
            locked(&self.dead).push(entries.remove(position));
        }
        Ok(())
    }
}

fn fake_key(key: &SendKey) -> (String, String, String) {
    (key.key_id.clone(), key.session.to_string(), key.key.clone())
}

#[derive(Default)]
pub struct FakeIdempotency {
    records: Mutex<BTreeMap<(String, String, String), SendRecord>>,
}

#[async_trait]
impl Idempotency for FakeIdempotency {
    async fn begin(
        &self,
        key: &SendKey,
        message_id: &MessageId,
        request: Option<&Redacted>,
        now: UnixMillis,
    ) -> Result<Reservation, StoreError> {
        let mut records = locked(&self.records);
        if let Some(existing) = records.get(&fake_key(key)) {
            return Ok(Reservation::Existing(existing.clone()));
        }
        records.insert(
            fake_key(key),
            SendRecord {
                session: key.session.clone(),
                message_id: message_id.clone(),
                state: SendState::Pending,
                created_at: now,
                request: request.cloned(),
            },
        );
        Ok(Reservation::Fresh)
    }

    async fn finish(&self, key: &SendKey, state: SendState) -> Result<(), StoreError> {
        match locked(&self.records).get_mut(&fake_key(key)) {
            Some(record) => {
                record.state = state;
                Ok(())
            }
            None => Err(StoreError::Failed("no such key".into())),
        }
    }

    async fn get(&self, key_id: &str, key: &str) -> Result<Option<SendRecord>, StoreError> {
        Ok(locked(&self.records)
            .iter()
            .find(|((id, _, name), _)| id == key_id && name == key)
            .map(|(_, record)| record.clone()))
    }

    async fn pending(&self) -> Result<Vec<(SendKey, SendRecord)>, StoreError> {
        Ok(locked(&self.records)
            .iter()
            .filter(|(_, record)| record.state == SendState::Pending)
            .map(|((key_id, _, key), record)| {
                (
                    SendKey {
                        key_id: key_id.clone(),
                        session: record.session.clone(),
                        key: key.clone(),
                    },
                    record.clone(),
                )
            })
            .collect())
    }

    async fn sweep(&self, created_before: UnixMillis) -> Result<u64, StoreError> {
        let mut records = locked(&self.records);
        let before = records.len();
        records.retain(|_, record| record.created_at >= created_before);
        Ok((before - records.len()) as u64)
    }
}

#[derive(Default)]
pub struct FakeSpool {
    files: Mutex<HashMap<u64, Vec<u8>>>,
    next_id: AtomicU64,
}

impl Spool for FakeSpool {
    fn create(&self) -> Result<SpoolId, SpoolError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        locked(&self.files).insert(id, Vec::new());
        Ok(SpoolId(id))
    }

    fn append(&self, id: SpoolId, bytes: &[u8]) -> Result<(), SpoolError> {
        locked(&self.files)
            .get_mut(&id.0)
            .map(|file| file.extend_from_slice(bytes))
            .ok_or(SpoolError::NotFound)
    }

    fn reset(&self, id: SpoolId) -> Result<(), SpoolError> {
        locked(&self.files)
            .get_mut(&id.0)
            .map(Vec::clear)
            .ok_or(SpoolError::NotFound)
    }

    fn finish(&self, id: SpoolId) -> Result<u64, SpoolError> {
        self.length(id)
    }

    fn length(&self, id: SpoolId) -> Result<u64, SpoolError> {
        locked(&self.files)
            .get(&id.0)
            .map(|file| file.len() as u64)
            .ok_or(SpoolError::NotFound)
    }

    fn reader_from(&self, id: SpoolId, offset: u64) -> Result<Box<dyn Read + Send>, SpoolError> {
        let files = locked(&self.files);
        let file = files.get(&id.0).ok_or(SpoolError::NotFound)?;
        let start = usize::try_from(offset).map_or(file.len(), |start| start.min(file.len()));
        Ok(Box::new(Cursor::new(file[start..].to_vec())))
    }

    fn remove(&self, id: SpoolId) {
        locked(&self.files).remove(&id.0);
    }
}

impl FakeSpool {
    #[must_use]
    pub fn contents(&self, id: SpoolId) -> Option<Vec<u8>> {
        locked(&self.files).get(&id.0).cloned()
    }

    #[must_use]
    pub fn files(&self) -> usize {
        locked(&self.files).len()
    }
}

pub struct FakeConverter {
    spool: Arc<FakeSpool>,
}

impl FakeConverter {
    #[must_use]
    pub fn new(spool: Arc<FakeSpool>) -> Self {
        Self { spool }
    }
}

#[async_trait]
impl Converter for FakeConverter {
    async fn to_mp4(&self, input: SpoolId) -> Result<SpoolId, ConvertError> {
        let bytes = self
            .spool
            .contents(input)
            .ok_or(ConvertError::Unsupported)?;
        let output = self
            .spool
            .create()
            .map_err(|error| ConvertError::Failed(error.to_string()))?;
        self.spool
            .append(output, &bytes)
            .map_err(|error| ConvertError::Failed(error.to_string()))?;
        Ok(output)
    }
}

pub struct FakeClock {
    now: watch::Sender<UnixMillis>,
}

impl FakeClock {
    #[must_use]
    pub fn new(start_millis: UnixMillis) -> Self {
        Self {
            now: watch::channel(start_millis).0,
        }
    }

    pub fn advance(&self, duration: Duration) {
        self.now
            .send_modify(|now| *now = now.saturating_add(millis(duration)));
    }
}

#[async_trait]
impl Clock for FakeClock {
    fn now_millis(&self) -> UnixMillis {
        *self.now.borrow()
    }

    async fn sleep(&self, duration: Duration) {
        let deadline = self.now_millis().saturating_add(millis(duration));
        let mut ticks = self.now.subscribe();
        let _ = ticks.wait_for(|now| *now >= deadline).await;
    }
}

pub struct FakeStats {
    usage: Mutex<ResourceUsage>,
    failing: AtomicBool,
}

impl Default for FakeStats {
    fn default() -> Self {
        Self {
            usage: Mutex::new(ResourceUsage {
                rss_bytes: 50_000,
                memory_used_bytes: 100,
                memory_limit_bytes: 1_000,
                disk_used_bytes: 100,
                disk_total_bytes: 1_000,
            }),
            failing: AtomicBool::new(false),
        }
    }
}

impl FakeStats {
    pub fn set_memory(&self, used: u64, limit: u64) {
        let mut usage = locked(&self.usage);
        usage.memory_used_bytes = used;
        usage.memory_limit_bytes = limit;
    }

    pub fn set_disk(&self, used: u64, total: u64) {
        let mut usage = locked(&self.usage);
        usage.disk_used_bytes = used;
        usage.disk_total_bytes = total;
    }

    pub fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }
}

impl ResourceStats for FakeStats {
    fn sample(&self) -> Result<ResourceUsage, StatsError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(StatsError("the fake stats source is failing".into()));
        }
        Ok(*locked(&self.usage))
    }
}
