use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Json, Router};
use fastwa_core::domain::ChatId;
use fastwa_core::events::hex;
use fastwa_core::media::{MediaKind, SpoolFiles, check_size, prepare};
use fastwa_core::port::{OutboundMedia, Redacted, Spool};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::error::ApiError;
use crate::multipart::{Parts, boundary_of};
use crate::sending::{idempotency_key, sent_view, working_session};
use crate::state::AppState;

pub const RUNNING_JOBS: usize = 4;
pub const QUEUED_JOBS: usize = 64;
const RETRY_AFTER: Duration = Duration::from_secs(5);
const JSON_PART_BYTES: usize = 64 * 1024;
const DIGEST_PART_BYTES: usize = 128;
const FRAMING_BYTES: u64 = 64 * 1024;
const FILE_NAME_BYTES: usize = 255;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

struct Counted<'a>(&'a AtomicUsize);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Admitted<'a> {
    _slot: SemaphorePermit<'a>,
    _counted: Counted<'a>,
}

pub struct MediaJobs {
    slots: Semaphore,
    in_system: AtomicUsize,
    limit: usize,
}

impl Default for MediaJobs {
    fn default() -> Self {
        Self::new(RUNNING_JOBS, QUEUED_JOBS)
    }
}

impl MediaJobs {
    #[must_use]
    pub fn new(running: usize, queued: usize) -> Self {
        Self {
            slots: Semaphore::new(running),
            in_system: AtomicUsize::new(0),
            limit: running + queued,
        }
    }

    #[must_use]
    pub fn in_system(&self) -> usize {
        self.in_system.load(Ordering::SeqCst)
    }

    pub async fn admit(&self) -> Result<Admitted<'_>, ApiError> {
        if self.in_system.fetch_add(1, Ordering::SeqCst) >= self.limit {
            self.in_system.fetch_sub(1, Ordering::SeqCst);
            return Err(ApiError::RateLimited(RETRY_AFTER));
        }
        let counted = Counted(&self.in_system);
        let slot = self.slots.acquire().await.map_err(|_| ApiError::Internal)?;
        Ok(Admitted {
            _slot: slot,
            _counted: counted,
        })
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v2/send/media", post(send_streamed))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StreamedIn {
    session: String,
    chat_id: ChatId,
    kind: MediaKind,
    size: u64,
    caption: Option<String>,
    file_name: Option<String>,
    mimetype: Option<String>,
    #[serde(default)]
    convert: bool,
}

fn clean_file_name(raw: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let name = raw.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if name.is_empty() {
        return Ok(None);
    }
    if name.len() > FILE_NAME_BYTES || name.chars().any(char::is_control) {
        return Err(ApiError::Invalid(format!(
            "fileName must be at most {FILE_NAME_BYTES} bytes with no control characters"
        )));
    }
    Ok(Some(name.to_owned()))
}

async fn small_part(parts: &mut Parts, limit: usize) -> Result<Vec<u8>, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = parts.next_chunk().await? {
        if bytes.len() + chunk.len() > limit {
            return Err(ApiError::PayloadTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn expect_part(parts: &mut Parts, name: &str) -> Result<(), ApiError> {
    match parts.next_part().await? {
        Some(header) if header.name == name => Ok(()),
        _ => Err(ApiError::BadRequest(format!(
            "the body needs the parts json, file and digest in that order; {name} is missing or out of place"
        ))),
    }
}

fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

async fn send_streamed(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Request,
) -> Reply {
    let boundary = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(boundary_of)
        .ok_or_else(|| {
            ApiError::BadRequest("Content-Type must be multipart/form-data with a boundary".into())
        })?;
    let key = idempotency_key(&headers)?;
    let max_bytes = state.config.max_media_bytes;
    if declared_length(&headers).is_some_and(|length| length > max_bytes + FRAMING_BYTES) {
        return Err(ApiError::PayloadTooLarge);
    }
    if !state.capacity.accepting() {
        return Err(ApiError::AtCapacity);
    }
    let _admitted = state.media_jobs.admit().await?;
    let mut parts = Parts::new(request.into_body(), &boundary);

    expect_part(&mut parts, "json").await?;
    let meta: StreamedIn = serde_json::from_slice(&small_part(&mut parts, JSON_PART_BYTES).await?)
        .map_err(|error| ApiError::Invalid(error.to_string()))?;
    check_size(meta.size, max_bytes).map_err(|_| ApiError::PayloadTooLarge)?;
    let session = working_session(&state, &meta.session).await?;
    let file_name = clean_file_name(meta.file_name)?;

    expect_part(&mut parts, "file").await?;
    let mut files = SpoolFiles::new(state.spool.clone());
    let file = files.create()?;
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    while let Some(chunk) = parts.next_chunk().await? {
        total += chunk.len() as u64;
        if total > meta.size {
            return Err(ApiError::PayloadTooLarge);
        }
        hasher.update(&chunk);
        state.spool.append(file, &chunk)?;
    }
    if total != meta.size {
        return Err(ApiError::Invalid(
            "the file is smaller than the declared size".into(),
        ));
    }

    expect_part(&mut parts, "digest").await?;
    let digest = small_part(&mut parts, DIGEST_PART_BYTES).await?;
    if !digest.eq_ignore_ascii_case(hex(hasher.finalize().as_slice()).as_bytes()) {
        return Err(ApiError::Invalid(
            "the digest does not match the file".into(),
        ));
    }
    if parts.next_part().await?.is_some() {
        return Err(ApiError::BadRequest(
            "the body has a part after the digest".into(),
        ));
    }

    let length = state.spool.finish(file)?;
    let prepared = prepare(
        &*state.spool,
        meta.kind,
        file,
        meta.mimetype.as_deref(),
        meta.convert,
    )?;
    let media = OutboundMedia {
        kind: meta.kind,
        mimetype: prepared.mimetype,
        file_name,
        caption: meta
            .caption
            .filter(|text| !text.is_empty())
            .map(Redacted::new),
        spool: state.spool.clone() as Arc<dyn Spool>,
        file: prepared.file,
        length,
        thumbnail: None,
    };
    let sent = state
        .messages
        .send_media(&session, &meta.chat_id, &media, key.as_deref())
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(sent_view(&meta.chat_id, &sent, true)),
    ))
}
