#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use fastwa_spikes::listen::listen;
use fastwa_spikes::snapshot::{Snapshot, export, import};
use fastwa_spikes::{data_dir, init_logging, open_store, verdict};
use whatsapp_rust::serde_json;
use whatsapp_rust::traits::{AppStateSyncKey, AppSyncStore, DeviceStore, SignalStore};

const USAGE: &str = "usage: s9 selftest | s9 export <store file> <snapshot file> | s9 import <snapshot file> <new store file> | s9 run <store file>";

async fn selftest(dir: &Path) -> Result<()> {
    let (from, to) = (dir.join("s9-selftest-a.db"), dir.join("s9-selftest-b.db"));
    for path in [&from, &to] {
        let _ = std::fs::remove_file(path);
    }
    let (source, _) = open_store(&from).await?;
    source.create().await?;
    source.store_prekey(7, b"prekey-record", true).await?;
    source.store_signed_prekey(1, b"signed-record").await?;
    let key = AppStateSyncKey {
        key_data: vec![9; 32],
        fingerprint: vec![4],
        timestamp: 5,
    };
    source.set_sync_key(b"key-id", key).await?;
    let exported = serde_json::to_vec(&export(&source).await?)?;
    let snapshot: Snapshot = serde_json::from_slice(&exported)?;
    let (target, _) = open_store(&to).await?;
    import(&target, &snapshot).await?;
    let reexported = serde_json::to_vec(&export(&target).await?)?;
    verdict(
        "s9 selftest",
        exported == reexported
            && snapshot.summary() == "1 prekeys, 1 signed prekeys, 1 app state keys",
        &format!(
            "export, import and export again give identical bytes: {}",
            snapshot.summary()
        ),
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let dir = data_dir()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["selftest"] => selftest(&dir).await?,
        ["export", store_file, snapshot_file] => {
            let (store, paired) = open_store(&dir.join(store_file)).await?;
            if !paired {
                bail!("{store_file} holds no paired session");
            }
            let snapshot = export(&store).await?;
            std::fs::write(dir.join(snapshot_file), serde_json::to_vec(&snapshot)?)?;
            println!(
                "exported {}; the file holds private keys: stop the exporting process before importing and delete the file after the run",
                snapshot.summary()
            );
        }
        ["import", snapshot_file, store_file] => {
            let target = dir.join(store_file);
            if target.exists() {
                bail!("{store_file} already exists, import into a new file");
            }
            let snapshot: Snapshot =
                serde_json::from_slice(&std::fs::read(dir.join(snapshot_file))?)?;
            let (store, _) = open_store(&target).await?;
            import(&store, &snapshot).await?;
            println!("imported {} into {store_file}", snapshot.summary());
        }
        ["run", store_file] => {
            let window = Duration::from_secs(
                std::env::var("S9_WINDOW_SECS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(120),
            );
            let (store, paired) = open_store(&dir.join(store_file)).await?;
            if !paired {
                bail!("{store_file} holds no paired session, import first");
            }
            let outcome = listen(store, window, Some("fastwa spike s9 moved session")).await?;
            verdict(
                "s9",
                !outcome.logged_out && outcome.probe_sent == Some(true) && outcome.received >= 1,
                &format!(
                    "{store_file} without a new pairing: logged out={}, probe sent={:?}, decrypted={}, undecryptable={}",
                    outcome.logged_out, outcome.probe_sent, outcome.received, outcome.undecryptable
                ),
            );
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
