use crate::domain::ChatId;
use crate::port::{GroupMember, Redacted};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupInfo {
    pub id: ChatId,
    pub subject: Redacted,
    pub description: Redacted,
    pub members: Vec<GroupMember>,
    pub enabled: Vec<GroupSetting>,
}

impl GroupInfo {
    #[must_use]
    pub fn on(&self, setting: GroupSetting) -> bool {
        self.enabled.contains(&setting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticipantOp {
    Add,
    Remove,
    Promote,
    Demote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupSetting {
    InfoAdminOnly,
    MessagesAdminOnly,
    MembersCanAdd,
    ApprovalRequired,
    ShareHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAction {
    Archive,
    Unarchive,
    MarkRead,
    MarkUnread,
    Delete,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParticipantResult {
    pub id: ChatId,
    pub error: Option<String>,
}
