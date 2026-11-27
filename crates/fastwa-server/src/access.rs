use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::SessionStore;

use crate::error::ApiError;
use crate::state::AppState;

fn label(status: SessionStatus) -> String {
    serde_json::to_string(&status).map_or_else(|_| String::new(), |text| text.replace('"', ""))
}

pub async fn session_in(
    state: &AppState,
    raw: &str,
    allowed: &[SessionStatus],
) -> Result<SessionName, ApiError> {
    let name = SessionName::try_from(raw)
        .map_err(|_| ApiError::Invalid("the session does not exist".into()))?;
    if state.store.get(&name).await?.is_none() {
        return Err(ApiError::Invalid("the session does not exist".into()));
    }
    let status = state.sessions.state(&name).status;
    if allowed.contains(&status) {
        return Ok(name);
    }
    let expected: Vec<String> = allowed.iter().copied().map(label).collect();
    Err(ApiError::Invalid(format!(
        "the session is {}, and this route needs {}; try again later or restart the session",
        label(status),
        expected.join(" or "),
    )))
}
