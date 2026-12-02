use axum::http::{Method, StatusCode};
use fastwa_core::domain::SessionName;
use fastwa_store::NewKey;
use fastwa_tests::fakes::{Call, GROUP_ID};
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::{Value, json};

fn actions(rig: &Rig) -> Vec<String> {
    rig.protocol
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Group { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

fn path(tail: &str) -> String {
    format!("/api/v1/alpha/groups{tail}")
}

fn group(tail: &str) -> String {
    format!("/api/v1/alpha/groups/{GROUP_ID}{tail}")
}

async fn put(rig: &Rig, url: &str, body: &Value) -> (StatusCode, Value) {
    rig.call(Method::PUT, url, Some(body)).await
}

#[tokio::test]
async fn create_answers_201_with_the_group() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            &path(""),
            &json!({"name": "Team", "participants": [{"id": "628000000002@c.us"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply["id"], GROUP_ID);
    assert_eq!(reply["subject"], "Team");
    assert_eq!(reply["membersCanSendMessages"], true);
    assert_eq!(reply["participants"][0]["role"], "superadmin");
    assert_eq!(reply["participants"][1]["role"], "participant");
    assert_eq!(actions(&rig), ["create Team 1"]);
    let (empty, _) = rig
        .post(&path(""), &json!({"name": "Team", "participants": []}))
        .await;
    assert_eq!(empty, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn reads_list_count_show_and_participants() {
    let rig = working_rig().await;
    let (_, listed) = rig.get(&path("")).await;
    assert_eq!(listed[GROUP_ID]["subject"], "Team");
    let (_, counted) = rig.get(&path("/count")).await;
    assert_eq!(counted, json!({"count": 1}));
    let (status, shown) = rig.get(&group("")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown["description"], "Daily");
    let (_, members) = rig.get(&group("/participants")).await;
    assert_eq!(members.as_array().unwrap().len(), 2);
    let (bad, _) = rig.get("/api/v1/alpha/groups/628000000000@c.us").await;
    assert_eq!(bad, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn subject_description_leave_and_invite_code_reach_the_protocol() {
    let rig = working_rig().await;
    assert_eq!(
        put(&rig, &group("/subject"), &json!({"subject": "Ops"}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        put(
            &rig,
            &group("/description"),
            &json!({"description": "Notes"})
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, code) = rig.get(&group("/invite-code")).await;
    assert_eq!(code, "https://chat.whatsapp.com/FAKECODE");
    rig.post(&group("/invite-code/revoke"), &json!({})).await;
    let (left, _) = rig.post(&group("/leave"), &json!({})).await;
    assert_eq!(left, StatusCode::OK);
    assert_eq!(
        actions(&rig),
        [
            format!("subject {GROUP_ID} Ops"),
            format!("description {GROUP_ID} Notes"),
            format!("invite {GROUP_ID} reset=false"),
            format!("invite {GROUP_ID} reset=true"),
            format!("leave {GROUP_ID}"),
        ]
    );
}

#[tokio::test]
async fn participants_change_through_add_remove_promote_and_demote() {
    let rig = working_rig().await;
    let body = json!({"participants": [{"id": "628000000002@c.us"}]});
    for tail in [
        "/participants/add",
        "/participants/remove",
        "/admin/promote",
        "/admin/demote",
    ] {
        let (status, reply) = rig.post(&group(tail), &body).await;
        assert_eq!(status, StatusCode::OK, "{tail} {reply}");
        assert_eq!(reply[0]["requesterId"], "628000000002@c.us");
        assert_eq!(reply[0]["success"], true);
    }
    assert_eq!(
        actions(&rig),
        [
            format!("Add {GROUP_ID} 1"),
            format!("Remove {GROUP_ID} 1"),
            format!("Promote {GROUP_ID} 1"),
            format!("Demote {GROUP_ID} 1"),
        ]
    );
}

#[tokio::test]
async fn security_settings_read_and_write() {
    let rig = working_rig().await;
    let base = group("/settings/security");
    let (_, info) = rig.get(&format!("{base}/info-admin-only")).await;
    assert_eq!(info, json!({"adminsOnly": true}));
    let (_, messages) = rig.get(&format!("{base}/messages-admin-only")).await;
    assert_eq!(messages, json!({"adminsOnly": false}));
    let (_, add) = rig.get(&format!("{base}/member-add-mode")).await;
    assert_eq!(add, json!({"membersCanAddNewMember": true}));
    let (_, approval) = rig.get(&format!("{base}/membership-approval")).await;
    assert_eq!(approval, json!({"newMembersApprovalRequired": false}));
    assert_eq!(
        put(
            &rig,
            &format!("{base}/messages-admin-only"),
            &json!({"adminsOnly": true})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        put(
            &rig,
            &format!("{base}/membership-approval"),
            &json!({"newMembersApprovalRequired": true})
        )
        .await
        .0,
        StatusCode::OK
    );
    let log = actions(&rig);
    assert!(log.contains(&format!("set MessagesAdminOnly {GROUP_ID} true")));
    assert!(log.contains(&format!("set ApprovalRequired {GROUP_ID} true")));
}

#[tokio::test]
async fn join_requests_are_listed_and_decided() {
    let rig = working_rig().await;
    let (_, listed) = rig.get(&group("/participants/join-requests")).await;
    assert_eq!(listed[0]["requesterId"], "628000000003@c.us");
    let body = json!({"participants": [{"id": "628000000003@c.us"}]});
    let (approved, _) = rig
        .post(&group("/participants/join-requests/approve"), &body)
        .await;
    let (rejected, _) = rig
        .post(&group("/participants/join-requests/reject"), &body)
        .await;
    assert_eq!((approved, rejected), (StatusCode::OK, StatusCode::OK));
    let log = actions(&rig);
    assert!(log.contains(&format!("decide {GROUP_ID} true 1")));
    assert!(log.contains(&format!("decide {GROUP_ID} false 1")));
}

#[tokio::test]
async fn join_by_code_and_join_info() {
    let rig = working_rig().await;
    let (status, joined) = rig.post(&path("/join"), &json!({"code": "ABC123"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(joined, json!({"id": GROUP_ID}));
    let (_, info) = rig.get(&path("/join-info?code=ABC123")).await;
    assert_eq!(info["subject"], "Team");
}

#[tokio::test]
async fn a_key_needs_a_groups_scope_and_its_session() {
    let rig = working_rig().await;
    rig.post("/api/v1/sessions", &json!({"name": "beta"})).await;
    let make = |scopes: &[&str], sessions: &[&str]| NewKey {
        scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        sessions: sessions
            .iter()
            .map(|name| SessionName::try_from(*name).unwrap())
            .collect(),
        recipients: Vec::new(),
        daily_send_cap: None,
        session_prefix: None,
    };
    for (scopes, sessions, method, tail, expected) in [
        (
            vec!["groups:read"],
            vec!["alpha"],
            Method::GET,
            "",
            StatusCode::OK,
        ),
        (
            vec!["groups:read"],
            vec!["alpha"],
            Method::POST,
            "/join",
            StatusCode::FORBIDDEN,
        ),
        (
            vec!["messages:send"],
            vec!["alpha"],
            Method::GET,
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            vec!["groups:read"],
            vec!["beta"],
            Method::GET,
            "",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let (_, token) = rig
            .store
            .create_api_key(make(&scopes, &sessions))
            .await
            .unwrap();
        let reply = rig
            .send(method, &path(tail), Some(token.expose()), b"{}".to_vec())
            .await;
        assert_eq!(reply.status, expected, "{scopes:?} {sessions:?} {tail}");
    }
}
