use std::fmt;

use serde::{Deserialize, Serialize};

const SESSION_NAME_MAX: usize = 54;
const RESERVED_SESSION_NAMES: [&str; 3] = ["import", "keys", "sends"];
const MESSAGE_ID_MAX: usize = 128;
const CHAT_LOCAL_MAX: usize = 64;
const DIRECT_SERVERS: [&str; 3] = ["c.us", "s.whatsapp.net", "lid"];
const OTHER_SERVERS: [&str; 3] = ["g.us", "broadcast", "newsletter"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error(
        "session name must be 1 to 54 characters from a-z, A-Z, 0-9, hyphen and underscore, and not import, keys or sends"
    )]
    InvalidSessionName,
    #[error("chat id must be a user part and a known WhatsApp server joined by @")]
    InvalidChatId,
    #[error(
        "message id must be 1 to 128 characters from a-z, A-Z, 0-9, @, ., :, hyphen and underscore"
    )]
    InvalidMessageId,
}

macro_rules! validated_string {
    ($name:ident, $error:ident, $valid:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = DomainError;

            fn try_from(value: String) -> Result<Self, DomainError> {
                if $valid(value.as_str()) {
                    Ok(Self(value))
                } else {
                    Err(DomainError::$error)
                }
            }
        }

        impl TryFrom<&str> for $name {
            type Error = DomainError;

            fn try_from(value: &str) -> Result<Self, DomainError> {
                Self::try_from(value.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

fn is_session_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= SESSION_NAME_MAX
        && !RESERVED_SESSION_NAMES.contains(&value)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_message_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MESSAGE_ID_MAX
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_@.:".contains(&b))
}

fn is_chat_id(value: &str) -> bool {
    let Some((local, server)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= CHAT_LOCAL_MAX
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && (DIRECT_SERVERS.contains(&server) || OTHER_SERVERS.contains(&server))
}

validated_string!(SessionName, InvalidSessionName, is_session_name);
validated_string!(MessageId, InvalidMessageId, is_message_id);
validated_string!(ChatId, InvalidChatId, is_chat_id);

impl ChatId {
    #[must_use]
    pub fn is_group(&self) -> bool {
        self.0.ends_with("@g.us")
    }

    #[must_use]
    pub fn is_direct(&self) -> bool {
        self.0
            .split_once('@')
            .is_some_and(|(local, server)| local != "status" && DIRECT_SERVERS.contains(&server))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRef {
    pub from_me: bool,
    pub chat: ChatId,
    pub id: MessageId,
    pub participant: Option<ChatId>,
}

impl MessageRef {
    pub fn parse(serialized: &str) -> Result<Self, DomainError> {
        let invalid = |_| DomainError::InvalidMessageId;
        let mut parts = serialized.split('_');
        let from_me = match parts.next() {
            Some("true") => true,
            Some("false") => false,
            _ => return Err(DomainError::InvalidMessageId),
        };
        let chat = ChatId::try_from(parts.next().unwrap_or_default()).map_err(invalid)?;
        let id = MessageId::try_from(parts.next().unwrap_or_default())?;
        let participant = parts
            .next()
            .map(ChatId::try_from)
            .transpose()
            .map_err(invalid)?;
        if parts.next().is_some() {
            return Err(DomainError::InvalidMessageId);
        }
        Ok(Self {
            from_me,
            chat,
            id,
            participant,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionStatus {
    #[serde(rename = "STOPPED")]
    Stopped,
    #[serde(rename = "STARTING")]
    Starting,
    #[serde(rename = "SCAN_QR_CODE")]
    ScanQrCode,
    #[serde(rename = "WORKING")]
    Working,
    #[serde(rename = "FAILED")]
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Engine {
    #[serde(rename = "FASTWA")]
    Fastwa,
}
