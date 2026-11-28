#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use whatsapp_rust::bot::{Bot, BotBuilder, Provided};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::{Event, EventKind, SqliteStore};
use whatsapp_rust::traits::{Backend, DeviceStore};
use whatsapp_rust::{Client, Jid, shutdown_signal};

pub mod listen;
pub mod snapshot;
pub mod transport;

pub type Builder = BotBuilder<Provided, Provided, Provided, Provided>;

pub const STORE_FILE: &str = "wa.db";
pub const SEND_GAP: Duration = Duration::from_secs(30);

static PEAK_RSS_KB: AtomicU64 = AtomicU64::new(0);

pub fn init_logging() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
}

pub fn data_dir() -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var("SPIKE_DATA").unwrap_or_else(|_| "./data".into()));
    std::fs::create_dir_all(&dir).context("create the data directory")?;
    Ok(dir)
}

pub fn test_number() -> Option<String> {
    let raw = std::env::var("FASTWA_TEST_NUMBER").ok()?;
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

pub fn rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| value.split_whitespace().next()?.parse().ok())
}

pub fn peak_rss_kb() -> u64 {
    PEAK_RSS_KB.load(Ordering::Relaxed)
}

pub fn spawn_rss_sampler(link: Option<Arc<Link>>) {
    tokio::spawn(async move {
        let mut tick = 0u64;
        loop {
            if let Some(kb) = rss_kb() {
                PEAK_RSS_KB.fetch_max(kb, Ordering::Relaxed);
                if tick.is_multiple_of(10) {
                    let up = link
                        .as_ref()
                        .and_then(|link| link.up_secs())
                        .map_or_else(|| "down".to_owned(), |secs| format!("{secs}s"));
                    println!("rss_kb={kb} peak_kb={} link={up}", peak_rss_kb());
                }
            }
            tick += 1;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[derive(Default)]
pub struct Link(AtomicU64);

impl Link {
    pub fn up_secs(&self) -> Option<u64> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            since => Some(now_secs().saturating_sub(since)),
        }
    }
}

pub fn track_link(builder: Builder, link: Arc<Link>) -> Builder {
    builder.on_event_for(
        &[EventKind::Connected, EventKind::Disconnected],
        move |event, _client| {
            match &*event {
                Event::Connected(_) => link.0.store(now_secs(), Ordering::Relaxed),
                Event::Disconnected(_) => link.0.store(0, Ordering::Relaxed),
                _ => {}
            }
            async {}
        },
    )
}

pub async fn open_store(path: &Path) -> Result<(SqliteStore, bool)> {
    let store = SqliteStore::new(path.to_str().context("the store path is not UTF-8")?).await?;
    let paired = store
        .load()
        .await?
        .is_some_and(|device| device.pn.is_some());
    Ok((store, paired))
}

pub fn pair_number_if_needed(paired: bool) -> Result<Option<String>> {
    if paired {
        return Ok(None);
    }
    let number = test_number().context("not paired yet: set FASTWA_TEST_NUMBER to pair")?;
    Ok(Some(number))
}

pub fn builder(backend: impl Backend + 'static, pair_number: Option<String>) -> Builder {
    let builder = Bot::builder()
        .with_backend(backend)
        .on_pair_code(|code, timeout| async move {
            println!(
                "PAIR CODE {code} (valid {} s). On the phone: Linked devices, Link a device, Link with phone number instead.",
                timeout.as_secs()
            );
        })
        .on_pair_code_error(|error, _client| async move {
            println!("pair code request failed: {:?}", error.rejection);
        })
        .on_connected(|_client| async { println!("connected") })
        .on_logged_out(|_info| async {
            println!("logged out: delete the store file and pair again");
        });
    match pair_number {
        Some(phone_number) => builder.with_pair_code(PairCodeOptions {
            phone_number,
            ..Default::default()
        }),
        None => builder,
    }
}

pub async fn run(bot: Bot, limit: Option<Duration>) {
    let mut handle = bot.spawn();
    let deadline = async {
        match limit {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = &mut handle => {}
        () = shutdown_signal() => handle.shutdown().await,
        () = deadline => handle.shutdown().await,
    }
}

pub fn own_chat(client: &Client) -> Result<Jid> {
    client
        .pn()
        .map(|jid| jid.to_non_ad())
        .context("the session has no phone number, pair first")
}

pub fn verdict(spike: &str, pass: bool, measured: &str) {
    println!("{} {spike}: {measured}", if pass { "PASS" } else { "FAIL" });
}

pub async fn peak_growth_kb<F: std::future::Future>(work: F) -> (F::Output, u64) {
    let baseline = rss_kb().unwrap_or(0);
    let peak = Arc::new(AtomicU64::new(baseline));
    let sampled = peak.clone();
    let watcher = tokio::spawn(async move {
        loop {
            if let Some(kb) = rss_kb() {
                sampled.fetch_max(kb, Ordering::Relaxed);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let output = work.await;
    watcher.abort();
    (
        output,
        peak.load(Ordering::Relaxed).saturating_sub(baseline),
    )
}
