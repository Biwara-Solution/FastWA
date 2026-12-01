use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{ChatId, MessageId, SessionName, SessionStatus};
use fastwa_core::events::outbox_events;
use fastwa_core::port::{
    Clock, Outbox, OutboxEvent, OutboxQueue, ProtocolEvent, Redacted, SessionRecord, SessionStore,
};
use fastwa_core::sessions::Jitter;
use fastwa_core::webhooks::{RETRY_WINDOW, sign};
use fastwa_server::config::WebhookAllow;
use fastwa_server::webhook_stats::Failure;
use fastwa_server::webhooks::WebhookSender;
use fastwa_store::{MasterKey, NewInboundFile, SessionNetwork, Store};
use fastwa_tests::fakes::FakeClock;
use fastwa_tests::sink::{Recorded, WebhookServer};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinHandle;

const START: u64 = 1_790_000_000_000;
const KEY: &str = "a-per-link-webhook-secret";
const FILES_LIFETIME: Duration = Duration::from_secs(600);
const FILE_TOKEN: &str = "0123456789abcdef0123456789abcdef";

struct NoJitter;

impl Jitter for NoJitter {
    fn fraction(&self) -> f64 {
        0.0
    }
}

struct Rig {
    dir: TempDir,
    store: Arc<Store>,
    clock: Arc<FakeClock>,
    server: WebhookServer,
    url: String,
    sender: Arc<WebhookSender>,
    task: JoinHandle<()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn chat(number: u32) -> ChatId {
    ChatId::try_from(format!("6280000{number:05}@c.us")).unwrap()
}

fn event(session: &str, chat_number: u32, key: &str) -> OutboxEvent {
    OutboxEvent {
        session: name(session),
        chat: Some(chat(chat_number)),
        event: "message".to_owned(),
        key: key.to_owned(),
        body: Redacted::new(
            json!({"id": key, "timestamp": START, "event": "message", "session": session})
                .to_string(),
        ),
    }
}

async fn register(rig: &Rig, session: &str, events: &[&str]) {
    let config = json!({
        "metadata": {"link.id": "abc"},
        "webhooks": [{"url": rig.url, "events": events}],
    });
    rig.store
        .put(&SessionRecord {
            name: name(session),
            status: SessionStatus::Working,
            config: config.to_string(),
        })
        .await
        .unwrap();
    rig.store
        .set_session_network(
            &name(session),
            &SessionNetwork {
                webhook_url: Some(rig.url.clone()),
                webhook_hmac_key: Some(Redacted::new(KEY.to_owned())),
                ..SessionNetwork::default()
            },
        )
        .await
        .unwrap();
}

async fn rig() -> Rig {
    rig_allowing("127.0.0.1").await
}

async fn rig_allowing(allow: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::new(START));
    let store = Arc::new(
        Store::open(&dir.path().join("fastwa.db"))
            .unwrap()
            .with_clock(clock.clone()),
    );
    store.unseal(MasterKey::from_bytes([5; 32])).await.unwrap();
    let sender = Arc::new(
        WebhookSender::new(
            store.clone(),
            clock.clone(),
            Arc::new(NoJitter),
            WebhookAllow::parse(allow).unwrap(),
        )
        .with_file_lifetime(FILES_LIFETIME),
    );
    let task = tokio::spawn(Arc::clone(&sender).run());
    let server = WebhookServer::start().await;
    Rig {
        dir,
        store,
        clock,
        url: server.url(),
        server,
        sender,
        task,
    }
}

async fn queue(rig: &Rig, events: Vec<OutboxEvent>) {
    let session = events[0].session.clone();
    rig.store
        .commit(&session, Vec::new(), events, rig.clock.now_millis())
        .await
        .unwrap();
    rig.sender.wake();
}

async fn requests_reach(rig: &Rig, count: usize) -> Vec<Recorded> {
    for _ in 0..200 {
        let seen = rig.server.requests();
        if seen.len() >= count {
            return seen;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "only {} of {count} requests arrived",
        rig.server.requests().len()
    );
}

async fn dead_letters_reach(rig: &Rig, count: i64) {
    for _ in 0..200 {
        if count_rows(rig.dir.path(), "dead_letters") >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("fewer than {count} events were dead lettered");
}

async fn outbox_drains(rig: &Rig) {
    for _ in 0..200 {
        if rig.store.due(u64::MAX, 10).await.unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the outbox still holds pending events");
}

async fn nothing_more_than(rig: &Rig, count: usize) {
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(rig.server.requests().len(), count);
}

fn ids(requests: &[Recorded]) -> Vec<String> {
    requests
        .iter()
        .map(|request| {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            body["id"].as_str().unwrap().to_owned()
        })
        .collect()
}

fn count_rows(dir: &Path, table: &str) -> i64 {
    Connection::open(dir.join("fastwa.db"))
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn one_chat_is_delivered_in_order_and_waits_for_a_failed_event() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.server.answer_next(&[503]);
    queue(
        &rig,
        vec![
            event("alpha", 1, "evt_1"),
            event("alpha", 1, "evt_2"),
            event("alpha", 1, "evt_3"),
        ],
    )
    .await;

    requests_reach(&rig, 1).await;
    nothing_more_than(&rig, 1).await;
    rig.clock.advance(Duration::from_secs(1));

    let seen = requests_reach(&rig, 4).await;
    assert_eq!(ids(&seen), ["evt_1", "evt_1", "evt_2", "evt_3"]);
}

#[tokio::test]
async fn failures_retry_at_the_documented_schedule() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.server.answer_next(&[500, 429, 502, 504, 500, 500]);
    queue(&rig, vec![event("alpha", 1, "evt_1")]).await;
    requests_reach(&rig, 1).await;

    let schedule = [1, 5, 30, 120, 300, 300];
    for (index, seconds) in schedule.iter().enumerate() {
        rig.clock.advance(Duration::from_secs(seconds - 1));
        nothing_more_than(&rig, index + 1).await;
        rig.clock.advance(Duration::from_secs(1));
        requests_reach(&rig, index + 2).await;
    }

    assert_eq!(rig.server.requests().len(), 7);
}

#[tokio::test]
async fn a_group_message_is_signed_over_its_raw_body_and_stamped_in_unix_milliseconds() {
    let rig = rig().await;
    register(&rig, "alpha", &["message"]).await;
    let group_text = ProtocolEvent::GroupMessage {
        id: MessageId::try_from("3EB0000000000004").unwrap(),
        chat: ChatId::try_from("120363000000000001@g.us").unwrap(),
        participant: ChatId::try_from("202323578073217@lid").unwrap(),
        from_me: false,
        timestamp_secs: START / 1000,
        text: Redacted::new("approve 1a2b3c4d".to_owned()),
        push_name: Redacted::new("Budi".to_owned()),
    };
    let events = outbox_events(&name("alpha"), &group_text, START, None);
    assert_eq!(events.len(), 2);
    queue(&rig, events).await;

    let seen = requests_reach(&rig, 1).await;

    assert_eq!(seen.len(), 1);
    let body: Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["event"], "message");
    assert_eq!(body["payload"]["from"], "120363000000000001@g.us");
    assert_eq!(body["payload"]["participant"], "202323578073217@lid");
    assert_eq!(
        seen[0].headers["x-webhook-hmac"],
        sign(KEY, seen[0].body.as_bytes())
    );
    assert_eq!(seen[0].headers["x-webhook-hmac-algorithm"], "sha512");
    assert_eq!(seen[0].headers["x-webhook-timestamp"], START.to_string());
}

#[tokio::test]
async fn every_attempt_is_stamped_and_signed_again() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.server.answer_next(&[500]);
    queue(&rig, vec![event("alpha", 1, "evt_1")]).await;
    requests_reach(&rig, 1).await;
    rig.clock.advance(Duration::from_secs(1));

    let seen = requests_reach(&rig, 2).await;

    for request in &seen {
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(
            request.headers["x-webhook-hmac"],
            sign(KEY, request.body.as_bytes())
        );
        assert_eq!(request.headers["x-webhook-hmac-algorithm"], "sha512");
        assert_eq!(
            request.headers["x-webhook-timestamp"],
            body["sentAt"].to_string()
        );
        assert_eq!(body["metadata"]["link.id"], "abc");
        assert_eq!(body["timestamp"], START);
    }
    let sent_at: Vec<u64> = seen
        .iter()
        .map(|request| {
            serde_json::from_str::<Value>(&request.body).unwrap()["sentAt"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(sent_at, [START, START + 1_000]);
    assert_ne!(
        seen[0].headers["x-webhook-request-id"],
        seen[1].headers["x-webhook-request-id"]
    );
    assert_ne!(
        seen[0].headers["x-webhook-hmac"],
        seen[1].headers["x-webhook-hmac"]
    );
}

#[tokio::test]
async fn a_client_error_dead_letters_at_once() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.server.answer_next(&[400]);
    queue(
        &rig,
        vec![event("alpha", 1, "evt_bad"), event("alpha", 1, "evt_next")],
    )
    .await;

    let seen = requests_reach(&rig, 2).await;

    assert_eq!(ids(&seen), ["evt_bad", "evt_next"]);
    nothing_more_than(&rig, 2).await;
    assert_eq!(count_rows(rig.dir.path(), "dead_letters"), 1);
    rig.clock.advance(Duration::from_hours(1));
    nothing_more_than(&rig, 2).await;
}

#[tokio::test]
async fn an_event_older_than_a_day_dead_letters_without_another_attempt() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.server.answer_next(&[500]);
    queue(&rig, vec![event("alpha", 1, "evt_old")]).await;
    requests_reach(&rig, 1).await;

    rig.clock.advance(Duration::from_hours(25));

    dead_letters_reach(&rig, 1).await;

    nothing_more_than(&rig, 1).await;
    assert_eq!(count_rows(rig.dir.path(), "dead_letters"), 1);
}

#[tokio::test]
async fn a_flooded_session_does_not_starve_another() {
    let rig = rig().await;
    register(&rig, "flood", &[]).await;
    register(&rig, "quiet", &[]).await;
    let flood: Vec<OutboxEvent> = (1..=40)
        .map(|number| event("flood", number, &format!("evt_flood{number}")))
        .collect();
    queue(&rig, flood).await;
    queue(&rig, vec![event("quiet", 1, "evt_quiet")]).await;

    let seen = requests_reach(&rig, 11).await;

    nothing_more_than(&rig, 11).await;
    let delivered = ids(&seen);
    assert!(delivered.contains(&"evt_quiet".to_owned()));
    assert_eq!(
        delivered
            .iter()
            .filter(|id| id.starts_with("evt_flood"))
            .count(),
        10
    );

    rig.clock.advance(Duration::from_secs(1));
    requests_reach(&rig, 21).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_that_finishes_while_a_poll_reads_is_not_sent_again() {
    let rig = rig().await;
    let sessions: Vec<String> = (0..20).map(|number| format!("s{number}")).collect();
    for session in &sessions {
        register(&rig, session, &[]).await;
    }
    let rounds = 100;
    let total = rounds * sessions.len();
    for round in 0..rounds {
        futures_util::future::join_all(sessions.iter().map(|session| {
            queue(
                &rig,
                vec![event(session, 1, &format!("evt_{session}_{round}"))],
            )
        }))
        .await;
        rig.clock.advance(Duration::from_secs(1));
    }
    for _ in 0..4800 {
        if rig.store.due(u64::MAX, 10).await.unwrap().is_empty() {
            break;
        }
        rig.clock.advance(Duration::from_secs(1));
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    nothing_more_than(&rig, total).await;

    let mut delivered = ids(&rig.server.requests());
    delivered.sort();
    delivered.dedup();
    assert_eq!(delivered.len(), total);
}

#[tokio::test]
async fn events_the_session_did_not_subscribe_to_are_dropped_not_sent() {
    let rig = rig().await;
    register(&rig, "alpha", &["message.ack"]).await;
    queue(&rig, vec![event("alpha", 1, "evt_1")]).await;

    outbox_drains(&rig).await;

    assert_eq!(rig.server.requests().len(), 0);
}

#[tokio::test]
async fn a_rotated_webhook_key_signs_with_both_keys_until_the_overlap_ends() {
    const NEW_KEY: &str = "the-replacement-webhook-secret";
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.store
        .rotate_webhook_key(&name("alpha"), &Redacted::new(NEW_KEY.to_owned()), 2)
        .await
        .unwrap();
    queue(&rig, vec![event("alpha", 1, "evt_1")]).await;
    let seen = requests_reach(&rig, 1).await;
    let body = seen[0].body.as_bytes();
    assert_eq!(seen[0].headers["x-webhook-hmac"], sign(NEW_KEY, body));
    assert_eq!(seen[0].headers["x-webhook-hmac-previous"], sign(KEY, body));

    rig.clock.advance(Duration::from_millis(3100));
    queue(&rig, vec![event("alpha", 1, "evt_2")]).await;
    let seen = requests_reach(&rig, 2).await;
    assert_eq!(
        seen[1].headers["x-webhook-hmac"],
        sign(NEW_KEY, seen[1].body.as_bytes())
    );
    assert!(!seen[1].headers.contains_key("x-webhook-hmac-previous"));
}

#[tokio::test]
async fn a_name_that_resolves_to_loopback_is_dialed_only_when_its_address_is_allowed() {
    let mut refused = rig_allowing("localhost").await;
    refused.url = refused.server.url().replace("127.0.0.1", "localhost");
    register(&refused, "alpha", &["message"]).await;
    queue(&refused, vec![event("alpha", 1, "evt_1")]).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(refused.server.requests().is_empty());

    let mut permitted = rig_allowing("localhost,127.0.0.1").await;
    permitted.url = permitted.server.url().replace("127.0.0.1", "localhost");
    register(&permitted, "alpha", &["message"]).await;
    queue(&permitted, vec![event("alpha", 1, "evt_1")]).await;
    assert_eq!(requests_reach(&permitted, 1).await.len(), 1);
}

async fn keep_file(rig: &Rig) {
    let window = u64::try_from(RETRY_WINDOW.as_millis()).unwrap();
    let lifetime = u64::try_from(FILES_LIFETIME.as_millis()).unwrap();
    rig.store
        .put_inbound_file(NewInboundFile {
            token: FILE_TOKEN,
            session: &name("alpha"),
            chat: chat(1).as_str(),
            spool_id: 1,
            key: &[7; 32],
            mimetype: "image/jpeg",
            length: 10,
            expires_at: START + window + lifetime,
        })
        .await
        .unwrap();
}

fn message_with_file(key: &str) -> OutboxEvent {
    message_with_file_at(key, "/api/v1/files/")
}

fn message_with_file_at(key: &str, files_path: &str) -> OutboxEvent {
    let mut message = event("alpha", 1, key);
    message.body = Redacted::new(
        json!({
            "id": key,
            "timestamp": START,
            "event": "message",
            "session": "alpha",
            "payload": {"hasMedia": true, "media": {
                "url": format!("http://localhost:3000{files_path}{FILE_TOKEN}"),
                "mimetype": "image/jpeg",
                "filename": null,
            }},
        })
        .to_string(),
    );
    message
}

async fn file_lives_at(rig: &Rig, offset_millis: u64) -> bool {
    rig.store
        .inbound_file(FILE_TOKEN, START + offset_millis)
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn a_delivered_message_shortens_its_file_to_the_lifetime_after_delivery() {
    let rig = rig().await;
    register(&rig, "alpha", &["message"]).await;
    keep_file(&rig).await;

    queue(&rig, vec![message_with_file("evt_1")]).await;
    requests_reach(&rig, 1).await;
    outbox_drains(&rig).await;

    assert!(file_lives_at(&rig, 599_000).await);
    assert!(!file_lives_at(&rig, 601_000).await);
}

#[tokio::test]
async fn a_queued_message_with_the_old_file_path_still_shortens_its_file() {
    let rig = rig().await;
    register(&rig, "alpha", &["message"]).await;
    keep_file(&rig).await;

    queue(&rig, vec![message_with_file_at("evt_1", "/api/files/")]).await;
    requests_reach(&rig, 1).await;
    outbox_drains(&rig).await;

    assert!(file_lives_at(&rig, 599_000).await);
    assert!(!file_lives_at(&rig, 601_000).await);
}

#[tokio::test]
async fn a_failed_delivery_leaves_the_file_its_full_life() {
    let rig = rig().await;
    register(&rig, "alpha", &["message"]).await;
    keep_file(&rig).await;
    rig.server.answer_next(&[503]);

    queue(&rig, vec![message_with_file("evt_1")]).await;
    requests_reach(&rig, 1).await;
    nothing_more_than(&rig, 1).await;

    assert!(file_lives_at(&rig, 601_000).await);
}

#[tokio::test]
async fn each_failure_kind_moves_its_counter() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    rig.server.answer_next(&[500, 429, 410]);
    queue(
        &rig,
        vec![
            event("alpha", 1, "evt_a"),
            event("alpha", 2, "evt_b"),
            event("alpha", 3, "evt_c"),
        ],
    )
    .await;
    requests_reach(&rig, 3).await;
    dead_letters_reach(&rig, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let stats = rig.sender.stats();
    assert_eq!(stats.failure_count(Failure::Status5xx), 1);
    assert_eq!(stats.failure_count(Failure::Status429), 1);
    assert_eq!(stats.failure_count(Failure::Status4xx), 1);
    let attempts = stats.attempts();
    assert_eq!(attempts[1], ("retry", 2));
    assert_eq!(attempts[2], ("dead_letter", 1));
}

#[tokio::test]
async fn a_stale_presence_event_is_dropped_and_never_holds_a_message() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    let mut presence = event("alpha", 1, "evt_presence");
    presence.event = "presence.update".to_owned();
    presence.chat = None;
    rig.store
        .commit(
            &name("alpha"),
            Vec::new(),
            vec![presence],
            rig.clock.now_millis() - 60_000,
        )
        .await
        .unwrap();
    queue(&rig, vec![event("alpha", 1, "evt_message")]).await;

    let seen = requests_reach(&rig, 1).await;
    nothing_more_than(&rig, 1).await;

    assert_eq!(ids(&seen), ["evt_message"]);
    assert_eq!(rig.sender.stats().presence_dropped_count(), 1);
}

#[tokio::test]
async fn a_retry_that_cannot_be_saved_still_waits_out_its_backoff() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    Connection::open(rig.dir.path().join("fastwa.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_retry BEFORE UPDATE OF due_at_ms ON outbox \
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
    rig.server.answer_next(&[500]);
    queue(&rig, vec![event("alpha", 1, "evt_a")]).await;
    requests_reach(&rig, 1).await;

    nothing_more_than(&rig, 1).await;

    assert!(rig.sender.stats().store_errors() >= 1);
}

#[tokio::test]
async fn a_rotated_key_signs_the_next_event_even_when_the_target_is_warm() {
    const NEW_KEY: &str = "the-replacement-webhook-secret";
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    queue(&rig, vec![event("alpha", 1, "evt_1")]).await;
    let first = requests_reach(&rig, 1).await;
    assert_eq!(
        first[0].headers["x-webhook-hmac"],
        sign(KEY, first[0].body.as_bytes())
    );

    rig.store
        .rotate_webhook_key(&name("alpha"), &Redacted::new(NEW_KEY.to_owned()), 0)
        .await
        .unwrap();
    queue(&rig, vec![event("alpha", 1, "evt_2")]).await;
    let seen = requests_reach(&rig, 2).await;

    assert_eq!(
        seen[1].headers["x-webhook-hmac"],
        sign(NEW_KEY, seen[1].body.as_bytes())
    );
}

#[tokio::test]
async fn a_webhook_added_after_a_delivery_receives_the_next_event() {
    let rig = rig().await;
    register(&rig, "alpha", &["presence.update"]).await;
    queue(&rig, vec![event("alpha", 1, "evt_1")]).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(rig.server.requests().len(), 0);

    register(&rig, "alpha", &["message"]).await;
    queue(&rig, vec![event("alpha", 2, "evt_2")]).await;

    requests_reach(&rig, 1).await;
}

#[tokio::test]
async fn a_delivery_that_cannot_be_saved_is_not_posted_again_at_once() {
    let rig = rig().await;
    register(&rig, "alpha", &[]).await;
    Connection::open(rig.dir.path().join("fastwa.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_delivered BEFORE UPDATE OF delivered_at_ms ON outbox \
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
    queue(&rig, vec![event("alpha", 1, "evt_a")]).await;
    requests_reach(&rig, 1).await;

    nothing_more_than(&rig, 1).await;

    assert!(rig.sender.stats().store_errors() >= 1);
}
