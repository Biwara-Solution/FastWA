use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc;

use super::secret::Redacted;
use super::spool::{OutboundMedia, Spool, SpoolId};
use super::types::{AckLevel, FailureReason, Me, MediaRef, PresenceState};
use crate::domain::{ChatId, MessageId, SessionName};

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
