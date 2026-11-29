use async_trait::async_trait;

use crate::domain::{ChatId, SessionName};
use super::secret::Redacted;
use super::system::UnixMillis;
use super::store::{RecentMessage, StateOp, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEvent {
    pub session: SessionName,
    pub chat: Option<ChatId>,
    pub event: String,
    pub key: String,
    pub body: Redacted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub id: u64,
    pub event: OutboxEvent,
    pub attempts: u32,
    pub due_at: UnixMillis,
    pub enqueued_at: UnixMillis,
}

#[async_trait]
pub trait Outbox: Send + Sync {
    async fn commit(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError>;
    async fn commit_held(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<(OutboxEvent, bool)>,
        recent: Vec<(ChatId, RecentMessage)>,
        now: UnixMillis,
    ) -> Result<Vec<String>, StoreError>;
    async fn release(
        &self,
        session: &SessionName,
        key: &str,
        body: Redacted,
        now: UnixMillis,
    ) -> Result<(), StoreError>;
}

#[async_trait]
pub trait OutboxQueue: Send + Sync {
    async fn due_excluding(
        &self,
        now: UnixMillis,
        per_session: usize,
        limit: usize,
        in_flight: &[u64],
    ) -> Result<Vec<OutboxEntry>, StoreError>;
    async fn due(
        &self,
        now: UnixMillis,
        per_session: usize,
    ) -> Result<Vec<OutboxEntry>, StoreError> {
        self.due_excluding(now, per_session, usize::MAX, &[]).await
    }
    async fn delivered(&self, id: u64, now: UnixMillis) -> Result<(), StoreError>;
    async fn retry_at(&self, id: u64, at: UnixMillis) -> Result<(), StoreError>;
    async fn dead_letter(&self, id: u64) -> Result<(), StoreError>;
    async fn compact(
        &self,
        delivered_before: UnixMillis,
        cap_bytes: u64,
    ) -> Result<u64, StoreError>;
}
