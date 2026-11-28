use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::port::{ResourceStats, ResourceUsage, StatsError};

pub const MEMORY_HIGH_WATER_PERCENT: u64 = 80;
pub const DISK_HIGH_WATER_PERCENT: u64 = 85;
pub const DISK_STOP_ACKNOWLEDGING_PERCENT: u64 = 95;

#[must_use]
pub fn percent(used: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    u64::try_from(u128::from(used) * 100 / u128::from(total)).unwrap_or(u64::MAX)
}

pub struct Capacity {
    stats: Arc<dyn ResourceStats>,
    over_high_water: AtomicBool,
    disk_nearly_full: AtomicBool,
    draining: AtomicBool,
}

impl Capacity {
    #[must_use]
    pub fn new(stats: Arc<dyn ResourceStats>) -> Self {
        Self {
            stats,
            over_high_water: AtomicBool::new(false),
            disk_nearly_full: AtomicBool::new(false),
            draining: AtomicBool::new(false),
        }
    }

    pub fn refresh(&self) -> Result<ResourceUsage, StatsError> {
        let usage = self.stats.sample()?;
        let memory = percent(usage.memory_used_bytes, usage.memory_limit_bytes);
        let disk = percent(usage.disk_used_bytes, usage.disk_total_bytes);
        self.over_high_water.store(
            memory >= MEMORY_HIGH_WATER_PERCENT || disk >= DISK_HIGH_WATER_PERCENT,
            Ordering::Relaxed,
        );
        self.disk_nearly_full
            .store(disk >= DISK_STOP_ACKNOWLEDGING_PERCENT, Ordering::Relaxed);
        Ok(usage)
    }

    #[must_use]
    pub fn accepting(&self) -> bool {
        !self.over_high_water.load(Ordering::Relaxed) && !self.is_draining()
    }

    #[must_use]
    pub fn acknowledging(&self) -> bool {
        !self.disk_nearly_full.load(Ordering::Relaxed)
    }

    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Relaxed)
    }
}
