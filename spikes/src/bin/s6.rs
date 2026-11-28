#![forbid(unsafe_code)]

use std::time::Duration;

use anyhow::{Context, Result, bail};
use fastwa_spikes::listen::listen;
use fastwa_spikes::{data_dir, init_logging, open_store, verdict};

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let store_file = std::env::args()
        .nth(1)
        .context("usage: s6 <store file in the data dir>, the copy to restore")?;
    let window = Duration::from_secs(
        std::env::var("S6_WINDOW_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(300),
    );
    let expected: u64 = std::env::var("S6_EXPECT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let (store, paired) = open_store(&data_dir()?.join(&store_file)).await?;
    if !paired {
        bail!("{store_file} holds no paired session, copy a paired store file first");
    }
    println!("restored session found in the store file, no pairing needed");
    let outcome = listen(store, window, Some("fastwa spike s6 restored session")).await?;
    verdict(
        "s6",
        !outcome.logged_out && outcome.received >= expected,
        &format!(
            "restored {store_file}: logged out={}, decrypted={} (need {expected}), undecryptable={}, probe sent={:?}",
            outcome.logged_out, outcome.received, outcome.undecryptable, outcome.probe_sent
        ),
    );
    println!(
        "PHONE CHECK s6: the text 'fastwa spike s6 restored session' must show once in your own chat; a rolled-back sender chain can make the phone drop it as a duplicate. Record the result in docs/spikes.md."
    );
    Ok(())
}
