use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use fastwa_core::domain::{ChatId, MessageId};
use fastwa_core::port::{Content, Outbound, Redacted, SendState};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::content::quote_of;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::{idempotency_key, sent_view, working_session, working_session_within_wait};
use crate::scopes::holds_session;
use crate::state::AppState;

const MAX_SEEN_IDS: usize = 100;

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
    state
        .auth
        .take_send_token(&caller.id, session.as_str())
        .map_err(ApiError::RateLimited)?;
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

async fn send_seen(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    ApiJson(request): ApiJson<SeenIn>,
) -> Reply {
    if request.message_ids.len() > MAX_SEEN_IDS {
        return Err(ApiError::BadRequest(format!(
            "messageIds holds at most {MAX_SEEN_IDS} ids"
        )));
    }
    let session = working_session_within_wait(&state, &request.session).await?;
    state
        .auth
        .take_send_token(&caller.id, session.as_str())
        .map_err(ApiError::RateLimited)?;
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
