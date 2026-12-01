use axum::http::{Method, StatusCode};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::{Value, json};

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
async fn me_and_profile_read_the_linked_account() {
    let rig = working_rig().await;
    let (status, me) = rig.get("/api/v1/sessions/alpha/me").await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["id"], "628000000001@c.us");
    assert_eq!(me["pushName"], "Toko Contoh");
    let (profile_status, profile) = rig.get("/api/v1/alpha/profile").await;
    assert_eq!(profile_status, StatusCode::OK, "{profile}");
    assert_eq!(profile["name"], "Toko Contoh");
    let (missing, _) = rig.get("/api/v1/sessions/nobody/me").await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn name_status_and_picture_change_the_account() {
    let rig = working_rig().await;
    assert_eq!(
        put(
            &rig,
            "/api/v1/alpha/profile/name",
            &json!({"name": "Toko Baru"})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        put(
            &rig,
            "/api/v1/alpha/profile/status",
            &json!({"status": "Buka"})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        put(
            &rig,
            "/api/v1/alpha/profile/picture",
            &json!({"file": {"mimetype": "image/jpeg", "data": "AQID"}})
        )
        .await
        .0,
        StatusCode::OK
    );
    let (removed, _) = rig
        .call(Method::DELETE, "/api/v1/alpha/profile/picture", None)
        .await;
    assert_eq!(removed, StatusCode::OK);
    assert_eq!(
        actions(&rig),
        ["name Toko Baru", "about Buka", "picture 3", "picture 0"]
    );
}

#[tokio::test]
async fn a_picture_that_cannot_be_used_is_refused() {
    let rig = working_rig().await;
    for body in [
        json!({"file": {"url": "https://example.com/a.jpg"}}),
        json!({"file": {"data": "not base64!"}}),
        json!({"file": {"data": ""}}),
        json!({"file": {}}),
    ] {
        let (status, _) = put(&rig, "/api/v1/alpha/profile/picture", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    assert_eq!(actions(&rig), Vec::<String>::new());
}

#[tokio::test]
async fn presence_sets_online_offline_and_chat_states() {
    let rig = working_rig().await;
    for body in [
        json!({"presence": "online"}),
        json!({"presence": "offline"}),
        json!({"presence": "typing", "chatId": "628000000000@c.us"}),
    ] {
        let (status, reply) = rig.post("/api/v1/alpha/presence", &body).await;
        assert_eq!(status, StatusCode::CREATED, "{body} {reply}");
    }
    assert_eq!(
        actions(&rig),
        [
            "presence Online -",
            "presence Offline -",
            "presence Typing 628000000000@c.us"
        ]
    );
    for body in [
        json!({"presence": "typing"}),
        json!({"presence": "dancing"}),
    ] {
        let (status, _) = rig.post("/api/v1/alpha/presence", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
}
