#![forbid(unsafe_code)]

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use fastwa_core::capacity::signal_cache_bytes;
use fastwa_core::port::{Clock, ResourceStats};
use fastwa_core::sessions::SystemJitter;
use fastwa_server::clock::SystemClock;
use fastwa_server::config::{CONNECTION_DRAIN, Config, SESSION_CLOSE, master_key_from_hex};
use fastwa_server::dial::CheckedDialer;
use fastwa_server::files;
use fastwa_server::resources::{LinuxStats, refresh_or_keep};
use fastwa_server::serve::{serve, terminate_signal};
use fastwa_server::state::Wiring;
use fastwa_server::webhook_stats::WebhookStats;
use fastwa_server::webhooks::WebhookSender;
use fastwa_server::{
    AppState, audit, hardening, healthcheck, logging, maintenance, metrics, router, sandbox,
    supervisor,
};
use fastwa_store::Store;
use fastwa_whatsapp::{DownloadSlots, Inbound, WhatsappProtocol};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tracing::level_filters::LevelFilter;

const CAPACITY_REFRESH: Duration = Duration::from_secs(5);
const DATABASE_FILE: &str = "fastwa.db";
const HELD_SWEEP: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error("data directory is not usable: {0}")]
    DataDir(std::io::Error),
    #[error(transparent)]
    Store(#[from] fastwa_store::Error),
    #[error("listener failed: {0}")]
    Listener(std::io::Error),
    #[error("usage: fastwa restore <snapshot file>")]
    Usage,
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    match arguments.next() {
        Some(first) if first == sandbox::ARGUMENT => sandbox::run(arguments),
        Some(first) if first == "healthcheck" => healthcheck::run(),
        _ => serve_forever(),
    }
}

#[tokio::main]
async fn serve_forever() -> ExitCode {
    let hardened = hardening::apply();
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            logging::init(LevelFilter::INFO);
            tracing::error!(%error, "configuration refused");
            return ExitCode::FAILURE;
        }
    };
    logging::init(config.log_level);
    for variable in &config.loose_secret_files {
        tracing::warn!(variable, "the secret file can be read by group or others");
    }
    if let Err(error) = hardened {
        tracing::error!(%error, "process hardening failed");
        return ExitCode::FAILURE;
    }
    let mut args = std::env::args().skip(1);
    let outcome = if args.next().as_deref() == Some("restore") {
        restore(&config, args.next())
    } else {
        run(config).await
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "fastwa stopped");
            ExitCode::FAILURE
        }
    }
}

fn restore(config: &Config, snapshot: Option<String>) -> Result<(), StartError> {
    let snapshot = snapshot.ok_or(StartError::Usage)?;
    std::fs::create_dir_all(&config.data_dir).map_err(StartError::DataDir)?;
    let moved = Store::restore(Path::new(&snapshot), &config.data_dir.join(DATABASE_FILE))?;
    if let Some(moved) = moved {
        tracing::info!(moved_to = %moved.display(), "the old store was moved aside");
    }
    tracing::info!("snapshot restored; start the worker with the master key that sealed it");
    Ok(())
}

async fn start_delivery(
    store: &Arc<Store>,
    clock: &Arc<SystemClock>,
    config: &Config,
    stats: &Arc<WebhookStats>,
) -> JoinHandle<()> {
    match store
        .release_held(clock.now_millis(), clock.now_millis())
        .await
    {
        Ok(0) => {}
        Ok(released) => tracing::warn!(released, "events held for a download were released"),
        Err(error) => tracing::warn!(%error, "held events were not released"),
    }
    let sender = Arc::new(
        WebhookSender::new(
            store.clone(),
            clock.clone(),
            Arc::new(SystemJitter),
            config.webhook_allow.clone(),
        )
        .with_file_lifetime(config.files_lifetime)
        .with_stats(stats.clone()),
    );
    tokio::spawn(sender.run())
}

async fn release_stale_held(store: Arc<Store>, clock: Arc<SystemClock>, grace: Duration) {
    loop {
        tokio::time::sleep(HELD_SWEEP).await;
        let now = clock.now_millis();
        let held_before = now.saturating_sub(u64::try_from(grace.as_millis()).unwrap_or(u64::MAX));
        match store.release_held(now, held_before).await {
            Ok(0) => {}
            Ok(released) => tracing::warn!(released, "stale held events were released"),
            Err(error) => tracing::warn!(%error, "stale held events were not released"),
        }
    }
}

async fn open_store(config: &Config, clock: &Arc<SystemClock>) -> Result<Arc<Store>, StartError> {
    let memory_limit = LinuxStats::new(config.data_dir.clone())
        .sample()
        .map_or(0, |usage| usage.memory_limit_bytes);
    let signal_budget = config
        .signal_cache_bytes
        .unwrap_or_else(|| usize::try_from(signal_cache_bytes(memory_limit)).unwrap_or(usize::MAX));
    let store = Arc::new(
        Store::open_with_signal_budget(&config.data_dir.join(DATABASE_FILE), signal_budget)?
            .with_clock(clock.clone()),
    );
    if let Some(master) = config
        .master_key
        .as_ref()
        .and_then(|text| master_key_from_hex(text.expose()))
    {
        store.unseal(master).await?;
    }
    tokio::spawn({
        let store = store.clone();
        async move {
            match store.verify_integrity().await {
                Ok(()) => tracing::info!("the store passed its full integrity check"),
                Err(error) => tracing::error!(%error, "the store failed its full integrity check"),
            }
        }
    });
    Ok(store)
}

async fn run(config: Config) -> Result<(), StartError> {
    std::fs::create_dir_all(&config.data_dir).map_err(StartError::DataDir)?;
    let clock = Arc::new(SystemClock);
    let store = open_store(&config, &clock).await?;
    let listener = TcpListener::bind(config.bind)
        .await
        .map_err(StartError::Listener)?;
    let metrics_listener = TcpListener::bind(config.metrics_bind)
        .await
        .map_err(StartError::Listener)?;
    if sandbox::landlock_missing_from_kernel() {
        tracing::warn!(
            "landlock is not enabled in this kernel; ffmpeg runs without a filesystem boundary"
        );
    }
    tracing::info!("fastwa listening");
    let wiring = Wiring::standard(&config, &store, &(clock.clone() as Arc<dyn Clock>));
    let capacity = wiring.capacity.clone();
    let files = wiring.files.clone();
    let webhook_stats = wiring.webhook_stats.clone();
    let inbound = Inbound {
        outbox: store.clone(),
        clock: clock.clone(),
        capacity: capacity.clone(),
        files: Some(files.clone()),
        download_timeout: config.media_download_timeout,
        downloads: DownloadSlots::default(),
    };
    let protocol = Arc::new(
        WhatsappProtocol::new(store.clone())
            .with_dialer(Arc::new(CheckedDialer::new(config.webhook_allow.clone())))
            .with_inbound(inbound),
    );
    let delivery = start_delivery(&store, &clock, &config, &webhook_stats).await;
    let state = AppState::assemble(config, store, protocol, clock.clone(), wiring).await?;
    state
        .watched
        .watch("webhook sender", delivery.abort_handle());
    if !state.store.is_sealed() {
        supervisor::resume(&state).await;
    }
    if let Err(error) = state.messages.recover().await {
        tracing::warn!(%error, "pending sends were not settled");
    }
    tokio::spawn(maintenance::sends(
        state.messages.clone(),
        state.store.clone(),
    ));
    let held_sweep = tokio::spawn(release_stale_held(
        state.store.clone(),
        clock.clone(),
        state.config.media_download_timeout + HELD_SWEEP,
    ));
    tokio::spawn(files::maintain(files));
    audit::spawn_sweep(&state, clock.clone());
    let watcher = tokio::spawn({
        let capacity = capacity.clone();
        async move {
            loop {
                refresh_or_keep(&capacity);
                tokio::time::sleep(CAPACITY_REFRESH).await;
            }
        }
    });
    state
        .watched
        .watch("capacity watcher", watcher.abort_handle());
    let metrics = tokio::spawn(serve(
        metrics_listener,
        metrics::router(state.clone()),
        std::future::pending(),
        CONNECTION_DRAIN,
    ));
    let served = serve(
        listener,
        router(state.clone()),
        async move {
            terminate_signal().await;
            capacity.begin_drain();
        },
        CONNECTION_DRAIN,
    )
    .await;
    watcher.abort();
    held_sweep.abort();
    metrics.abort();
    if tokio::time::timeout(SESSION_CLOSE, supervisor::stop_all(&state))
        .await
        .is_err()
    {
        tracing::warn!("sessions did not close inside the grace window");
    }
    delivery.abort();
    served.map_err(StartError::Listener)?;
    tracing::info!("fastwa drained");
    Ok(())
}
