use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use fastwa_core::domain::{ChatId, SessionStatus};
use fastwa_core::port::GroupMember;

use crate::access::session_in;
use crate::error::ApiError;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/v1/{session}/groups/{chat}/participants/v2",
        get(participants),
    )
}

async fn participants(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Result<Json<Vec<GroupMember>>, ApiError> {
    let group = ChatId::try_from(chat)
        .ok()
        .filter(ChatId::is_group)
        .ok_or_else(|| ApiError::Invalid("the group id must end with @g.us".into()))?;
    let name = session_in(&state, &session, &[SessionStatus::Working]).await?;
    Ok(Json(
        state.protocol.group_participants(&name, &group).await?,
    ))
}
