use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const BUCKETS: [f64; 8] = [0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Status4xx,
    Status5xx,
    Status429,
    Timeout,
    Connect,
    ResolveRefused,
    BadBody,
}

impl Failure {
    pub const ALL: [Failure; 7] = [
        Failure::Status4xx,
        Failure::Status5xx,
        Failure::Status429,
        Failure::Timeout,
        Failure::Connect,
        Failure::ResolveRefused,
        Failure::BadBody,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Failure::Status4xx => "status_4xx",
            Failure::Status5xx => "status_5xx",
            Failure::Status429 => "status_429",
            Failure::Timeout => "timeout",
            Failure::Connect => "connect",
            Failure::ResolveRefused => "resolve_refused",
            Failure::BadBody => "bad_body",
        }
    }

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub struct WebhookStats {
    delivered: AtomicU64,
    retried: AtomicU64,
    dead_lettered: AtomicU64,
    failures: [AtomicU64; 7],
    store_errors: AtomicU64,
    presence_dropped: AtomicU64,
    buckets: [AtomicU64; 9],
    micros: AtomicU64,
}

impl WebhookStats {
    pub fn delivered(&self) {
        self.delivered.fetch_add(1, Ordering::Relaxed);
    }

    pub fn retried(&self) {
        self.retried.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dead_lettered(&self) {
        self.dead_lettered.fetch_add(1, Ordering::Relaxed);
    }

    pub fn failed(&self, failure: Failure) {
        self.failures[failure.index()].fetch_add(1, Ordering::Relaxed);
    }

    pub fn store_error(&self) {
        self.store_errors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn presence_dropped(&self) {
        self.presence_dropped.fetch_add(1, Ordering::Relaxed);
    }

    pub fn observe(&self, took: Duration) {
        let seconds = took.as_secs_f64();
        let bucket = BUCKETS
            .iter()
            .position(|bound| seconds <= *bound)
            .unwrap_or(BUCKETS.len());
        self.buckets[bucket].fetch_add(1, Ordering::Relaxed);
        let micros = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.micros.fetch_add(micros, Ordering::Relaxed);
    }

    #[must_use]
    pub fn attempts(&self) -> [(&'static str, u64); 3] {
        [
            ("delivered", self.delivered.load(Ordering::Relaxed)),
            ("retry", self.retried.load(Ordering::Relaxed)),
            ("dead_letter", self.dead_lettered.load(Ordering::Relaxed)),
        ]
    }

    #[must_use]
    pub fn failure_count(&self, failure: Failure) -> u64 {
        self.failures[failure.index()].load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn store_errors(&self) -> u64 {
        self.store_errors.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn presence_dropped_count(&self) -> u64 {
        self.presence_dropped.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn cumulative_buckets(&self) -> [u64; 9] {
        let mut total = 0;
        let mut out = [0; 9];
        for (slot, bucket) in out.iter_mut().zip(&self.buckets) {
            total += bucket.load(Ordering::Relaxed);
            *slot = total;
        }
        out
    }

    #[must_use]
    pub fn duration_sum_seconds(&self) -> f64 {
        Duration::from_micros(self.micros.load(Ordering::Relaxed)).as_secs_f64()
    }
}
