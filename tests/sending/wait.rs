use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::port::{FailureReason, ProtocolEvent};
use fastwa_tests::rig::{Rig, rig, rig_scripted};
use serde_json::{Value, json};

const CHAT: &str = "628000000000@c.us";
const MESSAGE: &str =
    "/api/v1/alpha/chats/628000000000%40c.us/messages/true_628000000000%40c.us_3EB0AA11";
const ROUTES: usize = 5;

async fn call(rig: &Rig, route: usize) -> (StatusCode, Value) {
    let chat = json!({"session": "alpha", "chatId": CHAT});
    match route {
        0 => rig.post("/api/v1/sendSeen", &chat).await,
        1 => rig.post("/api/v1/startTyping", &chat).await,
        2 => rig.post("/api/v1/stopTyping", &chat).await,
        3 => {
            let text = json!({"text": "Nota diperbarui"});
            rig.call(Method::PUT, MESSAGE, Some(&text)).await
        }
        _ => rig.call(Method::DELETE, MESSAGE, None).await,
    }
}

async fn starting_rig() -> Rig {
    let rig = rig(false).await;
    rig.protocol.keep_events_open();
    let (status, _) = rig
        .post("/api/v1/sessions", &json!({"name": "alpha", "start": true}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    rig
}

#[tokio::test]
async fn a_starting_session_that_connects_in_time_serves_the_request() {
    for route in 0..ROUTES {
        let rig = starting_rig().await;
        let connect = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            rig.wait_working("alpha").await;
        };
        let ((status, body), ()) = tokio::join!(call(&rig, route), connect);
        assert!(status.is_success(), "route {route}: {status} {body}");
    }
}

#[tokio::test]
async fn a_starting_session_that_stays_starting_answers_422_after_ten_seconds() {
    for route in 0..ROUTES {
        let rig = starting_rig().await;
        let waited = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            rig.clock.advance(Duration::from_secs(9));
            tokio::time::sleep(Duration::from_millis(50)).await;
            rig.clock.advance(Duration::from_secs(1));
        };
        let request = call(&rig, route);
        tokio::pin!(request);
        tokio::select! {
            biased;
            _ = &mut request => panic!("route {route} answered before the wait ended"),
            () = async { tokio::time::sleep(Duration::from_millis(25)).await } => {}
        }
        let ((status, _), ()) = tokio::join!(request, waited);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "route {route}");
    }
}

#[tokio::test]
async fn a_failed_or_stopped_session_answers_at_once() {
    let rig = rig_scripted(
        false,
        &[],
        vec![ProtocolEvent::Disconnected {
            reason: FailureReason::ConnectionLost,
        }],
    )
    .await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha", "start": true}))
        .await;
    for _ in 0..200 {
        if rig.get("/api/v1/sessions/alpha").await.1["status"] == "FAILED" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for route in 0..ROUTES {
        let (status, _) = tokio::time::timeout(Duration::from_secs(2), call(&rig, route))
            .await
            .expect("a failed session made the request wait");
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "route {route}");
    }
    rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;
    for route in 0..ROUTES {
        let (status, _) = tokio::time::timeout(Duration::from_secs(2), call(&rig, route))
            .await
            .expect("a stopped session made the request wait");
        assert_eq!(status, StatusCode::NOT_FOUND, "route {route}");
    }
}
