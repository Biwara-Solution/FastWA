use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::capacity::Capacity;
use fastwa_core::domain::SessionName;
use fastwa_core::events::outbox_events;
use fastwa_core::media::resolve_media;
use fastwa_core::messages::record_event;
use fastwa_core::port::{
    Clock, Me, MediaDownloader, MediaIntake, MessageStore, Outbox, ProtocolEvent, StoreError,
    UnixMillis,
};
use whatsapp_rust::InboundDurabilityHook;
use whatsapp_rust::anyhow;
use whatsapp_rust::prelude::{Client, InboundMessage};

use crate::backend::{PENDING_INBOUND, delete, pending_key};
use crate::events::message_event;
use crate::media::ClientDownloader;
use crate::protocol::own_identity;

#[derive(Clone)]
pub struct Inbound {
    pub outbox: Arc<dyn Outbox>,
    pub recent: Arc<dyn MessageStore>,
    pub clock: Arc<dyn Clock>,
    pub capacity: Arc<Capacity>,
    pub files: Option<Arc<dyn MediaIntake>>,
}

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
    let resolved = resolve_media(&*files, &session, &*downloader, event).await;
    let released_at = inbound.clock.now_millis();
    for entry in outbox_events(&session, &resolved, queued_at, me.as_ref()) {
        let _ = inbound
            .outbox
            .release(&session, &entry.key, entry.body, released_at)
            .await;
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
    let (pending, plain): (Vec<&ProtocolEvent>, Vec<&ProtocolEvent>) =
        received.iter().partition(|event| {
            deferred.is_some() && matches!(event, ProtocolEvent::Message { media: Some(_), .. })
        });
    let queue = |events: &[&ProtocolEvent]| -> Vec<_> {
        events
            .iter()
            .flat_map(|event| outbox_events(session, event, now, me))
            .collect()
    };
    let inserted = inbound
        .outbox
        .commit_held(session, ops, queue(&plain), queue(&pending), now)
        .await?;
    if let Some((files, downloader)) = deferred {
        for event in pending {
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
    for event in &received {
        record_event(&*inbound.recent, session, event).await?;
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
