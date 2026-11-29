use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::port::{ResourceStats, ResourceUsage, StatsError};

pub const MIB: u64 = 1024 * 1024;
pub const MEMORY_HIGH_WATER_PERCENT: u64 = 80;
pub const BASE_BYTES: u64 = 24 * MIB;
pub const SESSION_BYTES: u64 = 3 * MIB;
pub const MEDIA_BYTES: u64 = 4 * MIB;
pub const CONVERSION_MEMORY_BYTES: u64 = 192 * MIB;
pub const CONVERSION_SCRATCH_BYTES: u64 = 128 * MIB;
pub const CONVERSION_HEADROOM_BYTES: u64 = CONVERSION_MEMORY_BYTES + CONVERSION_SCRATCH_BYTES;
pub const SIGNAL_CACHE_CEILING_BYTES: u64 = 64 * MIB;
pub const SIGNAL_CACHE_FLOOR_BYTES: u64 = 8 * MIB;
const SIGNAL_CACHE_PERCENT: u64 = 8;
pub const DISK_HIGH_WATER_PERCENT: u64 = 85;
pub const DISK_STOP_ACKNOWLEDGING_PERCENT: u64 = 95;

#[must_use]
pub fn percent(used: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    u64::try_from(u128::from(used) * 100 / u128::from(total)).unwrap_or(u64::MAX)
}

#[must_use]
pub fn signal_cache_bytes(memory_limit: u64) -> u64 {
    if memory_limit == 0 {
        return SIGNAL_CACHE_CEILING_BYTES;
    }
    (memory_limit / 100 * SIGNAL_CACHE_PERCENT)
        .clamp(SIGNAL_CACHE_FLOOR_BYTES, SIGNAL_CACHE_CEILING_BYTES)
}

#[must_use]
pub fn peak_bytes(sessions: u64, memory_limit: u64) -> u64 {
    BASE_BYTES + sessions * SESSION_BYTES + signal_cache_bytes(memory_limit) + MEDIA_BYTES
}

#[must_use]
pub fn minimum_container_bytes(sessions: u64, conversion: bool) -> u64 {
    let mut limit = peak_bytes(sessions, 0) * 100 / MEMORY_HIGH_WATER_PERCENT;
    if conversion {
        limit = limit.max(CONVERSION_HEADROOM_BYTES * 100 / (100 - MEMORY_HIGH_WATER_PERCENT));
    }
    limit
}

#[must_use]
pub fn sessions_that_fit(memory_limit: u64) -> u64 {
    let ceiling = memory_limit / 100 * MEMORY_HIGH_WATER_PERCENT;
    let fixed = BASE_BYTES + signal_cache_bytes(memory_limit) + MEDIA_BYTES;
    ceiling.saturating_sub(fixed) / SESSION_BYTES
}

pub struct Capacity {
    stats: Arc<dyn ResourceStats>,
    memory_used: AtomicU64,
    memory_limit: AtomicU64,
    over_high_water: AtomicBool,
    disk_nearly_full: AtomicBool,
    draining: AtomicBool,
}

impl Capacity {
    #[must_use]
    pub fn new(stats: Arc<dyn ResourceStats>) -> Self {
        Self {
            stats,
            memory_used: AtomicU64::new(0),
            memory_limit: AtomicU64::new(0),
            over_high_water: AtomicBool::new(false),
            disk_nearly_full: AtomicBool::new(false),
            draining: AtomicBool::new(false),
        }
    }

    pub fn refresh(&self) -> Result<ResourceUsage, StatsError> {
        let usage = self.stats.sample()?;
        let memory = percent(usage.memory_used_bytes, usage.memory_limit_bytes);
        let disk = percent(usage.disk_used_bytes, usage.disk_total_bytes);
        self.memory_used
            .store(usage.memory_used_bytes, Ordering::Relaxed);
        self.memory_limit
            .store(usage.memory_limit_bytes, Ordering::Relaxed);
        self.over_high_water.store(
            memory >= MEMORY_HIGH_WATER_PERCENT || disk >= DISK_HIGH_WATER_PERCENT,
            Ordering::Relaxed,
        );
        self.disk_nearly_full
            .store(disk >= DISK_STOP_ACKNOWLEDGING_PERCENT, Ordering::Relaxed);
        Ok(usage)
    }

    #[must_use]
    pub fn memory_headroom(&self) -> u64 {
        self.memory_limit
            .load(Ordering::Relaxed)
            .saturating_sub(self.memory_used.load(Ordering::Relaxed))
    }

    #[must_use]
    pub fn admits_conversion(&self) -> bool {
        self.memory_headroom() >= CONVERSION_HEADROOM_BYTES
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
