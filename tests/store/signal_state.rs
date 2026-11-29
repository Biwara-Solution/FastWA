use std::path::Path;
use std::sync::Arc;

use fastwa_core::domain::SessionName;
use fastwa_core::port::{SignalState, StateOp, StoreError};
use fastwa_store::{MasterKey, Store};
use fastwa_whatsapp::SessionBackend;
use rusqlite::Connection;
use whatsapp_rust::store::{
    AppSyncStore, DeviceStore, LidPnMappingEntry, MsgSecretEntry, MsgSecretStore,
    PendingInboundRow, ProtocolStore, SignalStore,
};
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;

const BUDGET: usize = 256 * 1024;
const MARKER: &[u8] = b"signal-marker-628000000000";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn put(kind: &'static str, key: &str, value: &[u8]) -> StateOp {
    StateOp::Put {
        kind,
        key: key.to_owned(),
        value: value.to_vec(),
    }
}

async fn open(path: &Path, budget: usize) -> Store {
    let store = Store::open_with_signal_budget(path, budget).unwrap();
    store.unseal(MasterKey::from_bytes([7; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["alpha", "beta", "gamma"]).await;
    store
}

#[tokio::test]
async fn state_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let alpha = name("alpha");
    let beta = name("beta");
    {
        let store = open(&path, BUDGET).await;
        store
            .apply(
                &alpha,
                vec![put("session", "a@s", b"one"), put("session", "b@s", b"two")],
            )
            .await
            .unwrap();
        store
            .apply(&beta, vec![put("session", "a@s", b"other")])
            .await
            .unwrap();
        store
            .apply(&alpha, vec![put("session", "a@s", b"three")])
            .await
            .unwrap();
    }
    let store = open(&path, BUDGET).await;
    assert_eq!(
        store.get(&alpha, "session", "a@s").await.unwrap(),
        Some(b"three".to_vec())
    );
    assert_eq!(
        store.get(&beta, "session", "a@s").await.unwrap(),
        Some(b"other".to_vec())
    );
    let listed = store.list(&alpha, "session", "").await.unwrap();
    assert_eq!(
        listed,
        [
            ("a@s".to_owned(), b"three".to_vec()),
            ("b@s".to_owned(), b"two".to_vec())
        ]
    );
}

#[tokio::test]
async fn prefix_deletes_single_deletes_and_clear_remove_rows_and_cache_entries() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), BUDGET).await;
    let alpha = name("alpha");
    let beta = name("beta");
    store
        .apply(
            &alpha,
            vec![
                put("mac", "x:1", b"1"),
                put("mac", "x:2", b"2"),
                put("mac", "y:1", b"3"),
            ],
        )
        .await
        .unwrap();
    store
        .apply(&beta, vec![put("mac", "x:1", b"4")])
        .await
        .unwrap();
    store
        .apply(
            &alpha,
            vec![StateOp::DeletePrefix {
                kind: "mac",
                prefix: "x:".into(),
            }],
        )
        .await
        .unwrap();
    assert_eq!(store.get(&alpha, "mac", "x:1").await.unwrap(), None);
    assert_eq!(
        store.get(&alpha, "mac", "y:1").await.unwrap(),
        Some(b"3".to_vec())
    );
    store
        .apply(
            &alpha,
            vec![StateOp::Delete {
                kind: "mac",
                key: "y:1".into(),
            }],
        )
        .await
        .unwrap();
    assert_eq!(store.get(&alpha, "mac", "y:1").await.unwrap(), None);
    store.clear(&beta).await.unwrap();
    assert_eq!(store.get(&beta, "mac", "x:1").await.unwrap(), None);
    assert_eq!(store.list(&beta, "mac", "").await.unwrap(), Vec::new());
}

#[tokio::test]
async fn values_are_sealed_on_disk_and_bound_to_their_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let alpha = name("alpha");
    {
        let store = open(&path, BUDGET).await;
        store
            .apply(&alpha, vec![put("identity", "a@s", MARKER)])
            .await
            .unwrap();
        store
            .apply(&alpha, vec![put("identity", "b@s", b"other")])
            .await
            .unwrap();
    }
    let conn = Connection::open(&path).unwrap();
    let stored: Vec<u8> = conn
        .query_row(
            "SELECT value FROM signal_state WHERE key = 'a@s'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!stored.windows(MARKER.len()).any(|window| window == MARKER));
    conn.execute(
        "UPDATE signal_state SET value = ?1 WHERE key = 'b@s'",
        [&stored],
    )
    .unwrap();
    drop(conn);
    let store = open(&path, BUDGET).await;
    assert!(store.get(&alpha, "identity", "b@s").await.is_err());
}

#[tokio::test]
async fn a_sealed_store_refuses_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    let outcome = store
        .apply(&name("alpha"), vec![put("identity", "a@s", b"x")])
        .await;
    assert!(matches!(outcome, Err(StoreError::Sealed)));
}

#[tokio::test]
async fn the_cache_never_exceeds_its_budget_under_300_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path, BUDGET).await;
    let value = vec![9_u8; 2048];
    for index in 0..300 {
        let session = name(&format!("session-{index:03}"));
        let ops = (0..10)
            .map(|slot| put("session", &format!("peer-{slot}@s"), &value))
            .collect();
        store.apply(&session, ops).await.unwrap();
        assert!(store.signal_cache_bytes() <= BUDGET);
    }
    for index in 0..300 {
        let session = name(&format!("session-{index:03}"));
        for slot in 0..10 {
            let found = store
                .get(&session, "session", &format!("peer-{slot}@s"))
                .await
                .unwrap();
            assert_eq!(found.as_deref(), Some(value.as_slice()));
            assert!(store.signal_cache_bytes() <= BUDGET);
        }
    }
    assert!(store.signal_cache_bytes() > 0);
}

#[tokio::test]
async fn a_value_larger_than_the_budget_is_stored_but_never_cached() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), 1024).await;
    let alpha = name("alpha");
    let big = vec![1_u8; 4096];
    store
        .apply(&alpha, vec![put("session", "a@s", &big)])
        .await
        .unwrap();
    assert_eq!(store.signal_cache_bytes(), 0);
    assert_eq!(
        store.get(&alpha, "session", "a@s").await.unwrap(),
        Some(big)
    );
    assert_eq!(store.signal_cache_bytes(), 0);
}

fn mac() -> AppStateMutationMAC {
    AppStateMutationMAC {
        index_mac: vec![1, 2],
        value_mac: vec![3, 4],
    }
}

fn own_chat() -> whatsapp_rust::Jid {
    "628000000001@s.whatsapp.net".parse().unwrap()
}

async fn seed(backend: &SessionBackend) {
    assert!(!backend.exists().await.unwrap());
    backend.create().await.unwrap();
    backend.put_identity("a@s", [5; 32]).await.unwrap();
    backend.put_session("a@s", b"record").await.unwrap();
    backend.store_prekey(3, b"p3", false).await.unwrap();
    backend.store_prekey(12, b"p12", false).await.unwrap();
    backend.store_signed_prekey(1, b"signed").await.unwrap();
    backend
        .put_mutation_macs("regular", 1, &[mac()])
        .await
        .unwrap();
    let mapping = LidPnMappingEntry {
        lid: "100".into(),
        phone_number: "628000000001".into(),
        created_at: 1,
        updated_at: 1,
        learning_source: "usync".into(),
    };
    backend.put_lid_mapping(&mapping).await.unwrap();
    let secret = MsgSecretEntry::new(&own_chat(), &own_chat(), "3EB0", [8; 32], 0, 77);
    backend.put_msg_secrets(vec![secret]).await.unwrap();
    backend
        .store_sent_message(own_chat().to_string().as_str(), "3EB1", b"payload")
        .await
        .unwrap();
}

#[tokio::test]
async fn the_library_backend_keeps_its_state_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let alpha = name("alpha");
    seed(&SessionBackend::new(
        Arc::new(open(&path, BUDGET).await),
        alpha.clone(),
    ))
    .await;
    let backend = SessionBackend::new(Arc::new(open(&path, BUDGET).await), alpha);
    let chat = own_chat().to_string();
    assert!(backend.exists().await.unwrap());
    assert!(backend.load().await.unwrap().is_some());
    assert_eq!(backend.load_identity("a@s").await.unwrap(), Some([5; 32]));
    assert_eq!(
        backend.get_session("a@s").await.unwrap().as_deref(),
        Some(b"record".as_slice())
    );
    assert_eq!(backend.get_max_prekey_id().await.unwrap(), 12);
    assert_eq!(backend.load_all_signed_prekeys().await.unwrap().len(), 1);
    assert_eq!(
        backend.get_mutation_mac("regular", &[1, 2]).await.unwrap(),
        Some(vec![3, 4])
    );
    backend.clear_mutation_macs("regular").await.unwrap();
    assert_eq!(
        backend.get_mutation_mac("regular", &[1, 2]).await.unwrap(),
        None
    );
    let mapped = backend.get_pn_mapping("628000000001").await.unwrap();
    assert_eq!(mapped.map(|entry| entry.lid), Some("100".to_owned()));
    let secret = backend.get_msg_secret_with_ts(&chat, &chat, "3EB0").await;
    assert_eq!(secret.unwrap(), Some((vec![8; 32], 77)));
    let taken = backend.take_sent_message(&chat, "3EB1").await.unwrap();
    assert_eq!(taken, Some(b"payload".to_vec()));
    assert_eq!(
        backend.take_sent_message(&chat, "3EB1").await.unwrap(),
        None
    );
}

const SENT_CAP: usize = 4096;
const SEPARATOR: char = '\u{1f}';

fn sent_row(stamp: i64) -> Vec<u8> {
    let mut row = stamp.to_be_bytes().to_vec();
    row.extend(b"payload");
    row
}

#[tokio::test]
async fn expired_pending_inbound_rows_are_swept_and_fresh_ones_stay_readable() {
    let dir = tempfile::tempdir().unwrap();
    let backend = SessionBackend::new(
        Arc::new(open(&dir.path().join("fastwa.db"), BUDGET).await),
        name("alpha"),
    );
    backend
        .store_pending_inbound("c@s", "s@s", "single", b"decrypted one")
        .await
        .unwrap();
    backend
        .store_pending_inbound_batch(&[PendingInboundRow {
            chat: "c@s",
            sender: "s@s",
            id: "batched",
            message: b"decrypted two",
        }])
        .await
        .unwrap();

    assert_eq!(backend.delete_expired_pending_inbound(1).await.unwrap(), 0);
    assert_eq!(
        backend
            .get_pending_inbound("c@s", "s@s", "single")
            .await
            .unwrap(),
        Some(b"decrypted one".to_vec())
    );
    assert_eq!(
        backend
            .get_pending_inbound("c@s", "s@s", "batched")
            .await
            .unwrap(),
        Some(b"decrypted two".to_vec())
    );

    let swept = backend
        .delete_expired_pending_inbound(i64::MAX)
        .await
        .unwrap();
    assert_eq!(swept, 2);
    assert_eq!(
        backend
            .get_pending_inbound("c@s", "s@s", "single")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn sent_messages_are_capped_per_session_and_the_oldest_go_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(open(&dir.path().join("fastwa.db"), BUDGET).await);
    let backend = SessionBackend::new(store.clone(), name("alpha"));
    let seeded: Vec<StateOp> = (1..=SENT_CAP)
        .map(|n| StateOp::Put {
            kind: "sent_message",
            key: format!("chat{SEPARATOR}m{n}"),
            value: sent_row(i64::try_from(n).unwrap()),
        })
        .collect();
    store.apply(&name("alpha"), seeded).await.unwrap();

    backend
        .store_sent_message("chat", "fresh", b"payload")
        .await
        .unwrap();

    let held = store
        .list(&name("alpha"), "sent_message", "")
        .await
        .unwrap();
    assert_eq!(held.len(), SENT_CAP * 3 / 4 + 1);
    assert_eq!(backend.take_sent_message("chat", "m1").await.unwrap(), None);
    assert!(
        backend
            .take_sent_message("chat", "fresh")
            .await
            .unwrap()
            .is_some()
    );
    let newest = format!("m{SENT_CAP}");
    assert!(
        backend
            .take_sent_message("chat", &newest)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn the_migration_drops_pending_inbound_rows_written_before_the_timestamp_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let alpha = name("alpha");
    {
        let store = open(&path, BUDGET).await;
        store
            .apply(
                &alpha,
                vec![
                    put("pending_inbound", "c@s\u{1f}s@s\u{1f}legacy", b"unstamped"),
                    put("sent_message", "c@s\u{1f}kept", &sent_row(5)),
                ],
            )
            .await
            .unwrap();
    }
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 14)
        .unwrap();

    let store = open(&path, BUDGET).await;

    assert_eq!(
        store
            .get(&alpha, "pending_inbound", "c@s\u{1f}s@s\u{1f}legacy")
            .await
            .unwrap(),
        None
    );
    assert!(
        store
            .get(&alpha, "sent_message", "c@s\u{1f}kept")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn clear_removes_a_linked_sessions_worth_of_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), BUDGET).await;
    let canary = name("canary1");
    for chunk in 0..20_usize {
        let ops = (0..100_usize)
            .map(|n| {
                let key = format!("{chunk}:{n}@s.whatsapp.net");
                put("session", &key, &vec![7; 1 + (chunk * 100 + n) % 6000])
            })
            .collect();
        store.apply(&canary, ops).await.unwrap();
    }
    store.clear(&canary).await.unwrap();
    assert_eq!(
        store.list(&canary, "session", "").await.unwrap(),
        Vec::new()
    );
}

#[tokio::test]
async fn sqlite_scratch_space_stays_in_memory_for_a_read_only_root_filesystem() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), BUDGET).await;
    let temp_store: i64 = store
        .write(|conn| Ok(conn.query_row("PRAGMA temp_store", [], |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(temp_store, 2);
}

#[tokio::test]
async fn a_fill_that_races_a_write_never_serves_the_old_value() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(open(&dir.path().join("fastwa.db"), BUDGET).await);
    let alpha = name("alpha");
    store
        .apply(&alpha, vec![put("session", "a@s", b"v0")])
        .await
        .unwrap();
    for round in 1..=100_u32 {
        let value = format!("v{round}");
        let reader = {
            let (store, alpha) = (store.clone(), alpha.clone());
            tokio::spawn(async move { store.get(&alpha, "session", "a@s").await })
        };
        store
            .apply(&alpha, vec![put("session", "a@s", value.as_bytes())])
            .await
            .unwrap();
        reader.await.unwrap().unwrap();
        assert_eq!(
            store.get(&alpha, "session", "a@s").await.unwrap(),
            Some(value.into_bytes())
        );
    }
}

#[tokio::test]
async fn write_mostly_kinds_do_not_evict_a_cached_session_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), 64 * 1024).await;
    let alpha = name("alpha");
    store
        .apply(&alpha, vec![put("session", "a@s", b"record")])
        .await
        .unwrap();
    for number in 0..400 {
        store
            .apply(
                &alpha,
                vec![put("sent_message", &format!("m{number}"), &[7_u8; 400])],
            )
            .await
            .unwrap();
    }
    let hits = store.signal_cache_stats().hits;

    store.get(&alpha, "session", "a@s").await.unwrap();

    assert_eq!(store.signal_cache_stats().hits, hits + 1);
}

#[tokio::test]
async fn a_cancelled_apply_still_leaves_the_cache_agreeing_with_the_commit() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), BUDGET).await;
    let alpha = name("alpha");
    store
        .apply(&alpha, vec![put("session", "a@s", b"old")])
        .await
        .unwrap();
    let write = store.apply(&alpha, vec![put("session", "a@s", b"new")]);
    tokio::select! {
        biased;
        () = tokio::task::yield_now() => {}
        _ = write => {}
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert_eq!(
        store.get(&alpha, "session", "a@s").await.unwrap(),
        Some(b"new".to_vec())
    );
}

#[tokio::test]
async fn a_prefix_delete_removes_only_its_prefix_and_the_database_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db"), BUDGET).await;
    let alpha = name("alpha");
    let mut ops = vec![put("sender_key_device", "g1\u{1f}a", b"1")];
    ops.push(put("sender_key_device", "g1\u{1f}b", b"2"));
    ops.push(put("sender_key_device", "g10\u{1f}a", b"3"));
    store.apply(&alpha, ops).await.unwrap();

    store
        .apply(
            &alpha,
            vec![StateOp::DeletePrefix {
                kind: "sender_key_device",
                prefix: "g1\u{1f}".to_owned(),
            }],
        )
        .await
        .unwrap();

    let left = store.list(&alpha, "sender_key_device", "").await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, "g10\u{1f}a");
}
