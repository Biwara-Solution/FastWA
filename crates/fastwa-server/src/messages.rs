use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::messages::bare_id;
use fastwa_core::port::{MessageStore, SessionStore};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::working_session_within_wait;
use crate::state::AppState;

const DEFAULT_RECENT_LIMIT: usize = 10;
const MAX_RECENT_LIMIT: usize = 100;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
pub struct EditIn {
    text: String,
}

#[derive(Deserialize)]
struct RecentQuery {
    limit: Option<usize>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/{session}/chats/{chat}/messages", get(recent))
        .route(
            "/api/v1/{session}/chats/{chat}/messages/{id}",
            put(edit).delete(remove),
        )
}

fn chat_of(raw: &str) -> Result<ChatId, ApiError> {
    ChatId::try_from(raw).map_err(|error| ApiError::Invalid(error.to_string()))
}

fn message_of(raw: &str) -> Result<MessageId, ApiError> {
    MessageId::try_from(raw).map_err(|error| ApiError::Invalid(error.to_string()))
}

async fn edit(
    State(state): State<AppState>,
    Path((session, chat, id)): Path<(String, String, String)>,
    ApiJson(request): ApiJson<EditIn>,
) -> Reply {
    if request.text.is_empty() {
        return Err(ApiError::Invalid("text is required".into()));
    }
    let (chat, id) = (chat_of(&chat)?, message_of(&id)?);
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .edit(&session, &chat, &bare_id(&id), &request.text)
        .await?;
    Ok((StatusCode::OK, Json(json!({}))))
}

async fn remove(
    State(state): State<AppState>,
    Path((session, chat, id)): Path<(String, String, String)>,
) -> Result<StatusCode, ApiError> {
    let (chat, id) = (chat_of(&chat)?, message_of(&id)?);
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .delete(&session, &chat, &bare_id(&id))
        .await?;
    Ok(StatusCode::OK)
}

async fn recent(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
    query: Result<Query<RecentQuery>, QueryRejection>,
) -> Reply {
    let Query(query) =
        query.map_err(|_| ApiError::Invalid("limit must be a whole number".into()))?;
    let name = SessionName::try_from(session.as_str()).map_err(|_| ApiError::NotFound)?;
    state.store.get(&name).await?.ok_or(ApiError::NotFound)?;
    let chat = chat_of(&chat)?;
    let limit = query
        .limit
        .unwrap_or(DEFAULT_RECENT_LIMIT)
        .min(MAX_RECENT_LIMIT);
    let messages: Vec<Value> = state
        .store
        .recent(&name, &chat, limit)
        .await?
        .iter()
        .map(|message| {
            json!({
                "id": format!("{}_{chat}_{}", message.from_me, message.id),
                "timestamp": message.at_secs,
                "fromMe": message.from_me,
                "body": "",
                "hasMedia": false,
            })
        })
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(messages))))
}
