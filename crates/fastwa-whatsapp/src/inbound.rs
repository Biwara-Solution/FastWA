use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::capacity::Capacity;
use fastwa_core::domain::SessionName;
use fastwa_core::events::outbox_events;
use fastwa_core::media::resolve_media;
use fastwa_core::messages::recent_rows;
use fastwa_core::port::{
    Clock, Me, MediaDownloader, MediaIntake, Outbox, OutboxEvent, ProtocolEvent, StoreError,
    UnixMillis,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use whatsapp_rust::InboundDurabilityHook;
use whatsapp_rust::anyhow;
use whatsapp_rust::prelude::{Client, InboundMessage};

use crate::backend::{PENDING_INBOUND, delete, pending_key};
use crate::events::message_event;
use crate::media::ClientDownloader;
use crate::protocol::own_identity;

pub const CONCURRENT_DOWNLOADS: usize = 8;
pub const SESSION_DOWNLOADS: usize = 2;

#[derive(Clone)]
pub struct DownloadSlots {
    worker: Arc<Semaphore>,
    sessions: Arc<Mutex<HashMap<SessionName, Arc<Semaphore>>>>,
}

impl DownloadSlots {
    #[must_use]
    pub fn new(slots: usize) -> Self {
        Self {
            worker: Arc::new(Semaphore::new(slots)),
            sessions: Arc::default(),
        }
    }

    async fn acquire(
        &self,
        session: &SessionName,
    ) -> Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
        let share = Arc::clone(
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(session.clone())
                .or_insert_with(|| Arc::new(Semaphore::new(SESSION_DOWNLOADS))),
        );
        let own = share.acquire_owned().await.ok()?;
        let slot = Arc::clone(&self.worker).acquire_owned().await.ok()?;
        Some((own, slot))
    }
}

impl Default for DownloadSlots {
    fn default() -> Self {
        Self::new(CONCURRENT_DOWNLOADS)
    }
}

#[derive(Clone)]
pub struct Inbound {
    pub outbox: Arc<dyn Outbox>,
    pub clock: Arc<dyn Clock>,
    pub capacity: Arc<Capacity>,
    pub files: Option<Arc<dyn MediaIntake>>,
    pub download_timeout: Duration,
    pub downloads: DownloadSlots,
}

const RELEASE_ATTEMPTS: u32 = 4;
const RELEASE_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
pub enum InboundError {
    #[error("the disk is nearly full, so inbound messages are not acknowledged")]
    NotAcknowledging,
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub async fn commit_inbound(
    inbound: &Inbound,
    session: &SessionName,
    batch: &[InboundMessage],
    me: Option<&Me>,
) -> Result<(), InboundError> {
    commit_inbound_with(inbound, session, batch, me, None).await
}

async fn download_then_release(
    inbound: Inbound,
    files: Arc<dyn MediaIntake>,
    downloader: Arc<dyn MediaDownloader>,
    session: SessionName,
    event: ProtocolEvent,
    me: Option<Me>,
    queued_at: UnixMillis,
) {
    let held = outbox_events(&session, &event, queued_at, me.as_ref());
    let mut guard = ReleaseOnDrop {
        inbound: inbound.clone(),
        session: session.clone(),
        held: held.clone(),
    };
    let download = async {
        let _slots = inbound.downloads.acquire(&session).await;
        resolve_media(&*files, &session, &*downloader, event).await
    };
    let entries = match tokio::time::timeout(inbound.download_timeout, download).await {
        Ok(resolved) => outbox_events(&session, &resolved, queued_at, me.as_ref()),
        Err(_) => held,
    };
    release_all(&inbound, &session, entries).await;
    guard.held.clear();
}

async fn release_all(inbound: &Inbound, session: &SessionName, entries: Vec<OutboxEvent>) {
    for entry in entries {
        let mut delay = RELEASE_BACKOFF;
        for attempt in 1..=RELEASE_ATTEMPTS {
            let released_at = inbound.clock.now_millis();
            let released = inbound
                .outbox
                .release(session, &entry.key, entry.body.clone(), released_at)
                .await;
            if released.is_ok() {
                break;
            }
            if attempt == RELEASE_ATTEMPTS {
                tracing::warn!("a held event was not released, the next sweep will release it");
            } else {
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
        }
    }
}

struct ReleaseOnDrop {
    inbound: Inbound,
    session: SessionName,
    held: Vec<OutboxEvent>,
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if self.held.is_empty() {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (inbound, session) = (self.inbound.clone(), self.session.clone());
            let held = std::mem::take(&mut self.held);
            runtime.spawn(async move { release_all(&inbound, &session, held).await });
        }
    }
}

pub async fn commit_inbound_with(
    inbound: &Inbound,
    session: &SessionName,
    batch: &[InboundMessage],
    me: Option<&Me>,
    downloader: Option<Arc<dyn MediaDownloader>>,
) -> Result<(), InboundError> {
    if !inbound.capacity.acknowledging() {
        return Err(InboundError::NotAcknowledging);
    }
    let now = inbound.clock.now_millis();
    let ops = batch
        .iter()
        .map(|inbound| {
            let source = &inbound.info.source;
            delete(
                PENDING_INBOUND,
                pending_key(
                    &source.chat.to_string(),
                    &source.sender.to_string(),
                    &inbound.info.id,
                ),
            )
        })
        .collect();
    let received: Vec<ProtocolEvent> = batch.iter().filter_map(message_event).collect();
    let deferred = inbound.files.clone().zip(downloader);
    let deferring = deferred.is_some();
    let downloads = |event: &ProtocolEvent| {
        deferring && matches!(event, ProtocolEvent::Message { media: Some(_), .. })
    };
    let queued = received
        .iter()
        .flat_map(|event| {
            let held = downloads(event);
            outbox_events(session, event, now, me)
                .into_iter()
                .map(move |entry| (entry, held))
        })
        .collect();
    let inserted = inbound
        .outbox
        .commit_held(session, ops, queued, recent_rows(&received), now)
        .await?;
    if let Some((files, downloader)) = deferred {
        for event in received.iter().filter(|event| downloads(event)) {
            let fresh = outbox_events(session, event, now, me)
                .iter()
                .any(|entry| inserted.contains(&entry.key));
            if fresh {
                tokio::spawn(download_then_release(
                    inbound.clone(),
                    files.clone(),
                    downloader.clone(),
                    session.clone(),
                    event.clone(),
                    me.cloned(),
                    now,
                ));
            }
        }
    }
    Ok(())
}

pub struct InboundHook {
    session: SessionName,
    inbound: Inbound,
}

impl InboundHook {
    #[must_use]
    pub fn new(session: SessionName, inbound: Inbound) -> Self {
        Self { session, inbound }
    }
}

#[async_trait]
impl InboundDurabilityHook for InboundHook {
    async fn on_messages(
        &self,
        client: Arc<Client>,
        batch: &[InboundMessage],
    ) -> anyhow::Result<()> {
        let me = own_identity(&client);
        commit_inbound_with(
            &self.inbound,
            &self.session,
            batch,
            me.as_ref(),
            Some(Arc::new(ClientDownloader(client))),
        )
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))
    }
}
