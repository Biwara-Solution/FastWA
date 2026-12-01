use std::fs;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use fastwa_server::AppState;
use fastwa_store::NewKey;
use fastwa_tests::fakes::FakeClock;
use fastwa_tests::rig::{ADMIN_KEY, MASTER_KEY_HEX, Rig, config, rig, rig_with};
use serde_json::json;

const VERSION: &str = "/api/v1/server/version";
const UNSEAL: &str = "/api/v1/unseal";
const OTHER_MASTER_KEY_HEX: &str =
    "0202020202020202020202020202020202020202020202020202020202020202";

async fn status_with(rig: &Rig, path: &str, key: Option<&str>) -> StatusCode {
    rig.send(Method::GET, path, key, Vec::new()).await.status
}

async fn unseal_with(rig: &Rig, body: Vec<u8>) -> StatusCode {
    rig.send(Method::POST, UNSEAL, Some(ADMIN_KEY), body)
        .await
        .status
}

fn unseal_body(master_key: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"masterKey": master_key})).unwrap()
}

#[tokio::test]
async fn no_key_wrong_key_and_right_key() {
    let rig = rig(false).await;
    let missing = rig.send(Method::GET, VERSION, None, Vec::new()).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        missing.body,
        json!({"statusCode": 401, "message": "Unauthorized", "error": "Unauthorized"})
    );
    let wrong_hex = ADMIN_KEY.replace('5', "6");
    for wrong in ["", "nope", wrong_hex.as_str(), "fwk_x.y"] {
        assert_eq!(
            status_with(&rig, VERSION, Some(wrong)).await,
            StatusCode::UNAUTHORIZED,
            "{wrong}"
        );
    }
    assert_eq!(
        status_with(&rig, VERSION, Some(ADMIN_KEY)).await,
        StatusCode::OK
    );
    assert_eq!(
        status_with(&rig, "/no/such/route", None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_with(&rig, "/no/such/route", Some(ADMIN_KEY)).await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn ping_healthz_and_readyz_need_no_key() {
    let rig = rig(true).await;
    assert_eq!(status_with(&rig, "/ping", None).await, StatusCode::OK);
    assert_eq!(status_with(&rig, "/healthz", None).await, StatusCode::OK);
    assert_eq!(
        status_with(&rig, "/readyz", None).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn a_scoped_key_reaches_only_the_routes_of_its_scopes() {
    let rig = rig(false).await;
    let (_, token) = rig
        .store
        .create_api_key(NewKey {
            scopes: vec!["sessions:read".into()],
            ..NewKey::default()
        })
        .await
        .unwrap();
    assert_eq!(
        status_with(&rig, VERSION, Some(token.expose())).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status_with(&rig, "/api/v1/sessions", Some(token.expose())).await,
        StatusCode::OK
    );
    assert_eq!(
        status_with(&rig, "/no/such/route", Some(token.expose())).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn the_admin_key_comes_from_the_environment_and_never_lands_on_disk() {
    let rig = rig(false).await;
    let info = rig.store.verify_api_key(ADMIN_KEY).await.unwrap().unwrap();
    assert_eq!(info.scopes, vec!["*".to_owned()]);

    let rotated = "a".repeat(64);
    AppState::new(
        config(&[("FASTWA_API_KEY", rotated.as_str())]),
        rig.store.clone(),
        rig.protocol.clone(),
        Arc::new(FakeClock::new(0)),
    )
    .await
    .unwrap();
    assert_eq!(rig.store.verify_api_key(ADMIN_KEY).await.unwrap(), None);
    assert!(rig.store.verify_api_key(&rotated).await.unwrap().is_some());

    for file in fs::read_dir(rig.dir.path()).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        for key in [ADMIN_KEY, rotated.as_str()] {
            assert!(!bytes.windows(key.len()).any(|w| w == key.as_bytes()));
        }
    }
}

#[tokio::test]
async fn a_verified_key_is_cached_for_a_short_time() {
    let rig = rig(false).await;
    assert_eq!(
        status_with(&rig, VERSION, Some(ADMIN_KEY)).await,
        StatusCode::OK
    );
    assert!(rig.store.revoke_api_key("admin").await.unwrap());
    assert_eq!(
        status_with(&rig, VERSION, Some(ADMIN_KEY)).await,
        StatusCode::OK
    );
    assert_eq!(
        status_with(&rig, VERSION, Some(&"b".repeat(64))).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_body_over_the_cap_is_refused_before_it_is_read() {
    let small = rig_with(false, &[("FASTWA_MAX_BODY_BYTES", "100")]).await;
    assert_eq!(
        unseal_with(&small, unseal_body(MASTER_KEY_HEX)).await,
        StatusCode::OK
    );
    let padded = format!(
        "{{\"masterKey\":\"{MASTER_KEY_HEX}\",\"pad\":\"{}\"}}",
        "x".repeat(40)
    );
    assert_eq!(
        unseal_with(&small, padded.into_bytes()).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    let default_cap = rig(true).await;
    let one_mebibyte_and_a_byte = vec![b' '; 1_048_577];
    assert_eq!(
        unseal_with(&default_cap, one_mebibyte_and_a_byte).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn malformed_deep_and_unknown_json_are_refused() {
    let rig = rig(true).await;
    let deep = format!(
        "{{\"masterKey\":\"{MASTER_KEY_HEX}\",\"x\":{}{}}}",
        "[".repeat(40),
        "]".repeat(40)
    );
    assert_eq!(
        unseal_with(&rig, deep.into_bytes()).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        unseal_with(&rig, b"{".to_vec()).await,
        StatusCode::BAD_REQUEST
    );
    let unknown = format!("{{\"masterKey\":\"{MASTER_KEY_HEX}\",\"x\":1}}");
    assert_eq!(
        unseal_with(&rig, unknown.into_bytes()).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        unseal_with(&rig, unseal_body("abcd")).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(rig.store.is_sealed());
}

#[tokio::test]
async fn every_route_but_the_open_three_and_unseal_refuses_while_sealed() {
    let rig = rig(true).await;
    for path in [
        VERSION,
        "/api/v1/sessions",
        "/api/v1/server/load",
        "/no/such/route",
    ] {
        let reply = rig
            .send(Method::GET, path, Some(ADMIN_KEY), Vec::new())
            .await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(reply.body["message"].as_str().unwrap().contains("unseal"));
    }
    assert_eq!(
        status_with(&rig, VERSION, None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        unseal_with(&rig, unseal_body(MASTER_KEY_HEX)).await,
        StatusCode::OK
    );
    assert!(!rig.store.is_sealed());
    assert_eq!(
        status_with(&rig, VERSION, Some(ADMIN_KEY)).await,
        StatusCode::OK
    );
    assert_eq!(status_with(&rig, "/readyz", None).await, StatusCode::OK);
}

#[tokio::test]
async fn unseal_with_the_wrong_master_key_is_forbidden() {
    let rig = rig(true).await;
    assert_eq!(
        unseal_with(&rig, unseal_body(MASTER_KEY_HEX)).await,
        StatusCode::OK
    );
    let reply = rig
        .send(
            Method::POST,
            UNSEAL,
            Some(ADMIN_KEY),
            unseal_body(OTHER_MASTER_KEY_HEX),
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(!reply.body.to_string().contains(OTHER_MASTER_KEY_HEX));
}

#[tokio::test]
async fn a_key_over_its_rate_gets_429_with_retry_after() {
    let rig = rig_with(
        false,
        &[
            ("FASTWA_RATE_LIMIT_PER_SECOND", "1"),
            ("FASTWA_RATE_LIMIT_BURST", "3"),
        ],
    )
    .await;
    for _ in 0..3 {
        assert_eq!(
            status_with(&rig, VERSION, Some(ADMIN_KEY)).await,
            StatusCode::OK
        );
    }
    let limited = rig
        .send(Method::GET, VERSION, Some(ADMIN_KEY), Vec::new())
        .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = limited.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(wait >= 1);
    assert_eq!(
        status_with(&rig, "/ping", None).await,
        StatusCode::OK,
        "open routes are not rate limited"
    );
}

#[tokio::test]
async fn rotating_the_master_key_moves_the_store_to_the_new_key_and_audits_it() {
    use fastwa_store::{MasterKey, Store};
    let rig = fastwa_tests::rig::rig(false).await;
    let old = fastwa_tests::rig::MASTER_KEY_HEX;
    let new = "ab".repeat(32);
    let (status, _) = rig
        .post(
            "/api/v1/master-key/rotate",
            &serde_json::json!({"masterKey": old, "newMasterKey": new}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let (_, rows) = rig.get("/api/v1/audit").await;
    assert_eq!(rows[0]["action"], "master_key.rotate");

    let path = rig.dir.path().join("fastwa.db");
    let key_from = |hex: &str| {
        let bytes: Vec<u8> = (0..32)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        MasterKey::from_bytes(bytes.try_into().unwrap())
    };
    let reopened = Store::open(&path).unwrap();
    assert!(reopened.unseal(key_from(old)).await.is_err());
    assert!(reopened.unseal(key_from(&new)).await.is_ok());
}

#[tokio::test]
async fn a_wrong_current_key_refuses_the_rotation() {
    let rig = fastwa_tests::rig::rig(false).await;
    let (status, _) = rig
        .post(
            "/api/v1/master-key/rotate",
            &serde_json::json!({"masterKey": "cd".repeat(32), "newMasterKey": "ab".repeat(32)}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
}
