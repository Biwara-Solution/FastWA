use fastwa_core::domain::{ChatId, MessageId};
use fastwa_core::media::MediaKind;
use fastwa_core::port::{
    AckLevel, FailureReason, Me, MediaRef, PresenceState, ProtocolEvent, Redacted,
};
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::{Event, InboundMessage, wa};
use whatsapp_rust::proto_helpers::MessageExt;
use whatsapp_rust::types::events::{ConnectFailure, ConnectFailureReason};
use whatsapp_rust::types::presence::{ChatPresence, ChatPresenceMedia, ReceiptType};

use crate::chat::chat_id;

#[must_use]
pub fn ends_connection(event: &ProtocolEvent) -> bool {
    matches!(
        event,
        ProtocolEvent::Disconnected { .. } | ProtocolEvent::LoggedOut { .. }
    )
}

fn direct_chat(jid: &Jid) -> Option<ChatId> {
    chat_id(jid).filter(ChatId::is_direct)
}

#[must_use]
pub fn identity(pn: Option<&Jid>, push_name: &str) -> Option<Me> {
    Some(Me {
        id: chat_id(pn?)?,
        push_name: Redacted::new(push_name.to_owned()),
    })
}

fn disconnected(reason: FailureReason) -> Vec<ProtocolEvent> {
    vec![ProtocolEvent::Disconnected { reason }]
}

fn logged_out(reason: FailureReason) -> Vec<ProtocolEvent> {
    vec![ProtocolEvent::LoggedOut { reason }]
}

fn connect_failure(failure: &ConnectFailure) -> Vec<ProtocolEvent> {
    match failure.reason {
        ConnectFailureReason::TempBanned => logged_out(FailureReason::Banned),
        ConnectFailureReason::AccountLocked => logged_out(FailureReason::AccountLocked),
        reason if reason.is_logged_out() => logged_out(FailureReason::LoggedOut),
        ConnectFailureReason::ClientOutdated => disconnected(FailureReason::ClientOutdated),
        _ => disconnected(FailureReason::ConnectRefused),
    }
}

macro_rules! reference {
    ($message:expr, $kind:expr, $file_name:expr) => {{
        let message = $message;
        Some(MediaRef {
            kind: $kind,
            mimetype: message.mimetype.clone().unwrap_or_default(),
            file_name: $file_name,
            length: message.file_length.unwrap_or_default(),
            direct_path: message.direct_path.clone()?,
            key: message.media_key.clone()?,
            file_sha256: message.file_sha256.clone()?,
            file_enc_sha256: message.file_enc_sha256.clone()?,
            url: None,
        })
    }};
}

fn media_ref(base: &wa::Message) -> Option<MediaRef> {
    if let Some(image) = base.image_message.as_option() {
        return reference!(image, MediaKind::Image, None);
    }
    if let Some(video) = base.video_message.as_option() {
        return reference!(video, MediaKind::Video, None);
    }
    if let Some(audio) = base.audio_message.as_option() {
        return reference!(audio, MediaKind::Voice, None);
    }
    if let Some(document) = base.document_message.as_option() {
        return reference!(document, MediaKind::File, document.file_name.clone());
    }
    None
}

fn group_message_event(inbound: &InboundMessage, chat: ChatId) -> Option<ProtocolEvent> {
    let info = &inbound.info;
    let text = inbound.message.get_base_message().text_content()?;
    Some(ProtocolEvent::GroupMessage {
        id: MessageId::try_from(info.id.clone()).ok()?,
        chat,
        participant: chat_id(&info.source.sender)?,
        from_me: info.source.is_from_me,
        timestamp_secs: u64::try_from(info.timestamp.timestamp()).unwrap_or_default(),
        text: Redacted::new(text.to_owned()),
        push_name: Redacted::new(info.push_name.clone()),
    })
}

pub(crate) fn message_event(inbound: &InboundMessage) -> Option<ProtocolEvent> {
    let info = &inbound.info;
    let source_chat = chat_id(&info.source.chat)?;
    if source_chat.is_group() {
        return group_message_event(inbound, source_chat);
    }
    let chat = source_chat.is_direct().then_some(source_chat)?;
    let from_me = info.source.is_from_me;
    let timestamp_secs = u64::try_from(info.timestamp.timestamp()).unwrap_or_default();
    let base = inbound.message.get_base_message();
    let target = |key: &wa::MessageKey| key.id.clone().and_then(|id| MessageId::try_from(id).ok());
    if let Some(protocol) = base.protocol_message.as_option() {
        let id = protocol.key.as_option().and_then(target)?;
        return match protocol.r#type {
            Some(wa::message::protocol_message::Type::Revoke) => Some(ProtocolEvent::Revoked {
                id,
                chat,
                from_me,
                timestamp_secs,
            }),
            Some(wa::message::protocol_message::Type::MessageEdit) => {
                let edited = protocol.edited_message.as_option()?;
                let text = edited.text_content()?.to_owned();
                Some(ProtocolEvent::Edited {
                    id,
                    chat,
                    from_me,
                    timestamp_secs,
                    text: Redacted::new(text),
                })
            }
            _ => None,
        };
    }
    if let Some(reaction) = base.reaction_message.as_option() {
        let id = reaction.key.as_option().and_then(target)?;
        return Some(ProtocolEvent::Reaction {
            id,
            chat,
            from_me,
            target_from_me: reaction
                .key
                .as_option()
                .and_then(|key| key.from_me)
                .unwrap_or(false),
            timestamp_secs,
            emoji: reaction.text.clone().unwrap_or_default(),
        });
    }
    Some(ProtocolEvent::Message {
        id: MessageId::try_from(info.id.clone()).ok()?,
        chat,
        from_me,
        timestamp_secs,
        text: base
            .text_content()
            .or_else(|| base.get_caption())
            .map(|text| Redacted::new(text.to_owned())),
        media: media_ref(base),
    })
}

fn ack_level(kind: &ReceiptType) -> Option<AckLevel> {
    match kind {
        ReceiptType::Sent | ReceiptType::Sender => Some(AckLevel::Server),
        ReceiptType::Delivered => Some(AckLevel::Device),
        ReceiptType::Read | ReceiptType::ReadSelf => Some(AckLevel::Read),
        ReceiptType::Played | ReceiptType::PlayedSelf => Some(AckLevel::Played),
        _ => None,
    }
}

fn presence(chat: &Jid, state: PresenceState) -> Vec<ProtocolEvent> {
    direct_chat(chat)
        .map(|chat| ProtocolEvent::Presence { chat, state })
        .into_iter()
        .collect()
}

fn receipt_events(receipt: &whatsapp_rust::types::events::Receipt) -> Vec<ProtocolEvent> {
    let (Some(chat), Some(level)) = (
        direct_chat(&receipt.source.chat),
        ack_level(&receipt.r#type),
    ) else {
        return Vec::new();
    };
    receipt
        .message_ids
        .iter()
        .filter_map(|id| MessageId::try_from(id.as_str()).ok())
        .map(|id| ProtocolEvent::Ack {
            id,
            chat: chat.clone(),
            level,
        })
        .collect()
}

fn server_ack_events(ack: &whatsapp_rust::types::events::ServerAck) -> Vec<ProtocolEvent> {
    let (Some(from), None, Some("message")) = (&ack.from, &ack.error, ack.class.as_deref()) else {
        return Vec::new();
    };
    match (direct_chat(from), MessageId::try_from(ack.id.as_str())) {
        (Some(chat), Ok(id)) => vec![ProtocolEvent::Ack {
            id,
            chat,
            level: AckLevel::Server,
        }],
        _ => Vec::new(),
    }
}

#[must_use]
pub fn map_event(event: &Event) -> Vec<ProtocolEvent> {
    match event {
        Event::Connected(_) => vec![ProtocolEvent::Connected(None)],
        Event::Disconnected(_) => disconnected(FailureReason::ConnectionLost),
        Event::LoggedOut(_) => logged_out(FailureReason::LoggedOut),
        Event::TemporaryBan(_) => logged_out(FailureReason::Banned),
        Event::ConnectFailure(failure) => connect_failure(failure),
        Event::StreamReplaced(_) => disconnected(FailureReason::StreamReplaced),
        Event::ClientOutdated(_) => disconnected(FailureReason::ClientOutdated),
        Event::PairError(_) => disconnected(FailureReason::PairFailed),
        Event::PairingQrCodesExhausted(_) => disconnected(FailureReason::QrExpired),
        Event::PairingQrCode(qr) => vec![ProtocolEvent::Qr(Redacted::new(qr.code.clone()))],
        Event::PairingCode(pair) => {
            vec![ProtocolEvent::PairCode(Redacted::new(pair.code.clone()))]
        }
        Event::Messages(batch) => batch.iter().filter_map(message_event).collect(),
        Event::Receipt(receipt) => receipt_events(receipt),
        Event::ServerAck(ack) => server_ack_events(ack),
        Event::Presence(update) => presence(
            &update.from,
            if update.unavailable {
                PresenceState::Offline
            } else {
                PresenceState::Online
            },
        ),
        Event::ChatPresence(update) => presence(
            &update.source.chat,
            match (update.state, update.media) {
                (ChatPresence::Paused, _) => PresenceState::Paused,
                (ChatPresence::Composing, ChatPresenceMedia::Audio) => PresenceState::Recording,
                (ChatPresence::Composing, _) => PresenceState::Typing,
            },
        ),
        _ => Vec::new(),
    }
}
