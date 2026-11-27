use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use fastwa_core::capacity::percent;
use fastwa_core::domain::{Engine, SessionStatus};
use fastwa_core::port::{ResourceUsage, SessionStore};
use serde_json::{Value, json};

use crate::access::label;
use crate::error::ApiError;
use crate::resources::refresh_or_keep;
use crate::state::AppState;

pub const VERSION: &str = "2026.11.0";
pub const FEATURES: &[&str] = &["media.stream"];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ping", get(ping))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/server/version", get(version))
        .route("/api/v2/server/load", get(load))
}

async fn ping() -> Json<Value> {
    Json(json!({"message": "pong"}))
}

async fn healthz() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    if state.store.is_sealed() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "sealed"})),
        );
    }
    refresh_or_keep(&state.capacity);
    let not_ready = if state.capacity.is_draining() {
        "draining"
    } else if !state.capacity.accepting() {
        "full"
    } else {
        return (StatusCode::OK, Json(json!({"status": "ready"})));
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"status": not_ready})),
    )
}

fn budget(used: u64, limit: u64) -> Value {
    json!({"usedBytes": used, "limitBytes": limit, "usedPercent": percent(used, limit)})
}

async fn load(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let ResourceUsage {
        rss_bytes,
        memory_used_bytes,
        memory_limit_bytes,
        disk_used_bytes,
        disk_total_bytes,
    } = state.capacity.refresh().map_err(|error| {
        tracing::error!(%error, "resource stats failed");
        ApiError::Internal
    })?;
    let mut sessions: BTreeMap<String, u64> = [
        SessionStatus::Stopped,
        SessionStatus::Starting,
        SessionStatus::ScanQrCode,
        SessionStatus::Working,
        SessionStatus::Failed,
    ]
    .into_iter()
    .map(|status| (label(status), 0))
    .collect();
    for record in state.store.list().await? {
        let status = state.sessions.state(&record.name).status;
        *sessions.entry(label(status)).or_default() += 1;
    }
    Ok(Json(json!({
        "sessions": sessions,
        "rssBytes": rss_bytes,
        "memory": budget(memory_used_bytes, memory_limit_bytes),
        "disk": budget(disk_used_bytes, disk_total_bytes),
        "accepting": state.capacity.accepting(),
        "acknowledging": state.capacity.acknowledging(),
        "draining": state.capacity.is_draining(),
    })))
}

async fn version(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "version": VERSION,
        "engine": Engine::Fastwa,
        "tier": "CORE",
        "features": FEATURES,
        "worker": {"id": state.config.worker_id},
    }))
}
