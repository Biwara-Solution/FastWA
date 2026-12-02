use std::collections::HashMap;

use axum::body::Body;
use axum::extract::{FromRequestParts, MatchedPath, Query, RawPathParams, Request};
use axum::http::Method;
use fastwa_core::domain::MessageRef;
use fastwa_store::ApiKeyInfo;
use serde_json::Value;

use crate::error::ApiError;
use crate::state::AppState;

pub const SCOPES: [&str; 15] = [
    "sessions:read",
    "sessions:write",
    "messages:send",
    "messages:read",
    "channels:read",
    "channels:write",
    "labels:read",
    "labels:write",
    "groups:read",
    "groups:write",
    "contacts:read",
    "contacts:write",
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
    ("GET", "/api/v1/keys/self", open(ANY_KEY)),
    ("GET", "/api/v1/server/version", open("server:read")),
    ("GET", "/api/v1/server/load", open("server:read")),
    ("GET", "/api/v1/backup", open("backup:export")),
    ("GET", "/api/v1/sessions", open("sessions:read")),
    ("GET", "/api/v1/sessions/{name}", bound("sessions:read")),
    (
        "GET",
        "/api/v1/sessions/{name}/capping",
        bound("sessions:read"),
    ),
    ("PUT", "/api/v1/sessions/{name}", bound("sessions:write")),
    ("DELETE", "/api/v1/sessions/{name}", bound("sessions:write")),
    (
        "POST",
        "/api/v1/sessions/{name}/start",
        bound("sessions:write"),
    ),
    (
        "POST",
        "/api/v1/sessions/{name}/stop",
        bound("sessions:write"),
    ),
    (
        "POST",
        "/api/v1/sessions/{name}/restart",
        bound("sessions:write"),
    ),
    (
        "POST",
        "/api/v1/sessions/{name}/logout",
        bound("sessions:write"),
    ),
    ("GET", "/api/v1/{session}/auth/qr", bound("sessions:write")),
    (
        "POST",
        "/api/v1/{session}/auth/request-code",
        bound("sessions:write"),
    ),
    ("POST", "/api/v1/{session}/groups", bound("groups:write")),
    ("GET", "/api/v1/{session}/groups", bound("groups:read")),
    (
        "GET",
        "/api/v1/{session}/groups/count",
        bound("groups:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/refresh",
        bound("groups:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/join",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/join-info",
        bound("groups:read"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}",
        bound("groups:read"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/groups/{chat}",
        bound("groups:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/leave",
        bound("groups:write"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/subject",
        bound("groups:write"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/description",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/invite-code",
        bound("groups:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/invite-code/revoke",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/participants",
        bound("groups:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/participants/add",
        bound("groups:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/participants/remove",
        bound("groups:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/admin/promote",
        bound("groups:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/admin/demote",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/participants/join-requests",
        bound("groups:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/participants/join-requests/approve",
        bound("groups:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/groups/{chat}/participants/join-requests/reject",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/settings/security/info-admin-only",
        bound("groups:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/settings/security/info-admin-only",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/settings/security/messages-admin-only",
        bound("groups:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/settings/security/messages-admin-only",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/settings/security/member-add-mode",
        bound("groups:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/settings/security/member-add-mode",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/settings/security/membership-approval",
        bound("groups:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/settings/security/membership-approval",
        bound("groups:write"),
    ),
    ("GET", "/api/v1/sessions/{name}/me", bound("sessions:read")),
    ("GET", "/api/v1/{session}/profile", bound("sessions:read")),
    (
        "PUT",
        "/api/v1/{session}/profile/name",
        bound("sessions:write"),
    ),
    (
        "PUT",
        "/api/v1/{session}/profile/status",
        bound("sessions:write"),
    ),
    (
        "PUT",
        "/api/v1/{session}/profile/picture",
        bound("sessions:write"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/profile/picture",
        bound("sessions:write"),
    ),
    ("POST", "/api/v1/{session}/presence", bound("messages:send")),
    (
        "POST",
        "/api/v1/{session}/chats/{chat}/archive",
        bound("messages:send"),
    ),
    (
        "POST",
        "/api/v1/{session}/chats/{chat}/unarchive",
        bound("messages:send"),
    ),
    (
        "POST",
        "/api/v1/{session}/chats/{chat}/unread",
        bound("messages:send"),
    ),
    (
        "POST",
        "/api/v1/{session}/chats/{chat}/messages/read",
        bound("messages:send"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/chats/{chat}",
        bound("messages:send"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/chats/{chat}/messages",
        bound("messages:send"),
    ),
    (
        "GET",
        "/api/v1/{session}/chats/{chat}/picture",
        bound("contacts:read"),
    ),
    ("GET", "/api/v1/contacts/about", bound("contacts:read")),
    ("POST", "/api/v1/contacts/block", bound("contacts:write")),
    ("POST", "/api/v1/contacts/unblock", bound("contacts:write")),
    (
        "PUT",
        "/api/v1/{session}/contacts/{chat}",
        bound("contacts:write"),
    ),
    ("GET", "/api/v1/{session}/channels", bound("channels:read")),
    (
        "POST",
        "/api/v1/{session}/channels",
        bound("channels:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/channels/{id}",
        bound("channels:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/channels/{id}/follow",
        bound("channels:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/channels/{id}/unfollow",
        bound("channels:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/channels/{id}/mute",
        bound("channels:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/channels/{id}/unmute",
        bound("channels:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/calls/reject",
        bound("messages:send"),
    ),
    ("GET", "/api/v1/{session}/chats", bound("messages:read")),
    (
        "GET",
        "/api/v1/{session}/chats/overview",
        bound("messages:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/chats/overview",
        bound("messages:read"),
    ),
    ("GET", "/api/v1/contacts/all", bound("contacts:read")),
    ("GET", "/api/v1/contacts", bound("contacts:read")),
    (
        "GET",
        "/api/v1/{session}/contacts/{chat}",
        bound("contacts:read"),
    ),
    ("GET", "/api/v1/{session}/lids", bound("contacts:read")),
    (
        "GET",
        "/api/v1/{session}/lids/count",
        bound("contacts:read"),
    ),
    ("GET", "/api/v1/{session}/presence", bound("presence:read")),
    ("GET", "/api/v1/{session}/labels", bound("labels:read")),
    ("POST", "/api/v1/{session}/labels", bound("labels:write")),
    (
        "PUT",
        "/api/v1/{session}/labels/{label}",
        bound("labels:write"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/labels/{label}",
        bound("labels:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/labels/chats/{chat}",
        bound("labels:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/labels/chats/{chat}",
        bound("labels:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/labels/{label}/chats",
        bound("labels:read"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/picture",
        bound("groups:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/picture",
        bound("groups:write"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/groups/{chat}/picture",
        bound("groups:write"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/participants/v2/tags/my",
        bound("groups:write"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/settings/security/member-share-history-mode",
        bound("groups:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/groups/{chat}/settings/security/member-share-history-mode",
        bound("groups:write"),
    ),
    (
        "POST",
        "/api/v1/{session}/status/text",
        bound("messages:send"),
    ),
    (
        "POST",
        "/api/v1/{session}/status/delete",
        bound("messages:send"),
    ),
    (
        "GET",
        "/api/v1/{session}/status/new-message-id",
        bound("messages:send"),
    ),
    (
        "GET",
        "/api/v1/{session}/new-message-id",
        bound("messages:send"),
    ),
    ("POST", "/api/v1/sendText", counted("messages:send")),
    ("POST", "/api/v1/sendLocation", counted("messages:send")),
    ("POST", "/api/v1/sendContactVcard", counted("messages:send")),
    ("POST", "/api/v1/sendPoll", counted("messages:send")),
    (
        "POST",
        "/api/v1/send/link-custom-preview",
        counted("messages:send"),
    ),
    ("PUT", "/api/v1/reaction", bound("messages:send")),
    ("PUT", "/api/v1/star", bound("messages:send")),
    ("POST", "/api/v1/sendImage", handled("messages:send")),
    ("POST", "/api/v1/sendVideo", handled("messages:send")),
    ("POST", "/api/v1/sendVoice", handled("messages:send")),
    ("POST", "/api/v1/sendFile", handled("messages:send")),
    ("POST", "/api/v1/send/media", handled("messages:send")),
    ("GET", "/api/v1/files/{token}", handled("messages:read")),
    ("GET", "/api/v1/sends/{key}", open("messages:send")),
    ("POST", "/api/v1/sendSeen", bound("messages:send")),
    ("POST", "/api/v1/startTyping", bound("messages:send")),
    ("POST", "/api/v1/stopTyping", bound("messages:send")),
    (
        "GET",
        "/api/v1/{session}/chats/{chat}/messages",
        bound("messages:read"),
    ),
    (
        "PUT",
        "/api/v1/{session}/chats/{chat}/messages/{id}",
        bound("messages:send"),
    ),
    (
        "DELETE",
        "/api/v1/{session}/chats/{chat}/messages/{id}",
        bound("messages:send"),
    ),
    (
        "GET",
        "/api/v1/contacts/check-exists",
        bound("contacts:read"),
    ),
    (
        "GET",
        "/api/v1/contacts/profile-picture",
        bound("contacts:read"),
    ),
    ("GET", "/api/v1/{session}/lids/{id}", bound("contacts:read")),
    (
        "GET",
        "/api/v1/{session}/lids/pn/{phone}",
        bound("contacts:read"),
    ),
    (
        "GET",
        "/api/v1/{session}/groups/{chat}/participants/v2",
        bound("contacts:read"),
    ),
    (
        "POST",
        "/api/v1/{session}/presence/{chat}/subscribe",
        bound("presence:read"),
    ),
    (
        "GET",
        "/api/v1/{session}/presence/{chat}",
        bound("presence:read"),
    ),
];

pub const ADMIN_ONLY: &[(&str, &str)] = &[
    ("POST", "/api/v1/sessions"),
    ("POST", "/api/v1/unseal"),
    ("POST", "/api/v1/master-key/rotate"),
    ("GET", "/api/v1/keys"),
    ("POST", "/api/v1/keys"),
    ("DELETE", "/api/v1/keys/{id}"),
    ("POST", "/api/v1/keys/{id}/rotate"),
    ("POST", "/api/v1/sessions/{name}/webhook-key/rotate"),
    ("GET", "/api/v1/audit"),
    ("GET", "/api/v1/webhooks/dead"),
    ("POST", "/api/v1/webhooks/dead/replay"),
    ("POST", "/api/v1/webhooks/dead/discard"),
    ("POST", "/api/v1/sessions/{name}/export"),
    ("POST", "/api/v1/sessions/{name}/export/confirm"),
    ("POST", "/api/v1/sessions/{name}/export/rollback"),
    ("POST", "/api/v1/sessions/import"),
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
        || key
            .session_prefix
            .as_deref()
            .is_some_and(|prefix| session.starts_with(prefix))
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
        Some((local, "c.us" | "s.whatsapp.net" | "g.us")) => local,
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
            chats.extend(text_of(&json, "contactId"));
            chats.extend(
                text_of(&json, "messageId")
                    .and_then(|id| MessageRef::parse(&id).ok())
                    .map(|target| target.chat.as_str().to_owned()),
            );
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
