use std::fs;
use std::path::Path;

use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::port::{FailureReason, Me, Redacted, SessionRecord, SessionStore};
use fastwa_store::{Error, MasterKey, SessionNetwork, Store};
use rusqlite::Connection;

const HMAC_KEY: &str = "whsec-for-628000000000";
const PROXY: &str = "socks5://user:proxy-password@proxy.test:1080";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn record(text: &str, status: SessionStatus) -> SessionRecord {
    SessionRecord {
        name: name(text),
        status,
        config: format!(r#"{{"name":"{text}"}}"#),
    }
}

fn network() -> SessionNetwork {
    SessionNetwork {
        proxy: Some(Redacted::new(PROXY.into())),
        webhook_url: Some("https://hooks.test/wa".into()),
        webhook_hmac_key: Some(Redacted::new(HMAC_KEY.into())),
        webhook_hmac_previous: None,
    }
}

async fn unsealed(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(MasterKey::from_bytes([7; 32])).await.unwrap();
    store
}

#[tokio::test]
async fn session_rows_round_trip_through_the_port() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    assert_eq!(store.get(&name("alpha")).await.unwrap(), None);
    store
        .put(&record("beta", SessionStatus::Stopped))
        .await
        .unwrap();
    store
        .put(&record("alpha", SessionStatus::Working))
        .await
        .unwrap();
    assert_eq!(
        store.get(&name("alpha")).await.unwrap(),
        Some(record("alpha", SessionStatus::Working))
    );
    let listed = store.list().await.unwrap();
    assert_eq!(
        listed.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["alpha", "beta"]
    );
    store
        .set_status(&name("beta"), SessionStatus::ScanQrCode)
        .await
        .unwrap();
    assert_eq!(
        store.get(&name("beta")).await.unwrap().unwrap().status,
        SessionStatus::ScanQrCode
    );
    store.delete(&name("alpha")).await.unwrap();
    assert_eq!(store.get(&name("alpha")).await.unwrap(), None);
    assert!(
        store
            .set_status(&name("alpha"), SessionStatus::Working)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn rows_survive_a_reopen_and_a_put_keeps_the_network_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    {
        let store = unsealed(&path).await;
        store
            .put(&record("alpha", SessionStatus::Stopped))
            .await
            .unwrap();
        store
            .set_session_network(&name("alpha"), &network())
            .await
            .unwrap();
        store
            .put(&record("alpha", SessionStatus::Working))
            .await
            .unwrap();
    }
    let store = unsealed(&path).await;
    assert_eq!(
        store.get(&name("alpha")).await.unwrap().unwrap().status,
        SessionStatus::Working
    );
    assert_eq!(
        store.session_network(&name("alpha")).unwrap(),
        Some(network())
    );
    assert_eq!(store.session_network(&name("missing")).unwrap(), None);
}

#[tokio::test]
async fn network_secrets_need_the_master_key_and_never_hit_the_disk_in_clear() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = Store::open(&path).unwrap();
    store
        .put(&record("alpha", SessionStatus::Stopped))
        .await
        .unwrap();
    assert!(matches!(
        store.set_session_network(&name("alpha"), &network()).await,
        Err(Error::Sealed)
    ));
    store.unseal(MasterKey::from_bytes([7; 32])).await.unwrap();
    store
        .set_session_network(&name("alpha"), &network())
        .await
        .unwrap();
    drop(store);
    let sealed_again = Store::open(&path).unwrap();
    assert!(matches!(
        sealed_again.session_network(&name("alpha")),
        Err(Error::Sealed)
    ));
    drop(sealed_again);
    for file in fs::read_dir(dir.path()).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        for secret in [HMAC_KEY, PROXY] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }
}

#[tokio::test]
async fn a_secret_copied_to_another_session_row_fails_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = unsealed(&path).await;
    for text in ["alpha", "beta"] {
        store
            .put(&record(text, SessionStatus::Stopped))
            .await
            .unwrap();
        store
            .set_session_network(&name(text), &network())
            .await
            .unwrap();
    }
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE sessions SET webhook_hmac_key = \
             (SELECT webhook_hmac_key FROM sessions WHERE name = 'alpha') WHERE name = 'beta'",
            [],
        )
        .unwrap();
    assert!(store.session_network(&name("alpha")).is_ok());
    assert!(matches!(
        store.session_network(&name("beta")),
        Err(Error::Tampered)
    ));
}

fn me() -> Me {
    Me {
        id: ChatId::try_from("628000000001@c.us").unwrap(),
        push_name: Redacted::new("Toko Contoh".into()),
    }
}

#[tokio::test]
async fn me_and_reason_are_sealed_and_survive_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    {
        let store = Store::open(&path).unwrap();
        store
            .put(&record("alpha", SessionStatus::Failed))
            .await
            .unwrap();
        assert_eq!(store.identity(&name("alpha")).await.unwrap(), (None, None));
        assert!(store.set_me(&name("alpha"), Some(&me())).await.is_err());
        assert!(
            store
                .set_reason(&name("alpha"), Some(FailureReason::Banned))
                .await
                .is_err()
        );
        store.unseal(MasterKey::from_bytes([7; 32])).await.unwrap();
        store.set_me(&name("alpha"), Some(&me())).await.unwrap();
        store
            .set_reason(&name("alpha"), Some(FailureReason::Banned))
            .await
            .unwrap();
        assert!(store.set_me(&name("missing"), Some(&me())).await.is_err());
    }
    for file in fs::read_dir(dir.path()).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        for secret in ["Toko Contoh", "628000000001", "banned"] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }
    let store = unsealed(&path).await;
    assert_eq!(
        store.identity(&name("alpha")).await.unwrap(),
        (Some(me()), Some(FailureReason::Banned))
    );
    store
        .put(&record("alpha", SessionStatus::Working))
        .await
        .unwrap();
    assert_eq!(
        store.identity(&name("alpha")).await.unwrap(),
        (Some(me()), Some(FailureReason::Banned))
    );
    store.set_me(&name("alpha"), None).await.unwrap();
    store.set_reason(&name("alpha"), None).await.unwrap();
    assert_eq!(store.identity(&name("alpha")).await.unwrap(), (None, None));
}

#[tokio::test]
async fn set_config_changes_the_config_and_leaves_the_status_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    store
        .put(&record("alpha", SessionStatus::Stopped))
        .await
        .unwrap();
    store
        .set_status(&name("alpha"), SessionStatus::Working)
        .await
        .unwrap();
    store
        .set_config(&name("alpha"), r#"{"metadata":{"org":"1"}}"#)
        .await
        .unwrap();
    let stored = store.get(&name("alpha")).await.unwrap().unwrap();
    assert_eq!(stored.status, SessionStatus::Working);
    assert_eq!(stored.config, r#"{"metadata":{"org":"1"}}"#);
    assert!(store.set_config(&name("missing"), "{}").await.is_err());
}
