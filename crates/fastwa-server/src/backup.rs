use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use fastwa_store::ApiKeyInfo;
use futures_util::StreamExt;
use tokio_util::io::ReaderStream;

use crate::error::ApiError;
use crate::state::AppState;

pub const BACKUP_PATH: &str = "/api/v1/backup";
const AUDIT_ACTION: &str = "backup.export";
const CONTENT_TYPE: &str = "application/vnd.sqlite3";
const BUSY_RETRY: Duration = Duration::from_secs(30);

pub fn routes() -> Router<AppState> {
    Router::new().route(BACKUP_PATH, get(export))
}

async fn export(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
) -> Result<Response, ApiError> {
    let slot = Arc::clone(&state.backup_slot)
        .try_acquire_owned()
        .map_err(|_| ApiError::RateLimited(BUSY_RETRY))?;
    state.store.audit(&key.id, AUDIT_ACTION, "").await?;
    let path = state.store.snapshot().await?;
    let file = tokio::fs::File::open(&path).await;
    let _ = tokio::fs::remove_file(&path).await;
    let file = file.map_err(|error| {
        tracing::error!(%error, "snapshot could not be opened");
        ApiError::Internal
    })?;
    if let Err(error) = state.store.mark_backup_done().await {
        tracing::warn!(%error, "the backup time could not be recorded");
    }
    let stream = ReaderStream::new(file).map(move |chunk| {
        let _held = &slot;
        chunk
    });
    let mut response = Response::new(Body::from_stream(stream));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    Ok(response)
}
