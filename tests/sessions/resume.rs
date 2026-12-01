use std::time::Duration;

use axum::http::StatusCode;
use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{FailureReason, SessionRecord, SessionStore};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{MASTER_KEY_HEX, Rig, rig};
use serde_json::json;

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

async fn stored(rig: &Rig, session: &str, status: SessionStatus) {
    rig.store
        .put(&SessionRecord {
            name: name(session),
            status,
            config: "{}".into(),
        })
        .await
        .unwrap();
}

async fn started(rig: &Rig) -> Vec<SessionName> {
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    rig.protocol
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Start(name) => Some(name),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn resume_starts_only_sessions_that_were_working() {
    let rig = rig(false).await;
    stored(&rig, "alpha", SessionStatus::Working).await;
    stored(&rig, "beta", SessionStatus::Stopped).await;
    stored(&rig, "gamma", SessionStatus::Failed).await;
    fastwa_server::supervisor::resume(&rig.state).await;
    assert_eq!(started(&rig).await, [name("alpha")]);
}

#[tokio::test]
async fn resume_starts_starting_rows_and_stops_scan_qr_rows() {
    let rig = rig(false).await;
    stored(&rig, "alpha", SessionStatus::Starting).await;
    stored(&rig, "beta", SessionStatus::ScanQrCode).await;
    fastwa_server::supervisor::resume(&rig.state).await;
    assert_eq!(started(&rig).await, [name("alpha")]);
    let beta = rig.store.get(&name("beta")).await.unwrap().unwrap();
    assert_eq!(beta.status, SessionStatus::Stopped);
}

#[tokio::test]
async fn a_failed_session_keeps_its_reason_after_a_restart() {
    let rig = rig(false).await;
    stored(&rig, "alpha", SessionStatus::Failed).await;
    rig.store
        .set_reason(&name("alpha"), Some(FailureReason::Banned))
        .await
        .unwrap();
    fastwa_server::supervisor::resume(&rig.state).await;
    let (_, shown) = rig.get("/api/v1/sessions/alpha").await;
    assert_eq!(shown["status"], "FAILED");
    assert_eq!(shown["reason"], "banned");
    let (_, listed) = rig.get("/api/v1/sessions").await;
    assert_eq!(listed[0]["reason"], "banned");
    assert_eq!(started(&rig).await, []);
}

#[tokio::test]
async fn a_sealed_worker_resumes_its_sessions_after_unseal() {
    let rig = rig(true).await;
    stored(&rig, "alpha", SessionStatus::Working).await;
    assert_eq!(started(&rig).await.len(), 0);
    let (status, _) = rig
        .post("/api/v1/unseal", &json!({"masterKey": MASTER_KEY_HEX}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(started(&rig).await, [name("alpha")]);
}

#[tokio::test]
async fn a_proxy_server_with_an_unsupported_scheme_is_422() {
    let rig = rig(false).await;
    for server in ["https://proxy.internal:3128", "proxy.internal"] {
        let request = json!({"name": "alpha", "config": {"proxy": {"server": server}}});
        let (status, _) = rig.post("/api/v1/sessions", &request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{server}");
    }
    assert_eq!(rig.get("/api/v1/sessions?all=true").await.1, json!([]));
}
