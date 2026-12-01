use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{GroupMember, GroupRole};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::json;

const GROUP: &str = "120363000000000001@g.us";
const PATH: &str = "/api/v1/alpha/groups/120363000000000001%40g.us/participants/v2";

fn chat(text: &str) -> ChatId {
    ChatId::try_from(text).unwrap()
}

fn member(id: &str, pn: Option<&str>, role: GroupRole) -> GroupMember {
    GroupMember {
        id: chat(id),
        pn: pn.map(chat),
        role,
    }
}

async fn scoped_key(rig: &Rig, scopes: &[&str], recipients: &[&str]) -> String {
    let (status, body) = rig
        .post(
            "/api/v1/keys",
            &json!({"scopes": scopes, "sessions": ["alpha"], "recipients": recipients}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["key"].as_str().unwrap().to_owned()
}

async fn read_with(rig: &Rig, key: &str, path: &str) -> StatusCode {
    rig.send(Method::GET, path, Some(key), Vec::new())
        .await
        .status
}

#[tokio::test]
async fn participants_come_back_in_the_v2_shape() {
    let rig = working_rig().await;
    rig.protocol.know_group(
        &chat(GROUP),
        vec![
            member(
                "202323578073217@lid",
                Some("628000000001@c.us"),
                GroupRole::Superadmin,
            ),
            member("111222333@lid", None, GroupRole::Participant),
            member(
                "628000000003@c.us",
                Some("628000000003@c.us"),
                GroupRole::Admin,
            ),
        ],
    );

    let (status, body) = rig.get(PATH).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!([
            {"id": "202323578073217@lid", "pn": "628000000001@c.us", "role": "superadmin"},
            {"id": "111222333@lid", "pn": null, "role": "participant"},
            {"id": "628000000003@c.us", "pn": "628000000003@c.us", "role": "admin"},
        ])
    );
    assert!(rig.protocol.calls().contains(&Call::GroupParticipants {
        session: SessionName::try_from("alpha").unwrap(),
        group: chat(GROUP),
    }));
}

#[tokio::test]
async fn participants_refuses_a_chat_that_is_not_a_group_and_a_session_that_is_not_working() {
    let rig = working_rig().await;
    rig.post("/api/v1/sessions", &json!({"name": "idle"})).await;
    for path in [
        "/api/v1/alpha/groups/628000000001%40c.us/participants/v2",
        "/api/v1/alpha/groups/not-a-chat/participants/v2",
        "/api/v1/ghost/groups/120363000000000001%40g.us/participants/v2",
        "/api/v1/idle/groups/120363000000000001%40g.us/participants/v2",
    ] {
        let (status, body) = rig.get(path).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
    }
    assert!(
        !rig.protocol
            .calls()
            .iter()
            .any(|call| matches!(call, Call::GroupParticipants { .. }))
    );
}

#[tokio::test]
async fn participants_maps_a_whatsapp_refusal_to_502() {
    let rig = working_rig().await;
    rig.protocol.refuse_every_call_with(403);

    let (status, _) = rig.get(PATH).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn participants_needs_contacts_read_and_a_recipient_entry_for_the_group() {
    let rig = working_rig().await;
    let allowed = scoped_key(&rig, &["contacts:read"], &["120363000000000001"]).await;
    let other_group = scoped_key(&rig, &["contacts:read"], &["120363000000000002"]).await;
    let everything = scoped_key(&rig, &["contacts:read"], &["*"]).await;
    let wrong_scope = scoped_key(&rig, &["messages:send"], &["*"]).await;

    assert_eq!(read_with(&rig, &allowed, PATH).await, StatusCode::OK);
    assert_eq!(read_with(&rig, &everything, PATH).await, StatusCode::OK);
    assert_eq!(
        read_with(&rig, &other_group, PATH).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        read_with(&rig, &wrong_scope, PATH).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn the_lid_routes_need_contacts_read() {
    let rig = working_rig().await;
    let reader = scoped_key(&rig, &["contacts:read"], &["*"]).await;
    let sender = scoped_key(&rig, &["messages:send"], &["*"]).await;
    for path in [
        "/api/v1/alpha/lids/pn/628000000001",
        "/api/v1/alpha/lids/123",
    ] {
        assert_eq!(
            read_with(&rig, &reader, path).await,
            StatusCode::OK,
            "{path}"
        );
        assert_eq!(
            read_with(&rig, &sender, path).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
}
