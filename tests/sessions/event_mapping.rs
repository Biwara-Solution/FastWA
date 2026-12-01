use std::sync::Arc;

use fastwa_core::domain::{ChatId, MessageId};
use fastwa_core::port::{AckLevel, FailureReason, Me, PresenceState, ProtocolEvent, Redacted};
use fastwa_whatsapp::{identity, map_event};
use whatsapp_rust::Jid;
use whatsapp_rust::chrono::{Duration, Utc};
use whatsapp_rust::prelude::{BatchOrigin, Event, InboundMessage, MessageBatch, MessageInfo, wa};
use whatsapp_rust::proto_helpers::MessageBuilderExt;
use whatsapp_rust::types::events::{
    ChatPresenceUpdate, ConnectFailure, ConnectFailureReason, Connected, LoggedOut, PairingQrCode,
    PresenceUpdate, Receipt, TempBanReason, TemporaryBan,
};
use whatsapp_rust::types::message::MessageSource;
use whatsapp_rust::types::presence::{ChatPresence, ChatPresenceMedia, ReceiptType};

fn peer() -> Jid {
    Jid::pn("628000000001")
}

fn chat_id() -> ChatId {
    ChatId::try_from("628000000001@c.us").unwrap()
}

fn message_id(text: &str) -> MessageId {
    MessageId::try_from(text).unwrap()
}

fn source(chat: Jid, from_me: bool) -> MessageSource {
    MessageSource {
        chat: chat.clone(),
        sender: chat,
        is_from_me: from_me,
        ..Default::default()
    }
}

fn info(chat: Jid, id: &str, from_me: bool) -> Arc<MessageInfo> {
    Arc::new(MessageInfo {
        id: id.to_owned(),
        source: source(chat, from_me),
        timestamp: Utc::now(),
        ..Default::default()
    })
}

fn batch(message: wa::Message, info: Arc<MessageInfo>) -> Event {
    Event::Messages(
        MessageBatch::builder()
            .messages(Arc::from(vec![
                InboundMessage::builder()
                    .message(Arc::new(message))
                    .info(info)
                    .build(),
            ]))
            .origin(BatchOrigin::Live)
            .build(),
    )
}

fn reason_of(events: &[ProtocolEvent]) -> FailureReason {
    match events {
        [ProtocolEvent::LoggedOut { reason }] => *reason,
        other => panic!("expected one LoggedOut, got {other:?}"),
    }
}

#[test]
fn the_own_identity_is_the_number_in_chat_form_with_the_push_name() {
    let paired = Jid::pn_device("628000000001", 7);
    assert_eq!(
        identity(Some(&paired), "Toko Contoh"),
        Some(Me {
            id: ChatId::try_from("628000000001@c.us").unwrap(),
            push_name: Redacted::new("Toko Contoh".into()),
        })
    );
    assert_eq!(identity(None, "Toko Contoh"), None);
}

#[test]
fn connection_events_map_one_to_one() {
    assert_eq!(
        map_event(&Event::Connected(Connected::builder().build())),
        [ProtocolEvent::Connected(None)]
    );
    let qr = Event::PairingQrCode(
        PairingQrCode::builder()
            .code("qr-value".into())
            .timeout(std::time::Duration::from_secs(20))
            .build(),
    );
    assert_eq!(
        map_event(&qr),
        [ProtocolEvent::Qr(Redacted::new("qr-value".into()))]
    );
}

#[test]
fn a_ban_ends_in_logged_out_with_its_reason() {
    let temporary = Event::TemporaryBan(
        TemporaryBan::builder()
            .code(TempBanReason::SentToTooManyPeople)
            .expire(Duration::seconds(3600))
            .build(),
    );
    assert_eq!(reason_of(&map_event(&temporary)), FailureReason::Banned);

    let locked = Event::ConnectFailure(
        ConnectFailure::builder()
            .reason(ConnectFailureReason::AccountLocked)
            .build(),
    );
    assert_eq!(reason_of(&map_event(&locked)), FailureReason::AccountLocked);

    let phone_logout = Event::LoggedOut(
        LoggedOut::builder()
            .on_connect(false)
            .reason(ConnectFailureReason::LoggedOut)
            .build(),
    );
    assert_eq!(
        reason_of(&map_event(&phone_logout)),
        FailureReason::LoggedOut
    );
}

#[test]
fn a_recoverable_connect_failure_is_only_a_disconnect() {
    let unavailable = Event::ConnectFailure(
        ConnectFailure::builder()
            .reason(ConnectFailureReason::ServiceUnavailable)
            .build(),
    );
    assert!(matches!(
        map_event(&unavailable).as_slice(),
        [ProtocolEvent::Disconnected {
            reason: FailureReason::ConnectRefused
        }]
    ));
}

#[test]
fn text_messages_keep_id_chat_direction_and_text() {
    let events = map_event(&batch(
        wa::Message::text("hello"),
        info(peer(), "3EB0000000000010", false),
    ));
    let [
        ProtocolEvent::Message {
            id,
            chat,
            from_me,
            text,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("expected one message, got {events:?}");
    };
    assert_eq!(*id, message_id("3EB0000000000010"));
    assert_eq!(*chat, chat_id());
    assert!(!from_me);
    assert_eq!(text.as_ref().map(Redacted::expose), Some("hello"));
}

fn group_chat_id() -> ChatId {
    ChatId::try_from("120363000000000001@g.us").unwrap()
}

fn group_info(sender: Jid, id: &str, from_me: bool, push_name: &str) -> Arc<MessageInfo> {
    Arc::new(MessageInfo {
        id: id.to_owned(),
        source: MessageSource {
            chat: Jid::group("120363000000000001"),
            sender,
            is_from_me: from_me,
            is_group: true,
            ..Default::default()
        },
        push_name: push_name.to_owned(),
        timestamp: Utc::now(),
        ..Default::default()
    })
}

#[test]
fn a_group_text_keeps_the_group_the_sender_and_the_push_name() {
    for (sender, participant) in [
        (Jid::pn("628000000002"), "628000000002@c.us"),
        (Jid::lid("202323578073217"), "202323578073217@lid"),
    ] {
        let events = map_event(&batch(
            wa::Message::text("approve 1a2b3c4d"),
            group_info(sender, "3EB0000000000011", false, "Budi"),
        ));
        let [
            ProtocolEvent::GroupMessage {
                id,
                chat,
                participant: sent_by,
                from_me,
                text,
                push_name,
                ..
            },
        ] = events.as_slice()
        else {
            panic!("expected one group message, got {events:?}");
        };
        assert_eq!(*id, message_id("3EB0000000000011"));
        assert_eq!(*chat, group_chat_id());
        assert_eq!(sent_by.as_str(), participant);
        assert!(!from_me);
        assert_eq!(text.expose(), "approve 1a2b3c4d");
        assert_eq!(push_name.expose(), "Budi");
    }
}

#[test]
fn a_group_message_without_text_leaves_nothing() {
    let events = map_event(&batch(
        wa::Message::default(),
        group_info(Jid::pn("628000000002"), "3EB0000000000012", false, ""),
    ));
    assert_eq!(events, Vec::new());
}

#[test]
fn receipts_become_one_ack_per_message() {
    let receipt = Event::Receipt(
        Receipt::builder()
            .source(source(peer(), false))
            .message_ids(vec!["3EB0000000000020".into(), "3EB0000000000021".into()])
            .timestamp(Utc::now())
            .r#type(ReceiptType::Read)
            .offline(false)
            .build(),
    );
    assert_eq!(
        map_event(&receipt),
        [
            ProtocolEvent::Ack {
                id: message_id("3EB0000000000020"),
                chat: chat_id(),
                level: AckLevel::Read
            },
            ProtocolEvent::Ack {
                id: message_id("3EB0000000000021"),
                chat: chat_id(),
                level: AckLevel::Read
            },
        ]
    );
}

#[test]
fn presence_and_typing_map_to_presence_states() {
    let online = Event::Presence(
        PresenceUpdate::builder()
            .from(peer())
            .unavailable(false)
            .build(),
    );
    assert_eq!(
        map_event(&online),
        [ProtocolEvent::Presence {
            chat: chat_id(),
            state: PresenceState::Online
        }]
    );
    let recording = Event::ChatPresence(
        ChatPresenceUpdate::builder()
            .source(source(peer(), false))
            .state(ChatPresence::Composing)
            .media(ChatPresenceMedia::Audio)
            .build(),
    );
    assert_eq!(
        map_event(&recording),
        [ProtocolEvent::Presence {
            chat: chat_id(),
            state: PresenceState::Recording
        }]
    );
}
