use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Extension, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::duration::duration_seconds;
use fastwa_core::events::hex;
use fastwa_core::media::{MediaKind, SpoolFiles, check_size, prepare};
use fastwa_core::port::{OutboundMedia, Redacted, Spool, SpoolId};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::multipart::{Parts, boundary_of};
use crate::scopes::authorize_media_send;
use crate::sending::{idempotency_key, sent_view, working_session};
use crate::state::AppState;
use crate::thumbnail::{ThumbnailError, jpeg_thumbnail};

pub const RUNNING_JOBS: usize = 4;
pub const QUEUED_JOBS: usize = 64;
pub const SESSION_SHARE: usize = 8;
const RETRY_AFTER: Duration = Duration::from_secs(5);
const JSON_PART_BYTES: usize = 64 * 1024;
const DIGEST_PART_BYTES: usize = 128;
const FRAMING_BYTES: u64 = 64 * 1024;
const FILE_NAME_BYTES: usize = 255;
const BASE64_PIECE_CHARS: usize = 64 * 1024;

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

pub struct SessionShare<'a> {
    jobs: &'a MediaJobs,
    session: SessionName,
}

impl Drop for SessionShare<'_> {
    fn drop(&mut self) {
        let mut shares = self
            .jobs
            .shares
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = shares.get_mut(&self.session) {
            *held -= 1;
            if *held == 0 {
                shares.remove(&self.session);
            }
        }
    }
}

pub struct MediaJobs {
    slots: Semaphore,
    in_system: AtomicUsize,
    limit: usize,
    shares: Mutex<HashMap<SessionName, usize>>,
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
            shares: Mutex::default(),
        }
    }

    pub fn claim(&self, session: &SessionName) -> Result<SessionShare<'_>, ApiError> {
        let mut shares = self.shares.lock().unwrap_or_else(PoisonError::into_inner);
        let held = shares.entry(session.clone()).or_default();
        if *held >= SESSION_SHARE {
            return Err(ApiError::RateLimited(RETRY_AFTER));
        }
        *held += 1;
        Ok(SessionShare {
            jobs: self,
            session: session.clone(),
        })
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

pub fn routes(max_media_bytes: u64) -> Router<AppState> {
    let legacy_body =
        usize::try_from(max_media_bytes / 3 * 4 + FRAMING_BYTES).unwrap_or(usize::MAX);
    let legacy = Router::new()
        .route(
            "/api/sendImage",
            post(|state, caller, headers, body| {
                send_legacy(state, caller, headers, body, MediaKind::Image)
            }),
        )
        .route(
            "/api/sendVideo",
            post(|state, caller, headers, body| {
                send_legacy(state, caller, headers, body, MediaKind::Video)
            }),
        )
        .route(
            "/api/sendVoice",
            post(|state, caller, headers, body| {
                send_legacy(state, caller, headers, body, MediaKind::Voice)
            }),
        )
        .route(
            "/api/sendFile",
            post(|state, caller, headers, body| {
                send_legacy(state, caller, headers, body, MediaKind::File)
            }),
        )
        .layer(DefaultBodyLimit::max(legacy_body));
    Router::new()
        .route("/api/v2/send/media", post(send_streamed))
        .merge(legacy)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StreamedIn {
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

pub async fn append_blocking(
    spool: Arc<dyn Spool>,
    file: SpoolId,
    bytes: Vec<u8>,
) -> Result<(), ApiError> {
    tokio::task::spawn_blocking(move || spool.append(file, &bytes))
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok(())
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
    Extension(caller): Extension<ApiKeyInfo>,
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
    authorize_media_send(&state, &caller, &meta.session, meta.chat_id.as_str()).await?;
    check_size(meta.size, max_bytes).map_err(|_| ApiError::PayloadTooLarge)?;
    let session = working_session(&state, &meta.session).await?;
    state
        .auth
        .take_send_token(&caller.id, session.as_str())
        .map_err(ApiError::RateLimited)?;
    let _share = state.media_jobs.claim(&session)?;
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
        append_blocking(state.spool.clone(), file, chunk).await?;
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

    let outgoing = Outgoing {
        session,
        chat: meta.chat_id,
        kind: meta.kind,
        mimetype: meta.mimetype,
        file_name,
        caption: meta.caption,
        convert: meta.convert,
        key_id: caller.id.clone(),
        key,
    };
    deliver(&state, &mut files, file, outgoing).await
}

struct Outgoing {
    session: SessionName,
    chat: ChatId,
    kind: MediaKind,
    mimetype: Option<String>,
    file_name: Option<String>,
    caption: Option<String>,
    convert: bool,
    key_id: String,
    key: Option<String>,
}

async fn deliver(
    state: &AppState,
    files: &mut SpoolFiles,
    file: SpoolId,
    outgoing: Outgoing,
) -> Reply {
    state.spool.finish(file)?;
    let prepared = prepare(
        &*state.spool,
        &*state.converter,
        files,
        outgoing.kind,
        file,
        outgoing.mimetype.as_deref(),
        outgoing.convert,
    )
    .await?;
    let length = state.spool.length(prepared.file)?;
    let thumbnail = if outgoing.kind == MediaKind::Image {
        let (spool, image) = (state.spool.clone(), prepared.file);
        match tokio::task::spawn_blocking(move || jpeg_thumbnail(&*spool, image))
            .await
            .map_err(|_| ApiError::Internal)?
        {
            Ok(jpeg) => Some(jpeg),
            Err(error @ ThumbnailError::TooLarge { .. }) => {
                return Err(ApiError::Invalid(error.to_string()));
            }
            Err(ThumbnailError::Unreadable) => None,
        }
    } else {
        None
    };
    let seconds = if matches!(outgoing.kind, MediaKind::Voice | MediaKind::Video) {
        let (spool, clip) = (state.spool.clone(), prepared.file);
        tokio::task::spawn_blocking(move || duration_seconds(&*spool, clip))
            .await
            .map_err(|_| ApiError::Internal)?
    } else {
        None
    };
    let media = OutboundMedia {
        kind: outgoing.kind,
        mimetype: prepared.mimetype,
        file_name: outgoing.file_name,
        caption: outgoing
            .caption
            .filter(|text| !text.is_empty())
            .map(Redacted::new),
        spool: state.spool.clone() as Arc<dyn Spool>,
        file: prepared.file,
        length,
        thumbnail,
        seconds,
    };
    let sent = state
        .messages
        .send_media(
            &outgoing.session,
            &outgoing.chat,
            &media,
            &outgoing.key_id,
            outgoing.key.as_deref(),
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(sent_view(&outgoing.chat, &sent, true)),
    ))
}

#[derive(Deserialize)]
struct LegacyFile {
    mimetype: Option<String>,
    filename: Option<String>,
    data: Option<String>,
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyIn {
    session: String,
    chat_id: ChatId,
    file: LegacyFile,
    caption: Option<String>,
    #[serde(default)]
    convert: bool,
}

async fn send_legacy(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LegacyIn>,
    kind: MediaKind,
) -> Reply {
    authorize_media_send(&state, &caller, &request.session, request.chat_id.as_str()).await?;
    let key = idempotency_key(&headers)?;
    let data = match (request.file.data, request.file.url) {
        (Some(data), _) => data,
        (None, Some(_)) => {
            return Err(ApiError::Invalid(
                "file.url is not fetched; send the bytes as base64 in file.data".into(),
            ));
        }
        (None, None) => return Err(ApiError::Invalid("file.data is required".into())),
    };
    if !state.capacity.accepting() {
        return Err(ApiError::AtCapacity);
    }
    let _admitted = state.media_jobs.admit().await?;
    let session = working_session(&state, &request.session).await?;
    state
        .auth
        .take_send_token(&caller.id, session.as_str())
        .map_err(ApiError::RateLimited)?;
    let _share = state.media_jobs.claim(&session)?;
    let file_name = clean_file_name(request.file.filename)?;
    let mut files = SpoolFiles::new(state.spool.clone());
    let file = files.create()?;
    let mut total = 0_u64;
    for piece in data.as_bytes().chunks(BASE64_PIECE_CHARS) {
        let bytes = STANDARD
            .decode(piece)
            .map_err(|_| ApiError::Invalid("file.data is not valid base64".into()))?;
        total += bytes.len() as u64;
        check_size(total, state.config.max_media_bytes).map_err(|_| ApiError::PayloadTooLarge)?;
        append_blocking(state.spool.clone(), file, bytes).await?;
    }
    let outgoing = Outgoing {
        session,
        chat: request.chat_id,
        kind,
        mimetype: request.file.mimetype,
        file_name,
        caption: request.caption,
        convert: request.convert,
        key_id: caller.id.clone(),
        key,
    };
    deliver(&state, &mut files, file, outgoing).await
}
