use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use fastwa_core::domain::ChatId;
use fastwa_core::groups::ChatAction;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::working_session_within_wait;
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactQuery {
    contact_id: ChatId,
    session: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactIn {
    contact_id: ChatId,
    session: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameIn {
    first_name: Option<String>,
    last_name: Option<String>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/{session}/chats/{chat}/archive",
            post(|state, path| act(state, path, ChatAction::Archive)),
        )
        .route(
            "/api/v1/{session}/chats/{chat}/unarchive",
            post(|state, path| act(state, path, ChatAction::Unarchive)),
        )
        .route(
            "/api/v1/{session}/chats/{chat}/unread",
            post(|state, path| act(state, path, ChatAction::MarkUnread)),
        )
        .route(
            "/api/v1/{session}/chats/{chat}/messages/read",
            post(read_messages),
        )
        .route(
            "/api/v1/{session}/chats/{chat}",
            delete(|state, path| act(state, path, ChatAction::Delete)),
        )
        .route(
            "/api/v1/{session}/chats/{chat}/messages",
            delete(|state, path| act(state, path, ChatAction::Clear)),
        )
        .route("/api/v1/{session}/chats/{chat}/picture", get(picture))
        .route("/api/v1/contacts/about", get(about))
        .route(
            "/api/v1/contacts/block",
            post(|state, body| block(state, body, true)),
        )
        .route(
            "/api/v1/contacts/unblock",
            post(|state, body| block(state, body, false)),
        )
        .route("/api/v1/{session}/contacts/{chat}", put(save))
}

fn chat_of(raw: &str) -> Result<ChatId, ApiError> {
    ChatId::try_from(raw).map_err(|error| ApiError::Invalid(error.to_string()))
}

async fn act(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
    action: ChatAction,
) -> Reply {
    let chat = chat_of(&chat)?;
    let session = working_session_within_wait(&state, &session).await?;
    state.protocol.chat_action(&session, &chat, action).await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn read_messages(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Reply {
    let chat = chat_of(&chat)?;
    let session = working_session_within_wait(&state, &session).await?;
    state.messages.mark_seen(&session, &chat, &[]).await?;
    state
        .protocol
        .chat_action(&session, &chat, ChatAction::MarkRead)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"ids": []}))))
}

async fn picture(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Reply {
    let chat = chat_of(&chat)?;
    let session = working_session_within_wait(&state, &session).await?;
    let url = state.protocol.profile_picture_url(&session, &chat).await?;
    Ok((StatusCode::OK, Json(json!({"url": url}))))
}

async fn about(State(state): State<AppState>, Query(query): Query<ContactQuery>) -> Reply {
    let session = working_session_within_wait(&state, &query.session).await?;
    let about = state
        .protocol
        .contact_about(&session, &query.contact_id)
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({"about": about.as_ref().map(fastwa_core::port::Redacted::expose)})),
    ))
}

async fn block(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ContactIn>,
    block: bool,
) -> Reply {
    let session = working_session_within_wait(&state, &request.session).await?;
    state
        .protocol
        .contact_block(&session, &request.contact_id, block)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn save(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
    ApiJson(request): ApiJson<NameIn>,
) -> Reply {
    let contact = chat_of(&chat)?;
    let name = [request.first_name, request.last_name]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        return Err(ApiError::Invalid(
            "firstName or lastName is required".into(),
        ));
    }
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .contact_save(&session, &contact, &name)
        .await?;
    Ok((StatusCode::OK, Json(json!({}))))
}
