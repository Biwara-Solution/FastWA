use crate::domain::ChatId;
use crate::port::Redacted;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: ChatId,
    pub name: Redacted,
    pub description: Redacted,
    pub subscribers: u64,
    pub verified: bool,
    pub role: Option<String>,
    pub invite: Option<String>,
    pub picture: Option<String>,
    pub preview: Option<String>,
}
