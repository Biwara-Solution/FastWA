use std::time::Duration;

use async_trait::async_trait;

pub type UnixMillis = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceUsage {
    pub rss_bytes: u64,
    pub memory_used_bytes: u64,
    pub memory_limit_bytes: u64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
#[error("resource stats are unavailable: {0}")]
pub struct StatsError(pub String);

pub trait ResourceStats: Send + Sync {
    fn sample(&self) -> Result<ResourceUsage, StatsError>;
}

#[async_trait]
pub trait Clock: Send + Sync {
    fn now_millis(&self) -> UnixMillis;
    async fn sleep(&self, duration: Duration);
}
