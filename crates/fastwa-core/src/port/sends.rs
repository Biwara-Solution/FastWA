use async_trait::async_trait;

use crate::domain::{MessageId, SessionName};
use super::secret::Redacted;
use super::system::UnixMillis;
use super::store::StoreError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendState {
    Pending,
    Sent,
    Failed { code: u16 },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendKey {
    pub key_id: String,
    pub session: SessionName,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRecord {
    pub session: SessionName,
    pub message_id: MessageId,
    pub state: SendState,
    pub created_at: UnixMillis,
    pub request: Option<Redacted>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reservation {
    Fresh,
    Existing(SendRecord),
}

#[async_trait]
pub trait Idempotency: Send + Sync {
    async fn begin(
        &self,
        key: &SendKey,
        message_id: &MessageId,
        request: Option<&Redacted>,
        now: UnixMillis,
    ) -> Result<Reservation, StoreError>;
    async fn finish(&self, key: &SendKey, state: SendState) -> Result<(), StoreError>;
    async fn get(&self, key_id: &str, key: &str) -> Result<Option<SendRecord>, StoreError>;
    async fn pending(&self) -> Result<Vec<(SendKey, SendRecord)>, StoreError>;
    async fn sweep(&self, created_before: UnixMillis) -> Result<u64, StoreError>;
}
