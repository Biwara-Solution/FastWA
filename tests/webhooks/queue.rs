use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{Outbox, OutboxEvent, Redacted, SessionRecord, SessionStore};
use fastwa_core::sessions::Jitter;
use fastwa_server::config::WebhookAllow;
use fastwa_server::webhooks::WebhookSender;
use fastwa_store::{MasterKey, SessionNetwork, Store};
use fastwa_tests::fakes::{FakeClock, FakeOutbox};
use fastwa_tests::sink::WebhookServer;
use serde_json::json;

const START: u64 = 1_790_000_000_000;

struct NoJitter;

impl Jitter for NoJitter {
    fn fraction(&self) -> f64 {
        0.0
    }
}

#[tokio::test]
async fn the_sender_delivers_a_row_from_a_queue_that_is_not_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    store.unseal(MasterKey::from_bytes([5; 32])).await.unwrap();
    let server = WebhookServer::start().await;
    let session = SessionName::try_from("alpha").unwrap();
    store
        .put(&SessionRecord {
            name: session.clone(),
            status: SessionStatus::Working,
            config: json!({"webhooks": [{"url": server.url(), "events": ["message"]}]}).to_string(),
        })
        .await
        .unwrap();
    store
        .set_session_network(
            &session,
            &SessionNetwork {
                webhook_url: Some(server.url()),
                ..SessionNetwork::default()
            },
        )
        .await
        .unwrap();
    let queue = Arc::new(FakeOutbox::default());
    let event = OutboxEvent {
        session: session.clone(),
        chat: None,
        event: "message".to_owned(),
        key: "evt_one".to_owned(),
        body: Redacted::new(
            json!({"id": "evt_one", "timestamp": START, "event": "message", "session": "alpha"})
                .to_string(),
        ),
    };
    queue
        .commit(&session, Vec::new(), vec![event], START)
        .await
        .unwrap();

    let sender = Arc::new(
        WebhookSender::new(
            store.clone(),
            Arc::new(FakeClock::new(START)),
            Arc::new(NoJitter),
            WebhookAllow::parse("127.0.0.1").unwrap(),
        )
        .with_queue(queue.clone()),
    );
    let task = tokio::spawn(Arc::clone(&sender).run());
    for _ in 0..200 {
        if !server.requests().is_empty() && queue.pending().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    task.abort();

    assert_eq!(server.requests().len(), 1);
    assert_eq!(queue.pending().len(), 0);
    assert_eq!(queue.dead_letters().len(), 0);
}
