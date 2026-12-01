use super::secret::Redacted;
use super::types::{
    AckLevel, CallKind, FailureReason, GroupEdit, Me, MediaRef, MemberChange, PresenceState,
};
use crate::directory::DirectoryChange;
use crate::domain::{ChatId, MessageId};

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
    GroupMembers {
        group: ChatId,
        change: MemberChange,
        members: Vec<ChatId>,
        timestamp_secs: u64,
    },
    GroupEdited {
        group: ChatId,
        edit: GroupEdit,
        timestamp_secs: u64,
    },
    GroupAck {
        id: MessageId,
        chat: ChatId,
        participant: ChatId,
        level: AckLevel,
    },
    Call {
        kind: CallKind,
        id: String,
        from: ChatId,
        timestamp_secs: u64,
        is_video: bool,
        is_group: bool,
    },
    ChatArchived {
        chat: ChatId,
        archived: bool,
        timestamp_secs: u64,
    },
    MessageWaiting {
        id: MessageId,
        chat: ChatId,
        from_me: bool,
        timestamp_secs: u64,
    },
    GroupMessage {
        id: MessageId,
        chat: ChatId,
        participant: ChatId,
        from_me: bool,
        timestamp_secs: u64,
        text: Redacted,
        push_name: Redacted,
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
    Directory(DirectoryChange),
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
