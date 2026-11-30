use std::path::Path;

use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{Outbox, OutboxEvent, OutboxQueue, Redacted};
use fastwa_store::{MasterKey, Store};
use rusqlite::Connection;

const CHAT: &str = "628000000001@c.us";

fn session(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

async fn open(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(MasterKey::from_bytes([4; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["alpha", "beta"]).await;
    store
}

async fn enqueue(store: &Store, name: &str, key: &str, body: &str, at: u64) {
    let event = OutboxEvent {
        session: session(name),
        chat: Some(ChatId::try_from(CHAT).unwrap()),
        event: "message".into(),
        key: key.into(),
        body: Redacted::new(body.into()),
    };
    Outbox::commit(store, &session(name), Vec::new(), vec![event], at)
        .await
        .unwrap();
}

fn counted(path: &Path) -> u64 {
    Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT COALESCE(SUM(length(body)), 0) + COUNT(*) * 256 FROM outbox",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        .unsigned_abs()
}

#[tokio::test]
async fn the_byte_total_follows_every_way_a_row_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    for number in 0..6 {
        enqueue(
            &store,
            "alpha",
            &format!("e{number}"),
            &"x".repeat(number * 40),
            1_000,
        )
        .await;
        assert_eq!(store.outbox_bytes(), counted(&path));
    }

    let heads = OutboxQueue::due(&store, u64::MAX, 10).await.unwrap();
    OutboxQueue::delivered(&store, heads[0].id, 2_000)
        .await
        .unwrap();
    assert_eq!(store.outbox_bytes(), counted(&path));

    let next = OutboxQueue::due(&store, u64::MAX, 10).await.unwrap();
    OutboxQueue::dead_letter(&store, next[0].id).await.unwrap();
    assert_eq!(store.outbox_bytes(), counted(&path));

    store.replay_dead_letters(None, None, 3_000).await.unwrap();
    assert_eq!(store.outbox_bytes(), counted(&path));

    OutboxQueue::compact(&store, u64::MAX, u64::MAX)
        .await
        .unwrap();
    assert_eq!(store.outbox_bytes(), counted(&path));
    drop(store);
    assert_eq!(open(&path).await.outbox_bytes(), counted(&path));
}

#[tokio::test]
async fn compaction_removes_delivered_rows_in_chunks_and_keeps_the_pending_ones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 12000) \
         INSERT INTO outbox (session, chat, event, event_id, body, due_at_ms, enqueued_at_ms, delivered_at_ms) \
         SELECT 'alpha', x'01', 'message', 'old' || i, x'', 1, 1, 10 FROM n;",
    )
    .unwrap();
    drop(conn);
    drop(store);
    let store = open(&path).await;
    enqueue(&store, "alpha", "live", "{}", 20_000).await;
    let before = store.commit_count();

    let removed = OutboxQueue::compact(&store, 100, u64::MAX).await.unwrap();

    assert_eq!(removed, 12_000);
    assert!(store.commit_count() - before >= 3);
    assert_eq!(store.outbox_bytes(), counted(&path));
    assert_eq!(
        OutboxQueue::due(&store, u64::MAX, 10).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn the_cap_drops_the_oldest_delivered_rows_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    for number in 0..20 {
        enqueue(&store, "alpha", &format!("e{number}"), "{}", 1_000).await;
    }
    for number in 0..10 {
        let heads = OutboxQueue::due(&store, u64::MAX, 1).await.unwrap();
        OutboxQueue::delivered(&store, heads[0].id, 2_000 + number)
            .await
            .unwrap();
    }
    let cap = store.outbox_bytes() - 5 * 256;

    OutboxQueue::compact(&store, 0, cap).await.unwrap();

    assert!(store.outbox_bytes() <= cap);
    assert_eq!(store.outbox_bytes(), counted(&path));
    let remaining: i64 = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM outbox WHERE delivered_at_ms IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 10);
}

#[tokio::test]
async fn one_undecodable_row_moves_to_the_dead_letters_and_the_rest_still_flow() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    enqueue(&store, "alpha", "bad", "{}", 1_000).await;
    enqueue(&store, "beta", "good", "{}", 1_000).await;
    drop(store);
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE outbox SET body = x'0102030405060708090a0b0c0d0e0f1011121314' \
             WHERE session = 'alpha'",
            [],
        )
        .unwrap();
    let store = open(&path).await;

    let entries = OutboxQueue::due(&store, u64::MAX, 10).await.unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].event.session.as_str(), "beta");
    assert_eq!(store.outbox_undecodable(), 1);
    assert_eq!(store.dead_letter_count().await.unwrap(), 1);
    assert_eq!(store.outbox_bytes(), counted(&path));
    assert_eq!(
        OutboxQueue::due(&store, u64::MAX, 10).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn compaction_expires_dead_letters_older_than_the_cutoff_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    Connection::open(dir.path().join("fastwa.db"))
        .unwrap()
        .execute_batch(
            "INSERT INTO dead_letters (seq, session, event, event_id, body, attempts, enqueued_at_ms, dead_at_ms) \
             VALUES (1, 'alpha', 'message', 'old', x'aa', 1, 1, 1000), \
                    (2, 'alpha', 'message', 'new', x'bb', 1, 1, 9000);",
        )
        .unwrap();

    let removed = OutboxQueue::compact(&store, 5_000, u64::MAX).await.unwrap();

    assert_eq!(removed, 1);
    let left: Vec<String> = Connection::open(dir.path().join("fastwa.db"))
        .unwrap()
        .prepare("SELECT event_id FROM dead_letters")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(left, ["new"]);
}
