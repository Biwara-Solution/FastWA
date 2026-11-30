use std::path::Path;

use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{
    Idempotency, MessageStore, Outbox, OutboxEvent, OutboxQueue, RecentMessage, Redacted, SendKey,
    SendState,
};
use fastwa_store::statements::{
    DEAD_BEFORE, OUTBOX_DELIVERED_BEFORE, OUTBOX_DUE, OUTBOX_OLDEST_DELIVERED,
    RECENT_BEFORE_CURRENT, SEND_STATUS, SENDS_BEFORE,
};
use fastwa_store::{MasterKey, Store};
use rusqlite::{Connection, Params};

const CHAT: &str = "628000000001@c.us";

fn session(index: usize) -> SessionName {
    SessionName::try_from(format!("session{index}")).unwrap()
}

async fn open(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(MasterKey::from_bytes([4; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["session0", "session1", "session2"]).await;
    store
}

async fn seeded(path: &Path) -> Store {
    let store = open(path).await;
    for index in 0..3 {
        let name = session(index);
        for number in 0..40 {
            let event = OutboxEvent {
                session: name.clone(),
                chat: Some(ChatId::try_from(format!("62800000{number:04}@c.us")).unwrap()),
                event: "message".into(),
                key: format!("event{number}"),
                body: Redacted::new("{}".into()),
            };
            Outbox::commit(&store, &name, Vec::new(), vec![event], 1_000)
                .await
                .unwrap();
        }
        let message = RecentMessage {
            id: MessageId::try_from(format!("M{index}")).unwrap(),
            from_me: false,
            at_secs: 100 + index as u64,
        };
        MessageStore::record(&store, &name, &ChatId::try_from(CHAT).unwrap(), &message)
            .await
            .unwrap();
        let key = SendKey {
            key_id: "key".into(),
            session: name,
            key: format!("send{index}"),
        };
        Idempotency::begin(
            &store,
            &key,
            &MessageId::try_from(format!("S{index}")).unwrap(),
            None,
            1_000,
        )
        .await
        .unwrap();
        Idempotency::finish(&store, &key, SendState::Sent)
            .await
            .unwrap();
    }
    for entry in OutboxQueue::due(&store, 2_000, 5).await.unwrap() {
        OutboxQueue::delivered(&store, entry.id, 3_000)
            .await
            .unwrap();
    }
    store
}

fn plan(path: &Path, sql: &str, params: impl Params) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    statement
        .query_map(params, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn assert_no_table_scan(lines: &[String], tables: &[&str]) {
    for line in lines {
        for table in tables {
            let scan = format!("SCAN {table}");
            assert!(
                !line.starts_with(&scan) || line.contains("USING"),
                "{line}\n{lines:#?}"
            );
        }
    }
}

fn names(lines: &[String], index: &str) {
    assert!(
        lines.iter().any(|line| line.contains(index)),
        "{index} is not used:\n{lines:#?}"
    );
}

#[tokio::test]
async fn the_due_poll_reads_chat_heads_from_the_pending_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let _store = seeded(&path).await;
    let lines = plan(&path, OUTBOX_DUE, (2_000_i64, 32_i64, 32_i64, "[]"));
    assert_no_table_scan(&lines, &["outbox", "o"]);
    names(&lines, "outbox_pending_by_chat");
}

#[tokio::test]
async fn compaction_deletes_delivered_rows_through_their_own_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let _store = seeded(&path).await;
    let lines = plan(&path, OUTBOX_DELIVERED_BEFORE, (5_000_i64, 5_000_i64));
    assert_no_table_scan(&lines, &["outbox"]);
    names(&lines, "outbox_delivered");
    let lines = plan(&path, OUTBOX_OLDEST_DELIVERED, [5_000_i64]);
    assert_no_table_scan(&lines, &["outbox"]);
    names(&lines, "outbox_delivered");
}

#[tokio::test]
async fn the_recent_sweep_seeks_the_age_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let _store = seeded(&path).await;
    let lines = plan(&path, RECENT_BEFORE_CURRENT, (200_000_i64, 5_000_i64));
    assert_no_table_scan(&lines, &["recent_messages"]);
    names(&lines, "recent_messages_v2_by_age");
}

#[tokio::test]
async fn the_send_status_lookup_seeks_by_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let _store = seeded(&path).await;
    let lines = plan(&path, SEND_STATUS, ("key", "send1"));
    assert_no_table_scan(&lines, &["sends"]);
    names(&lines, "sends_by_key");
    assert!(
        lines.iter().all(|line| !line.contains("TEMP B-TREE")),
        "{lines:#?}"
    );
}

#[tokio::test]
async fn a_signal_prefix_seeks_the_primary_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let _store = seeded(&path).await;
    for sql in [
        "SELECT key, value FROM signal_state WHERE session = ?1 AND kind = ?2 AND key >= ?3 AND key < ?3 || ?4 ORDER BY key",
        "DELETE FROM signal_state WHERE session = ?1 AND kind = ?2 AND key >= ?3 AND key < ?3 || ?4",
    ] {
        let lines = plan(&path, sql, ("a", "session", "p", "x"));
        assert_no_table_scan(&lines, &["signal_state"]);
        assert!(
            lines.iter().any(|line| line.contains("key>?")),
            "{lines:#?}"
        );
    }
}

#[tokio::test]
async fn the_send_ledger_and_dead_letter_sweeps_seek_their_age_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let _store = seeded(&path).await;
    let lines = plan(&path, SENDS_BEFORE, (200_000_i64, 5_000_i64));
    assert_no_table_scan(&lines, &["sends"]);
    names(&lines, "sends_by_age");
    let lines = plan(&path, DEAD_BEFORE, (200_000_i64, 5_000_i64));
    assert_no_table_scan(&lines, &["dead_letters"]);
    names(&lines, "dead_letters_by_age");
}
