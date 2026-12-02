use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use fastwa_core::domain::SessionName;
use fastwa_core::port::Redacted;
use fastwa_store::{ADMIN_ID, ApiKeyInfo, AuditNote, NewKey};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access::phone_digits;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::scopes::{ALL_RECIPIENTS, SCOPES, is_admin};
use crate::state::AppState;

const GROUP_ID_MIN_DIGITS: usize = 16;
const MAX_OVERLAP_SECONDS: u64 = 604_800;
const REPLACEMENT_LENGTH: std::ops::RangeInclusive<usize> = 32..=256;
const WEBHOOK_KEY_LENGTH: std::ops::RangeInclusive<usize> = 1..=256;
const SESSION_PREFIX_LENGTH: std::ops::RangeInclusive<usize> = 2..=40;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CreateIn {
    scopes: Vec<String>,
    #[serde(default)]
    sessions: Vec<SessionName>,
    #[serde(default)]
    recipients: Vec<String>,
    daily_send_cap: Option<u32>,
    session_prefix: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RotateIn {
    key: Option<String>,
    #[serde(default)]
    overlap_seconds: u64,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/keys", post(create).get(list))
        .route("/api/v1/keys/self", get(own))
        .route("/api/v1/keys/{id}", delete(revoke))
        .route("/api/v1/keys/{id}/rotate", post(rotate))
        .route(
            "/api/v1/sessions/{name}/webhook-key/rotate",
            post(rotate_webhook_key),
        )
}

fn invalid(message: &str) -> ApiError {
    ApiError::Invalid(message.to_owned())
}

fn view(info: &ApiKeyInfo) -> Value {
    json!({
        "id": info.id,
        "scopes": info.scopes,
        "sessions": info.sessions,
        "recipients": info.recipients,
        "dailySendCap": info.daily_send_cap,
        "sessionPrefix": info.session_prefix,
        "previousKeyValidUntil": info.previous_until,
    })
}

fn checked_overlap(request: &RotateIn) -> Result<u64, ApiError> {
    if request.overlap_seconds > MAX_OVERLAP_SECONDS {
        return Err(invalid("overlapSeconds is at most 604800"));
    }
    Ok(request.overlap_seconds)
}

fn is_phone_or_group(entry: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    phone_digits(entry).is_ok()
        || match entry.split_once('-') {
            Some((creator, created)) => phone_digits(creator).is_ok() && digits(created),
            None => entry.len() >= GROUP_ID_MIN_DIGITS && digits(entry),
        }
}

fn is_session_prefix(prefix: &str) -> bool {
    SESSION_PREFIX_LENGTH.contains(&prefix.len())
        && prefix.ends_with('-')
        && prefix
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    ApiJson(request): ApiJson<CreateIn>,
) -> Reply {
    if request.scopes.is_empty()
        || request
            .scopes
            .iter()
            .any(|scope| !SCOPES.contains(&scope.as_str()))
    {
        return Err(ApiError::Invalid(format!(
            "scopes must be a non-empty list of: {}",
            SCOPES.join(", ")
        )));
    }
    if request
        .recipients
        .iter()
        .any(|entry| entry != ALL_RECIPIENTS && !is_phone_or_group(entry))
    {
        return Err(invalid(
            "recipients are phone numbers of 7 to 15 digits, group ids without @g.us, or * for every chat",
        ));
    }
    if request.daily_send_cap == Some(0) {
        return Err(invalid("dailySendCap must be at least 1"));
    }
    if let Some(prefix) = &request.session_prefix {
        if !is_session_prefix(prefix) {
            return Err(invalid(
                "sessionPrefix is 2 to 40 lowercase letters, digits or dashes, and ends with a dash",
            ));
        }
        if !request.sessions.is_empty() {
            return Err(invalid("a key takes sessions or sessionPrefix, not both"));
        }
    }
    let new = NewKey {
        scopes: request.scopes,
        sessions: request.sessions,
        recipients: request.recipients,
        daily_send_cap: request.daily_send_cap,
        session_prefix: request.session_prefix,
    };
    let note = AuditNote::new(&caller.id, "key.create", "");
    let (info, token) = state.store.create_api_key_noted(new, Some(note)).await?;
    let mut body = view(&info);
    body["key"] = json!(token.expose());
    Ok((StatusCode::CREATED, Json(body)))
}

async fn list(State(state): State<AppState>) -> Reply {
    let keys: Vec<Value> = state
        .store
        .list_api_keys()
        .await?
        .iter()
        .map(view)
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(keys))))
}

async fn own(State(state): State<AppState>, Extension(caller): Extension<ApiKeyInfo>) -> Reply {
    if is_admin(&caller) {
        return Ok((StatusCode::OK, Json(json!({"admin": true}))));
    }
    let mut body = view(&caller);
    body["sentToday"] = json!(state.store.sent_today(&caller.id).await?);
    Ok((StatusCode::OK, Json(body)))
}

async fn revoke(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if id == ADMIN_ID {
        return Err(invalid(
            "the worker key cannot be revoked; rotate it, or change FASTWA_API_KEY and restart",
        ));
    }
    let note = AuditNote::new(&caller.id, "key.revoke", &id);
    if !state.store.revoke_api_key_noted(&id, Some(note)).await? {
        return Err(ApiError::NotFound);
    }
    state.auth.forget(&id);
    Ok(StatusCode::NO_CONTENT)
}

async fn rotate(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<RotateIn>,
) -> Reply {
    let overlap = checked_overlap(&request)?;
    let replacement = match (id == ADMIN_ID, request.key) {
        (true, Some(key)) if REPLACEMENT_LENGTH.contains(&key.len()) && key.is_ascii() => {
            Some(Redacted::new(key))
        }
        (true, _) => {
            return Err(invalid(
                "the worker key needs a replacement in key: 32 to 256 ASCII characters",
            ));
        }
        (false, None) => None,
        (false, Some(_)) => return Err(invalid("key is only for the worker key")),
    };
    let supplied = replacement.is_some();
    let note = AuditNote::new(&caller.id, "key.rotate", &id);
    let issued = state
        .store
        .rotate_api_key_noted(&id, replacement, overlap, Some(note))
        .await?
        .ok_or(ApiError::NotFound)?;
    state.auth.forget(&id);
    let mut body = json!({"id": id, "overlapSeconds": overlap});
    if !supplied {
        body["key"] = json!(issued.expose());
    }
    Ok((StatusCode::OK, Json(body)))
}

async fn rotate_webhook_key(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<RotateIn>,
) -> Reply {
    let overlap = checked_overlap(&request)?;
    let key = request
        .key
        .filter(|key| WEBHOOK_KEY_LENGTH.contains(&key.len()))
        .ok_or_else(|| invalid("key is required: 1 to 256 characters"))?;
    let name = SessionName::try_from(name).map_err(|_| ApiError::NotFound)?;
    let note = AuditNote::new(&caller.id, "webhook_key.rotate", name.as_str());
    state
        .store
        .rotate_webhook_key_noted(&name, &Redacted::new(key), overlap, Some(note))
        .await?;
    Ok((StatusCode::OK, Json(json!({"overlapSeconds": overlap}))))
}
