use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::capacity::Capacity;
use fastwa_core::port::{ConvertError, Converter, SpoolId};
use tokio::sync::Semaphore;

pub struct ConversionLane {
    inner: Arc<dyn Converter>,
    capacity: Arc<Capacity>,
    turn: Semaphore,
}

impl ConversionLane {
    #[must_use]
    pub fn new(inner: Arc<dyn Converter>, capacity: Arc<Capacity>) -> Self {
        Self {
            inner,
            capacity,
            turn: Semaphore::new(1),
        }
    }
}

#[async_trait]
impl Converter for ConversionLane {
    async fn to_mp4(&self, input: SpoolId) -> Result<SpoolId, ConvertError> {
        let _turn = self.turn.try_acquire().map_err(|_| ConvertError::Busy)?;
        if let Err(error) = self.capacity.refresh() {
            tracing::warn!(%error, "resource stats failed; judging a conversion on the last sample");
        }
        if !self.capacity.admits_conversion() {
            return Err(ConvertError::NoHeadroom);
        }
        self.inner.to_mp4(input).await
    }
}
