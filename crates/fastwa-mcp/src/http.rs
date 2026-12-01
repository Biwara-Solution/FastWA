use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::Value;
use subtle::ConstantTimeEq;

use crate::config::Config;
use crate::rpc::{Server, parse_error};

#[derive(Clone)]
struct Shared {
    server: Arc<Server>,
    bearer: Option<Arc<str>>,
    origin_hosts: Arc<[String]>,
}

fn origin_allowed(headers: &HeaderMap, hosts: &[String]) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let authority = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(inner, _)| format!("[{inner}]")),
        None => authority.split(':').next().map(str::to_owned),
    };
    host.is_some_and(|host| hosts.contains(&host))
}

fn bearer_matches(headers: &HeaderMap, key: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|given| bool::from(given.as_bytes().ct_eq(key.as_bytes())))
}

async fn rpc(State(shared): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    if !origin_allowed(&headers, &shared.origin_hosts) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(bearer) = shared.bearer.as_deref() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !bearer_matches(&headers, bearer) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response();
    }
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, axum::Json(parse_error())).into_response();
    };
    let server = Arc::clone(&shared.server);
    match tokio::task::spawn_blocking(move || server.handle(&message)).await {
        Ok(Some(reply)) => axum::Json(reply).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub fn router(server: Arc<Server>, config: &Config) -> Router {
    Router::new().route("/mcp", post(rpc)).with_state(Shared {
        server,
        bearer: config.bearer.as_deref().map(Into::into),
        origin_hosts: config.allowed_origin_hosts.as_slice().into(),
    })
}
