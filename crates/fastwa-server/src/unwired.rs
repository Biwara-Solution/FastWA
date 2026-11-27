use async_trait::async_trait;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{Protocol, ProtocolError, ProtocolEvent, Redacted};
use tokio::sync::mpsc;

pub struct Unwired;

fn refusal() -> ProtocolError {
    ProtocolError::Failed("this build has no WhatsApp adapter wired in".into())
}

#[async_trait]
impl Protocol for Unwired {
    async fn start(
        &self,
        _session: &SessionName,
    ) -> Result<mpsc::Receiver<ProtocolEvent>, ProtocolError> {
        Err(refusal())
    }

    async fn stop(&self, _session: &SessionName) -> Result<(), ProtocolError> {
        Ok(())
    }

    async fn logout(&self, _session: &SessionName) -> Result<(), ProtocolError> {
        Ok(())
    }

    async fn send_text(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        _id: &MessageId,
        _text: &str,
    ) -> Result<(), ProtocolError> {
        Err(refusal())
    }

    async fn mark_seen(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        _ids: &[MessageId],
    ) -> Result<(), ProtocolError> {
        Err(refusal())
    }

    async fn set_typing(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        _typing: bool,
    ) -> Result<(), ProtocolError> {
        Err(refusal())
    }

    async fn edit(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        _id: &MessageId,
        _text: &str,
    ) -> Result<(), ProtocolError> {
        Err(refusal())
    }

    async fn delete(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        _id: &MessageId,
    ) -> Result<(), ProtocolError> {
        Err(refusal())
    }

    async fn number_exists(
        &self,
        _session: &SessionName,
        _phone: &str,
    ) -> Result<Option<ChatId>, ProtocolError> {
        Err(refusal())
    }

    async fn profile_picture_url(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
    ) -> Result<Option<String>, ProtocolError> {
        Err(refusal())
    }

    async fn lookup_lid(
        &self,
        _session: &SessionName,
        _id: &ChatId,
    ) -> Result<Option<ChatId>, ProtocolError> {
        Err(refusal())
    }

    async fn subscribe_presence(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
    ) -> Result<(), ProtocolError> {
        Err(refusal())
    }

    async fn request_pair_code(
        &self,
        _session: &SessionName,
        _phone: &str,
    ) -> Result<Redacted, ProtocolError> {
        Err(refusal())
    }
}
