use fastwa_core::domain::MessageRef;
use fastwa_core::port::{Content, Outbound, Quote, VcardContact};
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::{MessageBuilderExt, MessageField, wa};

use crate::chat::jid;

fn sender_of(target: &MessageRef, own: Option<&Jid>) -> Option<String> {
    match (&target.participant, target.from_me) {
        (Some(participant), _) => Some(jid(participant).to_string()),
        (None, true) => own.map(ToString::to_string),
        (None, false) => Some(jid(&target.chat).to_string()),
    }
}

fn context_of(quote: &Quote, own: Option<&Jid>) -> MessageField<wa::ContextInfo> {
    if quote.is_empty() {
        return MessageField::none();
    }
    let reply = quote.reply_to.as_ref();
    MessageField::some(wa::ContextInfo {
        stanza_id: reply.map(|target| target.id.as_str().to_owned()),
        participant: reply.and_then(|target| sender_of(target, own)),
        mentioned_jid: quote
            .mentions
            .iter()
            .map(|chat| jid(chat).to_string())
            .collect(),
        ..Default::default()
    })
}

fn contact_message(contact: &VcardContact) -> wa::message::ContactMessage {
    wa::message::ContactMessage {
        display_name: Some(contact.display_name.expose().to_owned()),
        vcard: Some(contact.vcard.expose().to_owned()),
        ..Default::default()
    }
}

#[must_use]
pub fn message_of(message: &Outbound, own: Option<&Jid>) -> wa::Message {
    let context_info = context_of(&message.quote, own);
    match &message.content {
        Content::Text(text) => match context_info.into_option() {
            Some(context) => wa::Message::text_with_context(text.expose(), context),
            None => wa::Message::text(text.expose()),
        },
        Content::Location {
            latitude,
            longitude,
            title,
        } => wa::Message {
            location_message: MessageField::some(wa::message::LocationMessage {
                degrees_latitude: Some(*latitude),
                degrees_longitude: Some(*longitude),
                name: title.as_ref().map(|title| title.expose().to_owned()),
                context_info,
                ..Default::default()
            }),
            ..Default::default()
        },
        Content::LinkPreview {
            text,
            url,
            title,
            description,
        } => wa::Message {
            extended_text_message: MessageField::some(wa::message::ExtendedTextMessage {
                text: Some(text.expose().to_owned()),
                matched_text: Some(url.clone()),
                title: Some(title.expose().to_owned()),
                description: Some(description.expose().to_owned()),
                context_info,
                ..Default::default()
            }),
            ..Default::default()
        },
        Content::Contacts(contacts) => match contacts.as_slice() {
            [contact] => wa::Message {
                contact_message: MessageField::some(wa::message::ContactMessage {
                    context_info,
                    ..contact_message(contact)
                }),
                ..Default::default()
            },
            _ => wa::Message {
                contacts_array_message: MessageField::some(wa::message::ContactsArrayMessage {
                    display_name: Some(format!("{} contacts", contacts.len())),
                    contacts: contacts.iter().map(contact_message).collect(),
                    context_info,
                }),
                ..Default::default()
            },
        },
    }
}

#[must_use]
pub fn key_of(target: &MessageRef) -> wa::MessageKey {
    wa::MessageKey {
        remote_jid: Some(jid(&target.chat).to_string()),
        from_me: Some(target.from_me),
        id: Some(target.id.as_str().to_owned()),
        participant: target
            .participant
            .as_ref()
            .map(|participant| jid(participant).to_string()),
    }
}

#[must_use]
pub fn participant_of(target: &MessageRef) -> Option<Jid> {
    target.participant.as_ref().map(jid)
}
