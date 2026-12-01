use std::collections::HashMap;
use std::sync::Arc;

use fastwa_core::capacity::Capacity;
use fastwa_core::domain::SessionName;
use fastwa_core::messages::Messages;
use fastwa_core::port::{Clock, Converter, Idempotency, MessageStore, Protocol, SessionStore};
use fastwa_core::sessions::{Sessions, SystemJitter};
use fastwa_store::Store;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::task::JoinHandle;

use crate::auth::AuthState;
use crate::config::Config;
use crate::convert::{FfmpegConverter, Launch};
use crate::files::{Files, open_spool};
use crate::lane::ConversionLane;
use crate::media::MediaJobs;
use crate::resources::LinuxStats;
use crate::spool::FileSpool;

pub type Task = Option<JoinHandle<()>>;

#[derive(Default)]
pub struct RunningSessions {
    slots: std::sync::Mutex<HashMap<SessionName, Arc<Mutex<Task>>>>,
}

impl RunningSessions {
    pub async fn lock(&self, name: &SessionName) -> OwnedMutexGuard<Task> {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(name.clone())
            .or_default()
            .clone();
        slot.lock_owned().await
    }

    pub fn names(&self) -> Vec<SessionName> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }
}

#[derive(Default)]
pub struct Watched(std::sync::Mutex<Vec<(&'static str, tokio::task::AbortHandle)>>);

impl Watched {
    pub fn watch(&self, name: &'static str, handle: tokio::task::AbortHandle) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((name, handle));
    }

    #[must_use]
    pub fn finished(&self) -> Vec<&'static str> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, handle)| handle.is_finished())
            .map(|(name, _)| *name)
            .collect()
    }
}

#[derive(Clone)]
pub struct Wiring {
    pub spool: Arc<FileSpool>,
    pub files: Arc<Files>,
    pub capacity: Arc<Capacity>,
    pub webhook_stats: Arc<crate::webhook_stats::WebhookStats>,
}

impl Wiring {
    #[must_use]
    pub fn standard(config: &Config, store: &Arc<Store>, clock: &Arc<dyn Clock>) -> Self {
        let spool = Arc::new(open_spool(store, config, &**clock));
        let files = Arc::new(Files::new(
            spool.clone(),
            store.clone(),
            clock.clone(),
            config.files_lifetime,
            config.base_url.clone(),
        ));
        Self {
            spool,
            files,
            capacity: Arc::new(Capacity::new(Arc::new(LinuxStats::new(
                config.data_dir.clone(),
            )))),
            webhook_stats: Arc::default(),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub store: Arc<Store>,
    pub auth: Arc<AuthState>,
    pub protocol: Arc<dyn Protocol>,
    pub sessions: Arc<Sessions>,
    pub messages: Arc<Messages>,
    pub running: Arc<RunningSessions>,
    pub capacity: Arc<Capacity>,
    pub spool: Arc<FileSpool>,
    pub converter: Arc<dyn Converter>,
    pub media_jobs: Arc<MediaJobs>,
    pub watched: Arc<Watched>,
    pub webhook_stats: Arc<crate::webhook_stats::WebhookStats>,
    pub backup_slot: Arc<tokio::sync::Semaphore>,
    pub files: Arc<Files>,
    pub clock: Arc<dyn Clock>,
}

impl AppState {
    pub fn ensure_accepting(&self) -> Result<(), crate::error::ApiError> {
        crate::resources::refresh_or_keep(&self.capacity);
        if self.capacity.accepting() {
            Ok(())
        } else {
            Err(crate::error::ApiError::AtCapacity)
        }
    }

    pub async fn new(
        config: Config,
        store: Arc<Store>,
        protocol: Arc<dyn Protocol>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, fastwa_store::Error> {
        let wiring = Wiring::standard(&config, &store, &clock);
        Self::assemble(config, store, protocol, clock, wiring).await
    }

    pub async fn assemble(
        config: Config,
        store: Arc<Store>,
        protocol: Arc<dyn Protocol>,
        clock: Arc<dyn Clock>,
        wiring: Wiring,
    ) -> Result<Self, fastwa_store::Error> {
        let Wiring {
            spool,
            files,
            capacity,
            webhook_stats,
        } = wiring;
        store.bootstrap_admin_key(&config.admin_key).await?;
        let auth = Arc::new(
            AuthState::new(config.rate_per_second, config.rate_burst)
                .with_send_limit(config.send_rate_per_second, config.send_burst),
        );
        let session_store: Arc<dyn SessionStore> = store.clone();
        let ledger: Arc<dyn Idempotency> = store.clone();
        let recent: Arc<dyn MessageStore> = store.clone();
        let messages = Arc::new(Messages::new(
            protocol.clone(),
            ledger,
            recent,
            clock.clone(),
            config.resend_pending,
        ));
        let sessions = Arc::new(
            Sessions::new(
                protocol.clone(),
                session_store,
                clock.clone(),
                Arc::new(SystemJitter),
                config.concurrent_starts,
            )
            .with_start_deadline(config.start_deadline)
            .with_outbox(store.clone())
            .with_directory(store.clone())
            .with_intake(files.clone()),
        );
        let converter = Arc::new(ConversionLane::new(
            Arc::new(FfmpegConverter::new(
                spool.clone(),
                Launch::Sandboxed {
                    ffmpeg: config.ffmpeg_path.clone(),
                    helper: None,
                },
                config.scratch_dir.clone(),
            )),
            capacity.clone(),
        ));
        Ok(Self {
            config: Arc::new(config),
            store,
            auth,
            protocol,
            sessions,
            messages,
            running: Arc::default(),
            capacity,
            spool,
            converter,
            media_jobs: Arc::new(MediaJobs::default()),
            watched: Arc::default(),
            webhook_stats,
            backup_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            files,
            clock,
        })
    }
}
