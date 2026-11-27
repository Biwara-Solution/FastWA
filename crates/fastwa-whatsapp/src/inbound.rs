use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::capacity::Capacity;
use fastwa_core::domain::SessionName;
use fastwa_core::events::outbox_events;
use fastwa_core::media::resolve_media;
use fastwa_core::messages::record_event;
use fastwa_core::port::{
    Clock, Me, MediaDownloader, MediaIntake, MessageStore, Outbox, StoreError,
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

pub async fn commit_inbound_with(
    inbound: &Inbound,
    session: &SessionName,
    batch: &[InboundMessage],
    me: Option<&Me>,
    downloader: Option<&dyn MediaDownloader>,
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
    let mut received = Vec::new();
    for event in batch.iter().filter_map(message_event) {
        received.push(match (&inbound.files, downloader) {
            (Some(files), Some(downloader)) => {
                resolve_media(&**files, session, downloader, event).await
            }
            _ => event,
        });
    }
    let events = received
        .iter()
        .flat_map(|event| outbox_events(session, event, now, me))
        .collect();
    inbound.outbox.commit(session, ops, events, now).await?;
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
            Some(&ClientDownloader(client)),
        )
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))
    }
}
