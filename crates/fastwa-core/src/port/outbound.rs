use super::secret::Redacted;
use crate::domain::{ChatId, MessageRef};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quote {
    pub reply_to: Option<MessageRef>,
    pub mentions: Vec<ChatId>,
}

impl Quote {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.reply_to.is_none() && self.mentions.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcardContact {
    pub display_name: Redacted,
    pub vcard: Redacted,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(Redacted),
    Location {
        latitude: f64,
        longitude: f64,
        title: Option<Redacted>,
    },
    Contacts(Vec<VcardContact>),
    LinkPreview {
        text: Redacted,
        url: String,
        title: Redacted,
        description: Redacted,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outbound {
    pub content: Content,
    pub quote: Quote,
}
