use axum::extract::State;
use axum::routing::post;
use axum::{Extension, Json, Router};
use fastwa_core::port::Redacted;
use fastwa_store::{ApiKeyInfo, AuditNote};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::UNSEAL_PATH;
use crate::config::master_key_from_hex;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::supervisor;
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UnsealRequest {
    master_key: Redacted,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RotateRequest {
    master_key: Redacted,
    new_master_key: Redacted,
}

pub const ROTATE_PATH: &str = "/api/v2/master-key/rotate";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(UNSEAL_PATH, post(unseal))
        .route(ROTATE_PATH, post(rotate))
}

async fn rotate(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    ApiJson(request): ApiJson<RotateRequest>,
) -> Result<Json<Value>, ApiError> {
    let current = master_key_from_hex(request.master_key.expose())
        .ok_or_else(|| ApiError::Invalid("masterKey must be 64 hex characters".into()))?;
    let replacement = master_key_from_hex(request.new_master_key.expose())
        .ok_or_else(|| ApiError::Invalid("newMasterKey must be 64 hex characters".into()))?;
    state.store.unseal(current).await?;
    let note = AuditNote::new(&caller.id, "master_key.rotate", "");
    state
        .store
        .rotate_master_key_noted(replacement, Some(note))
        .await?;
    Ok(Json(json!({"rotated": true})))
}

async fn unseal(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<UnsealRequest>,
) -> Result<Json<Value>, ApiError> {
    let key = master_key_from_hex(request.master_key.expose())
        .ok_or_else(|| ApiError::Invalid("masterKey must be 64 hex characters".into()))?;
    let was_sealed = state.store.is_sealed();
    state.store.unseal(key).await?;
    supervisor::resume(&state).await;
    if was_sealed
        && state.config.resend_pending
        && let Err(error) = state.messages.recover().await
    {
        tracing::warn!(%error, "pending sends were not settled");
    }
    Ok(Json(json!({"sealed": false})))
}
