use std::sync::Arc;
use std::time::Duration;

use fastwa_core::messages::Messages;

const SWEEP_INTERVAL: Duration = Duration::from_hours(1);

pub async fn sends(messages: Arc<Messages>, store: Arc<fastwa_store::Store>) {
    loop {
        if let Err(error) = store.optimize().await {
            tracing::warn!(%error, "the store could not be optimized");
        }
        if let Err(error) = messages.sweep().await {
            tracing::warn!(%error, "send ledger sweep failed");
        }
        tokio::time::sleep(SWEEP_INTERVAL).await;
    }
}
