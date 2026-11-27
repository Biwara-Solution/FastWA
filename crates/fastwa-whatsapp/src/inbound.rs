use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::domain::SessionName;
use fastwa_core::events::outbox_events;
use fastwa_core::port::{Clock, Outbox, StoreError};
use whatsapp_rust::InboundDurabilityHook;
use whatsapp_rust::anyhow;
use whatsapp_rust::prelude::{Client, InboundMessage};

use crate::backend::{PENDING_INBOUND, delete, pending_key};
use crate::events::message_event;

pub async fn commit_inbound(
    outbox: &dyn Outbox,
    clock: &dyn Clock,
    session: &SessionName,
    batch: &[InboundMessage],
) -> Result<(), StoreError> {
    let now = clock.now_millis();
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
    let events = batch
        .iter()
        .filter_map(message_event)
        .flat_map(|event| outbox_events(session, &event, now))
        .collect();
    outbox.commit(session, ops, events, now).await
}

pub struct InboundHook {
    session: SessionName,
    outbox: Arc<dyn Outbox>,
    clock: Arc<dyn Clock>,
}

impl InboundHook {
    #[must_use]
    pub fn new(session: SessionName, outbox: Arc<dyn Outbox>, clock: Arc<dyn Clock>) -> Self {
        Self {
            session,
            outbox,
            clock,
        }
    }
}

#[async_trait]
impl InboundDurabilityHook for InboundHook {
    async fn on_messages(
        &self,
        _client: Arc<Client>,
        batch: &[InboundMessage],
    ) -> anyhow::Result<()> {
        commit_inbound(&*self.outbox, &*self.clock, &self.session, batch)
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))
    }
}
