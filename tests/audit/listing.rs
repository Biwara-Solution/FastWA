use axum::http::{Method, StatusCode};
use fastwa_store::NewKey;
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig, rig_with};
use serde_json::Value;

async fn list(rig: &Rig, query: &str, key: Option<&str>) -> (StatusCode, Value) {
    let path = format!("/api/v2/audit{query}");
    let reply = rig.send(Method::GET, &path, key, Vec::new()).await;
    (reply.status, reply.body)
}

async fn seed(rig: &Rig, count: usize) {
    for index in 0..count {
        rig.store
            .audit("admin", "backup.export", &format!("row{index}"))
            .await
            .unwrap();
    }
}

fn subjects(body: &Value) -> Vec<&str> {
    body.as_array()
        .unwrap()
        .iter()
        .map(|row| row["subject"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn the_admin_key_lists_rows_newest_first_with_no_secret_columns() {
    let rig = rig(false).await;
    seed(&rig, 3).await;
    let (status, body) = list(&rig, "", Some(ADMIN_KEY)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(subjects(&body), ["row2", "row1", "row0"]);
    let first = body[0].as_object().unwrap();
    let mut fields: Vec<&str> = first.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["action", "at", "id", "keyId", "subject"]);
    assert_eq!(first["keyId"], "admin");
    assert_eq!(first["action"], "backup.export");
}

#[tokio::test]
async fn limit_and_before_page_through_the_rows() {
    let rig = rig(false).await;
    seed(&rig, 5).await;
    let (_, first) = list(&rig, "?limit=2", Some(ADMIN_KEY)).await;
    assert_eq!(subjects(&first), ["row4", "row3"]);
    let cursor = first[1]["id"].as_u64().unwrap();
    let (_, second) = list(&rig, &format!("?limit=2&before={cursor}"), Some(ADMIN_KEY)).await;
    assert_eq!(subjects(&second), ["row2", "row1"]);
    let (_, rest) = list(&rig, "?before=1", Some(ADMIN_KEY)).await;
    assert_eq!(rest.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_bad_limit_or_cursor_is_422() {
    let rig = rig(false).await;
    for query in ["?limit=0", "?limit=1001", "?limit=x", "?before=x"] {
        let (status, _) = list(&rig, query, Some(ADMIN_KEY)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
    }
}

#[tokio::test]
async fn only_the_admin_key_may_read_it() {
    let rig = rig(false).await;
    let new = NewKey {
        scopes: ["backup:export", "server:read", "sessions:read"]
            .map(str::to_owned)
            .to_vec(),
        ..NewKey::default()
    };
    let (_, token) = rig.store.create_api_key(new).await.unwrap();
    let (status, _) = list(&rig, "", Some(token.expose())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = list(&rig, "", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_sweep_deletes_rows_older_than_the_cutoff_only() {
    let rig = rig(false).await;
    rig.store
        .write(|conn| {
            conn.execute(
                "INSERT INTO audit (at_ms, key_id, action, subject) VALUES (1000, 'admin', 'x', 'old')",
                [],
            )?;
            conn.execute(
                "INSERT INTO audit (at_ms, key_id, action, subject) VALUES (9000, 'admin', 'x', 'new')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(rig.store.sweep_audit(5000).await.unwrap(), 1);
    let (_, body) = list(&rig, "", Some(ADMIN_KEY)).await;
    assert_eq!(subjects(&body), ["new"]);
}

#[tokio::test]
async fn retention_defaults_to_90_days_and_reads_the_environment() {
    let default = rig(false).await;
    assert_eq!(
        default.state.config.audit_retention.as_secs(),
        90 * 24 * 60 * 60
    );
    let custom = rig_with(false, &[("FASTWA_AUDIT_RETENTION_DAYS", "7")]).await;
    assert_eq!(
        custom.state.config.audit_retention.as_secs(),
        7 * 24 * 60 * 60
    );
}
