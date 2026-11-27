use std::path::Path;
use std::sync::Arc;

use fastwa_core::domain::SessionName;
use fastwa_core::port::{SignalState, StateOp, StoreError};
use fastwa_store::{MasterKey, Store};
use fastwa_whatsapp::SessionBackend;
use rusqlite::Connection;
use whatsapp_rust::store::{
    AppSyncStore, DeviceStore, LidPnMappingEntry, MsgSecretEntry, MsgSecretStore, ProtocolStore,
    SignalStore,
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
