#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use fastwa_spikes::{
    STORE_FILE, builder, data_dir, init_logging, open_store, pair_number_if_needed, verdict,
};
use whatsapp_rust::prelude::{Client, InboundMessage};
use whatsapp_rust::{InboundDurabilityHook, async_trait};

const REDELIVERY_WAIT: Duration = Duration::from_secs(120);
const MANUAL_KILL_WINDOW: Duration = Duration::from_secs(60);

struct KillInsideHandler {
    started: PathBuf,
    committed: PathBuf,
    manual_kill: bool,
    redelivered: Arc<AtomicBool>,
}

fn read_ids(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn append_id(path: &Path, id: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{id}")?;
    file.sync_all()
}

#[async_trait]
impl InboundDurabilityHook for KillInsideHandler {
    async fn on_messages(&self, _client: Arc<Client>, batch: &[InboundMessage]) -> Result<()> {
        for message in batch {
            let id = message.info.id.to_string();
            if read_ids(&self.committed).contains(&id) {
                println!("message {id} arrived again after its commit");
                continue;
            }
            if read_ids(&self.started).contains(&id) {
                self.redelivered.store(true, Ordering::Relaxed);
                verdict(
                    "s1",
                    true,
                    &format!(
                        "message {id} was delivered again after the process died inside the handler"
                    ),
                );
                append_id(&self.committed, &id)?;
                continue;
            }
            append_id(&self.started, &id)?;
            if self.manual_kill {
                println!(
                    "first delivery of {id}: kill this process within {} s, before the commit",
                    MANUAL_KILL_WINDOW.as_secs()
                );
                tokio::time::sleep(MANUAL_KILL_WINDOW).await;
            } else {
                println!("first delivery of {id}: aborting inside the handler, before the commit");
                std::process::abort();
            }
            append_id(&self.committed, &id)?;
            println!(
                "message {id} committed without a kill, run the spike again with a new message"
            );
        }
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let dir = data_dir()?;
    let (store, paired) = open_store(&dir.join(STORE_FILE)).await?;
    let number = pair_number_if_needed(paired)?;
    let started = dir.join("s1-started.txt");
    let committed = dir.join("s1-committed.txt");
    let waiting = read_ids(&started).difference(&read_ids(&committed)).count();
    let redelivered = Arc::new(AtomicBool::new(false));
    if waiting > 0 {
        println!("{waiting} message(s) were cut off inside the handler, waiting for redelivery");
        let seen = redelivered.clone();
        tokio::spawn(async move {
            tokio::time::sleep(REDELIVERY_WAIT).await;
            if !seen.load(Ordering::Relaxed) {
                verdict(
                    "s1",
                    false,
                    &format!(
                        "no redelivery {} s after start, use the fallback: write events to the outbox from a store hook",
                        REDELIVERY_WAIT.as_secs()
                    ),
                );
            }
        });
    } else {
        println!(
            "send one message from the phone to your own chat; this process aborts inside the handler"
        );
    }
    let hook = KillInsideHandler {
        started,
        committed,
        manual_kill: std::env::var("S1_MANUAL_KILL").is_ok_and(|value| value == "1"),
        redelivered,
    };
    let bot = builder(store, number)
        .with_inbound_durability_hook(hook)
        .build()
        .await?;
    bot.run().await;
    Ok(())
}
