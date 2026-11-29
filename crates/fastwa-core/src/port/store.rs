use async_trait::async_trait;

use crate::domain::{ChatId, MessageId, SessionName, SessionStatus};
use super::secret::Redacted;
use super::types::{FailureReason, Me};
use super::system::UnixMillis;
use super::outbox::OutboxEvent;

pub trait SessionProxies: Send + Sync {
    fn proxy(&self, session: &SessionName) -> Result<Option<Redacted>, StoreError>;
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store is sealed")]
    Sealed,
    #[error("store failure: {0}")]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub name: SessionName,
    pub status: SessionStatus,
    pub config: String,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn put(&self, record: &SessionRecord) -> Result<(), StoreError>;
    async fn get(&self, name: &SessionName) -> Result<Option<SessionRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError>;
    async fn set_status(&self, name: &SessionName, status: SessionStatus)
    -> Result<(), StoreError>;
    async fn set_config(&self, name: &SessionName, config: &str) -> Result<(), StoreError>;
    async fn set_me(&self, name: &SessionName, me: Option<&Me>) -> Result<(), StoreError>;
    async fn set_state(
        &self,
        name: &SessionName,
        status: SessionStatus,
        me: Option<&Me>,
        reason: Option<FailureReason>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError>;
    async fn set_reason(
        &self,
        name: &SessionName,
        reason: Option<FailureReason>,
    ) -> Result<(), StoreError>;
    async fn identity(
        &self,
        name: &SessionName,
    ) -> Result<(Option<Me>, Option<FailureReason>), StoreError>;
    async fn delete(&self, name: &SessionName) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentMessage {
    pub id: MessageId,
    pub from_me: bool,
    pub at_secs: u64,
}

#[async_trait]
pub trait MessageStore: Send + Sync {
    async fn record(
        &self,
        session: &SessionName,
        chat: &ChatId,
        message: &RecentMessage,
    ) -> Result<(), StoreError>;
    async fn recent(
        &self,
        session: &SessionName,
        chat: &ChatId,
        limit: usize,
    ) -> Result<Vec<RecentMessage>, StoreError>;
    async fn sweep(&self, older_than_secs: u64) -> Result<u64, StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateOp {
    Put {
        kind: &'static str,
        key: String,
        value: Vec<u8>,
    },
    Delete {
        kind: &'static str,
        key: String,
    },
    DeletePrefix {
        kind: &'static str,
        prefix: String,
    },
}

#[async_trait]
pub trait SignalState: Send + Sync {
    async fn get(
        &self,
        session: &SessionName,
        kind: &'static str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, StoreError>;
    async fn list(
        &self,
        session: &SessionName,
        kind: &'static str,
        prefix: &str,
    ) -> Result<Vec<(String, Vec<u8>)>, StoreError>;
    async fn apply(&self, session: &SessionName, ops: Vec<StateOp>) -> Result<(), StoreError>;
    async fn clear(&self, session: &SessionName) -> Result<(), StoreError>;
}
