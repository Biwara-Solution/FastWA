use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use fastwa_core::port::Redacted;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::UNSEAL_PATH;
use crate::config::master_key_from_hex;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::sessions;
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UnsealRequest {
    master_key: Redacted,
}

pub fn routes() -> Router<AppState> {
    Router::new().route(UNSEAL_PATH, post(unseal))
}

async fn unseal(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<UnsealRequest>,
) -> Result<Json<Value>, ApiError> {
    let key = master_key_from_hex(request.master_key.expose())
        .ok_or_else(|| ApiError::Invalid("masterKey must be 64 hex characters".into()))?;
    let was_sealed = state.store.is_sealed();
    state.store.unseal(key).await?;
    sessions::resume(&state).await;
    if was_sealed
        && state.config.resend_pending
        && let Err(error) = state.messages.recover().await
    {
        tracing::warn!(%error, "pending sends were not settled");
    }
    Ok(Json(json!({"sealed": false})))
}
