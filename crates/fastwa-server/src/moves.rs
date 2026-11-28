use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Extension, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::SessionName;
use fastwa_core::events::hex;
use fastwa_core::port::{Redacted, SessionStore};
use fastwa_store::{ApiKeyInfo, MasterKey, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::config::master_key_from_hex;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::resources::refresh_or_keep;
use crate::sessions::{existing, halt, live_view};
use crate::state::AppState;

const IMPORT_BODY_BYTES: usize = 64 * 1024 * 1024;
const TRANSFER_KEY_BYTES: usize = 32;
const ROLLBACK_NEEDS_CONFIRMATION: &str = "the bundle was returned and may have been imported on another worker; delete the imported copy, then send confirmNotImported: true to roll back";
const NO_EXPORT_WAITING: &str = "no export is waiting for this session";

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RollbackIn {
    #[serde(default)]
    confirm_not_imported: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportIn {
    bundle: String,
    transfer_key: Redacted,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v2/sessions/{name}/export", post(export))
        .route("/api/v2/sessions/{name}/export/confirm", post(confirm))
        .route("/api/v2/sessions/{name}/export/rollback", post(rollback))
        .route(
            "/api/v2/sessions/import",
            post(import).layer(DefaultBodyLimit::max(IMPORT_BODY_BYTES)),
        )
}

fn transfer_key(text: &str) -> Result<MasterKey, ApiError> {
    master_key_from_hex(text)
        .ok_or_else(|| ApiError::Invalid("transferKey must be 64 hex characters".into()))
}

async fn waiting_export(state: &AppState, raw: &str) -> Result<SessionName, ApiError> {
    let record = existing(state, raw).await?;
    if state.store.is_session_held(&record.name).await? {
        Ok(record.name)
    } else {
        Err(ApiError::Conflict(NO_EXPORT_WAITING.into()))
    }
}

async fn export(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
    Path(name): Path<String>,
) -> Reply {
    let mut raw = Zeroizing::new([0_u8; TRANSFER_KEY_BYTES]);
    getrandom::fill(raw.as_mut_slice()).map_err(|_| ApiError::Internal)?;
    let transfer_key_text = Zeroizing::new(hex(raw.as_slice()));
    let transfer = MasterKey::from_bytes(*raw);
    let record = existing(&state, &name).await?;
    let mut tasks = state.running.lock(&record.name).await;
    halt(&state, &mut tasks, &record.name).await?;
    let sealed = Zeroizing::new(state.store.export_session(&record.name, &transfer).await?);
    let bundle_text = Zeroizing::new(STANDARD.encode(&*sealed));
    state.store.hold_session(&record.name).await?;
    state
        .store
        .audit(&key.id, "session.export", record.name.as_str())
        .await?;
    state.store.mark_export_returned(&record.name).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "bundle": bundle_text.as_str(),
            "transferKey": transfer_key_text.as_str(),
        })),
    ))
}

async fn confirm(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
    Path(name): Path<String>,
) -> Reply {
    let name = waiting_export(&state, &name).await?;
    let mut tasks = state.running.lock(&name).await;
    halt(&state, &mut tasks, &name).await?;
    fastwa_core::port::SignalState::clear(&*state.store, &name).await?;
    SessionStore::delete(&*state.store, &name).await?;
    state.store.release_session(&name).await?;
    state
        .store
        .audit(&key.id, "session.export.confirm", name.as_str())
        .await?;
    Ok((StatusCode::OK, Json(json!({"name": name}))))
}

async fn rollback(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<RollbackIn>,
) -> Reply {
    let name = waiting_export(&state, &name).await?;
    let _tasks = state.running.lock(&name).await;
    let returned = state.store.export_returned(&name).await?;
    if returned && !request.confirm_not_imported {
        return Err(ApiError::Conflict(ROLLBACK_NEEDS_CONFIRMATION.into()));
    }
    state.store.release_session(&name).await?;
    let action = if returned {
        "session.export.rollback.override"
    } else {
        "session.export.rollback"
    };
    state.store.audit(&key.id, action, name.as_str()).await?;
    Ok((StatusCode::OK, Json(json!({"name": name}))))
}

async fn import(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
    ApiJson(request): ApiJson<ImportIn>,
) -> Reply {
    refresh_or_keep(&state.capacity);
    if !state.capacity.accepting() {
        return Err(ApiError::AtCapacity);
    }
    let transfer = transfer_key(request.transfer_key.expose())?;
    let sealed = STANDARD
        .decode(&request.bundle)
        .map_err(|_| ApiError::Invalid("bundle must be base64".into()))?;
    let bundle = Store::open_session_bundle(&sealed, &transfer).map_err(|_| {
        ApiError::Invalid("the bundle is damaged or was not sealed with this transferKey".into())
    })?;
    if let Some(url) = bundle.webhook_url()
        && !state.config.webhook_allow.permits(url)
    {
        return Err(ApiError::Invalid(
            "the webhook host is not allowed by FASTWA_WEBHOOK_ALLOW".into(),
        ));
    }
    let name = bundle.name().clone();
    let _tasks = state.running.lock(&name).await;
    if state.store.get(&name).await?.is_some() {
        return Err(ApiError::Conflict(
            "a session with this name already exists".into(),
        ));
    }
    state.store.import_session(bundle).await?;
    state
        .store
        .audit(&key.id, "session.import", name.as_str())
        .await?;
    let record = existing(&state, name.as_str()).await?;
    Ok((StatusCode::CREATED, Json(live_view(&state, &record))))
}
