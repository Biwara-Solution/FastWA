use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use fastwa_core::channels::ChannelInfo;
use fastwa_core::domain::ChatId;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::working_session_within_wait;
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

const CHANNEL_SERVER: &str = "@newsletter";

#[derive(Deserialize)]
pub struct CreateIn {
    name: String,
    description: Option<String>,
}

#[derive(Deserialize)]
pub struct RejectIn {
    from: ChatId,
    id: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/{session}/channels", get(list).post(create))
        .route("/api/v1/{session}/channels/{id}", get(show))
        .route(
            "/api/v1/{session}/channels/{id}/follow",
            post(|state, path| follow(state, path, true)),
        )
        .route(
            "/api/v1/{session}/channels/{id}/unfollow",
            post(|state, path| follow(state, path, false)),
        )
        .route(
            "/api/v1/{session}/channels/{id}/mute",
            post(|state, path| mute(state, path, true)),
        )
        .route(
            "/api/v1/{session}/channels/{id}/unmute",
            post(|state, path| mute(state, path, false)),
        )
        .route("/api/v1/{session}/calls/reject", post(reject_call))
}

fn channel_of(raw: &str) -> Result<ChatId, ApiError> {
    ChatId::try_from(raw)
        .ok()
        .filter(|channel| channel.as_str().ends_with(CHANNEL_SERVER))
        .ok_or_else(|| ApiError::Invalid("the channel id must end with @newsletter".into()))
}

fn channel_json(channel: &ChannelInfo) -> Value {
    json!({
        "id": channel.id,
        "name": channel.name.expose(),
        "description": channel.description.expose(),
        "invite": channel.invite,
        "preview": channel.preview,
        "picture": channel.picture,
        "verified": channel.verified,
        "role": channel.role,
        "subscribersCount": channel.subscribers,
    })
}

async fn list(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let channels = state.protocol.channel_list(&session).await?;
    Ok((
        StatusCode::OK,
        Json(Value::Array(channels.iter().map(channel_json).collect())),
    ))
}

async fn create(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<CreateIn>,
) -> Reply {
    if request.name.is_empty() {
        return Err(ApiError::Invalid("name is required".into()));
    }
    let session = working_session_within_wait(&state, &session).await?;
    let channel = state
        .protocol
        .channel_create(&session, &request.name, request.description.as_deref())
        .await?;
    Ok((StatusCode::CREATED, Json(channel_json(&channel))))
}

async fn show(State(state): State<AppState>, Path((session, id)): Path<(String, String)>) -> Reply {
    let channel = channel_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    let found = state.protocol.channel_get(&session, &channel).await?;
    Ok((StatusCode::OK, Json(channel_json(&found))))
}

async fn follow(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    follow: bool,
) -> Reply {
    let channel = channel_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .channel_follow(&session, &channel, follow)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn mute(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    mute: bool,
) -> Reply {
    let channel = channel_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .channel_mute(&session, &channel, mute)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn reject_call(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<RejectIn>,
) -> Reply {
    if request.id.is_empty() {
        return Err(ApiError::Invalid("id is required".into()));
    }
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .call_reject(&session, &request.from, &request.id)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}
