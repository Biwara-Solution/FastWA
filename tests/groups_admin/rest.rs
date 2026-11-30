use axum::http::{Method, StatusCode};
use fastwa_core::directory::{Directory, DirectoryChange};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::Redacted;
use fastwa_tests::fakes::{Call, GROUP_ID};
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
async fn a_group_picture_is_read_set_and_removed() {
    let rig = working_rig().await;
    let url = format!("/api/alpha/groups/{GROUP_ID}/picture");
    let (status, read) = rig.get(&url).await;
    assert_eq!(status, StatusCode::OK);
    assert!(read.get("url").is_some());
    let (set, _) = put(&rig, &url, &json!({"file": {"data": "AQID"}})).await;
    let (removed, _) = rig.call(Method::DELETE, &url, None).await;
    assert_eq!((set, removed), (StatusCode::OK, StatusCode::OK));
    let (bad, _) = put(
        &rig,
        &url,
        &json!({"file": {"url": "https://example.com/a.jpg"}}),
    )
    .await;
    assert_eq!(bad, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        actions(&rig),
        [
            format!("group-picture {GROUP_ID} 3"),
            format!("group-picture {GROUP_ID} 0"),
        ]
    );
}

#[tokio::test]
async fn the_own_member_tag_and_share_history_setting_reach_the_protocol() {
    let rig = working_rig().await;
    let (tagged, reply) = put(
        &rig,
        &format!("/api/alpha/groups/{GROUP_ID}/participants/v2/tags/my"),
        &json!({"tag": "Kasir"}),
    )
    .await;
    assert_eq!(tagged, StatusCode::OK);
    assert_eq!(reply, json!(true));
    let base = format!("/api/alpha/groups/{GROUP_ID}/settings/security/member-share-history-mode");
    let (_, read) = rig.get(&base).await;
    assert_eq!(read, json!({"membersCanShareHistory": false}));
    let (set, _) = put(&rig, &base, &json!({"membersCanShareHistory": true})).await;
    assert_eq!(set, StatusCode::OK);
    assert_eq!(actions(&rig), [format!("group-tag {GROUP_ID} Kasir")]);
}

#[tokio::test]
async fn a_text_status_goes_to_the_given_or_the_known_contacts() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            "/api/alpha/status/text",
            &json!({"text": "Buka", "backgroundColor": "#38b42f", "contacts": ["628000000000@c.us"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply, json!({"id": "3EB0STATUS00000001"}));
    let (none, _) = rig
        .post(
            "/api/alpha/status/text",
            &json!({"text": "Buka", "backgroundColor": "#38b42f"}),
        )
        .await;
    assert_eq!(none, StatusCode::UNPROCESSABLE_ENTITY);
    rig.store
        .apply(
            &SessionName::try_from("alpha").unwrap(),
            &DirectoryChange::ContactNamed {
                id: ChatId::try_from("628000000009@c.us").unwrap(),
                name: Redacted::new("Budi".to_owned()),
                pn: None,
            },
        )
        .await
        .unwrap();
    let (known, _) = rig
        .post(
            "/api/alpha/status/text",
            &json!({"text": "Tutup", "backgroundColor": "#000000"}),
        )
        .await;
    assert_eq!(known, StatusCode::CREATED);
    let (colour, _) = rig
        .post(
            "/api/alpha/status/text",
            &json!({"text": "x", "backgroundColor": "green", "contacts": ["628000000000@c.us"]}),
        )
        .await;
    assert_eq!(colour, StatusCode::UNPROCESSABLE_ENTITY);
    let (deleted, _) = rig
        .post(
            "/api/alpha/status/delete",
            &json!({"id": "3EB0STATUS00000001", "contacts": ["628000000000@c.us"]}),
        )
        .await;
    assert_eq!(deleted, StatusCode::CREATED);
    assert_eq!(
        actions(&rig),
        [
            "status Buka ff38b42f 1".to_owned(),
            "status Tutup ff000000 1".to_owned(),
            "status-delete 3EB0STATUS00000001 1".to_owned(),
        ]
    );
}

#[tokio::test]
async fn a_new_message_id_comes_from_the_session() {
    let rig = working_rig().await;
    for url in [
        "/api/alpha/new-message-id",
        "/api/alpha/status/new-message-id",
    ] {
        let (status, reply) = rig.get(url).await;
        assert_eq!(status, StatusCode::OK, "{url}");
        assert_eq!(reply, json!({"id": "3EB0NEWID000000001"}));
    }
}

#[tokio::test]
async fn a_waha_route_fastwa_does_not_provide_answers_501() {
    let rig = working_rig().await;
    let (poll_vote, body) = rig
        .post("/api/sendPollVote", &json!({"session": "alpha"}))
        .await;
    assert_eq!(poll_vote, StatusCode::NOT_IMPLEMENTED, "{body}");
    let (apps, _) = rig.get("/api/apps").await;
    assert_eq!(apps, StatusCode::NOT_IMPLEMENTED);
    let (unknown, _) = rig.get("/api/nothing-like-this").await;
    assert_eq!(unknown, StatusCode::NOT_FOUND);
}
