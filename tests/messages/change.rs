use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{rig, working_rig};
use serde_json::json;

const PATH: &str =
    "/api/v1/alpha/chats/628000000000%40c.us/messages/true_628000000000%40c.us_3EB0AA11";

fn alpha() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn chat() -> ChatId {
    ChatId::try_from("628000000000@c.us").unwrap()
}

fn bare() -> MessageId {
    MessageId::try_from("3EB0AA11").unwrap()
}

#[tokio::test]
async fn put_edits_the_message_under_its_bare_id() {
    let rig = working_rig().await;
    let (status, _) = rig
        .call(Method::PUT, PATH, Some(&json!({"text": "Nota diperbarui"})))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(rig.protocol.calls().contains(&Call::Edit {
        session: alpha(),
        chat: chat(),
        id: bare(),
    }));
}

#[tokio::test]
async fn delete_revokes_the_message_under_its_bare_id() {
    let rig = working_rig().await;
    let (status, _) = rig.call(Method::DELETE, PATH, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(rig.protocol.calls().contains(&Call::Delete {
        session: alpha(),
        chat: chat(),
        id: bare(),
    }));
}

#[tokio::test]
async fn a_bare_id_in_the_path_is_used_as_given() {
    let rig = working_rig().await;
    let path = "/api/v1/alpha/chats/628000000000@c.us/messages/3EB0AA11";
    let (status, _) = rig.call(Method::DELETE, path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(rig.protocol.calls().contains(&Call::Delete {
        session: alpha(),
        chat: chat(),
        id: bare(),
    }));
}

#[tokio::test]
async fn changing_a_message_in_a_stopped_or_missing_session_is_404() {
    let rig = rig(false).await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    let (edit, _) = rig
        .call(Method::PUT, PATH, Some(&json!({"text": "x"})))
        .await;
    let (delete, _) = rig.call(Method::DELETE, PATH, None).await;
    let (missing, _) = rig
        .call(Method::DELETE, &PATH.replace("/alpha/", "/ghost/"), None)
        .await;
    assert_eq!(
        (edit, delete, missing),
        (
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND
        )
    );
    assert_eq!(rig.protocol.calls().len(), 0);
}

#[tokio::test]
async fn bad_input_is_422_and_changes_nothing() {
    let rig = working_rig().await;
    let calls_before = rig.protocol.calls().len();
    let (empty, _) = rig
        .call(Method::PUT, PATH, Some(&json!({"text": ""})))
        .await;
    let (no_text, _) = rig.call(Method::PUT, PATH, Some(&json!({}))).await;
    let (bad_chat, _) = rig
        .call(
            Method::DELETE,
            "/api/v1/alpha/chats/nobody/messages/3EB0AA11",
            None,
        )
        .await;
    for status in [empty, no_text, bad_chat] {
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(rig.protocol.calls().len(), calls_before);
}

#[tokio::test]
async fn a_whatsapp_refusal_is_502_with_its_code() {
    let rig = working_rig().await;
    rig.protocol.refuse_every_call_with(475);
    let (status, reply) = rig.call(Method::DELETE, PATH, None).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(reply["message"].as_str().unwrap().contains("error 475"));
}
