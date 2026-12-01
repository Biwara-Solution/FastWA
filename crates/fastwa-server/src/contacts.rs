use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use fastwa_core::domain::{ChatId, SessionStatus};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access::{phone_digits, session_in};
use crate::error::ApiError;
use crate::scopes::{holds_chat, is_admin};
use crate::state::AppState;

#[derive(Deserialize)]
struct ExistsQuery {
    phone: Option<String>,
    session: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PictureQuery {
    contact_id: Option<String>,
    session: Option<String>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/contacts/check-exists", get(check_exists))
        .route("/api/v1/contacts/profile-picture", get(profile_picture))
        .route("/api/v1/{session}/lids/{id}", get(lid))
        .route("/api/v1/{session}/lids/pn/{phone}", get(lid_of_phone))
}

fn bad_query(_: QueryRejection) -> ApiError {
    ApiError::Invalid("the query string is not valid".into())
}

fn required(value: Option<String>, field: &str) -> Result<String, ApiError> {
    value
        .filter(|text| !text.is_empty())
        .ok_or_else(|| ApiError::Invalid(format!("{field} is required")))
}

async fn check_exists(
    State(state): State<AppState>,
    query: Result<Query<ExistsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(bad_query)?;
    let phone = required(query.phone, "phone")?;
    let phone = phone_digits(&phone)?;
    let session = required(query.session, "session")?;
    let name = session_in(&state, &session, &[SessionStatus::Working]).await?;
    Ok(Json(
        match state.protocol.number_exists(&name, phone).await? {
            Some(chat) => json!({"numberExists": true, "chatId": chat}),
            None => json!({"numberExists": false}),
        },
    ))
}

async fn profile_picture(
    State(state): State<AppState>,
    query: Result<Query<PictureQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(bad_query)?;
    let contact = required(query.contact_id, "contactId")?;
    let chat = ChatId::try_from(contact).map_err(|error| ApiError::Invalid(error.to_string()))?;
    let session = required(query.session, "session")?;
    let name = session_in(&state, &session, &[SessionStatus::Working]).await?;
    let url = state.protocol.profile_picture_url(&name, &chat).await?;
    Ok(Json(json!({"profilePictureURL": url})))
}

async fn lid(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path((session, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let id = if id.contains('@') {
        id
    } else {
        format!("{id}@lid")
    };
    let lid = ChatId::try_from(id)
        .ok()
        .filter(|chat| chat.as_str().ends_with("@lid"))
        .ok_or_else(|| ApiError::Invalid("Invalid LID - it must end with @lid".into()))?;
    let name = session_in(&state, &session, &[SessionStatus::Working]).await?;
    let phone = state.protocol.lookup_lid(&name, &lid).await?;
    if let Some(found) = &phone
        && !is_admin(&caller)
        && !holds_chat(&caller, found.as_str())
    {
        return Err(ApiError::NotFound);
    }
    Ok(Json(json!({"lid": lid, "pn": phone})))
}

async fn lid_of_phone(
    State(state): State<AppState>,
    Path((session, phone)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let digits = phone.strip_suffix("@c.us").unwrap_or(&phone);
    let pn = ChatId::try_from(format!("{}@c.us", phone_digits(digits)?))
        .map_err(|error| ApiError::Invalid(error.to_string()))?;
    let name = session_in(&state, &session, &[SessionStatus::Working]).await?;
    let lid = state.protocol.lookup_lid(&name, &pn).await?;
    Ok(Json(json!({"lid": lid, "pn": pn})))
}
