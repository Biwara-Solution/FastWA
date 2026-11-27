use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use fastwa_core::port::Redacted;
use fastwa_server::auth::AuthState;
use fastwa_store::{ApiKeyInfo, Error, Store};
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig};
use tower::ServiceExt;

#[tokio::test]
async fn garbage_keys_share_a_small_argon2_budget_and_scoped_keys_use_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    let admin = Redacted::new("a".repeat(64));
    store.bootstrap_admin_key(&admin).await.unwrap();

    let garbage: Vec<String> = (0..32).map(|i| format!("garbage-{i}")).collect();
    let results = futures_util::future::join_all(
        garbage
            .iter()
            .map(|token| async { store.verify_api_key(token).await }),
    )
    .await;
    let busy = results
        .iter()
        .filter(|result| matches!(result, Err(Error::VerifyBusy)))
        .count();
    let refused = results
        .iter()
        .filter(|result| matches!(result, Ok(None)))
        .count();
    assert!(busy >= 16, "{busy} of 32 refused as busy");
    assert!(refused >= 1);
    assert_eq!(busy + refused, 32);

    let lookalikes: Vec<String> = (0..64).map(|i| format!("fwk_{i:016x}.{i:064x}")).collect();
    let results = futures_util::future::join_all(
        lookalikes
            .iter()
            .map(|token| async { store.verify_api_key(token).await }),
    )
    .await;
    assert!(results.iter().all(|result| matches!(result, Ok(None))));
    assert!(
        store
            .verify_api_key(admin.expose())
            .await
            .unwrap()
            .is_some()
    );
}

async fn status_from(rig: &Rig, peer: [u8; 4], key: &str) -> StatusCode {
    let mut request = Request::builder()
        .uri("/api/server/version")
        .header("X-Api-Key", key)
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((peer, 40000))));
    rig.router.clone().oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn a_peer_that_keeps_failing_is_limited_before_any_hash_runs() {
    let rig = rig(false).await;
    for attempt in 0..10 {
        assert_eq!(
            status_from(&rig, [10, 0, 0, 1], &format!("bad-{attempt}")).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        status_from(&rig, [10, 0, 0, 1], "bad-again").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        status_from(&rig, [10, 0, 0, 1], ADMIN_KEY).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        status_from(&rig, [10, 0, 0, 2], ADMIN_KEY).await,
        StatusCode::OK
    );
}

#[test]
fn a_check_that_began_before_a_revoke_is_not_remembered_after_it() {
    let auth = AuthState::new(100, 200);
    let info = ApiKeyInfo {
        id: "0123456789abcdef".to_owned(),
        scopes: vec!["server:read".to_owned()],
        sessions: Vec::new(),
        recipients: Vec::new(),
        daily_send_cap: None,
        previous_until: None,
    };
    let began = auth.generation();
    auth.forget(&info.id);
    auth.remember("fwk_old", &info, began);
    assert_eq!(auth.verified("fwk_old"), None);

    auth.remember("fwk_new", &info, auth.generation());
    assert_eq!(auth.verified("fwk_new"), Some(info));
}
