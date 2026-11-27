use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use fastwa_store::ApiKeyInfo;
use tokio_util::io::ReaderStream;

use crate::error::ApiError;
use crate::state::AppState;

pub const BACKUP_PATH: &str = "/api/v2/backup";
pub const BACKUP_SCOPE: &str = "backup:export";
const AUDIT_ACTION: &str = "backup.export";
const CONTENT_TYPE: &str = "application/vnd.sqlite3";

pub fn routes() -> Router<AppState> {
    Router::new().route(BACKUP_PATH, get(export))
}

async fn export(
    State(state): State<AppState>,
    Extension(key): Extension<ApiKeyInfo>,
) -> Result<Response, ApiError> {
    state.store.audit(&key.id, AUDIT_ACTION, "").await?;
    let path = state.store.snapshot().await?;
    let file = tokio::fs::File::open(&path).await;
    let _ = tokio::fs::remove_file(&path).await;
    let file = file.map_err(|error| {
        tracing::error!(%error, "snapshot could not be opened");
        ApiError::Internal
    })?;
    let mut response = Response::new(Body::from_stream(ReaderStream::new(file)));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    Ok(response)
}
