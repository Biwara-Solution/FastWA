use axum::http::{Method, StatusCode};
use fastwa_core::domain::SessionName;
use fastwa_store::NewKey;
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::json;

const CHAT: &str = "628000000000@c.us";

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

#[tokio::test]
async fn chat_actions_reach_the_protocol() {
    let rig = working_rig().await;
    for tail in ["archive", "unarchive", "unread"] {
        let (status, _) = rig
            .post(&format!("/api/v1/alpha/chats/{CHAT}/{tail}"), &json!({}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{tail}");
    }
    let (deleted, _) = rig
        .call(Method::DELETE, &format!("/api/v1/alpha/chats/{CHAT}"), None)
        .await;
    let (cleared, _) = rig
        .call(
            Method::DELETE,
            &format!("/api/v1/alpha/chats/{CHAT}/messages"),
            None,
        )
        .await;
    assert_eq!(
        (deleted, cleared),
        (StatusCode::CREATED, StatusCode::CREATED)
    );
    assert_eq!(
        actions(&rig),
        [
            format!("chat Archive {CHAT}"),
            format!("chat Unarchive {CHAT}"),
            format!("chat MarkUnread {CHAT}"),
            format!("chat Delete {CHAT}"),
            format!("chat Clear {CHAT}"),
        ]
    );
}

#[tokio::test]
async fn reading_a_chat_marks_it_read_and_answers_empty_ids() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            &format!("/api/v1/alpha/chats/{CHAT}/messages/read"),
            &json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply, json!({"ids": []}));
    assert_eq!(actions(&rig), [format!("chat MarkRead {CHAT}")]);
}

#[tokio::test]
async fn about_block_unblock_and_save_a_contact() {
    let rig = working_rig().await;
    let (_, about) = rig
        .get(&format!(
            "/api/v1/contacts/about?session=alpha&contactId={CHAT}"
        ))
        .await;
    assert_eq!(about, json!({"about": "Hey there"}));
    let body = json!({"session": "alpha", "contactId": CHAT});
    assert_eq!(
        rig.post("/api/v1/contacts/block", &body).await.0,
        StatusCode::CREATED
    );
    assert_eq!(
        rig.post("/api/v1/contacts/unblock", &body).await.0,
        StatusCode::CREATED
    );
    let (saved, _) = rig
        .call(
            Method::PUT,
            &format!("/api/v1/alpha/contacts/{CHAT}"),
            Some(&json!({"firstName": "Siti", "lastName": "Aminah"})),
        )
        .await;
    assert_eq!(saved, StatusCode::OK);
    let (empty, _) = rig
        .call(
            Method::PUT,
            &format!("/api/v1/alpha/contacts/{CHAT}"),
            Some(&json!({})),
        )
        .await;
    assert_eq!(empty, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        actions(&rig),
        [
            format!("about-of {CHAT}"),
            format!("block {CHAT} true"),
            format!("block {CHAT} false"),
            format!("save {CHAT} Siti Aminah"),
        ]
    );
}

#[tokio::test]
async fn a_key_cannot_block_a_contact_outside_its_recipients() {
    let rig = working_rig().await;
    let (_, token) = rig
        .store
        .create_api_key(NewKey {
            scopes: vec!["contacts:write".to_owned()],
            sessions: vec![SessionName::try_from("alpha").unwrap()],
            recipients: vec!["628000000009".to_owned()],
            daily_send_cap: None,
            session_prefix: None,
        })
        .await
        .unwrap();
    let body = json!({"session": "alpha", "contactId": CHAT});
    let reply = rig
        .send(
            Method::POST,
            "/api/v1/contacts/block",
            Some(token.expose()),
            serde_json::to_vec(&body).unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}
