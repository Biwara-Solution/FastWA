use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{Redacted, SessionStore, SignalState, StateOp};
use fastwa_store::{MasterKey, SessionBundle, Store};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, rig, rig_with};
use serde_json::{Value, json};
use zeroize::{Zeroize, ZeroizeOnDrop};

const TRANSFER_KEY: &str = "0202020202020202020202020202020202020202020202020202020202020202";
const BIG_ROW: usize = 2 * 1024 * 1024;
const OTHER_KEY: &str = "0303030303030303030303030303030303030303030303030303030303030303";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

async fn paired_source() -> Rig {
    let source = rig(false).await;
    source.working_session("alpha").await;
    source
        .store
        .apply(
            &name("alpha"),
            vec![
                StateOp::Put {
                    kind: "device",
                    key: "main".into(),
                    value: b"identity key bytes".to_vec(),
                },
                StateOp::Put {
                    kind: "prekey",
                    key: "7".into(),
                    value: b"one time prekey".to_vec(),
                },
                StateOp::Put {
                    kind: "session",
                    key: "big".into(),
                    value: vec![7; BIG_ROW],
                },
            ],
        )
        .await
        .unwrap();
    source
}

async fn update_config(source: &Rig, config: Value) -> (StatusCode, Value) {
    source
        .call(
            Method::PUT,
            "/api/v1/sessions/alpha",
            Some(&json!({"config": config})),
        )
        .await
}

async fn export(source: &Rig) -> (StatusCode, Value) {
    source
        .post("/api/v1/sessions/alpha/export", &json!({}))
        .await
}

async fn import(target: &Rig, bundle: &Value, key: &Value) -> (StatusCode, Value) {
    target
        .post(
            "/api/v1/sessions/import",
            &json!({"bundle": bundle, "transferKey": key}),
        )
        .await
}

async fn calls(rig: &Rig) -> Vec<Call> {
    tokio::time::sleep(Duration::from_millis(50)).await;
    rig.protocol.calls()
}

fn audit_actions(rig: &Rig) -> Vec<String> {
    let conn = rusqlite::Connection::open(rig.dir.path().join("fastwa.db")).unwrap();
    let mut statement = conn
        .prepare("SELECT action || ' ' || subject FROM audit ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn a_moved_session_starts_on_the_target_and_the_source_deletes_on_confirm() {
    let source = paired_source().await;
    let target = rig(false).await;
    let hook =
        json!({"webhooks": [{"url": "http://channels:8080/hooks/alpha", "hmac": {"key": "k"}}]});
    let (status, _) = update_config(&source, hook).await;
    assert_eq!(status, StatusCode::OK);

    let (status, exported) = export(&source).await;
    assert_eq!(status, StatusCode::OK, "{exported}");
    let (_, shown) = source.get("/api/v1/sessions/alpha").await;
    assert_eq!(shown["status"], "STOPPED");
    assert!(calls(&source).await.contains(&Call::Stop(name("alpha"))));

    let (status, _) = source
        .post("/api/v1/sessions/alpha/start", &json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, imported) = import(&target, &exported["bundle"], &exported["transferKey"]).await;
    assert_eq!(status, StatusCode::CREATED, "{imported}");
    assert_eq!(imported["name"], "alpha");
    assert_eq!(imported["status"], "STOPPED");
    assert_eq!(
        imported["config"]["webhooks"][0]["url"],
        "http://channels:8080/hooks/alpha"
    );

    let (status, _) = target
        .post("/api/v1/sessions/alpha/start", &json!({}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(calls(&target).await.contains(&Call::Start(name("alpha"))));
    for (kind, key, value) in [
        ("device", "main", "identity key bytes"),
        ("prekey", "7", "one time prekey"),
    ] {
        let kept = SignalState::get(&*target.store, &name("alpha"), kind, key)
            .await
            .unwrap();
        assert_eq!(kept.as_deref(), Some(value.as_bytes()));
    }
    let big = SignalState::get(&*target.store, &name("alpha"), "session", "big")
        .await
        .unwrap();
    assert_eq!(big, Some(vec![7; BIG_ROW]));
    let network = target
        .store
        .session_network(&name("alpha"))
        .unwrap()
        .unwrap();
    assert_eq!(
        network.webhook_hmac_key.as_ref().map(Redacted::expose),
        Some("k")
    );

    let (status, _) = source
        .post("/api/v1/sessions/alpha/export/confirm", &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        source.get("/api/v1/sessions/alpha").await.0,
        StatusCode::NOT_FOUND
    );
    assert!(
        SignalState::get(&*source.store, &name("alpha"), "device", "main")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !calls(&source)
            .await
            .iter()
            .any(|call| matches!(call, Call::Logout(_)))
    );
    assert_eq!(
        audit_actions(&source),
        ["session.export alpha", "session.export.confirm alpha"]
    );
    assert_eq!(audit_actions(&target), ["session.import alpha"]);
}

#[tokio::test]
async fn an_unconfirmed_export_can_be_rolled_back_on_the_source() {
    let source = paired_source().await;
    let (status, _) = export(&source).await;
    assert_eq!(status, StatusCode::OK);
    let rollback = "/api/v1/sessions/alpha/export/rollback";

    let (status, refused) = source.post(rollback, &json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let (status, _) = source
        .post(rollback, &json!({"confirmNotImported": false}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = source
        .post("/api/v1/sessions/alpha/start", &json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, rolled) = source
        .post(rollback, &json!({"confirmNotImported": true}))
        .await;
    assert_eq!(status, StatusCode::OK, "{rolled}");
    let (status, _) = source
        .post("/api/v1/sessions/alpha/start", &json!({}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(
        SignalState::get(&*source.store, &name("alpha"), "device", "main")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        audit_actions(&source),
        [
            "session.export alpha",
            "session.export.rollback.override alpha"
        ]
    );

    let (status, _) = source
        .post("/api/v1/sessions/alpha/export/confirm", &json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(source.get("/api/v1/sessions/alpha").await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_export_that_never_returned_its_bundle_rolls_back_without_the_override() {
    let source = paired_source().await;
    source.store.hold_session(&name("alpha")).await.unwrap();
    let (status, rolled) = source
        .post("/api/v1/sessions/alpha/export/rollback", &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{rolled}");
    assert_eq!(audit_actions(&source), ["session.export.rollback alpha"]);
}

#[tokio::test]
async fn a_held_session_does_not_resume_after_a_restart() {
    let source = paired_source().await;
    let (status, _) = export(&source).await;
    assert_eq!(status, StatusCode::OK);
    source
        .store
        .set_status(&name("alpha"), fastwa_core::domain::SessionStatus::Working)
        .await
        .unwrap();
    let before = calls(&source).await.len();
    fastwa_server::supervisor::resume(&source.state).await;
    let started = calls(&source).await[before..]
        .iter()
        .any(|call| matches!(call, Call::Start(_)));
    assert!(!started);
}

#[tokio::test]
async fn an_import_with_the_wrong_key_or_a_blocked_webhook_stores_nothing() {
    let source = paired_source().await;
    let hook = json!({"webhooks": [{"url": "http://channels:8080/hooks/alpha"}]});
    update_config(&source, hook).await;
    let (_, exported) = export(&source).await;

    let target = rig(false).await;
    let (status, _) = import(&target, &exported["bundle"], &json!(OTHER_KEY)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = import(&target, &json!("bm90IGEgYnVuZGxl"), &json!(TRANSFER_KEY)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let strict = rig_with(false, &[("FASTWA_WEBHOOK_ALLOW", "hooks.internal")]).await;
    let (status, _) = import(&strict, &exported["bundle"], &exported["transferKey"]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    for rig in [&target, &strict] {
        assert_eq!(rig.get("/api/v1/sessions?all=true").await.1, json!([]));
    }

    let (status, _) = import(&target, &exported["bundle"], &exported["transferKey"]).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = import(&target, &exported["bundle"], &exported["transferKey"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_held_session_refuses_a_config_update() {
    let source = paired_source().await;
    let (status, _) = export(&source).await;
    assert_eq!(status, StatusCode::OK);
    let hook = json!({"webhooks": [{"url": "http://channels:8080/hooks/alpha"}]});
    let (status, refused) = update_config(&source, hook).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
}

#[tokio::test]
async fn the_worker_makes_the_transfer_key_and_a_new_one_for_each_export() {
    let source = paired_source().await;
    let (status, first) = export(&source).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (_, second) = export(&source).await;
    let key = first["transferKey"].as_str().unwrap();
    assert_eq!(key.len(), 64);
    assert!(key.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_ne!(first["transferKey"], second["transferKey"]);
    assert_ne!(first["bundle"], second["bundle"]);

    let target = rig(false).await;
    let (status, refused) = import(&target, &first["bundle"], &second["transferKey"]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let (status, _) = import(&target, &first["bundle"], &first["transferKey"]).await;
    assert_eq!(status, StatusCode::CREATED);
}

fn wipes_on_drop<T: ZeroizeOnDrop>() {}

#[tokio::test]
async fn an_opened_bundle_wipes_its_key_material_and_its_type_wipes_on_drop() {
    wipes_on_drop::<SessionBundle>();
    let source = paired_source().await;
    let transfer = MasterKey::from_bytes([2; 32]);
    let sealed = source
        .store
        .export_session(&name("alpha"), &transfer)
        .await
        .unwrap();
    let mut bundle = Store::open_session_bundle(&sealed, &transfer).unwrap();
    let identity = STANDARD.encode(b"identity key bytes");
    let prekey = STANDARD.encode(b"one time prekey");
    let shown = serde_json::to_string(&bundle).unwrap();
    assert!(shown.contains(&identity) && shown.contains(&prekey));

    bundle.zeroize();

    let wiped = serde_json::to_string(&bundle).unwrap();
    assert!(
        !wiped.contains(&identity) && !wiped.contains(&prekey),
        "{wiped}"
    );
}
