use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::port::PresenceState;
use serde_json::{Value, json};

use crate::access::session_in;
use crate::error::ApiError;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/{session}/presence/{chat}/subscribe",
            post(subscribe),
        )
        .route("/api/v1/{session}/presence/{chat}", get(read))
}

fn label(state: PresenceState) -> &'static str {
    match state {
        PresenceState::Offline => "offline",
        PresenceState::Online => "online",
        PresenceState::Typing => "typing",
        PresenceState::Recording => "recording",
        PresenceState::Paused => "paused",
    }
}

async fn open(
    state: &AppState,
    session: &str,
    chat: String,
) -> Result<(SessionName, ChatId), ApiError> {
    let chat = ChatId::try_from(chat).map_err(|error| ApiError::Invalid(error.to_string()))?;
    let name = session_in(state, session, &[SessionStatus::Working]).await?;
    Ok((name, chat))
}

async fn watch(state: &AppState, name: &SessionName, chat: &ChatId) -> Result<(), ApiError> {
    state.protocol.subscribe_presence(name, chat).await?;
    state.sessions.presence().watch(name, chat);
    Ok(())
}

async fn subscribe(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (name, chat) = open(&state, &session, chat).await?;
    watch(&state, &name, &chat).await?;
    Ok(StatusCode::CREATED)
}

async fn read(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (name, chat) = open(&state, &session, chat).await?;
    let book = state.sessions.presence();
    if !book.is_watched(&name, &chat) {
        watch(&state, &name, &chat).await?;
    }
    let presences: Vec<Value> = book
        .last(&name, &chat)
        .map(
            |last| json!({"participant": chat, "lastKnownPresence": label(last), "lastSeen": null}),
        )
        .into_iter()
        .collect();
    Ok(Json(json!({"id": chat, "presences": presences})))
}
