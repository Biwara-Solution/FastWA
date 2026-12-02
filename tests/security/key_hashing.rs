use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use fastwa_core::port::Redacted;
use fastwa_server::auth::AuthState;
use fastwa_store::{ApiKeyInfo, Store};
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig};
use tower::ServiceExt;

#[tokio::test]
async fn no_key_check_runs_argon2_so_a_burst_is_never_refused_as_busy() {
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
    assert!(results.iter().all(|result| matches!(result, Ok(None))));

    let right = futures_util::future::join_all(
        (0..32).map(|_| async { store.verify_api_key(admin.expose()).await }),
    )
    .await;
    assert!(right.iter().all(|result| matches!(result, Ok(Some(_)))));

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
        .uri("/api/v1/server/version")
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
        session_prefix: None,
    };
    let began = auth.generation();
    auth.forget(&info.id);
    auth.remember("fwk_old", &info, began);
    assert_eq!(auth.verified("fwk_old"), None);

    auth.remember("fwk_new", &info, auth.generation());
    assert_eq!(auth.verified("fwk_new"), Some(info));
}

#[test]
fn the_failed_peer_map_never_grows_past_its_cap() {
    let auth = AuthState::new(100, 200);
    for number in 0..5_000_u32 {
        let peer = std::net::IpAddr::from(std::net::Ipv4Addr::from(number + 1));
        auth.record_failure(peer);
    }
    assert!(auth.tracked_peers() <= 4096, "{}", auth.tracked_peers());
}

#[test]
fn one_sessions_send_budget_does_not_drain_another_sessions() {
    let auth = AuthState::new(100, 200).with_send_limit(1, 3);
    for _ in 0..3 {
        assert!(auth.take_send_token("key", "alpha").is_ok());
    }
    assert!(auth.take_send_token("key", "alpha").is_err());
    assert!(auth.take_send_token("key", "beta").is_ok());
    assert!(auth.take_send_token("other", "alpha").is_ok());
}
