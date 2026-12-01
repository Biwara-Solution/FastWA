use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use fastwa_core::directory::{
    ChatRow, ContactRow, Directory, DirectoryChange, LabelRow, color_hex, color_of_hex,
};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{PresenceState, Redacted};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::existing;
use crate::requests::working_session_within_wait;
use crate::scopes::{holds_chat, is_admin};
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

const DEFAULT_PAGE: usize = 100;
const MAX_PAGE: usize = 1000;

#[derive(Deserialize)]
pub struct Page {
    limit: Option<usize>,
    offset: Option<usize>,
    ids: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactsQuery {
    session: String,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactQuery {
    contact_id: ChatId,
    session: String,
}

#[derive(Deserialize)]
pub struct OverviewIn {
    pagination: Option<Pagination>,
    filter: Option<Filter>,
}

#[derive(Deserialize)]
pub struct Pagination {
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize)]
pub struct Filter {
    ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelIn {
    name: String,
    color: Option<i32>,
    color_hex: Option<String>,
}

#[derive(Deserialize)]
pub struct LabelId {
    id: String,
}

#[derive(Deserialize)]
pub struct SetLabelsIn {
    labels: Vec<LabelId>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/{session}/chats", get(chats))
        .route(
            "/api/v1/{session}/chats/overview",
            get(overview).post(overview_post),
        )
        .route("/api/v1/contacts/all", get(contacts_all))
        .route("/api/v1/contacts", get(contact_query))
        .route("/api/v1/{session}/contacts/{chat}", get(contact_path))
        .route("/api/v1/{session}/lids", get(lids))
        .route("/api/v1/{session}/lids/count", get(lid_count))
        .route("/api/v1/{session}/presence", get(presences))
        .route("/api/v1/{session}/labels", get(labels).post(create_label))
        .route(
            "/api/v1/{session}/labels/{label}",
            put(update_label).delete(delete_label),
        )
        .route(
            "/api/v1/{session}/labels/chats/{chat}",
            get(chat_labels).put(set_chat_labels),
        )
        .route("/api/v1/{session}/labels/{label}/chats", get(label_chats))
}

async fn known(state: &AppState, raw: &str) -> Result<SessionName, ApiError> {
    Ok(existing(state, raw).await?.name)
}

fn visible(caller: &ApiKeyInfo, chat: &ChatId) -> bool {
    is_admin(caller) || holds_chat(caller, chat.as_str())
}

fn page_of(limit: Option<usize>, offset: Option<usize>) -> (usize, usize) {
    (
        limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE),
        offset.unwrap_or(0),
    )
}

fn number_of(id: &ChatId, pn: Option<&ChatId>) -> String {
    let source = pn.unwrap_or(id).as_str();
    source
        .split_once('@')
        .map_or(source, |(local, _)| local)
        .to_owned()
}

fn display_name(contact: Option<&ContactRow>, id: &ChatId) -> String {
    contact
        .and_then(|contact| contact.name.as_ref().or(contact.push_name.as_ref()))
        .map_or_else(|| id.as_str().to_owned(), |name| name.expose().to_owned())
}

fn summary(row: &ChatRow, contact: Option<&ContactRow>) -> Value {
    json!({
        "id": row.id,
        "name": display_name(contact, &row.id),
        "picture": null,
        "lastMessage": null,
        "_chat": {
            "id": row.id,
            "archived": row.archived,
            "pinned": row.pinned,
            "unreadCount": row.unread,
            "conversationTimestamp": row.last_at_secs,
        },
    })
}

fn contact_json(contact: &ContactRow) -> Value {
    json!({
        "id": contact.id,
        "number": number_of(&contact.id, contact.pn.as_ref()),
        "name": contact.name.as_ref().map(Redacted::expose),
        "pushname": contact.push_name.as_ref().map(Redacted::expose),
        "isMe": false,
        "isGroup": false,
    })
}

fn label_json(label: &LabelRow) -> Value {
    json!({
        "id": label.id,
        "name": label.name.expose(),
        "color": label.color,
        "colorHex": color_hex(label.color),
        "type": 0,
        "isActive": true,
    })
}

async fn summaries(
    state: &AppState,
    session: &SessionName,
    caller: &ApiKeyInfo,
    window: (usize, usize),
    wanted: Option<&[String]>,
) -> Result<Value, ApiError> {
    let rows = state.store.chats(session, window.0, window.1).await?;
    let mut out = Vec::new();
    for row in rows.iter().filter(|row| visible(caller, &row.id)) {
        if wanted.is_some_and(|ids| !ids.iter().any(|id| id == row.id.as_str())) {
            continue;
        }
        let contact = state.store.contact(session, &row.id).await?;
        out.push(summary(row, contact.as_ref()));
    }
    Ok(Value::Array(out))
}

async fn chats(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
    Query(page): Query<Page>,
) -> Reply {
    let session = known(&state, &session).await?;
    let window = page_of(page.limit, page.offset);
    let body = summaries(&state, &session, &caller, window, None).await?;
    Ok((StatusCode::OK, Json(body)))
}

async fn overview(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
    Query(page): Query<Page>,
) -> Reply {
    let session = known(&state, &session).await?;
    let window = page_of(page.limit, page.offset);
    let ids: Option<Vec<String>> = page
        .ids
        .map(|ids| ids.split(',').map(str::to_owned).collect());
    let body = summaries(&state, &session, &caller, window, ids.as_deref()).await?;
    Ok((StatusCode::OK, Json(body)))
}

async fn overview_post(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<OverviewIn>,
) -> Reply {
    let session = known(&state, &session).await?;
    let (limit, offset) = request.pagination.map_or((None, None), |pagination| {
        (pagination.limit, pagination.offset)
    });
    let ids = request.filter.and_then(|filter| filter.ids);
    let body = summaries(
        &state,
        &session,
        &caller,
        page_of(limit, offset),
        ids.as_deref(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(body)))
}

async fn contacts_all(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Query(query): Query<ContactsQuery>,
) -> Reply {
    let session = known(&state, &query.session).await?;
    let (limit, offset) = page_of(query.limit, query.offset);
    let rows = state.store.contacts(&session, limit, offset).await?;
    let body: Vec<Value> = rows
        .iter()
        .filter(|row| visible(&caller, &row.id))
        .map(contact_json)
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(body))))
}

async fn one_contact(state: &AppState, session: &str, id: &ChatId) -> Reply {
    let session = known(state, session).await?;
    let contact = state
        .store
        .contact(&session, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((StatusCode::OK, Json(contact_json(&contact))))
}

async fn contact_query(State(state): State<AppState>, Query(query): Query<ContactQuery>) -> Reply {
    one_contact(&state, &query.session, &query.contact_id).await
}

async fn contact_path(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Reply {
    let id = ChatId::try_from(chat).map_err(|error| ApiError::Invalid(error.to_string()))?;
    one_contact(&state, &session, &id).await
}

async fn lids(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
    Query(page): Query<Page>,
) -> Reply {
    let session = known(&state, &session).await?;
    let (limit, offset) = page_of(page.limit, page.offset);
    let pairs = state.store.lids(&session).await?;
    let body: Vec<Value> = pairs
        .iter()
        .filter(|(lid, pn)| visible(&caller, lid) && visible(&caller, pn))
        .skip(offset)
        .take(limit)
        .map(|(lid, pn)| json!({"lid": lid, "pn": pn}))
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(body))))
}

async fn lid_count(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
) -> Reply {
    let session = known(&state, &session).await?;
    let count = state
        .store
        .lids(&session)
        .await?
        .iter()
        .filter(|(lid, pn)| visible(&caller, lid) && visible(&caller, pn))
        .count();
    Ok((StatusCode::OK, Json(json!({"count": count}))))
}

fn presence_label(state: PresenceState) -> &'static str {
    match state {
        PresenceState::Offline => "offline",
        PresenceState::Online => "online",
        PresenceState::Typing => "typing",
        PresenceState::Recording => "recording",
        PresenceState::Paused => "paused",
    }
}

async fn presences(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(session): Path<String>,
) -> Reply {
    let session = known(&state, &session).await?;
    let body: Vec<Value> = state
        .sessions
        .presence()
        .known(&session)
        .into_iter()
        .filter(|(chat, _)| visible(&caller, chat))
        .map(|(chat, last)| {
            json!({
                "id": chat,
                "presences": [{
                    "participant": chat,
                    "lastKnownPresence": presence_label(last),
                    "lastSeen": null,
                }],
            })
        })
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(body))))
}

async fn labels(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let session = known(&state, &session).await?;
    let rows = state.store.labels(&session).await?;
    Ok((
        StatusCode::OK,
        Json(Value::Array(rows.iter().map(label_json).collect())),
    ))
}

fn color_of(request: &LabelIn) -> i32 {
    request
        .color
        .or_else(|| request.color_hex.as_deref().and_then(color_of_hex))
        .unwrap_or_default()
}

fn next_label_id(rows: &[LabelRow]) -> String {
    let highest = rows
        .iter()
        .filter_map(|row| row.id.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    highest.saturating_add(1).to_string()
}

async fn save_label(
    state: &AppState,
    session: &SessionName,
    label: LabelRow,
) -> Result<Value, ApiError> {
    state
        .protocol
        .label_save(session, &label.id, label.name.expose(), label.color)
        .await?;
    let shown = label_json(&label);
    state
        .store
        .apply(session, &DirectoryChange::LabelSaved(label))
        .await?;
    Ok(shown)
}

async fn create_label(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<LabelIn>,
) -> Reply {
    if request.name.is_empty() {
        return Err(ApiError::Invalid("name is required".into()));
    }
    let session = working_session_within_wait(&state, &session).await?;
    let rows = state.store.labels(&session).await?;
    let label = LabelRow {
        id: next_label_id(&rows),
        color: color_of(&request),
        name: Redacted::new(request.name),
    };
    let shown = save_label(&state, &session, label).await?;
    Ok((StatusCode::CREATED, Json(shown)))
}

async fn find_label(
    state: &AppState,
    session: &SessionName,
    id: &str,
) -> Result<LabelRow, ApiError> {
    state
        .store
        .labels(session)
        .await?
        .into_iter()
        .find(|row| row.id == id)
        .ok_or(ApiError::NotFound)
}

async fn update_label(
    State(state): State<AppState>,
    Path((session, label)): Path<(String, String)>,
    ApiJson(request): ApiJson<LabelIn>,
) -> Reply {
    if request.name.is_empty() {
        return Err(ApiError::Invalid("name is required".into()));
    }
    let session = working_session_within_wait(&state, &session).await?;
    find_label(&state, &session, &label).await?;
    let updated = LabelRow {
        id: label,
        color: color_of(&request),
        name: Redacted::new(request.name),
    };
    let shown = save_label(&state, &session, updated).await?;
    Ok((StatusCode::OK, Json(shown)))
}

async fn delete_label(
    State(state): State<AppState>,
    Path((session, label)): Path<(String, String)>,
) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let row = find_label(&state, &session, &label).await?;
    state.protocol.label_delete(&session, &label).await?;
    state
        .store
        .apply(&session, &DirectoryChange::LabelDeleted(row))
        .await?;
    Ok((StatusCode::OK, Json(json!({}))))
}

fn chat_of(raw: &str) -> Result<ChatId, ApiError> {
    ChatId::try_from(raw).map_err(|error| ApiError::Invalid(error.to_string()))
}

async fn chat_labels(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
) -> Reply {
    let chat = chat_of(&chat)?;
    let session = known(&state, &session).await?;
    let rows = state.store.chat_labels(&session, &chat).await?;
    Ok((
        StatusCode::OK,
        Json(Value::Array(rows.iter().map(label_json).collect())),
    ))
}

async fn set_chat_labels(
    State(state): State<AppState>,
    Path((session, chat)): Path<(String, String)>,
    ApiJson(request): ApiJson<SetLabelsIn>,
) -> Reply {
    let chat = chat_of(&chat)?;
    let session = working_session_within_wait(&state, &session).await?;
    let known_labels = state.store.labels(&session).await?;
    let wanted: Vec<String> = request.labels.into_iter().map(|label| label.id).collect();
    if let Some(unknown) = wanted
        .iter()
        .find(|id| !known_labels.iter().any(|row| &row.id == *id))
    {
        return Err(ApiError::Invalid(format!("label {unknown} does not exist")));
    }
    let current: Vec<String> = state
        .store
        .chat_labels(&session, &chat)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let changes = current
        .iter()
        .filter(|id| !wanted.contains(id))
        .map(|id| (id, false))
        .chain(
            wanted
                .iter()
                .filter(|id| !current.contains(id))
                .map(|id| (id, true)),
        );
    for (label, on) in changes {
        state
            .protocol
            .label_chat(&session, label, &chat, on)
            .await?;
        state
            .store
            .apply(
                &session,
                &DirectoryChange::ChatLabeled {
                    chat: chat.clone(),
                    label: label.clone(),
                    on,
                },
            )
            .await?;
    }
    Ok((StatusCode::OK, Json(json!({}))))
}

async fn label_chats(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path((session, label)): Path<(String, String)>,
) -> Reply {
    let session = known(&state, &session).await?;
    find_label(&state, &session, &label).await?;
    let chats: Vec<Value> = state
        .store
        .label_chats(&session, &label)
        .await?
        .iter()
        .filter(|chat| visible(&caller, chat))
        .map(|chat| json!({"id": chat}))
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(chats))))
}
