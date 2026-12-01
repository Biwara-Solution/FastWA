use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::{Value, json};

const GROUP: &str = "120363000000000001@g.us";
const OTHER_GROUP: &str = "120363000000000002@g.us";
const PARTICIPANTS: &str = "/api/v1/alerts/groups/120363000000000001%40g.us/participants/v2";
const OTHER_PARTICIPANTS: &str = "/api/v1/alerts/groups/120363000000000002%40g.us/participants/v2";
const LIDS: [&str; 3] = [
    "/api/v1/alerts/lids/pn/628000000001",
    "/api/v1/alerts/lids/202323578073217%40lid",
    "/api/v1/alpha/lids/pn/628000000001",
];

fn text(session: &str, chat: &str) -> Value {
    json!({"session": session, "chatId": chat, "text": "alert"})
}

fn image(session: &str, chat: &str) -> Value {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.resize(2000, 3);
    json!({
        "session": session,
        "chatId": chat,
        "caption": "alert",
        "file": {"mimetype": "image/jpeg", "filename": "alert.jpg", "data": STANDARD.encode(jpeg)},
    })
}

async fn relay_key(rig: &Rig, recipients: &[&str]) -> String {
    let (status, body) = rig
        .post(
            "/api/v1/keys",
            &json!({
                "scopes": ["messages:send", "contacts:read"],
                "sessions": ["alerts"],
                "recipients": recipients,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["key"].as_str().unwrap().to_owned()
}

async fn status_of(
    rig: &Rig,
    key: &str,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> StatusCode {
    let bytes = body
        .map(|body| serde_json::to_vec(body).unwrap())
        .unwrap_or_default();
    rig.send(method, path, Some(key), bytes).await.status
}

#[tokio::test]
async fn a_relay_key_for_one_session_reaches_the_group_routes_of_that_session_only() {
    let rig = working_rig().await;
    rig.working_session("alerts").await;
    for recipients in [vec!["120363000000000001"], vec!["*"]] {
        let key = relay_key(&rig, &recipients).await;

        let sent_text = status_of(
            &rig,
            &key,
            Method::POST,
            "/api/v1/sendText",
            Some(&text("alerts", GROUP)),
        )
        .await;
        let sent_image = status_of(
            &rig,
            &key,
            Method::POST,
            "/api/v1/sendImage",
            Some(&image("alerts", GROUP)),
        )
        .await;
        let members = status_of(&rig, &key, Method::GET, PARTICIPANTS, None).await;
        assert_eq!(sent_text, StatusCode::CREATED, "{recipients:?}");
        assert_eq!(sent_image, StatusCode::CREATED, "{recipients:?}");
        assert_eq!(members, StatusCode::OK, "{recipients:?}");
        for path in &LIDS[..2] {
            let found = status_of(&rig, &key, Method::GET, path, None).await;
            assert_eq!(found, StatusCode::OK, "{path}");
        }

        let other_session = status_of(
            &rig,
            &key,
            Method::POST,
            "/api/v1/sendText",
            Some(&text("alpha", GROUP)),
        )
        .await;
        let other_lids = status_of(&rig, &key, Method::GET, LIDS[2], None).await;
        assert_eq!(other_session, StatusCode::FORBIDDEN);
        assert_eq!(other_lids, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn a_relay_key_with_a_recipient_list_reaches_only_the_groups_on_it() {
    let rig = working_rig().await;
    rig.working_session("alerts").await;
    let key = relay_key(&rig, &["120363000000000001"]).await;

    let text_elsewhere = status_of(
        &rig,
        &key,
        Method::POST,
        "/api/v1/sendText",
        Some(&text("alerts", OTHER_GROUP)),
    )
    .await;
    let image_elsewhere = status_of(
        &rig,
        &key,
        Method::POST,
        "/api/v1/sendImage",
        Some(&image("alerts", OTHER_GROUP)),
    )
    .await;
    let members_elsewhere = status_of(&rig, &key, Method::GET, OTHER_PARTICIPANTS, None).await;

    assert_eq!(text_elsewhere, StatusCode::FORBIDDEN);
    assert_eq!(image_elsewhere, StatusCode::FORBIDDEN);
    assert_eq!(members_elsewhere, StatusCode::FORBIDDEN);
}
