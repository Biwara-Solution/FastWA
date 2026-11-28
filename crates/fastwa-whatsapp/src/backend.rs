use std::fmt::Write;
use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{SignalState, StateOp, StoreError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::store::error::{Result, StoreError as LibraryError};
use whatsapp_rust::store::{
    AppStateSyncKey, AppSyncStore, DeviceListRecord, DeviceStore, LidPnMappingEntry,
    MsgSecretEntry, MsgSecretStore, PendingInboundKey, PendingInboundRow, ProtocolStore,
    SignalStore, TcTokenEntry, merge_msg_secret_expiry, merge_msg_secret_message_ts,
};
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;
use whatsapp_rust::wacore::store::Device;

const IDENTITY: &str = "identity";
const SESSION: &str = "session";
const PREKEY: &str = "prekey";
const SIGNED_PREKEY: &str = "signed_prekey";
const SENDER_KEY: &str = "sender_key";
const SYNC_KEY: &str = "sync_key";
const LATEST_SYNC_KEY: &str = "latest_sync_key";
const APP_VERSION: &str = "app_version";
const MUTATION_MAC: &str = "mutation_mac";
const SENDER_KEY_DEVICE: &str = "sender_key_device";
const LID: &str = "lid";
const PN_LID: &str = "pn_lid";
const BASE_KEY: &str = "base_key";
const DEVICE_LIST: &str = "device_list";
const TC_TOKEN: &str = "tc_token";
const SENT_MESSAGE: &str = "sent_message";
const MSG_SECRET: &str = "msg_secret";
const DEVICE: &str = "device";
pub(crate) const PENDING_INBOUND: &str = "pending_inbound";
const SELF_KEY: &str = "self";
const LATEST_KEY: &str = "latest";
const SECRET_LEN: usize = 32;
const STAMP_LEN: usize = 8;
const MAX_SENT_MESSAGES: usize = 4096;
const SEPARATOR: char = '\u{1f}';

fn database(error: StoreError) -> LibraryError {
    LibraryError::Database(Box::new(error))
}

fn codec(error: serde_json::Error) -> LibraryError {
    LibraryError::Serialization(Box::new(error))
}

fn malformed(what: &str) -> LibraryError {
    LibraryError::Validation(format!("stored {what} is malformed"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn pair(first: &str, second: &str) -> String {
    format!("{first}{SEPARATOR}{second}")
}

pub(crate) fn pending_key(chat: &str, sender: &str, id: &str) -> String {
    format!("{chat}{SEPARATOR}{sender}{SEPARATOR}{id}")
}

fn put(kind: &'static str, key: impl Into<String>, value: impl Into<Vec<u8>>) -> StateOp {
    StateOp::Put {
        kind,
        key: key.into(),
        value: value.into(),
    }
}

pub(crate) fn delete(kind: &'static str, key: impl Into<String>) -> StateOp {
    StateOp::Delete {
        kind,
        key: key.into(),
    }
}

fn put_json<T: Serialize>(
    kind: &'static str,
    key: impl Into<String>,
    value: &T,
) -> Result<StateOp> {
    Ok(put(kind, key, serde_json::to_vec(value).map_err(codec)?))
}

fn from_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(codec)
}

fn id_of(key: &str) -> Result<u32> {
    key.parse().map_err(|_| malformed("key id"))
}

fn stamped(payload: &[u8]) -> Vec<u8> {
    let mut row = whatsapp_rust::wacore::time::now_secs()
        .to_be_bytes()
        .to_vec();
    row.extend(payload);
    row
}

fn stamp_of(row: &[u8]) -> Option<i64> {
    row.first_chunk::<STAMP_LEN>()
        .map(|stamp| i64::from_be_bytes(*stamp))
}

fn payload_of(row: &[u8]) -> Option<Vec<u8>> {
    row.get(STAMP_LEN..).map(<[u8]>::to_vec)
}

fn secret_row(secret: &[u8; SECRET_LEN], expires_at: i64, message_ts: i64) -> Vec<u8> {
    let mut row = secret.to_vec();
    row.extend(expires_at.to_be_bytes());
    row.extend(message_ts.to_be_bytes());
    row
}

fn split_secret_row(row: &[u8]) -> Result<(&[u8], i64, i64)> {
    let (secret, rest) = row
        .split_at_checked(SECRET_LEN)
        .ok_or_else(|| malformed("message secret"))?;
    let (expires, timestamp) = rest
        .split_at_checked(8)
        .ok_or_else(|| malformed("message secret"))?;
    let number = |bytes: &[u8]| {
        <[u8; 8]>::try_from(bytes)
            .map(i64::from_be_bytes)
            .map_err(|_| malformed("message secret"))
    };
    Ok((secret, number(expires)?, number(timestamp)?))
}

pub struct SessionBackend {
    state: Arc<dyn SignalState>,
    session: SessionName,
    sent_rows: Mutex<Option<usize>>,
}

impl SessionBackend {
    #[must_use]
    pub fn new(state: Arc<dyn SignalState>, session: SessionName) -> Self {
        Self {
            state,
            session,
            sent_rows: Mutex::new(None),
        }
    }

    async fn get(&self, kind: &'static str, key: &str) -> Result<Option<Vec<u8>>> {
        self.state
            .get(&self.session, kind, key)
            .await
            .map_err(database)
    }

    async fn list(&self, kind: &'static str, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        self.state
            .list(&self.session, kind, prefix)
            .await
            .map_err(database)
    }

    async fn apply(&self, ops: Vec<StateOp>) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        self.state.apply(&self.session, ops).await.map_err(database)
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        kind: &'static str,
        key: &str,
    ) -> Result<Option<T>> {
        self.get(kind, key)
            .await?
            .map(|bytes| from_json(&bytes))
            .transpose()
    }

    async fn list_json<T: DeserializeOwned>(&self, kind: &'static str) -> Result<Vec<(String, T)>> {
        self.list(kind, "")
            .await?
            .into_iter()
            .map(|(key, bytes)| Ok((key, from_json(&bytes)?)))
            .collect()
    }

    async fn put_one(
        &self,
        kind: &'static str,
        key: impl Into<String> + Send,
        value: &[u8],
    ) -> Result<()> {
        self.apply(vec![put(kind, key, value)]).await
    }

    async fn delete_one(&self, kind: &'static str, key: impl Into<String> + Send) -> Result<()> {
        self.apply(vec![delete(kind, key)]).await
    }

    async fn delete_stamped_before(&self, kind: &'static str, cutoff: i64) -> Result<u32> {
        let expired: Vec<StateOp> = self
            .list(kind, "")
            .await?
            .into_iter()
            .filter(|(_, row)| stamp_of(row).is_none_or(|stamp| stamp < cutoff))
            .map(|(key, _)| delete(kind, key))
            .collect();
        let count = u32::try_from(expired.len()).unwrap_or(u32::MAX);
        self.apply(expired).await?;
        Ok(count)
    }
}

#[async_trait]
impl SignalStore for SessionBackend {
    async fn put_identity(&self, address: &str, key: [u8; 32]) -> Result<()> {
        self.put_one(IDENTITY, address, &key).await
    }

    async fn load_identity(&self, address: &str) -> Result<Option<[u8; 32]>> {
        self.get(IDENTITY, address)
            .await?
            .map(|bytes| <[u8; 32]>::try_from(bytes).map_err(|_| malformed("identity key")))
            .transpose()
    }

    async fn delete_identity(&self, address: &str) -> Result<()> {
        self.delete_one(IDENTITY, address).await
    }

    async fn get_session(&self, address: &str) -> Result<Option<Bytes>> {
        Ok(self.get(SESSION, address).await?.map(Bytes::from))
    }

    async fn put_session(&self, address: &str, session: &[u8]) -> Result<()> {
        self.put_one(SESSION, address, session).await
    }

    async fn put_sessions_batch(&self, sessions: &[(Arc<str>, Bytes)]) -> Result<()> {
        self.apply(
            sessions
                .iter()
                .map(|(address, session)| put(SESSION, &**address, &session[..]))
                .collect(),
        )
        .await
    }

    async fn delete_session(&self, address: &str) -> Result<()> {
        self.delete_one(SESSION, address).await
    }

    async fn store_prekey(&self, id: u32, record: &[u8], _uploaded: bool) -> Result<()> {
        self.put_one(PREKEY, id.to_string(), record).await
    }

    async fn store_prekeys_batch(&self, keys: &[(u32, Bytes)], _uploaded: bool) -> Result<()> {
        self.apply(
            keys.iter()
                .map(|(id, record)| put(PREKEY, id.to_string(), &record[..]))
                .collect(),
        )
        .await
    }

    async fn load_prekey(&self, id: u32) -> Result<Option<Bytes>> {
        Ok(self.get(PREKEY, &id.to_string()).await?.map(Bytes::from))
    }

    async fn mark_prekeys_uploaded(&self, _ids: &[u32]) -> Result<()> {
        Ok(())
    }

    async fn remove_prekey(&self, id: u32) -> Result<()> {
        self.delete_one(PREKEY, id.to_string()).await
    }

    async fn get_max_prekey_id(&self) -> Result<u32> {
        let rows = self.list(PREKEY, "").await?;
        let ids = rows
            .iter()
            .map(|(key, _)| id_of(key))
            .collect::<Result<Vec<_>>>()?;
        Ok(ids.into_iter().max().unwrap_or(0))
    }

    async fn store_signed_prekey(&self, id: u32, record: &[u8]) -> Result<()> {
        self.put_one(SIGNED_PREKEY, id.to_string(), record).await
    }

    async fn load_signed_prekey(&self, id: u32) -> Result<Option<Vec<u8>>> {
        self.get(SIGNED_PREKEY, &id.to_string()).await
    }

    async fn load_all_signed_prekeys(&self) -> Result<Vec<(u32, Vec<u8>)>> {
        self.list(SIGNED_PREKEY, "")
            .await?
            .into_iter()
            .map(|(key, record)| Ok((id_of(&key)?, record)))
            .collect()
    }

    async fn remove_signed_prekey(&self, id: u32) -> Result<()> {
        self.delete_one(SIGNED_PREKEY, id.to_string()).await
    }

    async fn put_sender_key(&self, address: &str, record: &[u8]) -> Result<()> {
        self.put_one(SENDER_KEY, address, record).await
    }

    async fn put_sender_keys_batch(&self, sender_keys: &[(Arc<str>, Bytes)]) -> Result<()> {
        self.apply(
            sender_keys
                .iter()
                .map(|(address, record)| put(SENDER_KEY, &**address, &record[..]))
                .collect(),
        )
        .await
    }

    async fn get_sender_key(&self, address: &str) -> Result<Option<Vec<u8>>> {
        self.get(SENDER_KEY, address).await
    }

    async fn delete_sender_key(&self, address: &str) -> Result<()> {
        self.delete_one(SENDER_KEY, address).await
    }
}

#[async_trait]
impl AppSyncStore for SessionBackend {
    async fn get_sync_key(&self, key_id: &[u8]) -> Result<Option<AppStateSyncKey>> {
        self.get_json(SYNC_KEY, &hex(key_id)).await
    }

    async fn set_sync_key(&self, key_id: &[u8], key: AppStateSyncKey) -> Result<()> {
        self.apply(vec![
            put_json(SYNC_KEY, hex(key_id), &key)?,
            put(LATEST_SYNC_KEY, LATEST_KEY, key_id),
        ])
        .await
    }

    async fn get_version(&self, name: &str) -> Result<HashState> {
        Ok(self.get_json(APP_VERSION, name).await?.unwrap_or_default())
    }

    async fn set_version(&self, name: &str, state: HashState) -> Result<()> {
        self.apply(vec![put_json(APP_VERSION, name, &state)?]).await
    }

    async fn put_mutation_macs(
        &self,
        name: &str,
        _version: u64,
        mutations: &[AppStateMutationMAC],
    ) -> Result<()> {
        self.apply(
            mutations
                .iter()
                .map(|mutation| {
                    put(
                        MUTATION_MAC,
                        pair(name, &hex(&mutation.index_mac)),
                        &mutation.value_mac[..],
                    )
                })
                .collect(),
        )
        .await
    }

    async fn get_mutation_mac(&self, name: &str, index_mac: &[u8]) -> Result<Option<Vec<u8>>> {
        self.get(MUTATION_MAC, &pair(name, &hex(index_mac))).await
    }

    async fn delete_mutation_macs(&self, name: &str, index_macs: &[Vec<u8>]) -> Result<()> {
        self.apply(
            index_macs
                .iter()
                .map(|index_mac| delete(MUTATION_MAC, pair(name, &hex(index_mac))))
                .collect(),
        )
        .await
    }

    async fn clear_mutation_macs(&self, name: &str) -> Result<()> {
        self.apply(vec![StateOp::DeletePrefix {
            kind: MUTATION_MAC,
            prefix: pair(name, ""),
        }])
        .await
    }

    async fn get_latest_sync_key_id(&self) -> Result<Option<Vec<u8>>> {
        self.get(LATEST_SYNC_KEY, LATEST_KEY).await
    }
}

#[async_trait]
impl ProtocolStore for SessionBackend {
    async fn get_sender_key_devices(&self, group_jid: &str) -> Result<Vec<(String, bool)>> {
        let prefix = pair(group_jid, "");
        Ok(self
            .list(SENDER_KEY_DEVICE, &prefix)
            .await?
            .into_iter()
            .map(|(key, flag)| (key[prefix.len()..].to_owned(), flag.first() == Some(&1)))
            .collect())
    }

    async fn set_sender_key_status(&self, group_jid: &str, entries: &[(&str, bool)]) -> Result<()> {
        self.apply(
            entries
                .iter()
                .map(|(device, has_key)| {
                    put(
                        SENDER_KEY_DEVICE,
                        pair(group_jid, device),
                        [u8::from(*has_key)],
                    )
                })
                .collect(),
        )
        .await
    }

    async fn clear_sender_key_devices(&self, group_jid: &str) -> Result<()> {
        self.apply(vec![StateOp::DeletePrefix {
            kind: SENDER_KEY_DEVICE,
            prefix: pair(group_jid, ""),
        }])
        .await
    }

    async fn delete_sender_key_device_rows(&self, device_jids: &[&str]) -> Result<()> {
        let rows = self.list(SENDER_KEY_DEVICE, "").await?;
        self.apply(
            rows.into_iter()
                .filter(|(key, _)| {
                    key.split_once(SEPARATOR)
                        .is_some_and(|(_, device)| device_jids.contains(&device))
                })
                .map(|(key, _)| delete(SENDER_KEY_DEVICE, key))
                .collect(),
        )
        .await
    }

    async fn clear_all_sender_key_devices(&self) -> Result<()> {
        self.apply(vec![StateOp::DeletePrefix {
            kind: SENDER_KEY_DEVICE,
            prefix: String::new(),
        }])
        .await
    }

    async fn get_lid_mapping(&self, lid: &str) -> Result<Option<LidPnMappingEntry>> {
        self.get_json(LID, lid).await
    }

    async fn get_pn_mapping(&self, phone: &str) -> Result<Option<LidPnMappingEntry>> {
        let Some(lid) = self.get(PN_LID, phone).await? else {
            return Ok(None);
        };
        let lid = String::from_utf8(lid).map_err(|_| malformed("lid mapping"))?;
        self.get_json(LID, &lid).await
    }

    async fn put_lid_mapping(&self, entry: &LidPnMappingEntry) -> Result<()> {
        let mut ops = Vec::new();
        if let Some(old) = self.get_lid_mapping(&entry.lid).await?
            && old.phone_number != entry.phone_number
        {
            ops.push(delete(PN_LID, old.phone_number));
        }
        ops.push(put(PN_LID, &*entry.phone_number, entry.lid.as_bytes()));
        ops.push(put_json(LID, &*entry.lid, entry)?);
        self.apply(ops).await
    }

    async fn get_all_lid_mappings(&self) -> Result<Vec<LidPnMappingEntry>> {
        Ok(self
            .list_json(LID)
            .await?
            .into_iter()
            .map(|(_, entry)| entry)
            .collect())
    }

    async fn save_base_key(&self, address: &str, message_id: &str, base_key: &[u8]) -> Result<()> {
        self.put_one(BASE_KEY, pair(address, message_id), base_key)
            .await
    }

    async fn has_same_base_key(
        &self,
        address: &str,
        message_id: &str,
        current_base_key: &[u8],
    ) -> Result<bool> {
        Ok(self
            .get(BASE_KEY, &pair(address, message_id))
            .await?
            .is_some_and(|stored| stored == current_base_key))
    }

    async fn delete_base_key(&self, address: &str, message_id: &str) -> Result<()> {
        self.delete_one(BASE_KEY, pair(address, message_id)).await
    }

    async fn update_device_list(&self, record: DeviceListRecord) -> Result<()> {
        self.update_device_lists(vec![record]).await
    }

    async fn update_device_lists(&self, records: Vec<DeviceListRecord>) -> Result<()> {
        let ops = records
            .iter()
            .map(|record| put_json(DEVICE_LIST, &*record.user, record))
            .collect::<Result<_>>()?;
        self.apply(ops).await
    }

    async fn get_devices(&self, user: &str) -> Result<Option<DeviceListRecord>> {
        self.get_json(DEVICE_LIST, user).await
    }

    async fn delete_devices(&self, user: &str) -> Result<()> {
        self.delete_one(DEVICE_LIST, user).await
    }

    async fn get_tc_token(&self, jid: &str) -> Result<Option<TcTokenEntry>> {
        self.get_json(TC_TOKEN, jid).await
    }

    async fn put_tc_token(&self, jid: &str, entry: &TcTokenEntry) -> Result<()> {
        self.apply(vec![put_json(TC_TOKEN, jid, entry)?]).await
    }

    async fn delete_tc_token(&self, jid: &str) -> Result<()> {
        self.delete_one(TC_TOKEN, jid).await
    }

    async fn get_all_tc_token_jids(&self) -> Result<Vec<String>> {
        Ok(self
            .list(TC_TOKEN, "")
            .await?
            .into_iter()
            .map(|(jid, _)| jid)
            .collect())
    }

    async fn delete_expired_tc_tokens(&self, token_cutoff: i64, sender_cutoff: i64) -> Result<u32> {
        let expired: Vec<StateOp> = self
            .list_json::<TcTokenEntry>(TC_TOKEN)
            .await?
            .into_iter()
            .filter(|(_, entry)| {
                let token_live = !entry.token.is_empty() && entry.token_timestamp >= token_cutoff;
                let sender_live = entry.sender_timestamp.is_some_and(|ts| ts >= sender_cutoff);
                !token_live && !sender_live
            })
            .map(|(jid, _)| delete(TC_TOKEN, jid))
            .collect();
        let count = u32::try_from(expired.len()).unwrap_or(u32::MAX);
        self.apply(expired).await?;
        Ok(count)
    }

    async fn store_sent_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        payload: &[u8],
    ) -> Result<()> {
        let mut held = self.sent_rows.lock().await;
        let mut ops = Vec::new();
        let mut count = *held;
        if count.is_none_or(|rows| rows >= MAX_SENT_MESSAGES) {
            let mut rows = self.list(SENT_MESSAGE, "").await?;
            let excess = if rows.len() >= MAX_SENT_MESSAGES {
                rows.len() - MAX_SENT_MESSAGES * 3 / 4
            } else {
                0
            };
            rows.sort_by_key(|(_, row)| stamp_of(row));
            ops.extend(
                rows.iter()
                    .take(excess)
                    .map(|(key, _)| delete(SENT_MESSAGE, key.clone())),
            );
            count = Some(rows.len() - excess);
        }
        ops.push(put(
            SENT_MESSAGE,
            pair(chat_jid, message_id),
            stamped(payload),
        ));
        let outcome = self.apply(ops).await;
        *held = outcome
            .is_ok()
            .then(|| count.unwrap_or_default().saturating_add(1));
        outcome
    }

    async fn take_sent_message(&self, chat_jid: &str, message_id: &str) -> Result<Option<Vec<u8>>> {
        let key = pair(chat_jid, message_id);
        let Some(row) = self.get(SENT_MESSAGE, &key).await? else {
            return Ok(None);
        };
        self.delete_one(SENT_MESSAGE, key).await?;
        if let Some(rows) = self.sent_rows.lock().await.as_mut() {
            *rows = rows.saturating_sub(1);
        }
        Ok(payload_of(&row))
    }

    async fn delete_expired_sent_messages(&self, cutoff_timestamp: i64) -> Result<u32> {
        let mut held = self.sent_rows.lock().await;
        *held = None;
        self.delete_stamped_before(SENT_MESSAGE, cutoff_timestamp)
            .await
    }

    async fn store_pending_inbound(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
        message: &[u8],
    ) -> Result<()> {
        self.put_one(
            PENDING_INBOUND,
            pending_key(chat, sender, id),
            &stamped(message),
        )
        .await
    }

    async fn get_pending_inbound(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .get(PENDING_INBOUND, &pending_key(chat, sender, id))
            .await?
            .and_then(|row| payload_of(&row)))
    }

    async fn delete_pending_inbound(&self, chat: &str, sender: &str, id: &str) -> Result<()> {
        self.delete_one(PENDING_INBOUND, pending_key(chat, sender, id))
            .await
    }

    async fn store_pending_inbound_batch(&self, rows: &[PendingInboundRow<'_>]) -> Result<()> {
        self.apply(
            rows.iter()
                .map(|row| {
                    put(
                        PENDING_INBOUND,
                        pending_key(row.chat, row.sender, row.id),
                        stamped(row.message),
                    )
                })
                .collect(),
        )
        .await
    }

    async fn delete_expired_pending_inbound(&self, cutoff_timestamp: i64) -> Result<u32> {
        self.delete_stamped_before(PENDING_INBOUND, cutoff_timestamp)
            .await
    }

    async fn delete_pending_inbound_batch(&self, keys: &[PendingInboundKey<'_>]) -> Result<()> {
        self.apply(
            keys.iter()
                .map(|key| delete(PENDING_INBOUND, pending_key(key.chat, key.sender, key.id)))
                .collect(),
        )
        .await
    }
}

#[async_trait]
impl MsgSecretStore for SessionBackend {
    async fn put_msg_secrets(&self, entries: Vec<MsgSecretEntry>) -> Result<usize> {
        let mut ops = Vec::with_capacity(entries.len());
        for entry in &entries {
            let key = format!(
                "{}{SEPARATOR}{}{SEPARATOR}{}",
                entry.chat, entry.sender, entry.msg_id
            );
            let (expires_at, message_ts) = match self.get(MSG_SECRET, &key).await? {
                Some(row) => {
                    let (_, expires, timestamp) = split_secret_row(&row)?;
                    (
                        merge_msg_secret_expiry(expires, entry.expires_at),
                        merge_msg_secret_message_ts(timestamp, entry.message_ts),
                    )
                }
                None => (entry.expires_at, entry.message_ts),
            };
            ops.push(put(
                MSG_SECRET,
                key,
                secret_row(&entry.secret, expires_at, message_ts),
            ));
        }
        self.apply(ops).await?;
        Ok(entries.len())
    }

    async fn get_msg_secret(
        &self,
        chat: &str,
        sender: &str,
        msg_id: &str,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .get_msg_secret_with_ts(chat, sender, msg_id)
            .await?
            .map(|(secret, _)| secret))
    }

    async fn get_msg_secret_with_ts(
        &self,
        chat: &str,
        sender: &str,
        msg_id: &str,
    ) -> Result<Option<(Vec<u8>, i64)>> {
        let key = format!("{chat}{SEPARATOR}{sender}{SEPARATOR}{msg_id}");
        self.get(MSG_SECRET, &key)
            .await?
            .map(|row| {
                let (secret, _, timestamp) = split_secret_row(&row)?;
                Ok((secret.to_vec(), timestamp))
            })
            .transpose()
    }

    async fn delete_expired_msg_secrets(&self, cutoff_timestamp: i64) -> Result<u32> {
        let mut expired = Vec::new();
        for (key, row) in self.list(MSG_SECRET, "").await? {
            let (_, expires_at, _) = split_secret_row(&row)?;
            if expires_at != 0 && expires_at <= cutoff_timestamp {
                expired.push(delete(MSG_SECRET, key));
            }
        }
        let count = u32::try_from(expired.len()).unwrap_or(u32::MAX);
        self.apply(expired).await?;
        Ok(count)
    }
}

#[async_trait]
impl DeviceStore for SessionBackend {
    async fn save(&self, device: &Device) -> Result<()> {
        self.apply(vec![put_json(DEVICE, SELF_KEY, device)?]).await
    }

    async fn load(&self) -> Result<Option<Device>> {
        self.get_json(DEVICE, SELF_KEY).await
    }

    async fn exists(&self) -> Result<bool> {
        Ok(self.get(DEVICE, SELF_KEY).await?.is_some())
    }

    async fn create(&self) -> Result<i32> {
        if !self.exists().await? {
            self.save(&Device::new()).await?;
        }
        Ok(1)
    }
}
