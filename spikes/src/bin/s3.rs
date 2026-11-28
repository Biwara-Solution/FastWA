#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use fastwa_spikes::{SEND_GAP, builder, data_dir, init_logging, own_chat, test_number, verdict};
use tokio::sync::Notify;
use whatsapp_rust::async_trait;
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::prelude::{Event, EventKind};
use whatsapp_rust::traits::{
    AppStateSyncKey, AppSyncStore, Backend, DeviceListRecord, DeviceStore, LidPnMappingEntry,
    MsgSecretEntry, MsgSecretStore, PendingInboundKey, PendingInboundRow, ProtocolStore,
    SignalStore, TcTokenEntry,
};
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;
use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt;
use whatsapp_rust::wacore::reporting_token::MESSAGE_SECRET_SIZE;
use whatsapp_rust::wacore::stats::StorageResourceReport;
use whatsapp_rust::wacore::store::Device;
use whatsapp_rust::wacore::store::InMemoryBackend;
use whatsapp_rust::wacore::store::error::Result as StoreResult;
use whatsapp_rust::waproto::whatsapp as wa;

type Calls = Arc<Mutex<BTreeMap<&'static str, u64>>>;

struct Counted<B> {
    inner: B,
    calls: Calls,
}

impl<B> Counted<B> {
    fn hit(&self, name: &'static str) {
        if let Ok(mut calls) = self.calls.lock() {
            *calls.entry(name).or_default() += 1;
        }
    }
}

macro_rules! delegate {
    ($trait:ident { $($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)* }) => {
        #[async_trait]
        impl<B: Backend> $trait for Counted<B> {
            $(async fn $name(&self, $($arg: $ty),*) -> $ret {
                self.hit(stringify!($name));
                self.inner.$name($($arg),*).await
            })*
        }
    };
}

delegate!(SignalStore {
    put_identity(address: &str, key: [u8; 32]) -> StoreResult<()>;
    put_identities_batch(identities: &[(Arc<str>, [u8; 32])]) -> StoreResult<()>;
    load_identity(address: &str) -> StoreResult<Option<[u8; 32]>>;
    delete_identity(address: &str) -> StoreResult<()>;
    get_session(address: &str) -> StoreResult<Option<Bytes>>;
    put_session(address: &str, session: &[u8]) -> StoreResult<()>;
    put_sessions_batch(sessions: &[(Arc<str>, Bytes)]) -> StoreResult<()>;
    delete_session(address: &str) -> StoreResult<()>;
    has_session(address: &str) -> StoreResult<bool>;
    has_signal_state_for_user(user: &str) -> StoreResult<bool>;
    store_prekey(id: u32, record: &[u8], uploaded: bool) -> StoreResult<()>;
    store_prekeys_batch(keys: &[(u32, Bytes)], uploaded: bool) -> StoreResult<()>;
    load_prekey(id: u32) -> StoreResult<Option<Bytes>>;
    load_prekeys_batch(ids: &[u32]) -> StoreResult<Vec<(u32, Bytes)>>;
    mark_prekeys_uploaded(ids: &[u32]) -> StoreResult<()>;
    remove_prekey(id: u32) -> StoreResult<()>;
    get_max_prekey_id() -> StoreResult<u32>;
    store_signed_prekey(id: u32, record: &[u8]) -> StoreResult<()>;
    load_signed_prekey(id: u32) -> StoreResult<Option<Vec<u8>>>;
    load_all_signed_prekeys() -> StoreResult<Vec<(u32, Vec<u8>)>>;
    remove_signed_prekey(id: u32) -> StoreResult<()>;
    put_sender_key(address: &str, record: &[u8]) -> StoreResult<()>;
    put_sender_keys_batch(sender_keys: &[(Arc<str>, Bytes)]) -> StoreResult<()>;
    get_sender_key(address: &str) -> StoreResult<Option<Vec<u8>>>;
    delete_sender_key(address: &str) -> StoreResult<()>;
});
delegate!(AppSyncStore {
    get_sync_key(key_id: &[u8]) -> StoreResult<Option<AppStateSyncKey>>;
    set_sync_key(key_id: &[u8], key: AppStateSyncKey) -> StoreResult<()>;
    get_version(name: &str) -> StoreResult<HashState>;
    set_version(name: &str, state: HashState) -> StoreResult<()>;
    put_mutation_macs(name: &str, version: u64, mutations: &[AppStateMutationMAC]) -> StoreResult<()>;
    get_mutation_mac(name: &str, index_mac: &[u8]) -> StoreResult<Option<Vec<u8>>>;
    get_mutation_macs(name: &str, index_macs: &[[u8; 32]]) -> StoreResult<HashMap<[u8; 32], Vec<u8>>>;
    delete_mutation_macs(name: &str, index_macs: &[Vec<u8>]) -> StoreResult<()>;
    clear_mutation_macs(name: &str) -> StoreResult<()>;
    get_latest_sync_key_id() -> StoreResult<Option<Vec<u8>>>;
});
delegate!(ProtocolStore {
    get_sender_key_devices(group_jid: &str) -> StoreResult<Vec<(String, bool)>>;
    set_sender_key_status(group_jid: &str, entries: &[(&str, bool)]) -> StoreResult<()>;
    clear_sender_key_devices(group_jid: &str) -> StoreResult<()>;
    delete_sender_key_device_rows(device_jids: &[&str]) -> StoreResult<()>;
    clear_all_sender_key_devices() -> StoreResult<()>;
    get_lid_mapping(lid: &str) -> StoreResult<Option<LidPnMappingEntry>>;
    get_pn_mapping(phone: &str) -> StoreResult<Option<LidPnMappingEntry>>;
    put_lid_mapping(entry: &LidPnMappingEntry) -> StoreResult<()>;
    put_lid_mappings(entries: &[LidPnMappingEntry]) -> StoreResult<()>;
    get_all_lid_mappings() -> StoreResult<Vec<LidPnMappingEntry>>;
    save_base_key(address: &str, message_id: &str, base_key: &[u8]) -> StoreResult<()>;
    has_same_base_key(address: &str, message_id: &str, current_base_key: &[u8]) -> StoreResult<bool>;
    delete_base_key(address: &str, message_id: &str) -> StoreResult<()>;
    update_device_list(record: DeviceListRecord) -> StoreResult<()>;
    update_device_lists(records: Vec<DeviceListRecord>) -> StoreResult<()>;
    get_devices(user: &str) -> StoreResult<Option<DeviceListRecord>>;
    delete_devices(user: &str) -> StoreResult<()>;
    get_group_metadata(_group_jid: &str) -> StoreResult<Option<Vec<u8>>>;
    put_group_metadata(_group_jid: &str, _blob: &[u8]) -> StoreResult<()>;
    delete_group_metadata(_group_jid: &str) -> StoreResult<()>;
    get_tc_token(jid: &str) -> StoreResult<Option<TcTokenEntry>>;
    put_tc_token(jid: &str, entry: &TcTokenEntry) -> StoreResult<()>;
    delete_tc_token(jid: &str) -> StoreResult<()>;
    get_all_tc_token_jids() -> StoreResult<Vec<String>>;
    delete_expired_tc_tokens(token_cutoff: i64, sender_cutoff: i64) -> StoreResult<u32>;
    touch_tc_token_sender_timestamp(jid: &str, sender_timestamp: i64) -> StoreResult<()>;
    store_received_tc_token(jid: &str, token: &[u8], token_timestamp: i64) -> StoreResult<()>;
    store_sent_message(chat_jid: &str, message_id: &str, payload: &[u8]) -> StoreResult<()>;
    take_sent_message(chat_jid: &str, message_id: &str) -> StoreResult<Option<Vec<u8>>>;
    delete_expired_sent_messages(cutoff_timestamp: i64) -> StoreResult<u32>;
    store_pending_inbound(_chat: &str, _sender: &str, _id: &str, _message: &[u8]) -> StoreResult<()>;
    get_pending_inbound(_chat: &str, _sender: &str, _id: &str) -> StoreResult<Option<Vec<u8>>>;
    delete_pending_inbound(_chat: &str, _sender: &str, _id: &str) -> StoreResult<()>;
    delete_expired_pending_inbound(_cutoff_timestamp: i64) -> StoreResult<u32>;
    store_pending_inbound_batch(rows: &[PendingInboundRow<'_>]) -> StoreResult<()>;
    delete_pending_inbound_batch(keys: &[PendingInboundKey<'_>]) -> StoreResult<()>;
});
delegate!(MsgSecretStore {
    put_msg_secret(chat: &str, sender: &str, msg_id: &str, secret: &[u8; MESSAGE_SECRET_SIZE]) -> StoreResult<()>;
    put_msg_secrets(entries: Vec<MsgSecretEntry>) -> StoreResult<usize>;
    get_msg_secret(chat: &str, sender: &str, msg_id: &str) -> StoreResult<Option<Vec<u8>>>;
    get_msg_secret_with_ts(chat: &str, sender: &str, msg_id: &str) -> StoreResult<Option<(Vec<u8>, i64)>>;
    delete_expired_msg_secrets(cutoff_timestamp: i64) -> StoreResult<u32>;
});
delegate!(DeviceStore {
    save(device: &Device) -> StoreResult<()>;
    load() -> StoreResult<Option<Device>>;
    exists() -> StoreResult<bool>;
    create() -> StoreResult<i32>;
    snapshot_db(_name: &str, _extra_content: Option<&[u8]>) -> StoreResult<()>;
    resource_report() -> StorageResourceReport;
});

fn total(calls: &Calls, names: &[&str]) -> u64 {
    calls.lock().map_or(0, |calls| {
        calls
            .iter()
            .filter(|(name, _)| names.contains(name))
            .map(|(_, count)| count)
            .sum()
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let data = data_dir()?;
    let Some(number) = test_number() else {
        bail!("set FASTWA_TEST_NUMBER: this spike pairs a new linked device into memory");
    };
    let calls = Calls::default();
    let backend = Counted {
        inner: InMemoryBackend::new(),
        calls: calls.clone(),
    };
    let connected = Arc::new(Notify::new());
    let seen_connected = connected.clone();
    let bot = builder(backend, Some(number))
        .on_event_for(&[EventKind::Connected], move |event, _client| {
            if matches!(&*event, Event::Connected(_)) {
                seen_connected.notify_one();
            }
            async {}
        })
        .build()
        .await?;
    let mut handle = bot.spawn();
    let client = handle.client();
    let sent = async {
        connected.notified().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let to = own_chat(&client)?;
        client
            .send_message(to, wa::Message::text("fastwa spike s3 own store"))
            .await?;
        tokio::time::sleep(SEND_GAP).await;
        Result::<()>::Ok(())
    };
    let outcome = tokio::select! {
        () = &mut handle => bail!("the session ended before the check finished"),
        outcome = sent => outcome,
    };
    handle.shutdown().await;
    let stray_db_files = std::fs::read_dir(&data)?
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("s3"))
        .count();
    let device_writes = total(&calls, &["save"]);
    let signal_writes = total(
        &calls,
        &[
            "put_session",
            "put_sessions_batch",
            "store_prekey",
            "store_prekeys_batch",
            "put_identity",
            "put_identities_batch",
        ],
    );
    verdict(
        "s3",
        outcome.is_ok() && stray_db_files == 0 && device_writes > 0 && signal_writes > 0,
        &format!(
            "own store served the session: send ok={}, device saves={device_writes}, signal writes={signal_writes}, s3 files in the data dir={stray_db_files}, calls by method={:?}",
            outcome.is_ok(),
            calls.lock().map(|calls| calls.clone()).unwrap_or_default(),
        ),
    );
    Ok(())
}
