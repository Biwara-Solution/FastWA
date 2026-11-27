use std::fs;

use fastwa_core::domain::SessionName;
use fastwa_store::Store;

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn scopes() -> Vec<String> {
    vec!["sessions:read".into(), "messages:send".into()]
}

#[tokio::test]
async fn a_created_key_verifies_with_its_scopes_and_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    let (info, token) = store
        .create_api_key(scopes(), vec![name("alpha")])
        .await
        .unwrap();
    assert_eq!(info.scopes, scopes());
    assert_eq!(
        store.verify_api_key(token.expose()).await.unwrap(),
        Some(info.clone())
    );
    assert_eq!(store.list_api_keys().unwrap(), vec![info]);
}

#[tokio::test]
async fn wrong_malformed_unknown_and_revoked_keys_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    let (info, token) = store.create_api_key(scopes(), vec![]).await.unwrap();
    let (other, other_token) = store.create_api_key(scopes(), vec![]).await.unwrap();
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
        store.create_api_key(scopes(), vec![]).await.unwrap()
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
    let listed = format!("{:?} {:?}", store.list_api_keys().unwrap(), info);
    assert!(!listed.contains(&secret));
    assert!(!format!("{token:?}").contains(&secret));
    drop(store);

    for file in fs::read_dir(dir.path()).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
}
