use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Extension;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::events::hex;
use fastwa_core::port::{
    Clock, MediaDownloader, MediaIntake, MediaRef, Spool, SpoolId, UnixMillis,
};
use fastwa_core::webhooks::RETRY_WINDOW;
use fastwa_store::{ApiKeyInfo, InboundFile, NewInboundFile, Store};
use futures_util::stream;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::config::Config;
use crate::error::ApiError;
use crate::scopes::{holds_hashed_chat, holds_session};
use crate::spool::FileSpool;
use crate::state::AppState;

const TOKEN_BYTES: usize = 16;
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);
const PIECE_BYTES: usize = 64 * 1024;
const QUEUED_PIECES: usize = 4;

struct Unfinished<'a> {
    spool: &'a FileSpool,
    file: SpoolId,
    kept: bool,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.spool.remove(self.file);
        }
    }
}

pub struct Files {
    spool: Arc<FileSpool>,
    store: Arc<Store>,
    clock: Arc<dyn Clock>,
    lifetime: Duration,
    base_url: String,
}

#[must_use]
pub fn open_spool(store: &Store, config: &Config, clock: &dyn Clock) -> FileSpool {
    let keep = store
        .live_inbound_file_ids(clock.now_millis())
        .unwrap_or_default();
    FileSpool::open_keeping(
        &config.data_dir.join("spool"),
        config.spool_quota_bytes,
        &keep,
    )
}

fn millis(duration: Duration) -> UnixMillis {
    UnixMillis::try_from(duration.as_millis()).unwrap_or(UnixMillis::MAX)
}

impl Files {
    #[must_use]
    pub fn new(
        spool: Arc<FileSpool>,
        store: Arc<Store>,
        clock: Arc<dyn Clock>,
        lifetime: Duration,
        base_url: String,
    ) -> Self {
        Self {
            spool,
            store,
            clock,
            lifetime,
            base_url,
        }
    }

    #[must_use]
    pub fn kept(&self) -> u64 {
        self.store.inbound_file_count().unwrap_or_default()
    }

    pub async fn sweep(&self) -> usize {
        let Ok(expired) = self
            .store
            .expire_inbound_files(self.clock.now_millis())
            .await
        else {
            return 0;
        };
        for id in &expired {
            self.spool.remove(SpoolId(*id));
        }
        expired.len()
    }

    async fn open(
        &self,
        token: &str,
        permits: impl Fn(&InboundFile) -> bool,
    ) -> Option<(SpoolId, String, u64)> {
        self.sweep().await;
        let entry = self
            .store
            .inbound_file(token, self.clock.now_millis())
            .await
            .ok()??;
        if !permits(&entry) {
            return None;
        }
        let id = SpoolId(entry.spool_id);
        self.spool.adopt(id, &entry.key, entry.length).ok()?;
        Some((id, entry.mimetype, entry.length))
    }
}

#[async_trait]
impl MediaIntake for Files {
    async fn receive(
        &self,
        session: &SessionName,
        chat: &ChatId,
        mut media: MediaRef,
        downloader: &dyn MediaDownloader,
    ) -> MediaRef {
        let Ok(file) = self.spool.create() else {
            return media;
        };
        let mut unfinished = Unfinished {
            spool: &self.spool,
            file,
            kept: false,
        };
        let mut raw = [0_u8; TOKEN_BYTES];
        let spool: Arc<dyn Spool> = self.spool.clone();
        if downloader.download(&media, &spool, file).await.is_err()
            || getrandom::fill(&mut raw).is_err()
        {
            return media;
        }
        let token = hex(&raw);
        let expires_at = self
            .clock
            .now_millis()
            .saturating_add(millis(RETRY_WINDOW))
            .saturating_add(millis(self.lifetime));
        let Ok(key) = self.spool.export_key(file) else {
            return media;
        };
        let stored = self
            .store
            .put_inbound_file(NewInboundFile {
                token: &token,
                session,
                chat: chat.as_str(),
                spool_id: file.0,
                key: key.as_slice(),
                mimetype: &media.mimetype,
                length: media.length,
                expires_at,
            })
            .await;
        if stored.is_err() {
            return media;
        }
        unfinished.kept = true;
        media.url = Some(format!("{}/api/v1/files/{token}", self.base_url));
        media
    }
}

pub async fn maintain(files: Arc<Files>) {
    loop {
        tokio::time::sleep(SWEEP_INTERVAL).await;
        files.sweep().await;
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/files/{token}", get(serve))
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
        .open(&token, |entry| {
            holds_session(&caller, entry.session.as_str())
                && holds_hashed_chat(&state, &caller, &entry.chat_hash)
                && query
                    .session
                    .as_deref()
                    .is_none_or(|session| session == entry.session.as_str())
        })
        .await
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
