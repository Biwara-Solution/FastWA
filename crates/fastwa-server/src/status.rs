use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use fastwa_core::directory::Directory;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::working_session_within_wait;
use crate::scopes::{holds_chat, is_admin};
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

const OPAQUE_ALPHA: u32 = 0xFF00_0000;
const CONTACTS_PAGE: usize = 1000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStatusIn {
    text: String,
    background_color: String,
    contacts: Option<Vec<ChatId>>,
}

#[derive(Deserialize)]
pub struct DeleteStatusIn {
    id: String,
    contacts: Option<Vec<ChatId>>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/{session}/status/text", post(text))
        .route("/api/v1/{session}/status/delete", post(delete))
        .route("/api/v1/{session}/status/new-message-id", get(new_id))
        .route("/api/v1/{session}/new-message-id", get(new_id))
}

fn argb_of(color: &str) -> Result<u32, ApiError> {
    color
        .strip_prefix('#')
        .filter(|hex| hex.len() == 6)
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .map(|rgb| OPAQUE_ALPHA | rgb)
        .ok_or_else(|| ApiError::Invalid("backgroundColor must look like #38b42f".into()))
}

async fn audience(
    state: &AppState,
    caller: &ApiKeyInfo,
    session: &SessionName,
    given: Option<Vec<ChatId>>,
) -> Result<Vec<ChatId>, ApiError> {
    let mut audience = match given {
        Some(contacts) => {
            if contacts
                .iter()
                .any(|contact| !is_admin(caller) && !holds_chat(caller, contact.as_str()))
            {
                return Err(ApiError::Forbidden);
            }
            contacts
        }
        None => state
            .store
            .contacts(session, CONTACTS_PAGE, 0)
            .await?
            .into_iter()
            .map(|contact| contact.id)
            .filter(|id| is_admin(caller) || holds_chat(caller, id.as_str()))
            .collect(),
    };
    audience.retain(ChatId::is_direct);
    if audience.is_empty() {
        return Err(ApiError::Invalid(
            "the status has no contacts to go to; pass contacts or let the account sync its contacts"
                .into(),
        ));
    }
    Ok(audience)
}

async fn text(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<TextStatusIn>,
) -> Reply {
    if request.text.is_empty() {
        return Err(ApiError::Invalid("text is required".into()));
    }
    let background = argb_of(&request.background_color)?;
    let session = working_session_within_wait(&state, &session).await?;
    let to = audience(&state, &caller, &session, request.contacts).await?;
    let id = state
        .protocol
        .status_text(&session, &request.text, background, &to)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id}))))
}

async fn delete(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<DeleteStatusIn>,
) -> Reply {
    let id = MessageId::try_from(request.id.as_str())
        .map_err(|error| ApiError::Invalid(error.to_string()))?;
    let session = working_session_within_wait(&state, &session).await?;
    let to = audience(&state, &caller, &session, request.contacts).await?;
    state.protocol.status_delete(&session, &id, &to).await?;
    Ok((StatusCode::CREATED, Json(json!({}))))
}

async fn new_id(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let id = state.protocol.new_message_id(&session).await?;
    Ok((StatusCode::OK, Json(json!({"id": id}))))
}
