use axum::http::{Method, StatusCode};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::{Value, json};

const SITI: &str = "628000000000@c.us";

fn actions(rig: &Rig) -> Vec<String> {
    rig.protocol
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Account { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

async fn put(rig: &Rig, url: &str, body: &Value) -> (StatusCode, Value) {
    rig.call(Method::PUT, url, Some(body)).await
}

#[tokio::test]
async fn labels_are_created_with_the_next_id_and_listed() {
    let rig = working_rig().await;
    let (status, first) = rig
        .post(
            "/api/v1/alpha/labels",
            &json!({"name": "VIP", "colorHex": "#dfaef0"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["id"], "1");
    assert_eq!(first["color"], 3);
    let (_, second) = rig
        .post("/api/v1/alpha/labels", &json!({"name": "Late"}))
        .await;
    assert_eq!(second["id"], "2");
    assert_eq!(second["colorHex"], "#ff9485");
    let (_, listed) = rig.get("/api/v1/alpha/labels").await;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(actions(&rig), ["label 1 VIP 3", "label 2 Late 0"]);
    let (empty, _) = rig.post("/api/v1/alpha/labels", &json!({"name": ""})).await;
    assert_eq!(empty, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_label_is_renamed_and_deleted() {
    let rig = working_rig().await;
    rig.post("/api/v1/alpha/labels", &json!({"name": "VIP"}))
        .await;
    let (status, renamed) = put(
        &rig,
        "/api/v1/alpha/labels/1",
        &json!({"name": "Gold", "color": 5}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "Gold");
    let (missing, _) = put(&rig, "/api/v1/alpha/labels/9", &json!({"name": "x"})).await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
    let (deleted, _) = rig
        .call(Method::DELETE, "/api/v1/alpha/labels/1", None)
        .await;
    assert_eq!(deleted, StatusCode::OK);
    let (_, listed) = rig.get("/api/v1/alpha/labels").await;
    assert_eq!(listed, json!([]));
}

#[tokio::test]
async fn a_chat_gets_exactly_the_labels_sent() {
    let rig = working_rig().await;
    rig.post("/api/v1/alpha/labels", &json!({"name": "A"}))
        .await;
    rig.post("/api/v1/alpha/labels", &json!({"name": "B"}))
        .await;
    let url = format!("/api/v1/alpha/labels/chats/{SITI}");
    let (status, _) = put(&rig, &url, &json!({"labels": [{"id": "1"}, {"id": "2"}]})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, both) = rig.get(&url).await;
    assert_eq!(both.as_array().unwrap().len(), 2);
    put(&rig, &url, &json!({"labels": [{"id": "2"}]})).await;
    let (_, only) = rig.get(&url).await;
    assert_eq!(only[0]["id"], "2");
    let (_, chats) = rig.get("/api/v1/alpha/labels/2/chats").await;
    assert_eq!(chats, json!([{"id": SITI}]));
    let (unknown, _) = put(&rig, &url, &json!({"labels": [{"id": "9"}]})).await;
    assert_eq!(unknown, StatusCode::UNPROCESSABLE_ENTITY);
    let log = actions(&rig);
    assert!(log.contains(&format!("label-chat 1 {SITI} true")));
    assert!(log.contains(&format!("label-chat 1 {SITI} false")));
}

#[tokio::test]
async fn the_presence_list_is_empty_until_a_chat_reports() {
    let rig = working_rig().await;
    let (status, listed) = rig.get("/api/v1/alpha/presence").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed, json!([]));
}
