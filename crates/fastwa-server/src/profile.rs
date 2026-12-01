use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{PresenceState, SessionStore};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::working_session_within_wait;
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

const PICTURE_MAX_BYTES: usize = 5 * 1024 * 1024;

#[derive(Deserialize)]
pub struct NameIn {
    name: String,
}

#[derive(Deserialize)]
pub struct StatusIn {
    status: String,
}

#[derive(Deserialize)]
pub struct PictureFile {
    data: Option<String>,
    url: Option<String>,
}

#[derive(Deserialize)]
pub struct PictureIn {
    file: PictureFile,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceIn {
    chat_id: Option<ChatId>,
    presence: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sessions/{name}/me", get(me))
        .route("/api/v1/{session}/profile", get(show))
        .route("/api/v1/{session}/profile/name", put(set_name))
        .route("/api/v1/{session}/profile/status", put(set_status))
        .route(
            "/api/v1/{session}/profile/picture",
            put(set_picture).delete(remove_picture),
        )
        .route("/api/v1/{session}/presence", post(set_presence))
}

fn done() -> (StatusCode, Json<Value>) {
    (StatusCode::OK, Json(json!({"success": true})))
}

fn own_id(state: &AppState, name: &SessionName) -> Result<(ChatId, String), ApiError> {
    let me = state
        .sessions
        .state(name)
        .me
        .ok_or_else(|| ApiError::Invalid("the session has no account yet".into()))?;
    Ok((me.id, me.push_name.expose().to_owned()))
}

async fn me(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    let name = SessionName::try_from(name.as_str()).map_err(|_| ApiError::NotFound)?;
    if state.store.get(&name).await?.is_none() {
        return Err(ApiError::NotFound);
    }
    let (id, push_name) = own_id(&state, &name)?;
    Ok((
        StatusCode::OK,
        Json(json!({"id": id, "pushName": push_name})),
    ))
}

async fn show(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let name = working_session_within_wait(&state, &session).await?;
    let (id, push_name) = own_id(&state, &name)?;
    let picture = state.protocol.profile_picture_url(&name, &id).await?;
    Ok((
        StatusCode::OK,
        Json(json!({"id": id, "name": push_name, "picture": picture})),
    ))
}

async fn set_name(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<NameIn>,
) -> Reply {
    if request.name.is_empty() {
        return Err(ApiError::Invalid("name is required".into()));
    }
    let name = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .profile_set_name(&name, &request.name)
        .await?;
    Ok(done())
}

async fn set_status(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<StatusIn>,
) -> Reply {
    let name = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .profile_set_about(&name, &request.status)
        .await?;
    Ok(done())
}

pub(crate) fn decode_picture(file: PictureFile) -> Result<Vec<u8>, ApiError> {
    let data = match (file.data, file.url) {
        (Some(data), _) => data,
        (None, Some(_)) => {
            return Err(ApiError::Invalid(
                "file.url is not fetched; send the bytes as base64 in file.data".into(),
            ));
        }
        (None, None) => return Err(ApiError::Invalid("file.data is required".into())),
    };
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| ApiError::Invalid("file.data is not valid base64".into()))?;
    if bytes.is_empty() || bytes.len() > PICTURE_MAX_BYTES {
        return Err(ApiError::Invalid(
            "the picture must be 1 byte to 5 MiB".into(),
        ));
    }
    Ok(bytes)
}

async fn set_picture(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<PictureIn>,
) -> Reply {
    let bytes = decode_picture(request.file)?;
    let name = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .profile_set_picture(&name, Some(&bytes))
        .await?;
    Ok(done())
}

async fn remove_picture(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let name = working_session_within_wait(&state, &session).await?;
    state.protocol.profile_set_picture(&name, None).await?;
    Ok(done())
}

fn presence_of(raw: &str) -> Result<PresenceState, ApiError> {
    match raw {
        "online" => Ok(PresenceState::Online),
        "offline" => Ok(PresenceState::Offline),
        "typing" => Ok(PresenceState::Typing),
        "recording" => Ok(PresenceState::Recording),
        "paused" => Ok(PresenceState::Paused),
        _ => Err(ApiError::Invalid(
            "presence must be online, offline, typing, recording or paused".into(),
        )),
    }
}

async fn set_presence(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<PresenceIn>,
) -> Reply {
    let presence = presence_of(&request.presence)?;
    let needs_chat = !matches!(presence, PresenceState::Online | PresenceState::Offline);
    if needs_chat && request.chat_id.is_none() {
        return Err(ApiError::Invalid(
            "chatId is required for typing, recording and paused".into(),
        ));
    }
    let name = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .set_presence(&name, request.chat_id.as_ref(), presence)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}
