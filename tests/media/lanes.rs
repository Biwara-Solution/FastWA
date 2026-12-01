use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::capacity::MIB;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{ConvertError, Converter, SpoolId};
use fastwa_server::lane::ConversionLane;
use fastwa_server::media::{MediaJobs, SESSION_SHARE};
use fastwa_tests::rig::{ADMIN_KEY, Rig, working_rig};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

struct Gate {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl Converter for Gate {
    async fn to_mp4(&self, _input: SpoolId) -> Result<SpoolId, ConvertError> {
        self.entered.notify_one();
        self.release.notified().await;
        Err(ConvertError::Unsupported)
    }
}

fn webm() -> Vec<u8> {
    let mut bytes = vec![0x1A, 0x45, 0xDF, 0xA3];
    bytes.resize(3000, 7);
    bytes
}

async fn post(router: &axum::Router, path: &str, body: Value) -> (StatusCode, Option<String>) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("X-Api-Key", ADMIN_KEY)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let retry = response
        .headers()
        .get(header::RETRY_AFTER)
        .map(|value| value.to_str().unwrap().to_owned());
    (response.status(), retry)
}

fn video_request() -> Value {
    json!({
        "session": "alpha",
        "chatId": "628000000000@c.us",
        "file": {"mimetype": "video/webm", "data": STANDARD.encode(webm())},
        "convert": true,
    })
}

fn image_request() -> Value {
    json!({
        "session": "alpha",
        "chatId": "628000000000@c.us",
        "file": {"mimetype": "image/png", "data": TINY_PNG},
    })
}

fn lane_router(rig: &Rig, entered: &Arc<Notify>, release: &Arc<Notify>) -> axum::Router {
    let mut state = rig.state.clone();
    state.converter = Arc::new(ConversionLane::new(
        Arc::new(Gate {
            entered: entered.clone(),
            release: release.clone(),
        }),
        state.capacity.clone(),
    ));
    fastwa_server::router(state)
}

#[tokio::test]
async fn an_image_send_does_not_wait_behind_a_running_conversion() {
    let rig = working_rig().await;
    rig.stats.set_memory(100 * MIB, 4096 * MIB);
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let router = lane_router(&rig, &entered, &release);
    let running = {
        let router = router.clone();
        tokio::spawn(async move { post(&router, "/api/v1/sendVideo", video_request()).await })
    };
    entered.notified().await;

    let image = tokio::time::timeout(
        Duration::from_secs(5),
        post(&router, "/api/v1/sendImage", image_request()),
    )
    .await
    .unwrap();
    let second_video = post(&router, "/api/v1/sendVideo", video_request()).await;
    release.notify_one();
    let first = running.await.unwrap();

    assert_eq!(image.0, StatusCode::CREATED);
    assert_eq!(second_video.0, StatusCode::TOO_MANY_REQUESTS);
    assert!(second_video.1.is_some());
    assert_eq!(first.0, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_conversion_is_refused_when_the_container_has_no_headroom_for_it() {
    let rig = working_rig().await;
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let router = lane_router(&rig, &entered, &release);

    rig.stats.set_memory(100 * MIB, 384 * MIB);
    let tight = post(&router, "/api/v1/sendVideo", video_request()).await;
    rig.stats.set_memory(800 * MIB, 2048 * MIB);
    release.notify_one();
    let roomy = post(&router, "/api/v1/sendVideo", video_request()).await;

    assert_eq!(tight.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(roomy.0, StatusCode::UNPROCESSABLE_ENTITY);
}

#[test]
fn one_session_cannot_hold_more_than_its_share_of_media_jobs() {
    let jobs = MediaJobs::default();
    let alpha = SessionName::try_from("alpha").unwrap();
    let beta = SessionName::try_from("beta").unwrap();
    let held: Vec<_> = (0..SESSION_SHARE)
        .map(|_| jobs.claim(&alpha).unwrap())
        .collect();

    assert!(jobs.claim(&alpha).is_err());
    assert!(jobs.claim(&beta).is_ok());
    drop(held);
    assert!(jobs.claim(&alpha).is_ok());
}
