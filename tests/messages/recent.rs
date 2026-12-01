use std::fs;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::messages::Messages;
use fastwa_core::port::{MessageStore, ProtocolEvent, RecentMessage};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::{Call, FakeClock, FakeProtocol};
use fastwa_tests::rig::{Rig, rig, working_rig};
use serde_json::{Value, json};

const CHAT: &str = "628000000000@c.us";
const SENT_TEXT: &str = "pesanan keluar untuk toko merah";
const RECEIVED_TEXT: &str = "pesanan masuk dari pembeli biru";
const PATH: &str = "/api/v1/alpha/chats/628000000000%40c.us/messages";

fn alpha() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn chat() -> ChatId {
    ChatId::try_from(CHAT).unwrap()
}

fn received(id: &str, at_secs: u64, text: &str) -> ProtocolEvent {
    ProtocolEvent::Message {
        id: MessageId::try_from(id).unwrap(),
        chat: chat(),
        from_me: false,
        timestamp_secs: at_secs,
        text: Some(fastwa_core::port::Redacted::new(text.to_owned())),
        media: None,
    }
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn database_bytes(rig: &Rig) -> Vec<u8> {
    ["fastwa.db", "fastwa.db-wal"]
        .iter()
        .filter_map(|name| fs::read(rig.dir.path().join(name)).ok())
        .flatten()
        .collect()
}

#[tokio::test]
async fn sent_and_received_ids_come_back_newest_first_with_empty_bodies() {
    let rig = working_rig().await;
    rig.post(
        "/api/v1/sendText",
        &json!({"session": "alpha", "chatId": CHAT, "text": SENT_TEXT}),
    )
    .await;
    for (id, at) in [("3EB0CC01", 100), ("3EB0CC02", 200)] {
        rig.state
            .messages
            .record_event(&alpha(), &received(id, at, RECEIVED_TEXT))
            .await
            .unwrap();
    }
    let (status, reply) = rig.get(PATH).await;
    assert_eq!(status, StatusCode::OK);
    let items = reply.as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["id"], "false_628000000000@c.us_3EB0CC02");
    assert_eq!(items[0]["timestamp"], 200);
    assert_eq!(items[0]["fromMe"], false);
    assert_eq!(items[1]["id"], "false_628000000000@c.us_3EB0CC01");
    assert_eq!(items[2]["fromMe"], true);
    assert!(
        items[2]["id"]
            .as_str()
            .unwrap()
            .starts_with("true_628000000000@c.us_3EB0")
    );
    for item in items {
        assert_eq!(item["body"], "");
        assert_eq!(item["hasMedia"], false);
    }
}

#[tokio::test]
async fn limit_caps_the_answer_and_other_chats_stay_apart() {
    let rig = working_rig().await;
    for n in 1..=3 {
        rig.state
            .messages
            .record_event(&alpha(), &received(&format!("3EB0DD0{n}"), n, "x"))
            .await
            .unwrap();
    }
    let (_, reply) = rig
        .get(&format!("{PATH}?limit=2&downloadMedia=false"))
        .await;
    assert_eq!(reply.as_array().unwrap().len(), 2);
    let (_, other) = rig
        .get("/api/v1/alpha/chats/628000000001%40c.us/messages")
        .await;
    assert_eq!(other, Value::Array(Vec::new()));
}

#[tokio::test]
async fn an_unknown_session_is_404_and_a_bad_chat_or_limit_is_422() {
    let rig = rig(false).await;
    let (missing, _) = rig.get(PATH).await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    let (stopped, _) = rig.get(PATH).await;
    assert_eq!(stopped, StatusCode::OK);
    let (bad_chat, _) = rig.get("/api/v1/alpha/chats/nobody/messages").await;
    let (bad_limit, _) = rig.get(&format!("{PATH}?limit=many")).await;
    assert_eq!(bad_chat, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_limit, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn no_message_text_is_in_the_database_file_after_a_send_and_a_receive() {
    let rig = working_rig().await;
    let (status, _) = rig
        .post_with_header(
            "/api/v1/sendText",
            ("Idempotency-Key", "order-1:1"),
            &json!({"session": "alpha", "chatId": CHAT, "text": SENT_TEXT}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    rig.state
        .messages
        .record_event(&alpha(), &received("3EB0EE01", 300, RECEIVED_TEXT))
        .await
        .unwrap();
    let bytes = database_bytes(&rig);
    assert!(contains(&bytes, "3EB0EE01"));
    assert!(!contains(&bytes, SENT_TEXT));
    assert!(!contains(&bytes, RECEIVED_TEXT));
    assert!(!contains(&bytes, "pesanan"));
}

#[tokio::test]
async fn send_seen_without_ids_marks_the_received_messages_of_the_chat() {
    let rig = working_rig().await;
    rig.post(
        "/api/v1/sendText",
        &json!({"session": "alpha", "chatId": CHAT, "text": SENT_TEXT}),
    )
    .await;
    for (id, at) in [("3EB0FF01", 10), ("3EB0FF02", 20)] {
        rig.state
            .messages
            .record_event(&alpha(), &received(id, at, RECEIVED_TEXT))
            .await
            .unwrap();
    }
    let (status, _) = rig
        .post(
            "/api/v1/sendSeen",
            &json!({"session": "alpha", "chatId": CHAT}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(rig.protocol.calls().contains(&Call::MarkSeen {
        session: alpha(),
        chat: chat(),
        ids: vec![
            MessageId::try_from("3EB0FF02").unwrap(),
            MessageId::try_from("3EB0FF01").unwrap(),
        ],
    }));
}

#[tokio::test]
async fn deleting_a_session_drops_its_recent_ids() {
    let rig = working_rig().await;
    rig.state
        .messages
        .record_event(&alpha(), &received("3EB0AB01", 5, "x"))
        .await
        .unwrap();
    assert_eq!(
        rig.store.recent(&alpha(), &chat(), 10).await.unwrap().len(),
        1
    );
    rig.call(axum::http::Method::DELETE, "/api/v1/sessions/alpha", None)
        .await;
    assert_eq!(
        rig.store.recent(&alpha(), &chat(), 10).await.unwrap().len(),
        0
    );
}

#[tokio::test]
async fn the_sweep_forgets_ids_older_than_seven_days() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    store.unseal(MasterKey::from_bytes([4; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &[alpha().as_str()]).await;
    let clock = Arc::new(FakeClock::new(0));
    let messages = Messages::new(
        Arc::new(FakeProtocol::new(Vec::new())),
        store.clone(),
        store.clone(),
        clock.clone(),
        false,
    );
    let day = Duration::from_hours(24);
    messages
        .send_text(&alpha(), &chat(), SENT_TEXT, "admin", None)
        .await
        .unwrap();
    clock.advance(day * 6);
    messages
        .send_text(&alpha(), &chat(), SENT_TEXT, "admin", None)
        .await
        .unwrap();
    clock.advance(day * 2);
    assert_eq!(messages.sweep().await.unwrap(), 1);
    let kept: Vec<RecentMessage> = store.recent(&alpha(), &chat(), 10).await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].at_secs, 6 * 24 * 60 * 60);
}

#[tokio::test]
async fn the_chat_id_is_not_in_the_database_file_but_the_route_still_finds_it() {
    let rig = working_rig().await;
    rig.state
        .messages
        .record_event(&alpha(), &received("3EB0AC01", 7, RECEIVED_TEXT))
        .await
        .unwrap();
    let bytes = database_bytes(&rig);
    assert!(contains(&bytes, "3EB0AC01"));
    assert!(!contains(&bytes, "628000000000"));
    let (status, reply) = rig.get(PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply.as_array().unwrap().len(), 1);
}
