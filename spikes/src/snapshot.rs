use anyhow::{Context, Result};
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::serde::{Deserialize, Serialize};
use whatsapp_rust::traits::{AppStateSyncKey, Backend};
use whatsapp_rust::wacore::store::Device;

const PREKEY_BATCH: u32 = 500;

#[derive(Serialize, Deserialize)]
#[serde(crate = "whatsapp_rust::serde")]
pub struct Snapshot {
    device: Device,
    prekeys: Vec<(u32, Vec<u8>)>,
    signed_prekeys: Vec<(u32, Vec<u8>)>,
    sync_keys: Vec<(Vec<u8>, AppStateSyncKey)>,
}

impl Snapshot {
    pub fn summary(&self) -> String {
        format!(
            "{} prekeys, {} signed prekeys, {} app state keys",
            self.prekeys.len(),
            self.signed_prekeys.len(),
            self.sync_keys.len()
        )
    }
}

pub async fn export(backend: &dyn Backend) -> Result<Snapshot> {
    let device = backend.load().await?.context("the store holds no device")?;
    let max = backend.get_max_prekey_id().await?;
    let mut prekeys = Vec::new();
    let mut first = 1;
    while first <= max {
        let last = max.min(first + PREKEY_BATCH - 1);
        let ids: Vec<u32> = (first..=last).collect();
        for (id, record) in backend.load_prekeys_batch(&ids).await? {
            prekeys.push((id, record.to_vec()));
        }
        first = last + 1;
    }
    let signed_prekeys = backend.load_all_signed_prekeys().await?;
    let mut sync_keys = Vec::new();
    if let Some(id) = backend.get_latest_sync_key_id().await?
        && let Some(key) = backend.get_sync_key(&id).await?
    {
        sync_keys.push((id, key));
    }
    Ok(Snapshot {
        device,
        prekeys,
        signed_prekeys,
        sync_keys,
    })
}

pub async fn import(backend: &dyn Backend, snapshot: &Snapshot) -> Result<()> {
    if !backend.exists().await? {
        backend.create().await?;
    }
    backend.save(&snapshot.device).await?;
    let prekeys: Vec<(u32, Bytes)> = snapshot
        .prekeys
        .iter()
        .map(|(id, record)| (*id, Bytes::from(record.clone())))
        .collect();
    backend.store_prekeys_batch(&prekeys, true).await?;
    for (id, record) in &snapshot.signed_prekeys {
        backend.store_signed_prekey(*id, record).await?;
    }
    for (id, key) in &snapshot.sync_keys {
        backend.set_sync_key(id, key.clone()).await?;
    }
    Ok(())
}
