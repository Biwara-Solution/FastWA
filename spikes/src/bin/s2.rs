#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use fastwa_spikes::{
    builder, data_dir, init_logging, open_store, pair_number_if_needed, peak_rss_kb,
    spawn_rss_sampler, verdict,
};
use tokio::sync::Notify;
use whatsapp_rust::prelude::{Event, EventKind};

const PASS_BELOW_KB: u64 = 30 * 1024;

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode != "skip" && mode != "default" {
        bail!("usage: s2 <skip|default>, pair a fresh store in each mode");
    }
    let window = Duration::from_secs(
        std::env::var("S2_WINDOW_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(300),
    );
    let (store, paired) = open_store(&data_dir()?.join(format!("s2-{mode}.db"))).await?;
    let number = pair_number_if_needed(paired)?;
    spawn_rss_sampler(None);
    let chunks = Arc::new(AtomicU64::new(0));
    let compressed = Arc::new(AtomicU64::new(0));
    let inflated = Arc::new(AtomicU64::new(0));
    let connected = Arc::new(Notify::new());
    let mut bot = builder(store, number);
    if mode == "skip" {
        bot = bot.skip_history_sync();
    }
    let (seen_chunks, seen_compressed, seen_inflated, seen_connected) = (
        chunks.clone(),
        compressed.clone(),
        inflated.clone(),
        connected.clone(),
    );
    let bot = bot
        .on_event_for(
            &[EventKind::Connected, EventKind::HistorySync],
            move |event, _client| {
                match &*event {
                    Event::Connected(_) => seen_connected.notify_one(),
                    Event::HistorySync(lazy) => {
                        seen_chunks.fetch_add(1, Ordering::Relaxed);
                        seen_compressed
                            .fetch_add(lazy.compressed_bytes().len() as u64, Ordering::Relaxed);
                        seen_inflated.fetch_add(lazy.decompressed_size() as u64, Ordering::Relaxed);
                    }
                    _ => {}
                }
                async {}
            },
        )
        .build()
        .await?;
    let mut handle = bot.spawn();
    let measured = async {
        connected.notified().await;
        tokio::time::sleep(window).await;
    };
    tokio::select! {
        () = &mut handle => bail!("the session ended before the window closed"),
        () = measured => handle.shutdown().await,
    }
    let peak = peak_rss_kb();
    verdict(
        "s2",
        peak < PASS_BELOW_KB,
        &format!(
            "mode={mode} peak rss {} MB (limit {} MB) in the {} s after the first connect, {} history chunks, {} bytes compressed, {} bytes inflated",
            peak / 1024,
            PASS_BELOW_KB / 1024,
            window.as_secs(),
            chunks.load(Ordering::Relaxed),
            compressed.load(Ordering::Relaxed),
            inflated.load(Ordering::Relaxed),
        ),
    );
    Ok(())
}
