use std::fmt;

use serde::{Deserialize, Serialize};

use super::secret::Redacted;
use crate::domain::ChatId;
use crate::groups::GroupSetting;
use crate::media::MediaKind;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberChange {
    Join,
    Leave,
    Promote,
    Demote,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEdit {
    Subject(Redacted),
    Description(Redacted),
    Setting(GroupSetting, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallKind {
    Received,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupRole {
    Participant,
    Admin,
    Superadmin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupMember {
    pub id: ChatId,
    pub pn: Option<ChatId>,
    pub role: GroupRole,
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
