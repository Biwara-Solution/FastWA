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
pub const ANY_KEY: &str = "";

const SESSION_PARAMS: [&str; 2] = ["session", "name"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub scope: &'static str,
    pub bound_to_session: bool,
    pub counts_as_send: bool,
    pub checked_in_handler: bool,
}

const fn open(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: false,
        counts_as_send: false,
        checked_in_handler: false,
    }
}

const fn bound(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: true,
        counts_as_send: false,
        checked_in_handler: false,
    }
}

const fn counted(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: true,
        counts_as_send: true,
        checked_in_handler: false,
    }
}

const fn handled(scope: &'static str) -> Rule {
    Rule {
        scope,
        bound_to_session: false,
        counts_as_send: false,
        checked_in_handler: true,
    }
}

const RULES: &[(&str, &str, Rule)] = &[
    ("GET", "/api/v2/keys/self", open(ANY_KEY)),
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
    ("POST", "/api/sendImage", handled("messages:send")),
    ("POST", "/api/sendVideo", handled("messages:send")),
    ("POST", "/api/sendVoice", handled("messages:send")),
    ("POST", "/api/sendFile", handled("messages:send")),
    ("POST", "/api/v2/send/media", handled("messages:send")),
    ("GET", "/api/files/{token}", handled("messages:read")),
    ("GET", "/api/v2/sends/{key}", open("messages:send")),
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

pub const ADMIN_ONLY: &[(&str, &str)] = &[
    ("POST", "/api/sessions"),
    ("POST", "/api/v2/unseal"),
    ("POST", "/api/v2/master-key/rotate"),
    ("GET", "/api/v2/keys"),
    ("POST", "/api/v2/keys"),
    ("DELETE", "/api/v2/keys/{id}"),
    ("POST", "/api/v2/keys/{id}/rotate"),
    ("POST", "/api/v2/sessions/{name}/webhook-key/rotate"),
    ("GET", "/api/v2/audit"),
    ("GET", "/api/v2/webhooks/dead"),
    ("POST", "/api/v2/webhooks/dead/replay"),
    ("POST", "/api/v2/webhooks/dead/discard"),
    ("POST", "/api/v2/sessions/{name}/export"),
    ("POST", "/api/v2/sessions/{name}/export/confirm"),
    ("POST", "/api/v2/sessions/{name}/export/rollback"),
    ("POST", "/api/v2/sessions/import"),
];

pub fn rules() -> impl Iterator<Item = (&'static str, &'static str)> {
    RULES.iter().map(|(method, path, _)| (*method, *path))
}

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

#[must_use]
pub fn holds_session(key: &ApiKeyInfo, session: &str) -> bool {
    is_admin(key)
        || key
            .sessions
            .iter()
            .any(|allowed| allowed.as_str() == session)
}

#[must_use]
pub fn holds_chat(key: &ApiKeyInfo, chat: &str) -> bool {
    key.recipients
        .iter()
        .any(|entry| entry == ALL_RECIPIENTS || entry == chat_local_part(chat))
}

#[must_use]
pub fn holds_hashed_chat(state: &AppState, key: &ApiKeyInfo, chat_hash: &[u8]) -> bool {
    is_admin(key)
        || key.recipients.iter().any(|entry| {
            entry == ALL_RECIPIENTS
                || state
                    .store
                    .inbound_chat_hash(entry)
                    .is_ok_and(|hash| hash == chat_hash)
        })
}

async fn count_send(state: &AppState, key: &ApiKeyInfo) -> Result<(), ApiError> {
    if let Some(cap) = key.daily_send_cap {
        state.store.reserve_send(&key.id, cap).await?;
    }
    Ok(())
}

pub async fn authorize_media_send(
    state: &AppState,
    key: &ApiKeyInfo,
    session: &str,
    chat: &str,
) -> Result<(), ApiError> {
    if is_admin(key) {
        return Ok(());
    }
    if !holds_session(key, session) || !holds_chat(key, chat) {
        return Err(ApiError::Forbidden);
    }
    count_send(state, key).await
}

fn chat_local_part(chat: &str) -> &str {
    match chat.split_once('@') {
        Some((local, "c.us" | "s.whatsapp.net")) => local,
        _ => chat,
    }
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
    if rule.scope != ANY_KEY && !key.scopes.iter().any(|scope| scope == rule.scope) {
        return Err(ApiError::Forbidden);
    }
    if rule.checked_in_handler {
        return Ok(request);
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
        .chain(query.get("phone").cloned())
        .chain(query.get("contactId").cloned())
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
        && (sessions.is_empty() || sessions.iter().any(|name| !holds_session(key, name)))
    {
        return Err(ApiError::Forbidden);
    }
    if chats.iter().any(|chat| !holds_chat(key, chat)) {
        return Err(ApiError::Forbidden);
    }
    if rule.counts_as_send {
        count_send(state, key).await?;
    }
    Ok(Request::from_parts(parts, body))
}
