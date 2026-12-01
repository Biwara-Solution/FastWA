use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use fastwa_core::domain::SessionName;
use fastwa_store::{ApiKeyInfo, AuditNote};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::state::AppState;

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
const REPLAY_ACTION: &str = "webhooks.dead.replay";
const DISCARD_ACTION: &str = "webhooks.dead.discard";

#[derive(Deserialize)]
struct ListQuery {
    session: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayIn {
    session: Option<SessionName>,
    ids: Option<Vec<u64>>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/webhooks/dead", get(list))
        .route("/api/v1/webhooks/dead/replay", post(replay))
        .route("/api/v1/webhooks/dead/discard", post(discard))
}

async fn list(
    State(state): State<AppState>,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::Invalid("limit must be a number".into()))?;
    let session = query
        .session
        .map(SessionName::try_from)
        .transpose()
        .map_err(|_| ApiError::Invalid("session is not a valid session name".into()))?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ApiError::Invalid(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    let letters: Vec<Value> = state
        .store
        .dead_letters(session.as_ref(), limit)
        .await?
        .into_iter()
        .map(|letter| {
            json!({
                "id": letter.id,
                "session": letter.session,
                "event": letter.event,
                "eventId": letter.event_id,
                "attempts": letter.attempts,
                "enqueuedAt": letter.enqueued_at,
                "deadAt": letter.dead_at,
                "lastStatus": letter.last_status,
                "lastFailure": letter.last_failure,
            })
        })
        .collect();
    Ok(Json(Value::Array(letters)))
}

async fn replay(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
    ApiJson(request): ApiJson<ReplayIn>,
) -> Result<Json<Value>, ApiError> {
    if request
        .ids
        .as_ref()
        .is_some_and(|ids| ids.len() > MAX_LIMIT)
    {
        return Err(ApiError::BadRequest(format!(
            "ids must hold at most {MAX_LIMIT} entries"
        )));
    }
    let subject = request
        .session
        .as_ref()
        .map_or_else(String::new, |name| name.as_str().to_owned());
    let note = AuditNote::new(&key.id, REPLAY_ACTION, &subject);
    let replayed = state
        .store
        .replay_dead_letters_noted(
            request.session,
            request.ids,
            state.clock.now_millis(),
            Some(note),
        )
        .await?;
    Ok(Json(json!({"replayed": replayed})))
}

async fn discard(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
    ApiJson(request): ApiJson<ReplayIn>,
) -> Result<Json<Value>, ApiError> {
    if request
        .ids
        .as_ref()
        .is_some_and(|ids| ids.len() > MAX_LIMIT)
    {
        return Err(ApiError::BadRequest(format!(
            "ids must hold at most {MAX_LIMIT} entries"
        )));
    }
    let subject = request
        .session
        .as_ref()
        .map_or_else(String::new, |name| name.as_str().to_owned());
    let note = AuditNote::new(&key.id, DISCARD_ACTION, &subject);
    let discarded = state
        .store
        .discard_dead_letters_noted(request.session, request.ids, Some(note))
        .await?;
    Ok(Json(json!({"discarded": discarded})))
}
