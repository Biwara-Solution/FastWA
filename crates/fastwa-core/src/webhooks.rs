use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha512;

use crate::events::hex;
use crate::port::UnixMillis;

pub const MAX_IN_FLIGHT: usize = 32;
pub const PRESENCE_EVENT: &str = "presence.update";
pub const PRESENCE_MAX_AGE: Duration = Duration::from_secs(30);
pub const RETRY_STEPS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_mins(2),
];
pub const RETRY_TAIL: Duration = Duration::from_mins(5);
pub const RETRY_WINDOW: Duration = Duration::from_hours(24);
pub const OUTBOX_CAP_BYTES: u64 = 1024 * 1024 * 1024;
pub const DELIVERED_KEPT: Duration = Duration::from_hours(168);
pub const JITTER_SHARE: f64 = 0.2;
pub const SESSION_BURST: u32 = 10;
pub const SESSION_PER_SECOND: u32 = 10;

#[must_use]
pub fn sign(key: &str, body: &[u8]) -> String {
    let Ok(mut mac) = Hmac::<Sha512>::new_from_slice(key.as_bytes()) else {
        return String::new();
    };
    mac.update(body);
    hex(mac.finalize().into_bytes().as_slice())
}

#[must_use]
pub fn retry_delay(failures: u32, fraction: f64) -> Duration {
    let index = usize::try_from(failures.saturating_sub(1)).unwrap_or(usize::MAX);
    let base = RETRY_STEPS.get(index).copied().unwrap_or(RETRY_TAIL);
    base + base.mul_f64(JITTER_SHARE * fraction.clamp(0.0, 1.0))
}

#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: f64,
    per_second: f64,
    tokens: f64,
    stamped_at: UnixMillis,
}

impl TokenBucket {
    #[must_use]
    pub fn new(capacity: u32, per_second: u32, now: UnixMillis) -> Self {
        Self {
            capacity: f64::from(capacity),
            per_second: f64::from(per_second),
            tokens: f64::from(capacity),
            stamped_at: now,
        }
    }

    pub fn try_take(&mut self, now: UnixMillis) -> bool {
        let elapsed = now.saturating_sub(self.stamped_at);
        self.stamped_at = now;
        let seconds = f64::from(u32::try_from(elapsed).unwrap_or(u32::MAX)) / 1000.0;
        self.tokens = (self.tokens + self.per_second * seconds).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}
