use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::events::outbox_events;
use fastwa_core::groups::GroupSetting;
use fastwa_core::port::{
    AckLevel, CallKind, GroupEdit, MemberChange, OutboxEvent, ProtocolEvent, Redacted,
};
use fastwa_tests::fakes::fixture_me;
use serde_json::{Value, json};

const NOW: u64 = 1_790_000_100_000;
const GROUP: &str = "120363000000000001@g.us";

fn session() -> SessionName {
    SessionName::try_from("wv_alpha").unwrap()
}

fn chat(text: &str) -> ChatId {
    ChatId::try_from(text).unwrap()
}

fn names(events: &[OutboxEvent]) -> Vec<&str> {
    events.iter().map(|event| event.event.as_str()).collect()
}

fn payload(event: &OutboxEvent) -> Value {
    let body: Value = serde_json::from_str(event.body.expose()).unwrap();
    body["payload"].clone()
}

#[test]
fn members_joining_a_group_become_a_participants_event() {
    let event = ProtocolEvent::GroupMembers {
        group: chat(GROUP),
        change: MemberChange::Join,
        members: vec![chat("628000000002@c.us")],
        timestamp_secs: 1_790_000_008,
    };
    let events = outbox_events(&session(), &event, NOW, Some(&fixture_me()));
    assert_eq!(names(&events), ["group.v2.participants"]);
    assert_eq!(
        payload(&events[0]),
        json!({
            "type": "join",
            "timestamp": 1_790_000_008,
            "group": {"id": GROUP},
            "participants": [{"id": "628000000002@c.us", "role": "participant"}],
            "_data": {},
        })
    );
}

#[test]
fn the_account_joining_or_leaving_also_sends_group_v2_join_or_leave() {
    let own = fixture_me();
    for (change, extra, role) in [
        (MemberChange::Join, "group.v2.join", "participant"),
        (MemberChange::Leave, "group.v2.leave", "left"),
    ] {
        let event = ProtocolEvent::GroupMembers {
            group: chat(GROUP),
            change,
            members: vec![own.id.clone()],
            timestamp_secs: 1_790_000_008,
        };
        let events = outbox_events(&session(), &event, NOW, Some(&own));
        assert_eq!(names(&events), ["group.v2.participants", extra]);
        assert_eq!(payload(&events[0])["participants"][0]["role"], role);
        assert_eq!(payload(&events[1])["group"], json!({"id": GROUP}));
    }
}

#[test]
fn promote_and_demote_carry_the_new_role() {
    for (change, kind, role) in [
        (MemberChange::Promote, "promote", "admin"),
        (MemberChange::Demote, "demote", "participant"),
    ] {
        let event = ProtocolEvent::GroupMembers {
            group: chat(GROUP),
            change,
            members: vec![chat("628000000002@c.us")],
            timestamp_secs: 1_790_000_008,
        };
        let events = outbox_events(&session(), &event, NOW, Some(&fixture_me()));
        assert_eq!(payload(&events[0])["type"], kind);
        assert_eq!(payload(&events[0])["participants"][0]["role"], role);
    }
}

#[test]
fn a_group_edit_becomes_group_v2_update_with_the_changed_field() {
    for (edit, group) in [
        (
            GroupEdit::Subject(Redacted::new("Ops".to_owned())),
            json!({"id": GROUP, "subject": "Ops"}),
        ),
        (
            GroupEdit::Description(Redacted::new("Notes".to_owned())),
            json!({"id": GROUP, "description": "Notes"}),
        ),
        (
            GroupEdit::Setting(GroupSetting::MessagesAdminOnly, true),
            json!({"id": GROUP, "membersCanSendMessages": false}),
        ),
        (
            GroupEdit::Setting(GroupSetting::ApprovalRequired, true),
            json!({"id": GROUP, "newMembersApprovalRequired": true}),
        ),
    ] {
        let event = ProtocolEvent::GroupEdited {
            group: chat(GROUP),
            edit,
            timestamp_secs: 1_790_000_008,
        };
        let events = outbox_events(&session(), &event, NOW, None);
        assert_eq!(names(&events), ["group.v2.update"]);
        assert_eq!(payload(&events[0])["group"], group);
    }
}

#[test]
fn a_group_receipt_becomes_message_ack_group_with_the_participant() {
    let event = ProtocolEvent::GroupAck {
        id: MessageId::try_from("3EB0000000000001").unwrap(),
        chat: chat(GROUP),
        participant: chat("628000000002@c.us"),
        level: AckLevel::Read,
    };
    let events = outbox_events(&session(), &event, NOW, None);
    assert_eq!(names(&events), ["message.ack.group"]);
    let body = payload(&events[0]);
    assert_eq!(body["participant"], "628000000002@c.us");
    assert_eq!(body["ackName"], "READ");
    assert_eq!(body["id"], format!("true_{GROUP}_3EB0000000000001"));
}

#[test]
fn calls_become_call_events() {
    for (kind, name) in [
        (CallKind::Received, "call.received"),
        (CallKind::Accepted, "call.accepted"),
        (CallKind::Rejected, "call.rejected"),
    ] {
        let event = ProtocolEvent::Call {
            kind,
            id: "CALL1".to_owned(),
            from: chat("628000000002@c.us"),
            timestamp_secs: 1_790_000_008,
            is_video: true,
            is_group: false,
        };
        let events = outbox_events(&session(), &event, NOW, None);
        assert_eq!(names(&events), [name]);
        assert_eq!(
            payload(&events[0]),
            json!({
                "id": "CALL1",
                "from": "628000000002@c.us",
                "timestamp": 1_790_000_008,
                "isVideo": true,
                "isGroup": false,
                "_data": {},
            })
        );
    }
}

#[test]
fn archiving_a_chat_becomes_chat_archive() {
    let event = ProtocolEvent::ChatArchived {
        chat: chat("628000000002@c.us"),
        archived: true,
        timestamp_secs: 1_790_000_008,
    };
    let events = outbox_events(&session(), &event, NOW, None);
    assert_eq!(names(&events), ["chat.archive"]);
    assert_eq!(
        payload(&events[0]),
        json!({"id": "628000000002@c.us", "archived": true, "timestamp": 1_790_000_008})
    );
}

#[test]
fn an_undecryptable_direct_message_becomes_message_waiting_and_a_group_one_does_not() {
    let waiting = |chat_text: &str| ProtocolEvent::MessageWaiting {
        id: MessageId::try_from("3EB0000000000002").unwrap(),
        chat: chat(chat_text),
        from_me: false,
        timestamp_secs: 1_790_000_008,
    };
    let direct = outbox_events(&session(), &waiting("628000000002@c.us"), NOW, None);
    assert_eq!(names(&direct), ["message.waiting"]);
    assert_eq!(
        outbox_events(&session(), &waiting(GROUP), NOW, None),
        Vec::<OutboxEvent>::new()
    );
}
