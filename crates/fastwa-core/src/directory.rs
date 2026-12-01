use async_trait::async_trait;

use crate::domain::{ChatId, SessionName};
use crate::port::{Redacted, StoreError};

const LABEL_COLORS: [&str; 20] = [
    "#ff9485", "#64c4ff", "#ffd429", "#dfaef0", "#99b6c1", "#55ccb3", "#ff9dff", "#d3a91d",
    "#6d7cce", "#d7e752", "#00d0e2", "#ffc5c7", "#93ceac", "#f74848", "#00a0f2", "#83e422",
    "#ffaf04", "#b5ebff", "#9ba6ff", "#9368cf",
];

#[must_use]
pub fn color_hex(color: i32) -> &'static str {
    usize::try_from(color)
        .ok()
        .and_then(|index| LABEL_COLORS.get(index))
        .copied()
        .unwrap_or(LABEL_COLORS[0])
}

#[must_use]
pub fn color_of_hex(hex: &str) -> Option<i32> {
    LABEL_COLORS
        .iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(hex))
        .and_then(|index| i32::try_from(index).ok())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRow {
    pub id: ChatId,
    pub last_at_secs: u64,
    pub archived: bool,
    pub pinned: bool,
    pub unread: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactRow {
    pub id: ChatId,
    pub name: Option<Redacted>,
    pub push_name: Option<Redacted>,
    pub pn: Option<ChatId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelRow {
    pub id: String,
    pub name: Redacted,
    pub color: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryChange {
    ChatArchived(ChatId, bool),
    ChatPinned(ChatId, bool),
    ChatRead(ChatId, bool),
    ChatDeleted(ChatId),
    ContactNamed {
        id: ChatId,
        name: Redacted,
        pn: Option<ChatId>,
    },
    PushName {
        id: ChatId,
        name: Redacted,
    },
    LabelSaved(LabelRow),
    LabelDeleted(LabelRow),
    ChatLabeled {
        chat: ChatId,
        label: String,
        on: bool,
    },
}

#[async_trait]
pub trait Directory: Send + Sync {
    async fn apply(
        &self,
        session: &SessionName,
        change: &DirectoryChange,
    ) -> Result<(), StoreError>;
    async fn chats(
        &self,
        session: &SessionName,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ChatRow>, StoreError>;
    async fn contacts(
        &self,
        session: &SessionName,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ContactRow>, StoreError>;
    async fn contact(
        &self,
        session: &SessionName,
        id: &ChatId,
    ) -> Result<Option<ContactRow>, StoreError>;
    async fn lids(&self, session: &SessionName) -> Result<Vec<(ChatId, ChatId)>, StoreError>;
    async fn labels(&self, session: &SessionName) -> Result<Vec<LabelRow>, StoreError>;
    async fn chat_labels(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<Vec<LabelRow>, StoreError>;
    async fn label_chats(
        &self,
        session: &SessionName,
        label: &str,
    ) -> Result<Vec<ChatId>, StoreError>;
}
