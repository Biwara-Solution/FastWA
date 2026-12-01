use async_trait::async_trait;

use super::protocol::ProtocolError;
use super::secret::Redacted;
use super::types::GroupMember;
use crate::domain::{ChatId, SessionName};
use crate::groups::{GroupInfo, GroupSetting, ParticipantOp, ParticipantResult};

#[async_trait]
pub trait GroupProtocol: Send + Sync {
    async fn group_create(
        &self,
        session: &SessionName,
        name: &str,
        participants: &[ChatId],
    ) -> Result<GroupInfo, ProtocolError>;
    async fn group_list(&self, session: &SessionName) -> Result<Vec<GroupInfo>, ProtocolError>;
    async fn group_get(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<GroupInfo, ProtocolError>;
    async fn group_leave(&self, session: &SessionName, group: &ChatId)
    -> Result<(), ProtocolError>;
    async fn group_set_subject(
        &self,
        session: &SessionName,
        group: &ChatId,
        subject: &str,
    ) -> Result<(), ProtocolError>;
    async fn group_set_description(
        &self,
        session: &SessionName,
        group: &ChatId,
        description: &str,
    ) -> Result<(), ProtocolError>;
    async fn group_invite_code(
        &self,
        session: &SessionName,
        group: &ChatId,
        reset: bool,
    ) -> Result<Redacted, ProtocolError>;
    async fn group_join(&self, session: &SessionName, code: &str) -> Result<ChatId, ProtocolError>;
    async fn group_join_info(
        &self,
        session: &SessionName,
        code: &str,
    ) -> Result<GroupInfo, ProtocolError>;
    async fn group_change_members(
        &self,
        session: &SessionName,
        group: &ChatId,
        op: ParticipantOp,
        ids: &[ChatId],
    ) -> Result<Vec<ParticipantResult>, ProtocolError>;
    async fn group_set(
        &self,
        session: &SessionName,
        group: &ChatId,
        setting: GroupSetting,
        value: bool,
    ) -> Result<(), ProtocolError>;
    async fn group_join_requests(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<Vec<ChatId>, ProtocolError>;
    async fn group_decide_requests(
        &self,
        session: &SessionName,
        group: &ChatId,
        approve: bool,
        ids: &[ChatId],
    ) -> Result<Vec<ParticipantResult>, ProtocolError>;
    async fn group_picture_set(
        &self,
        session: &SessionName,
        group: &ChatId,
        image: Option<&[u8]>,
    ) -> Result<(), ProtocolError>;
    async fn group_tag(
        &self,
        session: &SessionName,
        group: &ChatId,
        tag: &str,
    ) -> Result<(), ProtocolError>;
    async fn group_participants(
        &self,
        session: &SessionName,
        group: &ChatId,
    ) -> Result<Vec<GroupMember>, ProtocolError>;
}
