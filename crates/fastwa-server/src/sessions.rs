use std::collections::BTreeMap;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::events::EVENT_NAMES;
use fastwa_core::port::{Redacted, SessionRecord, SessionStore, Spool};
use fastwa_store::{ApiKeyInfo, SessionNetwork};
use fastwa_whatsapp::ProxyEndpoint;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::{existing, live_view, view};
use crate::scopes::{holds_session, is_admin};
use crate::state::AppState;
use crate::supervisor::{ensure_not_held, halt, launch, unlink};

const RETRY_POLICIES: [&str; 3] = ["linear", "exponential", "constant"];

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
        .route("/api/v1/sessions", post(create).get(list))
        .route(
            "/api/v1/sessions/{name}",
            get(show).put(update).delete(remove),
        )
        .route("/api/v1/sessions/{name}/start", post(start))
        .route("/api/v1/sessions/{name}/stop", post(stop))
        .route("/api/v1/sessions/{name}/restart", post(restart))
        .route("/api/v1/sessions/{name}/logout", post(logout))
        .route("/api/v1/sessions/{name}/capping", get(capping))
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
            .any(|event| !EVENT_NAMES.contains(&event.as_str()))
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
        if let Ok(ip) = endpoint
            .host()
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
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

async fn create(State(state): State<AppState>, ApiJson(request): ApiJson<CreateIn>) -> Reply {
    state.ensure_accepting()?;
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
        .filter(|record| holds_session(&caller, record.name.as_str()))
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
    Extension(caller): Extension<ApiKeyInfo>,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<UpdateIn>,
) -> Reply {
    if !is_admin(&caller)
        && request.config.as_ref().is_some_and(|config| {
            config.proxy.is_some() || config.webhooks.iter().any(|webhook| webhook.hmac.is_some())
        })
    {
        return Err(ApiError::Forbidden);
    }
    let mut prepared = request
        .config
        .map(|config| prepare(&state, config))
        .transpose()?;
    let name = existing(&state, &name).await?.name;
    let _task = state.running.lock(&name).await;
    let mut record = existing(&state, name.as_str()).await?;
    ensure_not_held(&state, &record.name).await?;
    if let Some(prepared) = prepared.as_mut() {
        if !is_admin(&caller)
            && let Some(kept) = state.store.session_network(&record.name)?
        {
            prepared.network.proxy = kept.proxy;
            prepared.network.webhook_hmac_key = kept.webhook_hmac_key;
        }
        record.config.clone_from(&prepared.config_json);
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
    let spooled = state.store.purge_session(&record.name, None).await?;
    for id in spooled {
        state.spool.remove(fastwa_core::port::SpoolId(id));
    }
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
