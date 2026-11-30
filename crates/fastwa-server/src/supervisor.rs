use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{ProtocolError, SessionStore};
use fastwa_core::sessions::SessionState;
use futures_util::StreamExt;
use tokio::task::JoinHandle;

use crate::error::ApiError;
use crate::state::{AppState, Task};

const SUPERVISOR_STOP_WAIT: Duration = Duration::from_secs(5);
const STOP_CONCURRENCY: usize = 16;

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

pub(crate) async fn launch(
    state: &AppState,
    task: &mut Task,
    name: &SessionName,
) -> Result<(), ApiError> {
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

pub(crate) async fn unlink(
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
