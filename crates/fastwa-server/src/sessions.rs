use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{ProtocolError, Redacted, SessionRecord, SessionStore};
use fastwa_core::sessions::SessionState;
use fastwa_store::{ApiKeyInfo, SessionNetwork};
use fastwa_whatsapp::ProxyEndpoint;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::resources::refresh_or_keep;
use crate::scopes::is_admin;
use crate::state::{AppState, Task};

const WEBHOOK_EVENTS: [&str; 8] = [
    "message",
    "message.any",
    "message.ack",
    "message.edited",
    "message.revoked",
    "message.reaction",
    "presence.update",
    "session.status",
];
const RETRY_POLICIES: [&str; 3] = ["linear", "exponential", "constant"];
const SUPERVISOR_STOP_WAIT: Duration = Duration::from_secs(5);
const STOP_CONCURRENCY: usize = 16;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Retries {
    #[serde(skip_serializing_if = "Option::is_none")]
    policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    delay_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempts: Option<u32>,
}

#[derive(Deserialize)]
struct Hmac {
    key: Option<String>,
}

#[derive(Deserialize)]
struct WebhookIn {
    url: String,
    #[serde(default)]
    events: Vec<String>,
    hmac: Option<Hmac>,
    retries: Option<Retries>,
}

#[derive(Deserialize, Serialize)]
struct Proxy {
    server: String,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Deserialize, Default)]
struct ConfigIn {
    #[serde(default)]
    metadata: BTreeMap<String, String>,
    #[serde(default)]
    webhooks: Vec<WebhookIn>,
    proxy: Option<Proxy>,
}

#[derive(Deserialize)]
pub struct CreateIn {
    name: SessionName,
    #[serde(default)]
    start: bool,
    config: Option<ConfigIn>,
}

#[derive(Deserialize)]
pub struct UpdateIn {
    config: Option<ConfigIn>,
}

#[derive(Deserialize)]
struct ListQuery {
    all: Option<bool>,
}

struct Prepared {
    config_json: String,
    network: SessionNetwork,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/sessions", post(create).get(list))
        .route("/api/sessions/{name}", get(show).put(update).delete(remove))
        .route("/api/sessions/{name}/start", post(start))
        .route("/api/sessions/{name}/stop", post(stop))
        .route("/api/sessions/{name}/restart", post(restart))
        .route("/api/sessions/{name}/logout", post(logout))
        .route("/api/sessions/{name}/capping", get(capping))
}

fn invalid(message: &str) -> ApiError {
    ApiError::Invalid(message.to_owned())
}

fn prepare(state: &AppState, config: ConfigIn) -> Result<Prepared, ApiError> {
    if config.webhooks.len() > 1 {
        return Err(invalid("a session takes at most one webhook"));
    }
    let mut network = SessionNetwork::default();
    let mut stored_webhooks = Vec::new();
    if let Some(webhook) = config.webhooks.into_iter().next() {
        if !state.config.webhook_allow.permits(&webhook.url) {
            return Err(invalid(
                "the webhook host is not allowed by FASTWA_WEBHOOK_ALLOW",
            ));
        }
        if webhook
            .events
            .iter()
            .any(|event| !WEBHOOK_EVENTS.contains(&event.as_str()))
        {
            return Err(invalid("the webhook names an event FastWA does not send"));
        }
        let policy = webhook
            .retries
            .as_ref()
            .and_then(|retries| retries.policy.as_deref());
        if policy.is_some_and(|policy| !RETRY_POLICIES.contains(&policy)) {
            return Err(invalid(
                "retries.policy must be linear, exponential or constant",
            ));
        }
        network.webhook_url = Some(webhook.url.clone());
        network.webhook_hmac_key = webhook
            .hmac
            .and_then(|hmac| hmac.key)
            .filter(|key| !key.is_empty())
            .map(Redacted::new);
        stored_webhooks.push(json!({
            "url": webhook.url,
            "events": webhook.events,
            "retries": webhook.retries,
        }));
    }
    if let Some(proxy) = config.proxy {
        if proxy.server.trim().is_empty() {
            return Err(invalid("proxy.server is required"));
        }
        let text = serde_json::to_string(&proxy).map_err(|_| ApiError::Internal)?;
        let endpoint = ProxyEndpoint::parse(&text).map_err(|_| {
            invalid("proxy.server must be host:port, optionally behind socks5:// or http://")
        })?;
        if let Ok(ip) = endpoint.host().trim_matches(['[', ']']).parse::<std::net::IpAddr>()
            && !state
                .config
                .webhook_allow
                .permits_address(std::net::SocketAddr::new(ip, endpoint.port()))
        {
            return Err(invalid(
                "proxy.server points at a loopback, link-local or metadata address",
            ));
        }
        network.proxy = Some(Redacted::new(text));
    }
    Ok(Prepared {
        config_json: json!({"metadata": config.metadata, "webhooks": stored_webhooks}).to_string(),
        network,
    })
}

fn view(state: &AppState, record: &SessionRecord, live: &SessionState) -> Value {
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

fn is_live(task: &Task) -> bool {
    task.as_ref().is_some_and(|handle| !handle.is_finished())
}

pub(crate) async fn ensure_not_held(state: &AppState, name: &SessionName) -> Result<(), ApiError> {
    if state.store.is_session_held(name).await? {
        return Err(ApiError::Conflict(
            "the session is exported; confirm or roll back the export first".into(),
        ));
    }
    Ok(())
}

async fn launch(state: &AppState, task: &mut Task, name: &SessionName) -> Result<(), ApiError> {
    ensure_not_held(state, name).await?;
    if is_live(task) {
        return Ok(());
    }
    state.sessions.mark_starting(name).await?;
    let sessions = Arc::clone(&state.sessions);
    let task_name = name.clone();
    let handle = tokio::spawn(async move {
        if let Err(error) = sessions.run(&task_name).await {
            tracing::warn!(%error, session = %task_name, "session loop ended with an error");
        }
    });
    *task = Some(handle);
    Ok(())
}

async fn reap(handle: JoinHandle<()>) {
    handle.abort();
    if tokio::time::timeout(SUPERVISOR_STOP_WAIT, handle)
        .await
        .is_err()
    {
        tracing::warn!("a session loop did not end after it was aborted");
    }
}

pub(crate) async fn halt(
    state: &AppState,
    task: &mut Task,
    name: &SessionName,
) -> Result<bool, ApiError> {
    let was_live = is_live(task);
    if let Some(handle) = task.take() {
        reap(handle).await;
    }
    state.sessions.stop(name).await?;
    Ok(was_live)
}

async fn unlink(
    state: &AppState,
    task: &mut Task,
    name: &SessionName,
) -> Result<(bool, Result<(), ProtocolError>), ApiError> {
    let was_live = is_live(task);
    if let Some(handle) = task.take() {
        reap(handle).await;
    }
    let outcome = state.protocol.logout(name).await;
    state.sessions.stop(name).await?;
    Ok((was_live, outcome))
}

pub async fn resume(state: &AppState) {
    let records = match state.store.list().await {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!(%error, "could not list sessions to resume");
            return;
        }
    };
    for record in &records {
        match record.status {
            SessionStatus::Working | SessionStatus::Starting => {
                let mut task = state.running.lock(&record.name).await;
                if let Err(error) = launch(state, &mut task, &record.name).await {
                    tracing::warn!(%error, session = %record.name, "session did not resume");
                }
            }
            SessionStatus::ScanQrCode => {
                if let Err(error) = state
                    .store
                    .set_status(&record.name, SessionStatus::Stopped)
                    .await
                {
                    tracing::warn!(%error, session = %record.name, "session waiting for a scan was not marked stopped");
                }
            }
            SessionStatus::Failed => match state.store.identity(&record.name).await {
                Ok((me, reason)) => state.sessions.adopt(
                    &record.name,
                    SessionState {
                        status: SessionStatus::Failed,
                        reason,
                        me,
                    },
                ),
                Err(error) => {
                    tracing::warn!(%error, session = %record.name, "could not read why a session failed");
                }
            },
            SessionStatus::Stopped => {}
        }
    }
}

pub async fn stop_all(state: &AppState) {
    futures_util::stream::iter(state.running.names())
        .for_each_concurrent(STOP_CONCURRENCY, |name| async move {
            let mut task = state.running.lock(&name).await;
            if let Some(handle) = task.take() {
                reap(handle).await;
                if let Err(error) = state.protocol.stop(&name).await {
                    tracing::warn!(%error, session = %name, "session did not stop cleanly");
                }
            }
        })
        .await;
}

async fn create(State(state): State<AppState>, ApiJson(request): ApiJson<CreateIn>) -> Reply {
    refresh_or_keep(&state.capacity);
    if !state.capacity.accepting() {
        return Err(ApiError::AtCapacity);
    }
    let prepared = prepare(&state, request.config.unwrap_or_default())?;
    let mut task = state.running.lock(&request.name).await;
    if state.store.get(&request.name).await?.is_some() {
        return Err(ApiError::Conflict(
            "a session with this name already exists".into(),
        ));
    }
    let record = SessionRecord {
        name: request.name.clone(),
        status: SessionStatus::Stopped,
        config: prepared.config_json,
    };
    state.store.put(&record).await?;
    if let Err(error) = state
        .store
        .set_session_network(&request.name, &prepared.network)
        .await
    {
        state.store.delete(&request.name).await?;
        return Err(error.into());
    }
    if request.start {
        launch(&state, &mut task, &request.name).await?;
    }
    Ok((StatusCode::CREATED, Json(live_view(&state, &record))))
}

async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Reply {
    let Query(query) = query.map_err(|_| invalid("all must be true or false"))?;
    let include_stopped = query.all.unwrap_or(false);
    let views: Vec<Value> = state
        .store
        .list()
        .await?
        .iter()
        .filter(|record| is_admin(&caller) || caller.sessions.contains(&record.name))
        .filter_map(|record| {
            let live = state.sessions.state(&record.name);
            (include_stopped || live.status != SessionStatus::Stopped)
                .then(|| view(&state, record, &live))
        })
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(views))))
}

async fn show(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    let record = existing(&state, &name).await?;
    Ok((StatusCode::OK, Json(live_view(&state, &record))))
}

async fn update(
    State(state): State<AppState>,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<UpdateIn>,
) -> Reply {
    let prepared = request
        .config
        .map(|config| prepare(&state, config))
        .transpose()?;
    let name = existing(&state, &name).await?.name;
    let _task = state.running.lock(&name).await;
    let mut record = existing(&state, name.as_str()).await?;
    ensure_not_held(&state, &record.name).await?;
    if let Some(prepared) = prepared {
        record.config = prepared.config_json;
        state
            .store
            .replace_session_settings(&record.name, &record.config, &prepared.network)
            .await?;
    }
    Ok((StatusCode::OK, Json(live_view(&state, &record))))
}

async fn remove(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    let record = match existing(&state, &name).await {
        Ok(record) => record,
        Err(ApiError::NotFound) => return Ok(StatusCode::OK),
        Err(error) => return Err(error),
    };
    let mut task = state.running.lock(&record.name).await;
    ensure_not_held(&state, &record.name).await?;
    if let (_, Err(error)) = unlink(&state, &mut task, &record.name).await? {
        tracing::warn!(%error, session = %record.name, "logout during delete failed");
    }
    state.store.delete(&record.name).await?;
    state.sessions.forget(&record.name);
    Ok(StatusCode::OK)
}

async fn start(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    let record = existing(&state, &name).await?;
    let mut task = state.running.lock(&record.name).await;
    launch(&state, &mut task, &record.name).await?;
    Ok((StatusCode::CREATED, Json(live_view(&state, &record))))
}

async fn stop(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    let record = existing(&state, &name).await?;
    let mut task = state.running.lock(&record.name).await;
    halt(&state, &mut task, &record.name).await?;
    Ok((StatusCode::CREATED, Json(live_view(&state, &record))))
}

async fn restart(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    let record = existing(&state, &name).await?;
    let mut task = state.running.lock(&record.name).await;
    halt(&state, &mut task, &record.name).await?;
    launch(&state, &mut task, &record.name).await?;
    Ok((StatusCode::CREATED, Json(live_view(&state, &record))))
}

async fn logout(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    let record = existing(&state, &name).await?;
    let mut task = state.running.lock(&record.name).await;
    ensure_not_held(&state, &record.name).await?;
    let (was_live, outcome) = unlink(&state, &mut task, &record.name).await?;
    if was_live {
        launch(&state, &mut task, &record.name).await?;
    }
    outcome?;
    Ok((StatusCode::CREATED, Json(live_view(&state, &record))))
}

async fn capping(State(state): State<AppState>, Path(name): Path<String>) -> Reply {
    existing(&state, &name).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "cappingStatus": "NONE",
            "totalQuota": -1,
            "usedQuota": 0,
            "cycleStart": null,
            "cycleEnd": null,
            "mvStatus": null,
            "oteStatus": null,
        })),
    ))
}
