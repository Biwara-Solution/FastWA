use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::port::{
    Clock, Outbox, OutboxEvent, OutboxQueue, Redacted, SessionRecord, SessionStore,
};
use fastwa_core::sessions::Jitter;
use fastwa_server::config::WebhookAllow;
use fastwa_server::webhooks::WebhookSender;
use fastwa_store::SessionNetwork;
use fastwa_tests::rig::{Rig, rig};
use fastwa_tests::sink::WebhookServer;
use rusqlite::Connection;
use serde_json::{Value, json};

const CHAT: &str = "628000000001@c.us";

struct NoJitter;

impl Jitter for NoJitter {
    fn fraction(&self) -> f64 {
        0.0
    }
}

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn event(session: &str, chat: &str, key: &str) -> OutboxEvent {
    OutboxEvent {
        session: name(session),
        chat: Some(ChatId::try_from(chat).unwrap()),
        event: "message".to_owned(),
        key: key.to_owned(),
        body: Redacted::new(json!({"id": key, "body": "hello there"}).to_string()),
    }
}

async fn dead_letter(rig: &Rig, session: &str, chat: &str, key: &str) {
    fastwa_tests::seed::sessions(&rig.store, &[session]).await;
    let now = rig.clock.now_millis();
    Outbox::commit(
        &*rig.store,
        &name(session),
        Vec::new(),
        vec![event(session, chat, key)],
        now,
    )
    .await
    .unwrap();
    let entries = OutboxQueue::due(&*rig.store, now, 10).await.unwrap();
    let entry = entries.iter().find(|entry| entry.event.key == key).unwrap();
    OutboxQueue::dead_letter(&*rig.store, entry.id)
        .await
        .unwrap();
}

fn count_rows(rig: &Rig, table: &str) -> i64 {
    Connection::open(rig.dir.path().join("fastwa.db"))
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn event_ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["eventId"].as_str().unwrap())
        .collect()
}

async fn seeded() -> Rig {
    let rig = rig(false).await;
    dead_letter(&rig, "alpha", CHAT, "evt_a1").await;
    dead_letter(&rig, "alpha", CHAT, "evt_a2").await;
    dead_letter(&rig, "beta", "628000000002@c.us", "evt_b1").await;
    rig
}

#[tokio::test]
async fn the_list_names_each_event_without_its_body_and_filters_by_session() {
    let rig = seeded().await;

    let reply = rig
        .send(
            axum::http::Method::GET,
            "/api/v2/webhooks/dead",
            Some(fastwa_tests::rig::ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    let text = String::from_utf8(reply.bytes).unwrap();
    assert!(!text.contains("hello") && !text.contains("62800000000"));
    let list: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(event_ids(&list), ["evt_a1", "evt_a2", "evt_b1"]);
    assert_eq!(list[0]["session"], "alpha");
    assert_eq!(list[0]["event"], "message");
    assert_eq!(list[0]["attempts"], 0);
    assert_eq!(list[0]["enqueuedAt"], 0);
    assert!(list[0]["id"].is_u64());

    let (_, only_beta) = rig.get("/api/v2/webhooks/dead?session=beta").await;
    assert_eq!(event_ids(&only_beta), ["evt_b1"]);
    let (_, first) = rig.get("/api/v2/webhooks/dead?limit=1").await;
    assert_eq!(event_ids(&first), ["evt_a1"]);
}

#[tokio::test]
async fn a_bad_list_query_is_422() {
    let rig = rig(false).await;
    for query in ["session=not%20valid", "limit=0", "limit=1001", "limit=many"] {
        let (status, _) = rig.get(&format!("/api/v2/webhooks/dead?{query}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
    }
}

#[tokio::test]
async fn replay_takes_all_one_session_or_chosen_ids() {
    let rig = seeded().await;
    let (_, list) = rig.get("/api/v2/webhooks/dead").await;
    let second = list[1]["id"].as_u64().unwrap();

    let (status, body) = rig
        .post(
            "/api/v2/webhooks/dead/replay",
            &json!({"ids": [second, 9999]}),
        )
        .await;
    assert_eq!((status, body), (StatusCode::OK, json!({"replayed": 1})));
    let (_, left) = rig.get("/api/v2/webhooks/dead").await;
    assert_eq!(event_ids(&left), ["evt_a1", "evt_b1"]);

    let (_, body) = rig
        .post("/api/v2/webhooks/dead/replay", &json!({"session": "beta"}))
        .await;
    assert_eq!(body, json!({"replayed": 1}));
    let (_, body) = rig.post("/api/v2/webhooks/dead/replay", &json!({})).await;
    assert_eq!(body, json!({"replayed": 1}));
    let (_, body) = rig.post("/api/v2/webhooks/dead/replay", &json!({})).await;
    assert_eq!(body, json!({"replayed": 0}));
    assert_eq!(count_rows(&rig, "dead_letters"), 0);
    assert_eq!(count_rows(&rig, "outbox"), 3);
}

#[tokio::test]
async fn a_bad_replay_body_is_422_and_replays_nothing() {
    let rig = seeded().await;
    for body in [
        json!({"session": "not valid"}),
        json!({"ids": ["one"]}),
        json!({"everything": true}),
    ] {
        let (status, _) = rig.post("/api/v2/webhooks/dead/replay", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    assert_eq!(count_rows(&rig, "dead_letters"), 3);
}

#[tokio::test]
async fn a_replayed_event_that_is_a_day_old_is_delivered_and_keeps_its_place_in_the_chat() {
    let rig = rig(false).await;
    let server = WebhookServer::start().await;
    rig.store
        .put(&SessionRecord {
            name: name("alpha"),
            status: SessionStatus::Working,
            config: json!({"webhooks": [{"url": server.url()}]}).to_string(),
        })
        .await
        .unwrap();
    rig.store
        .set_session_network(
            &name("alpha"),
            &SessionNetwork {
                webhook_url: Some(server.url()),
                ..SessionNetwork::default()
            },
        )
        .await
        .unwrap();
    dead_letter(&rig, "alpha", CHAT, "evt_old").await;
    rig.clock.advance(Duration::from_hours(25));
    Outbox::commit(
        &*rig.store,
        &name("alpha"),
        Vec::new(),
        vec![event("alpha", CHAT, "evt_newer")],
        rig.clock.now_millis(),
    )
    .await
    .unwrap();

    let (_, body) = rig.post("/api/v2/webhooks/dead/replay", &json!({})).await;
    assert_eq!(body, json!({"replayed": 1}));
    let sender = Arc::new(WebhookSender::new(
        rig.store.clone(),
        rig.clock.clone(),
        Arc::new(NoJitter),
        WebhookAllow::parse("127.0.0.1").unwrap(),
    ));
    let task = tokio::spawn(sender.run());
    for _ in 0..200 {
        if server.requests().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    task.abort();

    let delivered: Vec<String> = server
        .requests()
        .iter()
        .map(|request| {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            body["id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(delivered, ["evt_old", "evt_newer"]);
    assert_eq!(count_rows(&rig, "dead_letters"), 0);
}

#[tokio::test]
async fn more_than_a_thousand_ids_are_refused_with_400() {
    let rig = seeded().await;
    let ids: Vec<u64> = (1..=1001).collect();

    let (status, _) = rig
        .post("/api/v2/webhooks/dead/replay", &json!({"ids": ids}))
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(count_rows(&rig, "dead_letters"), 3);
}

#[tokio::test]
async fn a_large_replay_runs_in_several_writer_commits() {
    let rig = rig(false).await;
    fastwa_tests::seed::sessions(&rig.store, &["alpha"]).await;
    let path = rig.dir.path().join("fastwa.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) \
             INSERT INTO dead_letters (seq, session, chat, event, event_id, body, attempts, enqueued_at_ms, dead_at_ms) \
             SELECT i, 'alpha', x'01', 'message', 'dead' || i, x'aa', 9, 1, 9999999999999 FROM n;",
        )
        .unwrap();
    let before = rig.store.commit_count();

    let (status, body) = rig.post("/api/v2/webhooks/dead/replay", &json!({})).await;

    assert_eq!((status, body), (StatusCode::OK, json!({"replayed": 5000})));
    assert!(rig.store.commit_count() - before >= 5);
    assert_eq!(count_rows(&rig, "dead_letters"), 0);
    assert_eq!(count_rows(&rig, "outbox"), 5000);
}

#[tokio::test]
async fn discard_deletes_only_what_it_names_and_writes_one_audit_row() {
    let rig = rig(false).await;
    dead_letter(&rig, "alpha", CHAT, "evt_a").await;
    dead_letter(&rig, "beta", CHAT, "evt_b").await;
    assert_eq!(count_rows(&rig, "dead_letters"), 2);

    let (status, body) = rig
        .post("/api/v2/webhooks/dead/discard", &json!({"session": "beta"}))
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"discarded": 1}));
    assert_eq!(count_rows(&rig, "dead_letters"), 1);
    let audited = Connection::open(rig.dir.path().join("fastwa.db"))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit WHERE action = 'webhooks.dead.discard' AND subject = 'beta'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(audited, 1);

    let (_, everything) = rig
        .post("/api/v2/webhooks/dead/discard", &json!({}))
        .await;
    assert_eq!(everything, json!({"discarded": 1}));
    assert_eq!(count_rows(&rig, "dead_letters"), 0);
}
