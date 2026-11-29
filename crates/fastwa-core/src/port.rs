use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::mpsc;
use zeroize::Zeroize;

use crate::domain::{ChatId, MessageId, SessionName, SessionStatus};
use crate::media::MediaKind;

pub type UnixMillis = u64;

#[derive(Clone, PartialEq, Eq)]
pub struct Redacted(String);

impl Redacted {
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Redacted(..)")
    }
}

impl Zeroize for Redacted {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for Redacted {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl<'de> Deserialize<'de> for Redacted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckLevel {
    Server,
    Device,
    Read,
    Played,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceState {
    Offline,
    Online,
    Typing,
    Recording,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub id: ChatId,
    pub push_name: Redacted,
}

#[derive(Clone, PartialEq, Eq)]
pub struct MediaRef {
    pub kind: MediaKind,
    pub mimetype: String,
    pub file_name: Option<String>,
    pub length: u64,
    pub direct_path: String,
    pub key: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub url: Option<String>,
}

impl fmt::Debug for MediaRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaRef")
            .field("kind", &self.kind)
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

impl FailureReason {
    pub const ALL: [FailureReason; 11] = [
        FailureReason::ProxyUnreachable,
        FailureReason::StartFailed,
        FailureReason::ConnectionLost,
        FailureReason::ConnectRefused,
        FailureReason::ClientOutdated,
        FailureReason::StreamReplaced,
        FailureReason::PairFailed,
        FailureReason::QrExpired,
        FailureReason::LoggedOut,
        FailureReason::Banned,
        FailureReason::AccountLocked,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FailureReason::ProxyUnreachable => "proxy_unreachable",
            FailureReason::StartFailed => "start_failed",
            FailureReason::ConnectionLost => "connection_lost",
            FailureReason::ConnectRefused => "connect_refused",
            FailureReason::ClientOutdated => "client_outdated",
            FailureReason::StreamReplaced => "stream_replaced",
            FailureReason::PairFailed => "pair_failed",
            FailureReason::QrExpired => "qr_expired",
            FailureReason::LoggedOut => "logged_out",
            FailureReason::Banned => "banned",
            FailureReason::AccountLocked => "account_locked",
        }
    }

    pub(crate) fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    ProxyUnreachable,
    StartFailed,
    ConnectionLost,
    ConnectRefused,
    ClientOutdated,
    StreamReplaced,
    PairFailed,
    QrExpired,
    LoggedOut,
    Banned,
    AccountLocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolEvent {
    Qr(Redacted),
    PairCode(Redacted),
    Connected(Option<Me>),
    Disconnected {
        reason: FailureReason,
    },
    LoggedOut {
        reason: FailureReason,
    },
    Message {
        id: MessageId,
        chat: ChatId,
        from_me: bool,
        timestamp_secs: u64,
        text: Option<Redacted>,
        media: Option<MediaRef>,
    },
    Ack {
        id: MessageId,
        chat: ChatId,
        level: AckLevel,
    },
    Edited {
        id: MessageId,
        chat: ChatId,
        from_me: bool,
        timestamp_secs: u64,
        text: Redacted,
    },
    Revoked {
        id: MessageId,
        chat: ChatId,
        from_me: bool,
        timestamp_secs: u64,
    },
    Reaction {
        id: MessageId,
        chat: ChatId,
        from_me: bool,
        target_from_me: bool,
        timestamp_secs: u64,
        emoji: String,
    },
    Presence {
        chat: ChatId,
        state: PresenceState,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("session is not connected")]
    NotConnected,
    #[error("server returned error {code}")]
    Refused { code: u16 },
    #[error("protocol failure: {0}")]
    Failed(String),
    #[error("the message was not sent: {0}")]
    NotSent(String),
}

#[async_trait]
pub trait Protocol: Send + Sync {
    async fn start(
        &self,
        session: &SessionName,
    ) -> Result<mpsc::Receiver<ProtocolEvent>, ProtocolError>;
    async fn stop(&self, session: &SessionName) -> Result<(), ProtocolError>;
    async fn logout(&self, session: &SessionName) -> Result<(), ProtocolError>;
    async fn send_text(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        text: &str,
    ) -> Result<(), ProtocolError>;
    async fn send_media(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        media: &OutboundMedia,
    ) -> Result<(), ProtocolError>;
    async fn download_media(
        &self,
        session: &SessionName,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError>;
    async fn mark_seen(
        &self,
        session: &SessionName,
        chat: &ChatId,
        ids: &[MessageId],
    ) -> Result<(), ProtocolError>;
    async fn set_typing(
        &self,
        session: &SessionName,
        chat: &ChatId,
        typing: bool,
    ) -> Result<(), ProtocolError>;
    async fn edit(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        text: &str,
    ) -> Result<(), ProtocolError>;
    async fn delete(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
    ) -> Result<(), ProtocolError>;
    async fn number_exists(
        &self,
        session: &SessionName,
        phone: &str,
    ) -> Result<Option<ChatId>, ProtocolError>;
    async fn profile_picture_url(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<Option<String>, ProtocolError>;
    async fn lookup_lid(
        &self,
        session: &SessionName,
        id: &ChatId,
    ) -> Result<Option<ChatId>, ProtocolError>;
    async fn subscribe_presence(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<(), ProtocolError>;
    async fn request_pair_code(
        &self,
        session: &SessionName,
        phone: &str,
    ) -> Result<Redacted, ProtocolError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceUsage {
    pub rss_bytes: u64,
    pub memory_used_bytes: u64,
    pub memory_limit_bytes: u64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
#[error("resource stats are unavailable: {0}")]
pub struct StatsError(pub String);

pub trait ResourceStats: Send + Sync {
    fn sample(&self) -> Result<ResourceUsage, StatsError>;
}

pub trait SessionProxies: Send + Sync {
    fn proxy(&self, session: &SessionName) -> Result<Option<Redacted>, StoreError>;
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store is sealed")]
    Sealed,
    #[error("store failure: {0}")]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub name: SessionName,
    pub status: SessionStatus,
    pub config: String,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn put(&self, record: &SessionRecord) -> Result<(), StoreError>;
    async fn get(&self, name: &SessionName) -> Result<Option<SessionRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError>;
    async fn set_status(&self, name: &SessionName, status: SessionStatus)
    -> Result<(), StoreError>;
    async fn set_config(&self, name: &SessionName, config: &str) -> Result<(), StoreError>;
    async fn set_me(&self, name: &SessionName, me: Option<&Me>) -> Result<(), StoreError>;
    async fn set_state(
        &self,
        name: &SessionName,
        status: SessionStatus,
        me: Option<&Me>,
        reason: Option<FailureReason>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError>;
    async fn set_reason(
        &self,
        name: &SessionName,
        reason: Option<FailureReason>,
    ) -> Result<(), StoreError>;
    async fn identity(
        &self,
        name: &SessionName,
    ) -> Result<(Option<Me>, Option<FailureReason>), StoreError>;
    async fn delete(&self, name: &SessionName) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEvent {
    pub session: SessionName,
    pub chat: Option<ChatId>,
    pub event: String,
    pub key: String,
    pub body: Redacted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub id: u64,
    pub event: OutboxEvent,
    pub attempts: u32,
    pub due_at: UnixMillis,
    pub enqueued_at: UnixMillis,
}

#[async_trait]
pub trait Outbox: Send + Sync {
    async fn commit(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError>;
    async fn commit_held(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<(OutboxEvent, bool)>,
        recent: Vec<(ChatId, RecentMessage)>,
        now: UnixMillis,
    ) -> Result<Vec<String>, StoreError>;
    async fn release(
        &self,
        session: &SessionName,
        key: &str,
        body: Redacted,
        now: UnixMillis,
    ) -> Result<(), StoreError>;
}

#[async_trait]
pub trait OutboxQueue: Send + Sync {
    async fn due_excluding(
        &self,
        now: UnixMillis,
        per_session: usize,
        limit: usize,
        in_flight: &[u64],
    ) -> Result<Vec<OutboxEntry>, StoreError>;
    async fn due(
        &self,
        now: UnixMillis,
        per_session: usize,
    ) -> Result<Vec<OutboxEntry>, StoreError> {
        self.due_excluding(now, per_session, usize::MAX, &[]).await
    }
    async fn delivered(&self, id: u64, now: UnixMillis) -> Result<(), StoreError>;
    async fn retry_at(&self, id: u64, at: UnixMillis) -> Result<(), StoreError>;
    async fn dead_letter(&self, id: u64) -> Result<(), StoreError>;
    async fn compact(
        &self,
        delivered_before: UnixMillis,
        cap_bytes: u64,
    ) -> Result<u64, StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendState {
    Pending,
    Sent,
    Failed { code: u16 },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendKey {
    pub key_id: String,
    pub session: SessionName,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRecord {
    pub session: SessionName,
    pub message_id: MessageId,
    pub state: SendState,
    pub created_at: UnixMillis,
    pub request: Option<Redacted>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reservation {
    Fresh,
    Existing(SendRecord),
}

#[async_trait]
pub trait Idempotency: Send + Sync {
    async fn begin(
        &self,
        key: &SendKey,
        message_id: &MessageId,
        request: Option<&Redacted>,
        now: UnixMillis,
    ) -> Result<Reservation, StoreError>;
    async fn finish(&self, key: &SendKey, state: SendState) -> Result<(), StoreError>;
    async fn get(&self, key_id: &str, key: &str) -> Result<Option<SendRecord>, StoreError>;
    async fn pending(&self) -> Result<Vec<(SendKey, SendRecord)>, StoreError>;
    async fn sweep(&self, created_before: UnixMillis) -> Result<u64, StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentMessage {
    pub id: MessageId,
    pub from_me: bool,
    pub at_secs: u64,
}

#[async_trait]
pub trait MessageStore: Send + Sync {
    async fn record(
        &self,
        session: &SessionName,
        chat: &ChatId,
        message: &RecentMessage,
    ) -> Result<(), StoreError>;
    async fn recent(
        &self,
        session: &SessionName,
        chat: &ChatId,
        limit: usize,
    ) -> Result<Vec<RecentMessage>, StoreError>;
    async fn sweep(&self, older_than_secs: u64) -> Result<u64, StoreError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpoolId(pub u64);

#[derive(Debug, thiserror::Error)]
pub enum SpoolError {
    #[error("spool quota is full")]
    Full,
    #[error("spool file not found")]
    NotFound,
    #[error("spool file is still being written")]
    Unfinished,
    #[error("spool file is already complete")]
    Finished,
    #[error("spool failure: {0}")]
    Failed(String),
}

pub trait Spool: Send + Sync {
    fn create(&self) -> Result<SpoolId, SpoolError>;
    fn append(&self, id: SpoolId, bytes: &[u8]) -> Result<(), SpoolError>;
    fn reset(&self, id: SpoolId) -> Result<(), SpoolError>;
    fn finish(&self, id: SpoolId) -> Result<u64, SpoolError>;
    fn length(&self, id: SpoolId) -> Result<u64, SpoolError>;
    fn reader_from(&self, id: SpoolId, offset: u64) -> Result<Box<dyn Read + Send>, SpoolError>;
    fn remove(&self, id: SpoolId);
}

#[async_trait]
pub trait MediaDownloader: Send + Sync {
    async fn download(
        &self,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError>;
}

#[async_trait]
pub trait MediaIntake: Send + Sync {
    async fn receive(
        &self,
        session: &SessionName,
        chat: &ChatId,
        media: MediaRef,
        downloader: &dyn MediaDownloader,
    ) -> MediaRef;
}

pub struct OutboundMedia {
    pub kind: MediaKind,
    pub mimetype: String,
    pub file_name: Option<String>,
    pub caption: Option<Redacted>,
    pub spool: Arc<dyn Spool>,
    pub file: SpoolId,
    pub length: u64,
    pub thumbnail: Option<Vec<u8>>,
    pub seconds: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("input is not a convertible video")]
    Unsupported,
    #[error("conversion exceeded its time or size limit")]
    LimitExceeded,
    #[error("a conversion is already running")]
    Busy,
    #[error("the worker has no memory headroom for a conversion")]
    NoHeadroom,
    #[error("conversion failure: {0}")]
    Failed(String),
}

#[async_trait]
pub trait Converter: Send + Sync {
    async fn to_mp4(&self, input: SpoolId) -> Result<SpoolId, ConvertError>;
}

#[async_trait]
pub trait Clock: Send + Sync {
    fn now_millis(&self) -> UnixMillis;
    async fn sleep(&self, duration: Duration);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateOp {
    Put {
        kind: &'static str,
        key: String,
        value: Vec<u8>,
    },
    Delete {
        kind: &'static str,
        key: String,
    },
    DeletePrefix {
        kind: &'static str,
        prefix: String,
    },
}

#[async_trait]
pub trait SignalState: Send + Sync {
    async fn get(
        &self,
        session: &SessionName,
        kind: &'static str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, StoreError>;
    async fn list(
        &self,
        session: &SessionName,
        kind: &'static str,
        prefix: &str,
    ) -> Result<Vec<(String, Vec<u8>)>, StoreError>;
    async fn apply(&self, session: &SessionName, ops: Vec<StateOp>) -> Result<(), StoreError>;
    async fn clear(&self, session: &SessionName) -> Result<(), StoreError>;
}
