use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::ChatId;
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::{Value, json};

const GROUP: &str = "120363000000000001@g.us";
const OTHER_GROUP: &str = "120363000000000002@g.us";

fn text_to(chat: &str) -> Value {
    json!({"session": "alpha", "chatId": chat, "text": "halo grup"})
}

fn image_to(chat: &str) -> Value {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.resize(2000, 3);
    json!({
        "session": "alpha",
        "chatId": chat,
        "caption": "alert",
        "file": {"mimetype": "image/jpeg", "filename": "alert.jpg", "data": STANDARD.encode(jpeg)},
    })
}

async fn scoped_key(rig: &Rig, recipients: &[&str]) -> String {
    let (status, body) = rig
        .post(
            "/api/v1/keys",
            &json!({"scopes": ["messages:send"], "sessions": ["alpha"], "recipients": recipients}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["key"].as_str().unwrap().to_owned()
}

async fn post_with(rig: &Rig, key: &str, path: &str, body: &Value) -> StatusCode {
    rig.send(
        Method::POST,
        path,
        Some(key),
        serde_json::to_vec(body).unwrap(),
    )
    .await
    .status
}

#[tokio::test]
async fn a_text_and_an_image_reach_a_group_chat() {
    let rig = working_rig().await;

    let (status, text) = rig.post("/api/v1/sendText", &text_to(GROUP)).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert_eq!(text["to"], GROUP);
    assert!(
        text["id"]
            .as_str()
            .unwrap()
            .starts_with(&format!("true_{GROUP}_3EB0"))
    );
    let (status, image) = rig.post("/api/v1/sendImage", &image_to(GROUP)).await;
    assert_eq!(status, StatusCode::CREATED, "{image}");
    assert_eq!(image["to"], GROUP);

    let group = ChatId::try_from(GROUP).unwrap();
    let calls = rig.protocol.calls();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, Call::SendText { chat, .. } if *chat == group))
    );
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, Call::SendMedia { chat, .. } if *chat == group))
    );
}

#[tokio::test]
async fn a_key_can_be_limited_to_one_group() {
    let rig = working_rig().await;
    let key = scoped_key(&rig, &["120363000000000001"]).await;

    for route in ["/api/v1/sendText", "/api/v1/sendImage"] {
        let body = |chat: &str| {
            if route == "/api/v1/sendText" {
                text_to(chat)
            } else {
                image_to(chat)
            }
        };
        assert_eq!(
            post_with(&rig, &key, route, &body(GROUP)).await,
            StatusCode::CREATED,
            "{route}"
        );
        assert_eq!(
            post_with(&rig, &key, route, &body(OTHER_GROUP)).await,
            StatusCode::FORBIDDEN,
            "{route}"
        );
    }
}

#[tokio::test]
async fn a_key_refuses_recipients_that_are_neither_phones_nor_groups() {
    let rig = working_rig().await;
    for recipients in [
        json!(["12345"]),
        json!(["120363000000000001@g.us"]),
        json!(["abc-1"]),
    ] {
        let (status, body) = rig
            .post(
                "/api/v1/keys",
                &json!({"scopes": ["messages:send"], "recipients": recipients}),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{recipients}: {body}"
        );
    }
    let (status, body) = rig
        .post(
            "/api/v1/keys",
            &json!({"scopes": ["messages:send"], "recipients": ["628000000000-1600000000"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}
