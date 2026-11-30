use std::path::{Path, PathBuf};

use fastwa_store::{Error, MasterKey, Store};

const SECRET: &[u8] = b"hmac-key-for-628000000000";

fn master(fill: u8) -> MasterKey {
    MasterKey::from_bytes([fill; 32])
}

fn db_path(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("fastwa.db")
}

async fn unsealed(path: &Path, key: u8) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(master(key)).await.unwrap();
    store
}

#[tokio::test]
async fn a_new_store_is_sealed_and_every_secret_operation_fails() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&db_path(&dir)).unwrap();
    assert!(store.is_sealed());
    assert!(matches!(
        store.seal_secret("sessions.hmac", "main", SECRET),
        Err(Error::Sealed)
    ));
    assert!(matches!(
        store.open_secret("sessions.hmac", "main", &[0; 40]),
        Err(Error::Sealed)
    ));
    assert!(matches!(
        store.rotate_master_key(master(2)).await,
        Err(Error::Sealed)
    ));
}

#[tokio::test]
async fn sealed_bytes_round_trip_and_hide_the_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let store = unsealed(&db_path(&dir), 1).await;
    let sealed = store.seal_secret("sessions.hmac", "main", SECRET).unwrap();
    assert!(!sealed.windows(SECRET.len()).any(|w| w == SECRET));
    assert_eq!(
        &*store.open_secret("sessions.hmac", "main", &sealed).unwrap(),
        SECRET
    );
    let again = store.seal_secret("sessions.hmac", "main", SECRET).unwrap();
    assert_ne!(sealed, again);
}

#[tokio::test]
async fn a_reopened_store_is_sealed_until_the_right_key_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let sealed = {
        let store = unsealed(&path, 1).await;
        store.seal_secret("sessions.hmac", "main", SECRET).unwrap()
    };
    let store = Store::open(&path).unwrap();
    assert!(matches!(
        store.unseal(master(9)).await,
        Err(Error::WrongMasterKey)
    ));
    assert!(store.is_sealed());
    assert!(matches!(
        store.open_secret("sessions.hmac", "main", &sealed),
        Err(Error::Sealed)
    ));
    store.unseal(master(1)).await.unwrap();
    assert_eq!(
        &*store.open_secret("sessions.hmac", "main", &sealed).unwrap(),
        SECRET
    );
}

#[tokio::test]
async fn a_value_moved_to_another_row_or_column_fails_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let store = unsealed(&db_path(&dir), 1).await;
    let sealed = store.seal_secret("sessions.hmac", "main", SECRET).unwrap();
    assert!(matches!(
        store.open_secret("sessions.hmac", "other", &sealed),
        Err(Error::Tampered)
    ));
    assert!(matches!(
        store.open_secret("sessions.proxy", "main", &sealed),
        Err(Error::Tampered)
    ));
    let mut altered = sealed.clone();
    let last = altered.len() - 1;
    altered[last] ^= 1;
    assert!(matches!(
        store.open_secret("sessions.hmac", "main", &altered),
        Err(Error::Tampered)
    ));
    assert!(matches!(
        store.open_secret("sessions.hmac", "main", &sealed[..5]),
        Err(Error::Tampered)
    ));
}

#[tokio::test]
async fn rotating_the_master_key_keeps_every_row_readable() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let rows: Vec<(String, Vec<u8>)> = {
        let store = unsealed(&path, 1).await;
        let rows = (0..5)
            .map(|n| {
                let id = format!("row{n}");
                let sealed = store.seal_secret("sessions.hmac", &id, SECRET).unwrap();
                (id, sealed)
            })
            .collect();
        store.rotate_master_key(master(2)).await.unwrap();
        rows
    };
    let store = Store::open(&path).unwrap();
    assert!(matches!(
        store.unseal(master(1)).await,
        Err(Error::WrongMasterKey)
    ));
    store.unseal(master(2)).await.unwrap();
    for (id, sealed) in rows {
        assert_eq!(
            &*store.open_secret("sessions.hmac", &id, &sealed).unwrap(),
            SECRET
        );
    }
}

#[tokio::test]
async fn a_missing_wrapped_key_with_sealed_rows_is_corruption_and_mints_nothing() {
    use fastwa_core::domain::SessionName;
    use fastwa_core::port::{SignalState, StateOp};

    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    {
        let store = unsealed(&path, 1).await;
        fastwa_tests::seed::sessions(&store, &["alpha"]).await;
        let name = SessionName::try_from("alpha").unwrap();
        store
            .apply(
                &name,
                vec![StateOp::Put {
                    kind: "device",
                    key: "main".into(),
                    value: b"identity".to_vec(),
                }],
            )
            .await
            .unwrap();
    }
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("DELETE FROM meta WHERE key = 'wrapped_data_key'", [])
        .unwrap();
    let store = Store::open(&path).unwrap();
    assert!(matches!(
        store.unseal(master(1)).await,
        Err(Error::StoreCorrupt(_))
    ));
    assert!(store.is_sealed());

    let empty = tempfile::tempdir().unwrap();
    let fresh = Store::open(&db_path(&empty)).unwrap();
    fresh.unseal(master(1)).await.unwrap();
}
