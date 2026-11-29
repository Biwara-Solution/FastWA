use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fastwa_mcp::http::router;
use fastwa_mcp::rpc::Server;
use serde_json::json;
use tower::ServiceExt;

use crate::rig::{API_KEY, BEARER, config};

async fn post(origin: Option<&str>, bearer: Option<&str>, body: &str) -> StatusCode {
    let config = config("http://127.0.0.1:1");
    let app = router(Arc::new(Server::new(config.clone())), &config);
    let mut request = Request::post("/mcp").header("content-type", "application/json");
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    if let Some(bearer) = bearer {
        request = request.header("authorization", format!("Bearer {bearer}"));
    }
    app.oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap()
        .status()
}

fn ping() -> String {
    json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string()
}

#[tokio::test]
async fn a_request_without_an_origin_and_with_the_key_is_served() {
    assert_eq!(post(None, Some(BEARER), &ping()).await, StatusCode::OK);
}

#[tokio::test]
async fn a_localhost_origin_is_served() {
    for origin in [
        "http://localhost:5173",
        "http://127.0.0.1",
        "http://[::1]:3100",
    ] {
        assert_eq!(
            post(Some(origin), Some(BEARER), &ping()).await,
            StatusCode::OK
        );
    }
}

#[tokio::test]
async fn a_foreign_origin_is_refused_even_with_the_key() {
    for origin in [
        "https://evil.example",
        "http://localhost.evil.example",
        "null",
    ] {
        assert_eq!(
            post(Some(origin), Some(BEARER), &ping()).await,
            StatusCode::FORBIDDEN
        );
    }
}

#[tokio::test]
async fn a_missing_or_wrong_key_is_unauthorized() {
    assert_eq!(post(None, None, &ping()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        post(None, Some("wrong"), &ping()).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_notification_is_accepted_without_a_body_and_bad_json_is_refused() {
    let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
    assert_eq!(
        post(None, Some(BEARER), &notification).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        post(None, Some(BEARER), "{").await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn the_upstream_key_is_not_the_bearer() {
    assert_eq!(
        post(None, Some(API_KEY), &ping()).await,
        StatusCode::UNAUTHORIZED
    );
}
