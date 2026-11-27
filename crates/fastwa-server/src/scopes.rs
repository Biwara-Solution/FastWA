use std::collections::HashMap;

use axum::body::Body;
use axum::extract::{FromRequestParts, MatchedPath, Query, RawPathParams, Request};
use axum::http::Method;
use fastwa_store::ApiKeyInfo;
use serde_json::Value;

use crate::error::ApiError;
use crate::state::AppState;

pub const SCOPES: [&str; 8] = [
    "sessions:read",
    "sessions:write",
    "messages:send",
    "messages:read",
    "contacts:read",
    "presence:read",
    "server:read",
    "backup:export",
];
pub const ALL_RECIPIENTS: &str = "*";

const SESSION_PARAMS: [&str; 2] = ["session", "name"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub scope: &'static str,
    pub bound_to_session: bool,
    pub counts_as_send: bool,
}

const fn open(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: false,
        counts_as_send: false,
    }
}

const fn bound(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: true,
        counts_as_send: false,
    }
}

const fn counted(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: true,
        counts_as_send: true,
    }
}

const RULES: &[(&str, &str, Rule)] = &[
    ("GET", "/api/server/version", open("server:read")),
    ("GET", "/api/v2/server/load", open("server:read")),
    ("GET", "/api/v2/backup", open("backup:export")),
    ("GET", "/api/sessions", open("sessions:read")),
    ("GET", "/api/sessions/{name}", bound("sessions:read")),
    (
        "GET",
        "/api/sessions/{name}/capping",
        bound("sessions:read"),
    ),
    ("PUT", "/api/sessions/{name}", bound("sessions:write")),
    ("DELETE", "/api/sessions/{name}", bound("sessions:write")),
    (
        "POST",
        "/api/sessions/{name}/start",
        bound("sessions:write"),
    ),
    ("POST", "/api/sessions/{name}/stop", bound("sessions:write")),
    (
        "POST",
        "/api/sessions/{name}/restart",
        bound("sessions:write"),
    ),
    (
        "POST",
        "/api/sessions/{name}/logout",
        bound("sessions:write"),
    ),
    ("GET", "/api/{session}/auth/qr", bound("sessions:write")),
    (
        "POST",
        "/api/{session}/auth/request-code",
        bound("sessions:write"),
    ),
    ("POST", "/api/sendText", counted("messages:send")),
    ("POST", "/api/sendSeen", bound("messages:send")),
    ("POST", "/api/startTyping", bound("messages:send")),
    ("POST", "/api/stopTyping", bound("messages:send")),
    (
        "GET",
        "/api/{session}/chats/{chat}/messages",
        bound("messages:read"),
    ),
    (
        "PUT",
        "/api/{session}/chats/{chat}/messages/{id}",
        bound("messages:send"),
    ),
    (
        "DELETE",
        "/api/{session}/chats/{chat}/messages/{id}",
        bound("messages:send"),
    ),
    ("GET", "/api/contacts/check-exists", bound("contacts:read")),
    (
        "GET",
        "/api/contacts/profile-picture",
        bound("contacts:read"),
    ),
    ("GET", "/api/{session}/lids/{id}", bound("contacts:read")),
    (
        "POST",
        "/api/{session}/presence/{chat}/subscribe",
        bound("presence:read"),
    ),
    (
        "GET",
        "/api/{session}/presence/{chat}",
        bound("presence:read"),
    ),
];

#[must_use]
pub fn rule_for(method: &Method, matched_path: &str) -> Option<Rule> {
    RULES
        .iter()
        .find(|(rule_method, path, _)| *rule_method == method.as_str() && *path == matched_path)
        .map(|(_, _, rule)| *rule)
}

#[must_use]
pub fn is_admin(key: &ApiKeyInfo) -> bool {
    key.scopes
        .iter()
        .any(|scope| scope == fastwa_store::ADMIN_SCOPE)
}

fn chat_local_part(chat: &str) -> &str {
    chat.split_once('@').map_or(chat, |(local, _)| local)
}

fn text_of(value: &Value, field: &str) -> Option<String> {
    value.get(field).and_then(Value::as_str).map(str::to_owned)
}

pub async fn authorize(
    state: &AppState,
    key: &ApiKeyInfo,
    request: Request,
) -> Result<Request, ApiError> {
    if is_admin(key) {
        return Ok(request);
    }
    let matched = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned())
        .ok_or(ApiError::Forbidden)?;
    let rule = rule_for(request.method(), &matched).ok_or(ApiError::Forbidden)?;
    if !key.scopes.iter().any(|scope| scope == rule.scope) {
        return Err(ApiError::Forbidden);
    }
    let (mut parts, body) = request.into_parts();
    let path_params: HashMap<String, String> = RawPathParams::from_request_parts(&mut parts, &())
        .await
        .map(|params| {
            params
                .iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let query: HashMap<String, String> = Query::try_from_uri(&parts.uri)
        .map(|Query(query)| query)
        .unwrap_or_default();
    let mut sessions: Vec<String> = SESSION_PARAMS
        .iter()
        .filter_map(|name| path_params.get(*name).cloned())
        .chain(query.get("session").cloned())
        .collect();
    let mut chats: Vec<String> = path_params
        .get("chat")
        .cloned()
        .into_iter()
        .chain(query.get("chatId").cloned())
        .collect();
    let mut body = body;
    if rule.bound_to_session && !matches!(parts.method, Method::GET | Method::HEAD) {
        let bytes = axum::body::to_bytes(body, state.config.max_body_bytes)
            .await
            .map_err(|_| ApiError::PayloadTooLarge)?;
        if let Ok(json) = serde_json::from_slice::<Value>(&bytes) {
            sessions.extend(text_of(&json, "session"));
            chats.extend(text_of(&json, "chatId"));
        }
        body = Body::from(bytes);
    }
    if rule.bound_to_session
        && (sessions.is_empty()
            || sessions
                .iter()
                .any(|name| !key.sessions.iter().any(|allowed| allowed.as_str() == name)))
    {
        return Err(ApiError::Forbidden);
    }
    let every_recipient = key.recipients.iter().any(|entry| entry == ALL_RECIPIENTS);
    if !every_recipient
        && chats.iter().any(|chat| {
            !key.recipients
                .iter()
                .any(|entry| entry == chat_local_part(chat))
        })
    {
        return Err(ApiError::Forbidden);
    }
    if rule.counts_as_send
        && let Some(cap) = key.daily_send_cap
    {
        state.store.reserve_send(&key.id, cap).await?;
    }
    Ok(Request::from_parts(parts, body))
}
