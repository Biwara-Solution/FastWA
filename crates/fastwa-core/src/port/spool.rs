use std::io::Read;
use std::sync::Arc;

use async_trait::async_trait;

use super::protocol::ProtocolError;
use super::secret::Redacted;
use super::types::MediaRef;
use crate::domain::{ChatId, SessionName};
use crate::media::MediaKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpoolId(pub u64);

#[derive(Debug, thiserror::Error)]
pub enum SpoolError {
    #[error("spool quota is full")]
    Full,
    #[error("spool file not found")]
    NotFound,
    #[error("spool file is still being written")]
    Unfinished,
    #[error("spool file is already complete")]
    Finished,
    #[error("spool failure: {0}")]
    Failed(String),
}

pub trait Spool: Send + Sync {
    fn create(&self) -> Result<SpoolId, SpoolError>;
    fn append(&self, id: SpoolId, bytes: &[u8]) -> Result<(), SpoolError>;
    fn reset(&self, id: SpoolId) -> Result<(), SpoolError>;
    fn finish(&self, id: SpoolId) -> Result<u64, SpoolError>;
    fn length(&self, id: SpoolId) -> Result<u64, SpoolError>;
    fn reader_from(&self, id: SpoolId, offset: u64) -> Result<Box<dyn Read + Send>, SpoolError>;
    fn remove(&self, id: SpoolId);
}

#[async_trait]
pub trait MediaDownloader: Send + Sync {
    async fn download(
        &self,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError>;
}

#[async_trait]
pub trait MediaIntake: Send + Sync {
    async fn receive(
        &self,
        session: &SessionName,
        chat: &ChatId,
        media: MediaRef,
        downloader: &dyn MediaDownloader,
    ) -> MediaRef;
}

pub struct OutboundMedia {
    pub kind: MediaKind,
    pub mimetype: String,
    pub file_name: Option<String>,
    pub caption: Option<Redacted>,
    pub spool: Arc<dyn Spool>,
    pub file: SpoolId,
    pub length: u64,
    pub thumbnail: Option<Vec<u8>>,
    pub seconds: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("input is not a convertible video")]
    Unsupported,
    #[error("conversion exceeded its time or size limit")]
    LimitExceeded,
    #[error("a conversion is already running")]
    Busy,
    #[error("the worker has no memory headroom for a conversion")]
    NoHeadroom,
    #[error("conversion failure: {0}")]
    Failed(String),
}

#[async_trait]
pub trait Converter: Send + Sync {
    async fn to_mp4(&self, input: SpoolId) -> Result<SpoolId, ConvertError>;
}
