use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, Notify, Semaphore};

use crate::directory::{Directory, DirectoryChange};
use crate::domain::{SessionName, SessionStatus as S};
use crate::events::{outbox_events, status_event};
use crate::media::{SessionDownloads, resolve_media};
use crate::pairing::QrSlots;
use crate::port::{
    Clock, FailureReason, Me, MediaIntake, Outbox, OutboxEvent, Protocol, ProtocolError,
    ProtocolEvent, Redacted, SessionStore, StoreError, UnixMillis,
};
use crate::presence::PresenceBook;

pub const DEFAULT_CONCURRENT_STARTS: usize = 8;
pub const DEFAULT_START_DEADLINE: Duration = Duration::from_secs(60);
pub const BACKOFF_FLOOR: Duration = Duration::from_secs(2);
pub const BACKOFF_CAP: Duration = Duration::from_secs(300);
const STORE_ATTEMPTS: u32 = 5;
const QUEUE_ATTEMPTS: u32 = 3;
pub const STABLE_CONNECTION: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session store failed: {0}")]
    Store(#[from] StoreError),
    #[error("protocol failed: {0}")]
    Protocol(#[from] ProtocolError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Start,
    QrIssued,
    Connected(Option<Me>),
    Dropped(FailureReason),
    LoggedOut(FailureReason),
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    pub status: S,
    pub reason: Option<FailureReason>,
    pub me: Option<Me>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            status: S::Stopped,
            reason: None,
            me: None,
        }
    }
}

impl SessionState {
    #[must_use]
    pub fn apply(&self, input: &Input) -> Option<Self> {
        let status = match (self.status, input) {
            (S::Stopped | S::Failed, Input::Start) => S::Starting,
            (S::Starting | S::ScanQrCode, Input::QrIssued) => S::ScanQrCode,
            (S::Starting | S::ScanQrCode, Input::Connected(_)) => S::Working,
            (S::Starting | S::ScanQrCode | S::Working, Input::Dropped(_) | Input::LoggedOut(_)) => {
                S::Failed
            }
            (S::Starting | S::ScanQrCode | S::Working | S::Failed, Input::Stop) => S::Stopped,
            _ => return None,
        };
        let reason = match input {
            Input::Dropped(reason) | Input::LoggedOut(reason) => Some(*reason),
            _ => None,
        };
        let me = match input {
            Input::Connected(me) => me.clone(),
            _ => None,
        };
        Some(Self { status, reason, me })
    }
}

pub trait Jitter: Send + Sync {
    fn fraction(&self) -> f64;
}

pub struct SystemJitter;

impl Jitter for SystemJitter {
    fn fraction(&self) -> f64 {
        let random = RandomState::new().build_hasher().finish() >> 32;
        f64::from(u32::try_from(random).unwrap_or(0)) / 4_294_967_296.0
    }
}

#[must_use]
pub fn backoff_ceiling(attempt: u32) -> Duration {
    let doublings = 1u32.checked_shl(attempt).unwrap_or(u32::MAX);
    BACKOFF_FLOOR.saturating_mul(doublings).min(BACKOFF_CAP)
}

#[must_use]
pub fn backoff(attempt: u32, fraction: f64) -> Duration {
    let ceiling = backoff_ceiling(attempt);
    Duration::try_from_secs_f64(ceiling.as_secs_f64() * fraction.clamp(0.0, 1.0))
        .map_or(ceiling, |delay| delay.min(ceiling))
}

pub struct Sessions {
    protocol: Arc<dyn Protocol>,
    store: Arc<dyn SessionStore>,
    clock: Arc<dyn Clock>,
    jitter: Arc<dyn Jitter>,
    outbox: Option<Arc<dyn Outbox>>,
    directory: Option<Arc<dyn Directory>>,
    intake: Option<Arc<dyn MediaIntake>>,
    start_slots: Semaphore,
    start_deadline: Duration,
    qr_slots: QrSlots,
    presence: PresenceBook,
    states: Mutex<HashMap<SessionName, SessionState>>,
    turns: Mutex<HashMap<SessionName, Arc<AsyncMutex<()>>>>,
    changed: Notify,
    queue_failures: AtomicU64,
    failures: [AtomicU64; 11],
}

impl Sessions {
    #[must_use]
    pub fn new(
        protocol: Arc<dyn Protocol>,
        store: Arc<dyn SessionStore>,
        clock: Arc<dyn Clock>,
        jitter: Arc<dyn Jitter>,
        concurrent_starts: usize,
    ) -> Self {
        Self {
            protocol,
            store,
            clock,
            jitter,
            outbox: None,
            directory: None,
            intake: None,
            start_slots: Semaphore::new(concurrent_starts),
            start_deadline: DEFAULT_START_DEADLINE,
            qr_slots: QrSlots::default(),
            presence: PresenceBook::default(),
            states: Mutex::new(HashMap::new()),
            turns: Mutex::new(HashMap::new()),
            changed: Notify::new(),
            queue_failures: AtomicU64::new(0),
            failures: Default::default(),
        }
    }

    #[must_use]
    pub fn failure_counts(&self) -> [u64; 11] {
        std::array::from_fn(|index| self.failures[index].load(Ordering::Relaxed))
    }

    #[must_use]
    pub fn failed_by_reason(&self) -> [u64; 11] {
        let mut counts = [0; 11];
        for state in self
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
        {
            if state.status == S::Failed
                && let Some(reason) = state.reason
            {
                counts[reason.index()] += 1;
            }
        }
        counts
    }

    #[must_use]
    pub fn queue_failures(&self) -> u64 {
        self.queue_failures.load(Ordering::Relaxed)
    }

    fn turn(&self, name: &SessionName) -> Arc<AsyncMutex<()>> {
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(name.clone())
            .or_default()
            .clone()
    }

    #[must_use]
    pub fn with_outbox(mut self, outbox: Arc<dyn Outbox>) -> Self {
        self.outbox = Some(outbox);
        self
    }

    #[must_use]
    pub fn with_directory(mut self, directory: Arc<dyn Directory>) -> Self {
        self.directory = Some(directory);
        self
    }

    #[must_use]
    pub fn with_start_deadline(mut self, deadline: Duration) -> Self {
        self.start_deadline = deadline;
        self
    }

    #[must_use]
    pub fn with_intake(mut self, intake: Arc<dyn MediaIntake>) -> Self {
        self.intake = Some(intake);
        self
    }

    #[must_use]
    pub fn state(&self, name: &SessionName) -> SessionState {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    pub fn forget(&self, name: &SessionName) {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
        self.qr_slots.clear(name);
        self.presence.forget(name);
    }

    pub async fn wait_while_starting(&self, name: &SessionName, timeout: Duration) -> S {
        let mut deadline = self.clock.sleep(timeout);
        loop {
            let mut changed = std::pin::pin!(self.changed.notified());
            changed.as_mut().enable();
            let status = self.state(name).status;
            if status != S::Starting {
                return status;
            }
            tokio::select! {
                () = &mut changed => {}
                () = &mut deadline => return self.state(name).status,
            }
        }
    }

    pub fn adopt(&self, name: &SessionName, state: SessionState) {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(name.clone())
            .or_insert(state);
    }

    #[must_use]
    pub fn qr(&self, name: &SessionName) -> Option<Redacted> {
        self.qr_slots.current(name, self.clock.now_millis())
    }

    #[must_use]
    pub fn presence(&self) -> &PresenceBook {
        &self.presence
    }

    pub async fn stop(&self, name: &SessionName) -> Result<(), SessionError> {
        self.protocol.stop(name).await?;
        self.transition(name, Input::Stop).await
    }

    pub async fn mark_starting(&self, name: &SessionName) -> Result<(), SessionError> {
        self.transition(name, Input::Start).await
    }

    pub async fn run(&self, name: &SessionName) -> Result<(), SessionError> {
        let mut attempt = 0u32;
        loop {
            let mut connected_at: Option<UnixMillis> = None;
            self.settle(name, Input::Start).await?;
            let mut slot = self.start_slots.acquire().await.ok();
            let mut deadline = self.clock.sleep(self.start_deadline);
            let mut waiting = true;
            let reason = match self.protocol.start(name).await {
                Err(_) => FailureReason::StartFailed,
                Ok(mut events) => loop {
                    let event = tokio::select! {
                        event = events.recv() => event,
                        () = &mut deadline, if waiting => break FailureReason::StartFailed,
                    };
                    match event {
                        Some(event @ (ProtocolEvent::Qr(_) | ProtocolEvent::PairCode(_))) => {
                            slot = None;
                            waiting = false;
                            if let ProtocolEvent::Qr(qr) = event {
                                self.qr_slots.put(name, qr, self.clock.now_millis());
                            }
                            self.settle(name, Input::QrIssued).await?;
                        }
                        Some(ProtocolEvent::Connected(me)) => {
                            slot = None;
                            waiting = false;
                            connected_at = Some(self.clock.now_millis());
                            self.settle(name, Input::Connected(me)).await?;
                        }
                        Some(ProtocolEvent::LoggedOut { reason }) => {
                            self.settle(name, Input::LoggedOut(reason)).await?;
                            return Ok(());
                        }
                        Some(ProtocolEvent::Disconnected {
                            reason: FailureReason::StreamReplaced,
                        }) => {
                            let _ = self.protocol.stop(name).await;
                            self.settle(name, Input::LoggedOut(FailureReason::StreamReplaced))
                                .await?;
                            return Ok(());
                        }
                        Some(ProtocolEvent::Disconnected { reason }) => break reason,
                        Some(other) => {
                            if let ProtocolEvent::Presence { chat, state } = &other {
                                self.presence.record(name, chat, *state);
                            }
                            self.remember(name, &other).await;
                            let other = self.with_files(name, other).await;
                            let now = self.clock.now_millis();
                            let me = self.state(name).me;
                            self.queue(name, outbox_events(name, &other, now, me.as_ref()), now)
                                .await;
                        }
                        None => break FailureReason::ConnectionLost,
                    }
                },
            };
            drop(slot);
            let _ = self.protocol.stop(name).await;
            let stable = connected_at.is_some_and(|at| {
                self.clock.now_millis().saturating_sub(at) >= crate::sync::millis(STABLE_CONNECTION)
            });
            if stable {
                attempt = 0;
            }
            self.settle(name, Input::Dropped(reason)).await?;
            self.clock
                .sleep(backoff(attempt, self.jitter.fraction()))
                .await;
            attempt = attempt.saturating_add(1);
        }
    }

    async fn remember(&self, name: &SessionName, event: &ProtocolEvent) {
        let Some(directory) = &self.directory else {
            return;
        };
        let change = match event {
            ProtocolEvent::Directory(change) => change.clone(),
            ProtocolEvent::ChatArchived { chat, archived, .. } => {
                DirectoryChange::ChatArchived(chat.clone(), *archived)
            }
            _ => return,
        };
        let _ = directory.apply(name, &change).await;
    }

    async fn with_files(&self, name: &SessionName, event: ProtocolEvent) -> ProtocolEvent {
        match &self.intake {
            Some(intake) => {
                let downloads = SessionDownloads {
                    protocol: &*self.protocol,
                    session: name,
                };
                resolve_media(&**intake, name, &downloads, event).await
            }
            None => event,
        }
    }

    async fn settle(&self, name: &SessionName, input: Input) -> Result<(), SessionError> {
        let mut failures = 0;
        loop {
            let error = match self.transition(name, input.clone()).await {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            failures += 1;
            tracing::warn!(%error, failures, "session state was not saved");
            if failures == STORE_ATTEMPTS {
                let _ = self.protocol.stop(name).await;
                self.fail_in_memory(name);
                return Err(error);
            }
            self.clock
                .sleep(backoff(failures - 1, self.jitter.fraction()))
                .await;
        }
    }

    fn fail_in_memory(&self, name: &SessionName) {
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        let current = states.entry(name.clone()).or_default();
        if let Some(next) = current.apply(&Input::Dropped(FailureReason::ConnectionLost)) {
            *current = next;
            drop(states);
            self.changed.notify_waiters();
        }
    }

    async fn transition(&self, name: &SessionName, input: Input) -> Result<(), SessionError> {
        let turn = self.turn(name);
        let _turn = turn.lock().await;
        let Some(next) = self.state(name).apply(&input) else {
            return Ok(());
        };
        let (status, me, reason) = (next.status, next.me.clone(), next.reason);
        let now = self.clock.now_millis();
        let events = if self.outbox.is_some() {
            vec![status_event(name, status, now, me.as_ref(), reason)]
        } else {
            Vec::new()
        };
        self.store
            .set_state(name, status, me.as_ref(), reason, events, now)
            .await?;
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.clone(), next);
        self.changed.notify_waiters();
        if status != S::ScanQrCode {
            self.qr_slots.clear(name);
        }
        if matches!(status, S::Stopped | S::Failed) {
            self.presence.forget(name);
        }
        if status == S::Failed
            && let Some(reason) = reason
        {
            self.failures[reason.index()].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(session = %name, reason = reason.name(), "session failed");
        }
        Ok(())
    }

    async fn queue(&self, name: &SessionName, events: Vec<OutboxEvent>, now: UnixMillis) {
        let Some(outbox) = &self.outbox else {
            return;
        };
        if events.is_empty() {
            return;
        }
        for attempt in 1..=QUEUE_ATTEMPTS {
            let Err(error) = outbox.commit(name, Vec::new(), events.clone(), now).await else {
                return;
            };
            self.queue_failures.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(%error, attempt, "an event was not queued");
            if attempt < QUEUE_ATTEMPTS {
                self.clock
                    .sleep(backoff(attempt - 1, self.jitter.fraction()))
                    .await;
            }
        }
    }
}
