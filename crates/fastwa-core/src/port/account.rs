use async_trait::async_trait;

use super::protocol::ProtocolError;
use super::secret::Redacted;
use super::types::PresenceState;
use crate::channels::ChannelInfo;
use crate::domain::{ChatId, MessageId, SessionName};
use crate::groups::ChatAction;

#[async_trait]
pub trait AccountProtocol: Send + Sync {
    async fn profile_set_name(
        &self,
        session: &SessionName,
        name: &str,
    ) -> Result<(), ProtocolError>;
    async fn profile_set_about(
        &self,
        session: &SessionName,
        about: &str,
    ) -> Result<(), ProtocolError>;
    async fn profile_set_picture(
        &self,
        session: &SessionName,
        image: Option<&[u8]>,
    ) -> Result<(), ProtocolError>;
    async fn set_presence(
        &self,
        session: &SessionName,
        chat: Option<&ChatId>,
        state: PresenceState,
    ) -> Result<(), ProtocolError>;
    async fn chat_action(
        &self,
        session: &SessionName,
        chat: &ChatId,
        action: ChatAction,
    ) -> Result<(), ProtocolError>;
    async fn contact_block(
        &self,
        session: &SessionName,
        contact: &ChatId,
        block: bool,
    ) -> Result<(), ProtocolError>;
    async fn contact_about(
        &self,
        session: &SessionName,
        contact: &ChatId,
    ) -> Result<Option<Redacted>, ProtocolError>;
    async fn contact_save(
        &self,
        session: &SessionName,
        contact: &ChatId,
        name: &str,
    ) -> Result<(), ProtocolError>;
    async fn channel_list(&self, session: &SessionName) -> Result<Vec<ChannelInfo>, ProtocolError>;
    async fn channel_get(
        &self,
        session: &SessionName,
        channel: &ChatId,
    ) -> Result<ChannelInfo, ProtocolError>;
    async fn channel_create(
        &self,
        session: &SessionName,
        name: &str,
        description: Option<&str>,
    ) -> Result<ChannelInfo, ProtocolError>;
    async fn channel_follow(
        &self,
        session: &SessionName,
        channel: &ChatId,
        follow: bool,
    ) -> Result<(), ProtocolError>;
    async fn channel_mute(
        &self,
        session: &SessionName,
        channel: &ChatId,
        mute: bool,
    ) -> Result<(), ProtocolError>;
    async fn call_reject(
        &self,
        session: &SessionName,
        from: &ChatId,
        call_id: &str,
    ) -> Result<(), ProtocolError>;
    async fn status_text(
        &self,
        session: &SessionName,
        text: &str,
        background_argb: u32,
        recipients: &[ChatId],
    ) -> Result<MessageId, ProtocolError>;
    async fn status_delete(
        &self,
        session: &SessionName,
        id: &MessageId,
        recipients: &[ChatId],
    ) -> Result<(), ProtocolError>;
    async fn label_save(
        &self,
        session: &SessionName,
        id: &str,
        name: &str,
        color: i32,
    ) -> Result<(), ProtocolError>;
    async fn label_delete(&self, session: &SessionName, id: &str) -> Result<(), ProtocolError>;
    async fn label_chat(
        &self,
        session: &SessionName,
        label: &str,
        chat: &ChatId,
        on: bool,
    ) -> Result<(), ProtocolError>;
}
