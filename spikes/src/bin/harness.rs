#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use fastwa_spikes::{
    Link, STORE_FILE, builder, data_dir, init_logging, open_store, pair_number_if_needed, run,
    spawn_rss_sampler, track_link, verdict,
};

const REQUIRED_UP_SECS: u64 = 600;

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let (store, paired) = open_store(&data_dir()?.join(STORE_FILE)).await?;
    let number = pair_number_if_needed(paired)?;
    let link = Arc::new(Link::default());
    spawn_rss_sampler(Some(link.clone()));
    let watched = link.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if watched.up_secs().is_some_and(|up| up >= REQUIRED_UP_SECS) {
                verdict("harness", true, "connected for 10 minutes without a drop");
                return;
            }
        }
    });
    let bot = track_link(builder(store, number), link).build().await?;
    run(bot, None).await;
    Ok(())
}
