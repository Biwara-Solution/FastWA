use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use axum::Extension;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use fastwa_core::domain::SessionName;
use fastwa_core::events::hex;
use fastwa_core::port::{
    Clock, MediaDownloader, MediaIntake, MediaRef, Spool, SpoolId, UnixMillis,
};
use fastwa_store::ApiKeyInfo;
use futures_util::stream;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::error::ApiError;
use crate::scopes::holds_session;
use crate::state::AppState;

const TOKEN_BYTES: usize = 16;
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);
const PIECE_BYTES: usize = 64 * 1024;
const QUEUED_PIECES: usize = 4;

struct Entry {
    session: SessionName,
    file: SpoolId,
    mimetype: String,
    length: u64,
    expires_at: UnixMillis,
}

pub struct Files {
    spool: Arc<dyn Spool>,
    clock: Arc<dyn Clock>,
    lifetime: Duration,
    base_url: String,
    entries: Mutex<HashMap<String, Entry>>,
}

impl Files {
    #[must_use]
    pub fn new(
        spool: Arc<dyn Spool>,
        clock: Arc<dyn Clock>,
        lifetime: Duration,
        base_url: String,
    ) -> Self {
        Self {
            spool,
            clock,
            lifetime,
            base_url,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn locked(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn kept(&self) -> usize {
        self.locked().len()
    }

    pub fn sweep(&self) -> usize {
        let now = self.clock.now_millis();
        let mut entries = self.locked();
        let expired: Vec<String> = entries
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(token, _)| token.clone())
            .collect();
        for token in &expired {
            if let Some(entry) = entries.remove(token) {
                self.spool.remove(entry.file);
            }
        }
        expired.len()
    }

    fn open(
        &self,
        token: &str,
        permits: impl Fn(&SessionName) -> bool,
    ) -> Option<(SpoolId, String, u64)> {
        self.sweep();
        let entries = self.locked();
        let entry = entries.get(token)?;
        if !permits(&entry.session) {
            return None;
        }
        Some((entry.file, entry.mimetype.clone(), entry.length))
    }
}

#[async_trait]
impl MediaIntake for Files {
    async fn receive(
        &self,
        session: &SessionName,
        mut media: MediaRef,
        downloader: &dyn MediaDownloader,
    ) -> MediaRef {
        let Ok(file) = self.spool.create() else {
            return media;
        };
        let mut raw = [0_u8; TOKEN_BYTES];
        if downloader
            .download(&media, &self.spool, file)
            .await
            .is_err()
            || getrandom::fill(&mut raw).is_err()
        {
            self.spool.remove(file);
            return media;
        }
        let token = hex(&raw);
        let expires_at = self
            .clock
            .now_millis()
            .saturating_add(u64::try_from(self.lifetime.as_millis()).unwrap_or(u64::MAX));
        media.url = Some(format!("{}/api/files/{token}", self.base_url));
        self.locked().insert(
            token,
            Entry {
                session: session.clone(),
                file,
                mimetype: media.mimetype.clone(),
                length: media.length,
                expires_at,
            },
        );
        media
    }
}

pub async fn maintain(files: Arc<Files>) {
    loop {
        tokio::time::sleep(SWEEP_INTERVAL).await;
        files.sweep();
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/files/{token}", get(serve))
}

#[derive(Deserialize)]
struct FileQuery {
    session: Option<String>,
}

fn pump(mut reader: Box<dyn Read + Send>, sender: &mpsc::Sender<io::Result<Bytes>>) {
    let mut buffer = vec![0_u8; PIECE_BYTES];
    loop {
        let piece = match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => Ok(Bytes::copy_from_slice(&buffer[..count])),
            Err(error) => Err(error),
        };
        let failed = piece.is_err();
        if sender.blocking_send(piece).is_err() || failed {
            return;
        }
    }
}

async fn serve(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    Path(token): Path<String>,
    Query(query): Query<FileQuery>,
) -> Result<Response, ApiError> {
    let (file, mimetype, length) = state
        .files
        .open(&token, |owner| {
            holds_session(&caller, owner.as_str())
                && query
                    .session
                    .as_deref()
                    .is_none_or(|session| session == owner.as_str())
        })
        .ok_or(ApiError::NotFound)?;
    let reader = state
        .spool
        .reader_from(file, 0)
        .map_err(|_| ApiError::NotFound)?;
    let (sender, receiver) = mpsc::channel(QUEUED_PIECES);
    tokio::task::spawn_blocking(move || pump(reader, &sender));
    let body = Body::from_stream(stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|piece| (piece, receiver))
    }));
    let content_type = HeaderValue::from_str(&mimetype)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, length)
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body)
        .map_err(|_| ApiError::Internal)
}
