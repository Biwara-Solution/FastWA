use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use fastwa_core::domain::{ChatId, MessageId, SessionName, SessionStatus};
use fastwa_core::messages::{Messages, Sent};
use fastwa_core::port::{Content, Outbound, Redacted, SendState, SessionStore};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::content::quote_of;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::scopes::holds_session;
use crate::state::AppState;

const IDEMPOTENCY_KEY_MAX: usize = 256;
const WORKING_WAIT: Duration = Duration::from_secs(10);
const SWEEP_INTERVAL: Duration = Duration::from_hours(1);

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextIn {
    session: String,
    chat_id: ChatId,
    text: String,
    #[serde(rename = "reply_to")]
    reply_to: Option<String>,
    mentions: Option<Vec<ChatId>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenIn {
    session: String,
    chat_id: ChatId,
    #[serde(default)]
    message_ids: Vec<MessageId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatIn {
    session: String,
    chat_id: ChatId,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sendText", post(send_text))
        .route("/api/v1/sendSeen", post(send_seen))
        .route("/api/v1/startTyping", post(start_typing))
        .route("/api/v1/stopTyping", post(stop_typing))
        .route("/api/v1/sends/{key}", get(send_status))
}

pub async fn working_session(state: &AppState, raw: &str) -> Result<SessionName, ApiError> {
    let name = SessionName::try_from(raw).map_err(|_| ApiError::NotFound)?;
    if state.store.get(&name).await?.is_none() {
        return Err(ApiError::NotFound);
    }
    match state.sessions.state(&name).status {
        SessionStatus::Working => Ok(name),
        SessionStatus::Stopped => Err(ApiError::NotFound),
        _ => Err(ApiError::Invalid("the session is not WORKING".into())),
    }
}

pub async fn working_session_within_wait(
    state: &AppState,
    raw: &str,
) -> Result<SessionName, ApiError> {
    if let Ok(name) = SessionName::try_from(raw) {
        state
            .sessions
            .wait_while_starting(&name, WORKING_WAIT)
            .await;
    }
    working_session(state, raw).await
}

pub(crate) fn idempotency_key(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(value) = headers.get("Idempotency-Key") else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .filter(|key| {
            !key.is_empty()
                && key.len() <= IDEMPOTENCY_KEY_MAX
                && key.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .map(|key| Some(key.to_owned()))
        .ok_or_else(|| {
            ApiError::BadRequest(format!(
                "Idempotency-Key must be 1 to {IDEMPOTENCY_KEY_MAX} visible ASCII characters"
            ))
        })
}

pub(crate) fn sent_view(chat: &ChatId, sent: &Sent, has_media: bool) -> Value {
    json!({
        "id": sent.id,
        "timestamp": sent.at_millis / 1000,
        "fromMe": true,
        "to": chat,
        "source": "api",
        "hasMedia": has_media,
    })
}

async fn send_text(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<TextIn>,
) -> Reply {
    if request.text.is_empty() {
        return Err(ApiError::Invalid("text is required".into()));
    }
    let quote = quote_of(
        &request.chat_id,
        request.reply_to.as_deref(),
        request.mentions.unwrap_or_default(),
    )?;
    let session = working_session(&state, &request.session).await?;
    let key = idempotency_key(&headers)?;
    let sent = if quote.is_empty() {
        state
            .messages
            .send_text(
                &session,
                &request.chat_id,
                &request.text,
                &caller.id,
                key.as_deref(),
            )
            .await?
    } else {
        let message = Outbound {
            content: Content::Text(Redacted::new(request.text)),
            quote,
        };
        state
            .messages
            .send_outbound(
                &session,
                &request.chat_id,
                &message,
                &caller.id,
                key.as_deref(),
            )
            .await?
    };
    Ok((
        StatusCode::CREATED,
        Json(sent_view(&request.chat_id, &sent, false)),
    ))
}

async fn send_seen(State(state): State<AppState>, ApiJson(request): ApiJson<SeenIn>) -> Reply {
    let session = working_session_within_wait(&state, &request.session).await?;
    state
        .messages
        .mark_seen(&session, &request.chat_id, &request.message_ids)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn typing(state: &AppState, request: ChatIn, typing: bool) -> Reply {
    let session = working_session_within_wait(state, &request.session).await?;
    state
        .protocol
        .set_typing(&session, &request.chat_id, typing)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn start_typing(State(state): State<AppState>, ApiJson(request): ApiJson<ChatIn>) -> Reply {
    typing(&state, request, true).await
}

async fn stop_typing(State(state): State<AppState>, ApiJson(request): ApiJson<ChatIn>) -> Reply {
    typing(&state, request, false).await
}

async fn send_status(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(key): Path<String>,
) -> Reply {
    let record = state
        .messages
        .status(&caller.id, &key)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !holds_session(&caller, record.session.as_str()) {
        return Err(ApiError::NotFound);
    }
    let body = match record.state {
        SendState::Pending => json!({"status": "pending", "id": record.message_id}),
        SendState::Sent => json!({"status": "sent", "id": record.message_id}),
        SendState::Failed { code } => {
            json!({"status": "failed", "id": record.message_id, "code": code})
        }
        SendState::Unknown => json!({"status": "unknown", "id": record.message_id}),
    };
    Ok((StatusCode::OK, Json(body)))
}

pub async fn maintain(messages: Arc<Messages>) {
    loop {
        if let Err(error) = messages.sweep().await {
            tracing::warn!(%error, "send ledger sweep failed");
        }
        tokio::time::sleep(SWEEP_INTERVAL).await;
    }
}
