use axum::http::StatusCode;
use fastwa_store::{AuditNote, NewKey};
use fastwa_tests::rig::rig;
use rusqlite::Connection;
use serde_json::json;

fn actions(body: &serde_json::Value) -> Vec<String> {
    body.as_array()
        .unwrap()
        .iter()
        .map(|row| row["action"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn creating_rotating_and_revoking_a_key_each_write_an_audit_row() {
    let rig = rig(false).await;
    let (status, created) = rig
        .post("/api/v1/keys", &json!({"scopes": ["server:read"]}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().unwrap().to_owned();
    let (status, _) = rig
        .post(&format!("/api/v1/keys/{id}/rotate"), &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = rig
        .call(
            axum::http::Method::DELETE,
            &format!("/api/v1/keys/{id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, rows) = rig.get("/api/v1/audit").await;

    assert_eq!(actions(&rows), ["key.revoke", "key.rotate", "key.create"]);
    assert_eq!(rows[2]["subject"], json!(id));
}

#[tokio::test]
async fn a_change_whose_audit_row_cannot_be_written_is_rolled_back() {
    let rig = rig(false).await;
    let (info, _) = rig.store.create_api_key(NewKey::default()).await.unwrap();
    Connection::open(rig.dir.path().join("fastwa.db"))
        .unwrap()
        .execute_batch("DROP TABLE audit")
        .unwrap();

    let outcome = rig
        .store
        .revoke_api_key_noted(
            &info.id,
            Some(AuditNote::new("admin", "key.revoke", &info.id)),
        )
        .await;

    assert!(outcome.is_err());
    assert!(
        rig.store
            .list_api_keys()
            .await
            .unwrap()
            .iter()
            .any(|key| key.id == info.id)
    );
}
