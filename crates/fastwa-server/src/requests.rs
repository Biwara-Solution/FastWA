use std::time::Duration;

use axum::http::HeaderMap;
use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::messages::Sent;
use fastwa_core::port::{SessionRecord, SessionStore};
use fastwa_core::sessions::SessionState;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::AppState;

pub(crate) fn view(state: &AppState, record: &SessionRecord, live: &SessionState) -> Value {
    let config = serde_json::from_str(&record.config).unwrap_or_else(|_| json!({}));
    let mut shown = json!({
        "name": record.name,
        "status": live.status,
        "config": config,
        "presence": null,
        "timestamps": {"activity": null},
        "assignedWorker": state.config.worker_id,
    });
    if let Some(reason) = live.reason {
        shown["reason"] = json!(reason);
    }
    if let Some(me) = &live.me {
        shown["me"] = json!({"id": me.id, "pushName": me.push_name.expose()});
    }
    shown
}

pub(crate) fn live_view(state: &AppState, record: &SessionRecord) -> Value {
    view(state, record, &state.sessions.state(&record.name))
}

pub(crate) async fn existing(state: &AppState, raw: &str) -> Result<SessionRecord, ApiError> {
    let name = SessionName::try_from(raw).map_err(|_| ApiError::NotFound)?;
    state.store.get(&name).await?.ok_or(ApiError::NotFound)
}

const IDEMPOTENCY_KEY_MAX: usize = 256;
const WORKING_WAIT: Duration = Duration::from_secs(10);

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
