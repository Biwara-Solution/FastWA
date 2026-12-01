use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{PresenceState, ProtocolEvent};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig};
use serde_json::{Value, json};

const CHAT: &str = "628000000001@c.us";
const OTHER_CHAT: &str = "628000000002@c.us";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn chat(text: &str) -> ChatId {
    ChatId::try_from(text).unwrap()
}

async fn working_rig() -> Rig {
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    rig
}

fn subscriptions(rig: &Rig) -> usize {
    rig.protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::SubscribePresence { .. }))
        .count()
}

async fn emit(rig: &Rig, target: &str, state: PresenceState) {
    rig.protocol
        .emit(
            &name("alpha"),
            ProtocolEvent::Presence {
                chat: chat(target),
                state,
            },
        )
        .await;
}

async fn presences(rig: &Rig, target: &str) -> Value {
    let (status, body) = rig.get(&format!("/api/v1/alpha/presence/{target}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], target);
    body["presences"].clone()
}

async fn wait_for_state(rig: &Rig, target: &str, state: &str) {
    for _ in 0..200 {
        if presences(rig, target).await[0]["lastKnownPresence"] == state {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("presence never became {state}");
}

#[tokio::test]
async fn subscribe_asks_whatsapp_and_answers_201_with_no_body() {
    let rig = working_rig().await;
    let reply = rig
        .send(
            Method::POST,
            &format!("/api/v1/alpha/presence/{CHAT}/subscribe"),
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    assert_eq!(reply.bytes.len(), 0);
    assert!(rig.protocol.calls().contains(&Call::SubscribePresence {
        session: name("alpha"),
        chat: chat(CHAT),
    }));
}

#[tokio::test]
async fn reading_an_unsubscribed_chat_subscribes_once_and_has_no_presence_yet() {
    let rig = working_rig().await;
    assert_eq!(presences(&rig, CHAT).await, json!([]));
    assert_eq!(presences(&rig, CHAT).await, json!([]));
    assert_eq!(subscriptions(&rig), 1);
}

#[tokio::test]
async fn the_last_presence_event_of_a_subscribed_chat_is_what_a_read_returns() {
    let rig = working_rig().await;
    presences(&rig, CHAT).await;
    emit(&rig, CHAT, PresenceState::Online).await;
    wait_for_state(&rig, CHAT, "online").await;
    let seen = presences(&rig, CHAT).await;
    assert_eq!(
        seen,
        json!([{"participant": CHAT, "lastKnownPresence": "online", "lastSeen": null}])
    );

    emit(&rig, CHAT, PresenceState::Typing).await;
    wait_for_state(&rig, CHAT, "typing").await;
    for (state, label) in [
        (PresenceState::Recording, "recording"),
        (PresenceState::Paused, "paused"),
        (PresenceState::Offline, "offline"),
    ] {
        emit(&rig, CHAT, state).await;
        wait_for_state(&rig, CHAT, label).await;
    }
}

#[tokio::test]
async fn an_event_for_a_chat_nobody_subscribed_to_is_not_kept() {
    let rig = working_rig().await;
    presences(&rig, CHAT).await;
    emit(&rig, OTHER_CHAT, PresenceState::Online).await;
    emit(&rig, CHAT, PresenceState::Online).await;
    wait_for_state(&rig, CHAT, "online").await;
    assert_eq!(presences(&rig, OTHER_CHAT).await, json!([]));
}

#[tokio::test]
async fn presence_is_forgotten_when_the_session_restarts() {
    let rig = working_rig().await;
    presences(&rig, CHAT).await;
    emit(&rig, CHAT, PresenceState::Online).await;
    wait_for_state(&rig, CHAT, "online").await;

    rig.post("/api/v1/sessions/alpha/restart", &json!({})).await;
    rig.wait_working("alpha").await;
    assert_eq!(presences(&rig, CHAT).await, json!([]));
    assert_eq!(subscriptions(&rig), 2);
}

#[tokio::test]
async fn bad_requests_are_refused_and_a_refused_subscribe_is_not_remembered() {
    let rig = working_rig().await;
    rig.post("/api/v1/sessions", &json!({"name": "idle"})).await;
    for (method, path) in [
        (Method::POST, "/api/v1/alpha/presence/not-a-chat/subscribe"),
        (Method::GET, "/api/v1/alpha/presence/not-a-chat"),
        (
            Method::POST,
            "/api/v1/ghost/presence/628000000001@c.us/subscribe",
        ),
        (Method::GET, "/api/v1/idle/presence/628000000001@c.us"),
    ] {
        let reply = rig.send(method, path, Some(ADMIN_KEY), Vec::new()).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
    }
    assert_eq!(subscriptions(&rig), 0);

    rig.protocol.refuse_every_call_with(400);
    let reply = rig
        .send(
            Method::POST,
            &format!("/api/v1/alpha/presence/{CHAT}/subscribe"),
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    let (status, _) = rig.get(&format!("/api/v1/alpha/presence/{CHAT}")).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(subscriptions(&rig), 2);
}
