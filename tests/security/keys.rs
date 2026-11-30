use std::fs;
use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::SessionName;
use fastwa_store::{Error, NewKey, Store};
use fastwa_tests::fakes::FakeClock;

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn scopes() -> Vec<String> {
    vec!["sessions:read".into(), "messages:send".into()]
}

fn grant(sessions: Vec<SessionName>) -> NewKey {
    NewKey {
        scopes: scopes(),
        sessions,
        ..NewKey::default()
    }
}

fn open_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    (dir, store)
}

fn open_store_on_a_fake_clock() -> (tempfile::TempDir, Store, Arc<FakeClock>) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::new(1_800_000_000_000));
    let store = Store::open(&dir.path().join("fastwa.db"))
        .unwrap()
        .with_clock(clock.clone());
    (dir, store, clock)
}

#[tokio::test]
async fn a_key_keeps_its_limits() {
    let (_dir, store) = open_store();
    fastwa_tests::seed::sessions(&store, &["alpha"]).await;
    let (info, token) = store
        .create_api_key(NewKey {
            recipients: vec!["628000000001".into()],
            daily_send_cap: Some(5),
            ..grant(vec![name("alpha")])
        })
        .await
        .unwrap();
    assert_eq!(info.recipients, vec!["628000000001".to_owned()]);
    assert_eq!(info.daily_send_cap, Some(5));
    assert_eq!(
        store.verify_api_key(token.expose()).await.unwrap(),
        Some(info)
    );
}

#[tokio::test]
async fn a_key_naming_a_session_that_does_not_exist_is_refused_and_leaves_no_key() {
    let (_dir, store) = open_store();
    let refused = store.create_api_key(grant(vec![name("ghost")])).await;
    assert!(matches!(refused, Err(Error::NoSuchSession)));
    assert_eq!(store.list_api_keys().await.unwrap(), Vec::new());
}

#[tokio::test]
async fn a_rotated_key_keeps_the_old_secret_for_the_overlap_only() {
    let (_dir, store, clock) = open_store_on_a_fake_clock();
    let (info, old) = store.create_api_key(grant(vec![])).await.unwrap();
    let new = store
        .rotate_api_key(&info.id, None, 2)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(old.expose(), new.expose());
    assert_eq!(
        new.expose().split_once('.').unwrap().0,
        format!("fwk_{}", info.id)
    );
    let during_old = store.verify_api_key(old.expose()).await.unwrap().unwrap();
    assert!(during_old.previous_until.is_some());
    assert!(store.verify_api_key(new.expose()).await.unwrap().is_some());

    clock.advance(Duration::from_secs(1));
    assert!(store.verify_api_key(old.expose()).await.unwrap().is_some());
    clock.advance(Duration::from_secs(2));
    assert_eq!(store.verify_api_key(old.expose()).await.unwrap(), None);
    let after_new = store.verify_api_key(new.expose()).await.unwrap().unwrap();
    assert_eq!(after_new.previous_until, None);
}

#[tokio::test]
async fn a_rotation_without_overlap_cuts_the_old_secret_at_once() {
    let (_dir, store) = open_store();
    let (info, old) = store.create_api_key(grant(vec![])).await.unwrap();
    let new = store
        .rotate_api_key(&info.id, None, 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(store.verify_api_key(old.expose()).await.unwrap(), None);
    assert!(store.verify_api_key(new.expose()).await.unwrap().is_some());
    assert!(
        store
            .rotate_api_key("0000000000000000", None, 0)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_daily_cap_counts_per_key_and_refuses_the_next_send() {
    let (_dir, store) = open_store();
    let (first, _) = store.create_api_key(grant(vec![])).await.unwrap();
    let (second, _) = store.create_api_key(grant(vec![])).await.unwrap();
    store.reserve_send(&first.id, 2).await.unwrap();
    store.reserve_send(&first.id, 2).await.unwrap();
    let refused = store.reserve_send(&first.id, 2).await.unwrap_err();
    assert!(matches!(
        refused,
        Error::SendCapReached { retry_after_secs } if (1..=86_400).contains(&retry_after_secs)
    ));
    store.reserve_send(&second.id, 2).await.unwrap();
}

#[tokio::test]
async fn the_daily_cap_resets_when_the_day_rolls_over() {
    let (_dir, store, clock) = open_store_on_a_fake_clock();
    let (key, _) = store.create_api_key(grant(vec![])).await.unwrap();
    store.reserve_send(&key.id, 1).await.unwrap();
    let Error::SendCapReached { retry_after_secs } =
        store.reserve_send(&key.id, 1).await.unwrap_err()
    else {
        panic!("the second send was not refused");
    };
    assert_eq!(store.sent_today(&key.id).await.unwrap(), 1);
    clock.advance(Duration::from_secs(retry_after_secs));
    store.reserve_send(&key.id, 1).await.unwrap();
    assert_eq!(store.sent_today(&key.id).await.unwrap(), 1);
}

#[tokio::test]
async fn a_created_key_verifies_with_its_scopes_and_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    fastwa_tests::seed::sessions(&store, &["alpha"]).await;
    let (info, token) = store
        .create_api_key(grant(vec![name("alpha")]))
        .await
        .unwrap();
    assert_eq!(info.scopes, scopes());
    assert_eq!(
        store.verify_api_key(token.expose()).await.unwrap(),
        Some(info.clone())
    );
    assert_eq!(store.list_api_keys().await.unwrap(), vec![info]);
}

#[tokio::test]
async fn wrong_malformed_unknown_and_revoked_keys_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    let (info, token) = store.create_api_key(grant(vec![])).await.unwrap();
    let (other, other_token) = store.create_api_key(grant(vec![])).await.unwrap();
    assert_ne!(info.id, other.id);

    let (id_part, secret_part) = token.expose().split_once('.').unwrap();
    let (_, other_secret) = other_token.expose().split_once('.').unwrap();
    let wrong_secret = format!("{id_part}.{other_secret}");
    let unknown_id = format!("fwk_{}.{secret_part}", "0".repeat(16));
    for bad in [
        wrong_secret.as_str(),
        unknown_id.as_str(),
        "",
        "fwk_",
        "fwk_.",
        secret_part,
        id_part,
        &token.expose().to_uppercase(),
        &format!("{}x", token.expose()),
    ] {
        assert_eq!(store.verify_api_key(bad).await.unwrap(), None, "{bad}");
    }

    assert!(store.revoke_api_key(&info.id).await.unwrap());
    assert!(!store.revoke_api_key(&info.id).await.unwrap());
    assert_eq!(store.verify_api_key(token.expose()).await.unwrap(), None);
    assert!(
        store
            .verify_api_key(other_token.expose())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_key_is_never_readable_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let (info, token) = {
        let store = Store::open(&path).unwrap();
        store.create_api_key(grant(vec![])).await.unwrap()
    };
    let secret = token.expose().split_once('.').unwrap().1.to_owned();

    let store = Store::open(&path).unwrap();
    assert!(
        store
            .verify_api_key(token.expose())
            .await
            .unwrap()
            .is_some()
    );
    let listed = format!("{:?} {:?}", store.list_api_keys().await.unwrap(), info);
    assert!(!listed.contains(&secret));
    assert!(!format!("{token:?}").contains(&secret));
    drop(store);

    for file in fs::read_dir(dir.path()).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
}
