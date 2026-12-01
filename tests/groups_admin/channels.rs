use axum::http::StatusCode;
use fastwa_tests::fakes::{CHANNEL_ID, Call};
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::json;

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
async fn channels_list_show_and_create() {
    let rig = working_rig().await;
    let (_, listed) = rig.get("/api/v1/alpha/channels").await;
    assert_eq!(listed[0]["id"], CHANNEL_ID);
    assert_eq!(listed[0]["subscribersCount"], 42);
    let (status, shown) = rig
        .get(&format!("/api/v1/alpha/channels/{CHANNEL_ID}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown["role"], "OWNER");
    let (created, reply) = rig
        .post(
            "/api/v1/alpha/channels",
            &json!({"name": "Promo", "description": "Weekly deals"}),
        )
        .await;
    assert_eq!(created, StatusCode::CREATED, "{reply}");
    let (bad, _) = rig.get("/api/v1/alpha/channels/628000000000@c.us").await;
    assert_eq!(bad, StatusCode::UNPROCESSABLE_ENTITY);
    let (empty, _) = rig
        .post("/api/v1/alpha/channels", &json!({"name": ""}))
        .await;
    assert_eq!(empty, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn follow_unfollow_mute_unmute_and_reject_call_reach_the_protocol() {
    let rig = working_rig().await;
    for tail in ["follow", "unfollow", "mute", "unmute"] {
        let (status, _) = rig
            .post(
                &format!("/api/v1/alpha/channels/{CHANNEL_ID}/{tail}"),
                &json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{tail}");
    }
    let (rejected, _) = rig
        .post(
            "/api/v1/alpha/calls/reject",
            &json!({"from": "628000000000@c.us", "id": "CALL1"}),
        )
        .await;
    assert_eq!(rejected, StatusCode::CREATED);
    assert_eq!(
        actions(&rig),
        [
            format!("follow {CHANNEL_ID} true"),
            format!("follow {CHANNEL_ID} false"),
            format!("mute {CHANNEL_ID} true"),
            format!("mute {CHANNEL_ID} false"),
            "reject-call 628000000000@c.us CALL1".to_owned(),
        ]
    );
}
