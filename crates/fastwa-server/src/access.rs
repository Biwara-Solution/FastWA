use std::ops::RangeInclusive;

use std::collections::BTreeMap;

use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::SessionStore;

use crate::error::ApiError;
use crate::state::AppState;

const PHONE_DIGITS: RangeInclusive<usize> = 7..=15;

pub(crate) fn label(status: SessionStatus) -> String {
    serde_json::to_string(&status).map_or_else(|_| String::new(), |text| text.replace('"', ""))
}

pub async fn session_counts(state: &AppState) -> Result<BTreeMap<String, u64>, ApiError> {
    let mut counts: BTreeMap<String, u64> = [
        SessionStatus::Stopped,
        SessionStatus::Starting,
        SessionStatus::ScanQrCode,
        SessionStatus::Working,
        SessionStatus::Failed,
    ]
    .into_iter()
    .map(|status| (label(status), 0))
    .collect();
    for record in state.store.list().await? {
        let status = state.sessions.state(&record.name).status;
        *counts.entry(label(status)).or_default() += 1;
    }
    Ok(counts)
}

pub fn phone_digits(phone: &str) -> Result<&str, ApiError> {
    if PHONE_DIGITS.contains(&phone.len()) && phone.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(phone)
    } else {
        Err(ApiError::Invalid(
            "the phone number must be 7 to 15 digits with the country code and no symbols".into(),
        ))
    }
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
