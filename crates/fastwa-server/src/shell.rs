use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use fastwa_core::domain::Engine;
use serde_json::{Value, json};

use crate::state::AppState;

pub const VERSION: &str = "2026.11.0";
pub const FEATURES: &[&str] = &[];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ping", get(ping))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/server/version", get(version))
}

async fn ping() -> Json<Value> {
    Json(json!({"message": "pong"}))
}

async fn healthz() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    if state.store.is_sealed() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "sealed"})),
        )
    } else {
        (StatusCode::OK, Json(json!({"status": "ready"})))
    }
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
