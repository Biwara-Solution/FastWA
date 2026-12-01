use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use fastwa_core::port::Clock;
use fastwa_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::AppState;

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
const SWEEP_INTERVAL: Duration = Duration::from_hours(1);

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<usize>,
    before: Option<u64>,
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/audit", get(list))
}

async fn list(
    State(state): State<AppState>,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) =
        query.map_err(|_| ApiError::Invalid("limit and before must be numbers".into()))?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ApiError::Invalid(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    let rows: Vec<Value> = state
        .store
        .audit_rows(limit, query.before)
        .await?
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id,
                "at": row.at,
                "keyId": row.key_id,
                "action": row.action,
                "subject": row.subject,
            })
        })
        .collect();
    Ok(Json(Value::Array(rows)))
}

pub fn spawn_sweep(state: &AppState, clock: Arc<dyn Clock>) {
    tokio::spawn(maintain(
        state.store.clone(),
        clock,
        state.config.audit_retention,
    ));
}

async fn maintain(store: Arc<Store>, clock: Arc<dyn Clock>, retention: Duration) {
    let retention = u64::try_from(retention.as_millis()).unwrap_or(u64::MAX);
    loop {
        let cutoff = clock.now_millis().saturating_sub(retention);
        if let Err(error) = store.sweep_audit(cutoff).await {
            tracing::warn!(%error, "audit sweep failed");
        }
        tokio::time::sleep(SWEEP_INTERVAL).await;
    }
}
