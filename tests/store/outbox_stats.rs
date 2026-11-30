use std::path::Path;

use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{Outbox, OutboxEvent, OutboxQueue, Redacted};
use fastwa_store::{MasterKey, OutboxStats, Store};
use rusqlite::Connection;

const SESSION: &str = "alpha";
const CHAT: &str = "628000000001@c.us";

fn session() -> SessionName {
    SessionName::try_from(SESSION).unwrap()
}

async fn open(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(MasterKey::from_bytes([4; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["alpha"]).await;
    store
}

async fn enqueue(store: &Store, key: &str, at: u64) {
    let event = OutboxEvent {
        session: session(),
        chat: Some(ChatId::try_from(CHAT).unwrap()),
        event: "message".into(),
        key: key.into(),
        body: Redacted::new("{}".into()),
    };
    Outbox::commit(store, &session(), Vec::new(), vec![event], at)
        .await
        .unwrap();
}

fn stats(pending: u64, oldest: Option<u64>) -> OutboxStats {
    OutboxStats {
        pending,
        oldest_pending_at: oldest,
    }
}

#[tokio::test]
async fn the_stats_follow_enqueue_delivery_dead_letter_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    assert_eq!(store.outbox_stats(), stats(0, None));

    enqueue(&store, "one", 1_000).await;
    enqueue(&store, "two", 2_000).await;
    enqueue(&store, "two", 2_000).await;
    enqueue(&store, "three", 2_000).await;
    assert_eq!(store.outbox_stats(), stats(3, Some(1_000)));

    let heads = OutboxQueue::due(&store, u64::MAX, 10).await.unwrap();
    OutboxQueue::delivered(&store, heads[0].id, 5_000)
        .await
        .unwrap();
    OutboxQueue::delivered(&store, heads[0].id, 5_000)
        .await
        .unwrap();
    assert_eq!(store.outbox_stats(), stats(2, Some(2_000)));

    let next = OutboxQueue::due(&store, u64::MAX, 10).await.unwrap();
    OutboxQueue::dead_letter(&store, next[0].id).await.unwrap();
    assert_eq!(store.outbox_stats(), stats(1, Some(2_000)));

    store.replay_dead_letters(None, None, 9_000).await.unwrap();
    assert_eq!(store.outbox_stats(), stats(2, Some(2_000)));
}

#[tokio::test]
async fn a_restart_reads_the_pending_rows_back_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    {
        let store = open(&path).await;
        enqueue(&store, "one", 1_000).await;
        enqueue(&store, "two", 3_000).await;
        let heads = OutboxQueue::due(&store, u64::MAX, 10).await.unwrap();
        OutboxQueue::delivered(&store, heads[0].id, 5_000)
            .await
            .unwrap();
    }
    let store = open(&path).await;
    assert_eq!(store.outbox_stats(), stats(1, Some(3_000)));
}

#[tokio::test]
async fn reading_the_stats_runs_no_query() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    enqueue(&store, "one", 1_000).await;
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE outbox SET delivered_at_ms = 1", [])
        .unwrap();
    assert_eq!(store.outbox_stats(), stats(1, Some(1_000)));
}

#[tokio::test]
async fn a_commit_whose_caller_gave_up_is_still_counted() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    let event = OutboxEvent {
        session: session(),
        chat: Some(ChatId::try_from(CHAT).unwrap()),
        event: "message".into(),
        key: "abandoned".into(),
        body: Redacted::new("{}".into()),
    };

    let outcome = tokio::time::timeout(
        std::time::Duration::ZERO,
        Outbox::commit(&store, &session(), Vec::new(), vec![event], 1_000),
    )
    .await;
    assert!(outcome.is_err());
    for _ in 0..200 {
        if store.outbox_stats().pending == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    assert_eq!(store.outbox_stats(), stats(1, Some(1_000)));
}
