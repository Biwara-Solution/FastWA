use fastwa_core::port::Idempotency;
use fastwa_store::{MasterKey, Store};
use rusqlite::Connection;

#[tokio::test]
async fn the_send_ledger_sweep_deletes_in_chunks_not_in_one_writer_job() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = Store::open(&path).unwrap();
    store.unseal(MasterKey::from_bytes([3; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["alpha"]).await;
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 12000) \
             INSERT INTO sends (session, key_id, key, message_id, state, created_at_ms) \
             SELECT 'alpha', 'k', 'key' || i, 'M' || i, 'sent', i FROM n;",
        )
        .unwrap();
    let before = store.commit_count();

    let removed = Idempotency::sweep(&store, 1_000_000).await.unwrap();

    assert_eq!(removed, 12_000);
    assert!(store.commit_count() - before >= 3);
}
