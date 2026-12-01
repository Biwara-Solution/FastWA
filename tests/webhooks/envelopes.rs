use std::sync::Arc;

use fastwa_core::domain::{ChatId, MessageId, SessionName, SessionStatus};
use fastwa_core::events::{outbox_events, status_event};
use fastwa_core::port::{
    AckLevel, FailureReason, Me, OutboxEvent, PresenceState, ProtocolEvent, Redacted,
    SessionRecord, SessionStore,
};
use fastwa_core::sessions::{Jitter, Sessions};
use fastwa_tests::fakes::{FakeClock, FakeOutbox, FakeProtocol, FakeSessionStore, fixture_me};
use serde_json::{Value, json};

const NOW: u64 = 1_790_000_100_000;

struct NoJitter;

impl Jitter for NoJitter {
    fn fraction(&self) -> f64 {
        0.0
    }
}

fn session() -> SessionName {
    SessionName::try_from("wv_alpha").unwrap()
}

fn chat() -> ChatId {
    ChatId::try_from("628000000001@c.us").unwrap()
}

fn message_id(text: &str) -> MessageId {
    MessageId::try_from(text).unwrap()
}

fn body(event: &OutboxEvent) -> Value {
    serde_json::from_str(event.body.expose()).unwrap()
}

fn text(value: &str) -> Redacted {
    Redacted::new(value.to_owned())
}

fn assert_golden(event: &OutboxEvent, golden: &str) {
    assert_eq!(body(event), serde_json::from_str::<Value>(golden).unwrap());
}

fn inbound_message() -> ProtocolEvent {
    ProtocolEvent::Message {
        id: message_id("3EB0000000000001"),
        chat: chat(),
        from_me: false,
        timestamp_secs: 1_790_000_008,
        text: Some(text("Pesanan siap diambil jam 5")),
        media: None,
    }
}

#[test]
fn an_inbound_message_becomes_message_and_message_any() {
    let events = outbox_events(&session(), &inbound_message(), NOW, None);

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event, "message");
    assert_eq!(events[1].event, "message.any");
    assert_golden(&events[0], include_str!("golden/message.json"));
    assert_golden(&events[1], include_str!("golden/message_any.json"));
    assert_eq!(events[0].chat, Some(chat()));
    assert_ne!(events[0].key, events[1].key);
}

#[test]
fn a_message_sent_from_the_phone_becomes_message_any_only() {
    let sent = ProtocolEvent::Message {
        id: message_id("3EB0000000000002"),
        chat: chat(),
        from_me: true,
        timestamp_secs: 1_790_000_009,
        text: Some(text("Terima kasih")),
        media: None,
    };

    let events = outbox_events(&session(), &sent, NOW, None);

    assert_eq!(events.len(), 1);
    assert_golden(&events[0], include_str!("golden/message_any_from_me.json"));
}

#[test]
fn each_other_event_equals_its_golden_json() {
    let cases = [
        (
            ProtocolEvent::Ack {
                id: message_id("3EB0000000000002"),
                chat: chat(),
                level: AckLevel::Read,
            },
            include_str!("golden/ack.json"),
        ),
        (
            ProtocolEvent::Edited {
                id: message_id("3EB0000000000001"),
                chat: chat(),
                from_me: false,
                timestamp_secs: 1_790_000_020,
                text: Redacted::new("Pesanan siap jam 6".to_owned()),
            },
            include_str!("golden/edited.json"),
        ),
        (
            ProtocolEvent::Revoked {
                id: message_id("3EB0000000000001"),
                chat: chat(),
                from_me: false,
                timestamp_secs: 1_790_000_030,
            },
            include_str!("golden/revoked.json"),
        ),
        (
            ProtocolEvent::Reaction {
                id: message_id("3EB0000000000002"),
                chat: chat(),
                from_me: false,
                target_from_me: true,
                timestamp_secs: 1_790_000_040,
                emoji: "👍".to_owned(),
            },
            include_str!("golden/reaction.json"),
        ),
        (
            ProtocolEvent::Presence {
                chat: chat(),
                state: PresenceState::Typing,
            },
            include_str!("golden/presence.json"),
        ),
    ];

    for (protocol_event, golden) in cases {
        let events = outbox_events(&session(), &protocol_event, NOW, None);
        assert_eq!(events.len(), 1, "{protocol_event:?}");
        assert_golden(&events[0], golden);
    }
}

#[test]
fn a_session_status_change_equals_its_golden_json() {
    let event = status_event(&session(), SessionStatus::Working, NOW, None, None);

    assert_eq!(event.chat, None);
    assert_golden(&event, include_str!("golden/session_status.json"));
}

#[test]
fn a_failed_status_carries_its_reason_and_other_statuses_none() {
    let failed = status_event(
        &session(),
        SessionStatus::Failed,
        NOW,
        None,
        Some(FailureReason::ProxyUnreachable),
    );
    assert_eq!(body(&failed)["payload"]["reason"], "proxy_unreachable");
    let reasonless = [
        (SessionStatus::Failed, None),
        (SessionStatus::Working, None),
        (SessionStatus::Stopped, None),
    ];
    for (status, reason) in reasonless {
        let event = status_event(&session(), status, NOW, None, reason);
        assert!(body(&event)["payload"].get("reason").is_none());
    }
}

#[tokio::test]
async fn a_logout_queues_a_failed_status_with_its_reason() {
    let outbox = Arc::new(FakeOutbox::default());
    let store = Arc::new(FakeSessionStore::with_outbox(outbox.clone()));
    store
        .put(&SessionRecord {
            name: session(),
            status: SessionStatus::Stopped,
            config: String::new(),
        })
        .await
        .unwrap();
    let sessions = Sessions::new(
        Arc::new(FakeProtocol::new(vec![ProtocolEvent::LoggedOut {
            reason: FailureReason::Banned,
        }])),
        store,
        Arc::new(FakeClock::new(NOW)),
        Arc::new(NoJitter),
        1,
    )
    .with_outbox(outbox.clone());

    sessions.run(&session()).await.unwrap();

    let payloads: Vec<Value> = outbox
        .pending()
        .into_iter()
        .map(|entry| body(&entry.event)["payload"].clone())
        .collect();
    let failed = payloads
        .iter()
        .find(|payload| payload["status"] == "FAILED");
    assert_eq!(
        failed.map(|payload| &payload["reason"]),
        Some(&json!("banned"))
    );
    assert!(
        payloads
            .iter()
            .filter(|payload| payload["status"] != "FAILED")
            .all(|payload| payload.get("reason").is_none())
    );
}

#[test]
fn the_same_message_always_gets_the_same_event_ids() {
    let first = outbox_events(&session(), &inbound_message(), NOW, None);
    let again = outbox_events(&session(), &inbound_message(), NOW + 60_000, None);

    assert_eq!(first, again);
}

#[test]
fn group_channel_and_broadcast_chats_produce_no_row() {
    for foreign in [
        "120363000000000001@g.us",
        "status@broadcast",
        "1203@newsletter",
    ] {
        let chat = ChatId::try_from(foreign).unwrap();
        let events = [
            ProtocolEvent::Message {
                id: message_id("3EB0000000000003"),
                chat: chat.clone(),
                from_me: false,
                timestamp_secs: 1_790_000_008,
                text: Some(text("hello")),
                media: None,
            },
            ProtocolEvent::Ack {
                id: message_id("3EB0000000000003"),
                chat: chat.clone(),
                level: AckLevel::Read,
            },
            ProtocolEvent::Presence {
                chat,
                state: PresenceState::Online,
            },
        ];
        for event in events {
            assert!(
                outbox_events(&session(), &event, NOW, None).is_empty(),
                "{foreign}"
            );
        }
    }
}

#[tokio::test]
async fn a_running_session_queues_its_status_changes_and_direct_events_only() {
    let group = ChatId::try_from("120363000000000001@g.us").unwrap();
    let script = vec![
        ProtocolEvent::Connected(None),
        ProtocolEvent::Presence {
            chat: group,
            state: PresenceState::Typing,
        },
        ProtocolEvent::Presence {
            chat: chat(),
            state: PresenceState::Typing,
        },
        ProtocolEvent::LoggedOut {
            reason: FailureReason::LoggedOut,
        },
    ];
    let outbox = Arc::new(FakeOutbox::default());
    let store = Arc::new(FakeSessionStore::with_outbox(outbox.clone()));
    store
        .put(&SessionRecord {
            name: session(),
            status: SessionStatus::Stopped,
            config: String::new(),
        })
        .await
        .unwrap();
    let sessions = Sessions::new(
        Arc::new(FakeProtocol::new(script)),
        store,
        Arc::new(FakeClock::new(NOW)),
        Arc::new(NoJitter),
        1,
    )
    .with_outbox(outbox.clone());

    sessions.run(&session()).await.unwrap();

    let names: Vec<String> = outbox
        .pending()
        .into_iter()
        .map(|entry| entry.event.event)
        .collect();
    assert_eq!(
        names,
        [
            "session.status",
            "session.status",
            "presence.update",
            "session.status"
        ]
    );
}

#[test]
fn every_envelope_carries_me_when_it_is_known() {
    let me = fixture_me();
    let expected = json!({"id": "628000000001@c.us", "pushName": "Toko Contoh"});
    let mut events = outbox_events(&session(), &inbound_message(), NOW, Some(&me));
    events.push(status_event(
        &session(),
        SessionStatus::Working,
        NOW,
        Some(&me),
        None,
    ));
    assert_eq!(events.len(), 3);
    for event in &events {
        assert_eq!(body(event)["me"], expected, "{}", event.event);
    }
}

#[test]
fn an_envelope_omits_me_when_it_is_unknown() {
    let mut events = outbox_events(&session(), &inbound_message(), NOW, None);
    events.push(status_event(
        &session(),
        SessionStatus::Starting,
        NOW,
        None,
        None,
    ));
    for event in &events {
        assert!(body(event).get("me").is_none(), "{}", event.event);
    }
}

#[test]
fn the_linked_accounts_side_of_a_message_carries_me_when_it_is_known() {
    let me = Me {
        id: ChatId::try_from("628000000002@c.us").unwrap(),
        push_name: text("Toko Contoh"),
    };
    let own = "628000000002@c.us";
    let peer = "628000000001@c.us";
    let from_me = |from_me: bool| {
        [
            ProtocolEvent::Message {
                id: message_id("3EB0000000000003"),
                chat: chat(),
                from_me,
                timestamp_secs: 1_790_000_008,
                text: Some(text("Halo")),
                media: None,
            },
            ProtocolEvent::Edited {
                id: message_id("3EB0000000000003"),
                chat: chat(),
                from_me,
                timestamp_secs: 1_790_000_009,
                text: text("Halo lagi"),
            },
            ProtocolEvent::Reaction {
                id: message_id("3EB0000000000003"),
                chat: chat(),
                from_me,
                target_from_me: !from_me,
                timestamp_secs: 1_790_000_010,
                emoji: "👍".to_owned(),
            },
        ]
    };
    for (own_side, expected) in [(false, (peer, own)), (true, (own, peer))] {
        for event in from_me(own_side) {
            for envelope in outbox_events(&session(), &event, NOW, Some(&me)) {
                let payload = &body(&envelope)["payload"];
                assert_eq!(payload["from"], expected.0, "{}", envelope.event);
                assert_eq!(payload["to"], expected.1, "{}", envelope.event);
            }
        }
    }
    let revoked = ProtocolEvent::Revoked {
        id: message_id("3EB0000000000003"),
        chat: chat(),
        from_me: true,
        timestamp_secs: 1_790_000_011,
    };
    let envelope = &outbox_events(&session(), &revoked, NOW, Some(&me))[0];
    assert_eq!(body(envelope)["payload"]["after"]["from"], own);
    assert_eq!(body(envelope)["payload"]["after"]["to"], peer);
}

#[test]
fn two_receipts_for_the_same_message_and_level_share_one_event_id() {
    let ack = fastwa_core::port::ProtocolEvent::Ack {
        id: MessageId::try_from("3EB0000000000030").unwrap(),
        chat: ChatId::try_from("628000000001@c.us").unwrap(),
        level: fastwa_core::port::AckLevel::Read,
    };
    let first = fastwa_core::events::outbox_events(&session(), &ack, 1_000, None);
    let again = fastwa_core::events::outbox_events(&session(), &ack, 9_000, None);
    assert_eq!(first[0].key, again[0].key);
}

#[test]
fn every_event_the_worker_emits_is_a_name_a_session_may_subscribe_to() {
    use fastwa_core::port::{AckLevel, PresenceState};
    let chat = ChatId::try_from("628000000001@c.us").unwrap();
    let id = MessageId::try_from("3EB0000000000040").unwrap();
    let events = [
        fastwa_core::port::ProtocolEvent::Ack {
            id: id.clone(),
            chat: chat.clone(),
            level: AckLevel::Read,
        },
        fastwa_core::port::ProtocolEvent::Presence {
            chat: chat.clone(),
            state: PresenceState::Typing,
        },
    ];
    let mut emitted: Vec<String> = events
        .iter()
        .flat_map(|event| outbox_events(&session(), event, 1_000, None))
        .map(|entry| entry.event)
        .collect();
    emitted.push(status_event(&session(), SessionStatus::Working, 1_000, None, None).event);
    for name in emitted {
        assert!(
            fastwa_core::events::EVENT_NAMES.contains(&name.as_str()),
            "{name}"
        );
    }
}
const GROUP: &str = "120363000000000001@g.us";

fn group_text(from_me: bool, participant: &str, push_name: &str) -> ProtocolEvent {
    ProtocolEvent::GroupMessage {
        id: message_id("3EB0000000000004"),
        chat: ChatId::try_from(GROUP).unwrap(),
        participant: ChatId::try_from(participant).unwrap(),
        from_me,
        timestamp_secs: 1_790_000_012,
        text: text("approve 1a2b3c4d"),
        push_name: text(push_name),
    }
}

#[test]
fn a_group_text_becomes_message_and_message_any_with_its_sender() {
    let me = fixture_me();
    let events = outbox_events(
        &session(),
        &group_text(false, "202323578073217@lid", "Budi"),
        NOW,
        Some(&me),
    );

    let names: Vec<&str> = events.iter().map(|event| event.event.as_str()).collect();
    assert_eq!(names, ["message", "message.any"]);
    assert_ne!(events[0].key, events[1].key);
    for event in &events {
        assert_eq!(event.chat, Some(ChatId::try_from(GROUP).unwrap()));
        let payload = &body(event)["payload"];
        assert_eq!(payload["id"], format!("false_{GROUP}_3EB0000000000004"));
        assert_eq!(payload["from"], GROUP);
        assert_eq!(payload["to"], "628000000001@c.us");
        assert_eq!(payload["participant"], "202323578073217@lid");
        assert_eq!(payload["fromMe"], false);
        assert_eq!(payload["body"], "approve 1a2b3c4d");
        assert_eq!(payload["hasMedia"], false);
        assert_eq!(payload["_data"]["notifyName"], "Budi");
        assert_eq!(body(event)["event"], event.event.as_str());
    }
}

#[test]
fn a_group_text_without_a_push_name_has_no_data_block() {
    let events = outbox_events(
        &session(),
        &group_text(false, "628000000002@c.us", ""),
        NOW,
        None,
    );

    let payload = &body(&events[0])["payload"];
    assert_eq!(payload["participant"], "628000000002@c.us");
    assert!(payload.get("_data").is_none());
}

#[test]
fn a_group_text_from_the_own_account_is_message_any_only() {
    let events = outbox_events(
        &session(),
        &group_text(true, "628000000001@c.us", "Toko Contoh"),
        NOW,
        Some(&fixture_me()),
    );

    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, "message.any");
    assert_eq!(body(&events[0])["payload"]["fromMe"], true);
}

#[test]
fn a_group_text_gets_the_same_event_ids_every_time() {
    let again = || {
        outbox_events(
            &session(),
            &group_text(false, "628000000002@c.us", "Budi"),
            NOW,
            None,
        )
    };

    assert_eq!(again(), again());
}
