use std::sync::{Arc, MutexGuard, PoisonError};

use aes_gcm::KeyInit;
use argon2::Argon2;
use fastwa_core::domain::SessionName;
use fastwa_core::events::hex;
use fastwa_core::port::Redacted;
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, Row};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::task::spawn_blocking;
use zeroize::Zeroizing;

use crate::audit::{AuditNote, record_note};
use crate::crypto::random;
use crate::{Error, Store};

pub const ADMIN_SCOPE: &str = "*";
pub const ADMIN_ID: &str = "admin";
const TOKEN_PREFIX: &str = "fwk_";
const ID_BYTES: usize = 8;
const SECRET_BYTES: usize = 32;
const SALT_BYTES: usize = 16;
const HASH_BYTES: usize = 32;
pub(crate) const ARGON2_PERMITS: usize = 2;
const MAC_SECRET_ROW: &str = "key_mac_secret";
const SECONDS_PER_DAY: i64 = 86_400;
const INFO_COLUMNS: &str = "scopes,     (SELECT COALESCE(json_group_array(session), '[]') FROM         (SELECT session FROM api_key_sessions WHERE key_id = api_keys.id ORDER BY session)),     recipients, daily_send_cap, previous_until_ms / 1000, session_prefix";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyInfo {
    pub id: String,
    pub scopes: Vec<String>,
    pub sessions: Vec<SessionName>,
    pub recipients: Vec<String>,
    pub daily_send_cap: Option<u32>,
    pub previous_until: Option<u64>,
    pub session_prefix: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewKey {
    pub scopes: Vec<String>,
    pub sessions: Vec<SessionName>,
    pub recipients: Vec<String>,
    pub daily_send_cap: Option<u32>,
    pub session_prefix: Option<String>,
}

type InfoColumns = (
    String,
    String,
    String,
    Option<u32>,
    Option<i64>,
    Option<String>,
);
type HashColumns = (Vec<u8>, Option<Vec<u8>>);

#[derive(Default)]
pub(crate) struct AdminDigests {
    current: Option<[u8; HASH_BYTES]>,
    previous: Option<[u8; HASH_BYTES]>,
}

fn split_token(token: &str) -> Option<(&str, &str)> {
    let (id, secret) = token.strip_prefix(TOKEN_PREFIX)?.split_once('.')?;
    let is_hex = |text: &str, bytes: usize| {
        text.len() == bytes * 2 && text.bytes().all(|b| b.is_ascii_hexdigit())
    };
    (is_hex(id, ID_BYTES) && is_hex(secret, SECRET_BYTES)).then_some((id, secret))
}

fn argon2_hash(secret: &str, salt: &[u8]) -> Result<[u8; HASH_BYTES], Error> {
    let mut hash = [0_u8; HASH_BYTES];
    Argon2::default()
        .hash_password_into(secret.as_bytes(), salt, &mut hash)
        .map_err(|_| Error::CryptoFailed)?;
    Ok(hash)
}

pub(crate) fn load_mac_secret(conn: &Connection) -> Result<Zeroizing<Vec<u8>>, Error> {
    let stored: Vec<u8> = conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [MAC_SECRET_ROW],
        |row| row.get(0),
    )?;
    Ok(Zeroizing::new(stored))
}

fn mac_hash(mac_secret: &[u8], secret: &str) -> Result<[u8; HASH_BYTES], Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(mac_secret).map_err(|_| Error::CryptoFailed)?;
    mac.update(secret.as_bytes());
    Ok(mac.finalize().into_bytes().into())
}

async fn hash_off_thread(
    secret: Zeroizing<String>,
    salt: Vec<u8>,
) -> Result<[u8; HASH_BYTES], Error> {
    spawn_blocking(move || argon2_hash(&secret, &salt))
        .await
        .map_err(|_| Error::CryptoFailed)?
}

fn info_columns(row: &Row, first: usize) -> rusqlite::Result<InfoColumns> {
    Ok((
        row.get(first)?,
        row.get(first + 1)?,
        row.get(first + 2)?,
        row.get(first + 3)?,
        row.get(first + 4)?,
        row.get(first + 5)?,
    ))
}

fn info_from(id: String, columns: InfoColumns, now: i64) -> Result<ApiKeyInfo, Error> {
    let (scopes, sessions, recipients, daily_send_cap, previous_until, session_prefix) = columns;
    Ok(ApiKeyInfo {
        id,
        scopes: serde_json::from_str(&scopes)?,
        sessions: serde_json::from_str(&sessions)?,
        recipients: serde_json::from_str(&recipients)?,
        daily_send_cap,
        previous_until: previous_until
            .filter(|until| *until > now)
            .and_then(|until| u64::try_from(until).ok()),
        session_prefix,
    })
}

impl Store {
    pub async fn create_api_key(&self, new: NewKey) -> Result<(ApiKeyInfo, Redacted), Error> {
        self.create_api_key_noted(new, None).await
    }

    pub async fn create_api_key_noted(
        &self,
        new: NewKey,
        note: Option<AuditNote>,
    ) -> Result<(ApiKeyInfo, Redacted), Error> {
        let id = hex(&random::<ID_BYTES>()?);
        let secret = Zeroizing::new(hex(&random::<SECRET_BYTES>()?));
        let hash = mac_hash(&self.key_mac_secret, &secret)?;
        let scopes_json = serde_json::to_string(&new.scopes)?;
        let sessions_json = serde_json::to_string(&new.sessions)?;
        let recipients_json = serde_json::to_string(&new.recipients)?;
        let (row_id, cap, prefix) = (id.clone(), new.daily_send_cap, new.session_prefix.clone());
        let named = new
            .sessions
            .iter()
            .map(SessionName::as_str)
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        let note = note.map(|mut note| {
            if note.subject.is_empty() {
                note.subject.clone_from(&id);
            }
            note
        });
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO api_keys \
                 (id, salt, hash, scopes, recipients, daily_send_cap, session_prefix) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                (
                    &row_id,
                    Vec::<u8>::new(),
                    hash.as_slice(),
                    scopes_json,
                    recipients_json,
                    cap,
                    prefix,
                ),
            )?;
            let linked = conn.execute(
                "INSERT INTO api_key_sessions (key_id, session) \
                 SELECT ?1, name FROM sessions WHERE name IN (SELECT value FROM json_each(?2))",
                (&row_id, sessions_json),
            )?;
            if linked != named {
                return Err(Error::NoSuchSession);
            }
            record_note(conn, note.as_ref())?;
            Ok(())
        })
        .await?;
        let token = Redacted::new(format!("{TOKEN_PREFIX}{id}.{}", secret.as_str()));
        let info = ApiKeyInfo {
            id,
            scopes: new.scopes,
            sessions: new.sessions,
            recipients: new.recipients,
            daily_send_cap: new.daily_send_cap,
            previous_until: None,
            session_prefix: new.session_prefix,
        };
        Ok((info, token))
    }

    pub async fn bootstrap_admin_key(&self, key: &Redacted) -> Result<(), Error> {
        let digest = mac_hash(&self.key_mac_secret, key.expose())?;
        let salt = random::<SALT_BYTES>()?;
        let permit = self.argon2_permits.acquire().await;
        let hash = hash_off_thread(Zeroizing::new(key.expose().to_owned()), salt.to_vec()).await?;
        drop(permit);
        let scopes_json = serde_json::to_string(&[ADMIN_SCOPE])?;
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO api_keys (id, salt, hash, scopes) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(id) DO UPDATE SET salt = excluded.salt, hash = excluded.hash, \
                 scopes = excluded.scopes, recipients = '[]', \
                 daily_send_cap = NULL, previous_salt = NULL, previous_hash = NULL, \
                 previous_until_ms = NULL",
                (ADMIN_ID, salt.as_slice(), hash.as_slice(), scopes_json),
            )?;
            conn.execute("DELETE FROM api_key_sessions WHERE key_id = ?1", [ADMIN_ID])?;
            Ok(())
        })
        .await?;
        *self.admin_digests() = AdminDigests {
            current: Some(digest),
            previous: None,
        };
        Ok(())
    }

    fn admin_digests(&self) -> MutexGuard<'_, AdminDigests> {
        self.admin_digests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn verify_api_key(&self, token: &str) -> Result<Option<ApiKeyInfo>, Error> {
        let scoped = split_token(token);
        let (id, secret) = scoped.unwrap_or((ADMIN_ID, token));
        let query =
            format!("SELECT hash, previous_hash, {INFO_COLUMNS} FROM api_keys WHERE id = ?1");
        let key_id = id.to_owned();
        let row: Option<(HashColumns, InfoColumns)> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(&query, [key_id], |row| {
                        Ok(((row.get(0)?, row.get(1)?), info_columns(row, 2)?))
                    })
                    .optional()?)
            })
            .await?;
        let found = row.is_some();
        let ((stored, previous_hash), columns) = row.unwrap_or_else(|| {
            (
                (vec![0; HASH_BYTES], None),
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    None,
                    None,
                    None,
                ),
            )
        });
        let now = self.now_secs();
        let live_previous = previous_hash
            .zip(columns.4)
            .filter(|(_, until)| *until > now)
            .map(|(hash, _)| hash);
        let computed = mac_hash(&self.key_mac_secret, secret)?;
        let (current, previous) = if scoped.is_some() {
            (Some(stored), live_previous)
        } else {
            let digests = self.admin_digests();
            (
                digests.current.map(Vec::from),
                digests
                    .previous
                    .filter(|_| live_previous.is_some())
                    .map(Vec::from),
            )
        };
        let is_match = |expected: Option<Vec<u8>>| {
            expected.is_some_and(|hash| bool::from(computed.as_slice().ct_eq(&hash)))
        };
        let matches = is_match(current) | is_match(previous);
        if found && matches {
            Ok(Some(info_from(id.to_owned(), columns, now)?))
        } else {
            Ok(None)
        }
    }

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKeyInfo>, Error> {
        let rows = self
            .read(|conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT id, {INFO_COLUMNS} FROM api_keys ORDER BY id"
                ))?;
                let rows = statement
                    .query_map([], |row| Ok((row.get(0)?, info_columns(row, 1)?)))?
                    .collect::<rusqlite::Result<Vec<(String, InfoColumns)>>>()?;
                Ok(rows)
            })
            .await?;
        let now = self.now_secs();
        rows.into_iter()
            .map(|(id, columns)| info_from(id, columns, now))
            .collect()
    }

    pub async fn revoke_api_key(&self, id: &str) -> Result<bool, Error> {
        self.revoke_api_key_noted(id, None).await
    }

    pub async fn revoke_api_key_noted(
        &self,
        id: &str,
        note: Option<AuditNote>,
    ) -> Result<bool, Error> {
        let id = id.to_owned();
        self.write(move |conn| {
            conn.execute("DELETE FROM key_sends WHERE key_id = ?1", [&id])?;
            let removed = conn.execute("DELETE FROM api_keys WHERE id = ?1", [id])? > 0;
            if removed {
                record_note(conn, note.as_ref())?;
            }
            Ok(removed)
        })
        .await
    }

    pub async fn rotate_api_key(
        &self,
        id: &str,
        replacement: Option<Redacted>,
        overlap_secs: u64,
    ) -> Result<Option<Redacted>, Error> {
        self.rotate_api_key_noted(id, replacement, overlap_secs, None)
            .await
    }

    pub async fn rotate_api_key_noted(
        &self,
        id: &str,
        replacement: Option<Redacted>,
        overlap_secs: u64,
        note: Option<AuditNote>,
    ) -> Result<Option<Redacted>, Error> {
        let (secret, token) = if let Some(key) = replacement {
            (Zeroizing::new(key.expose().to_owned()), key)
        } else {
            let secret = Zeroizing::new(hex(&random::<SECRET_BYTES>()?));
            let token = Redacted::new(format!("{TOKEN_PREFIX}{id}.{}", secret.as_str()));
            (secret, token)
        };
        let digest = mac_hash(&self.key_mac_secret, &secret)?;
        let is_admin = id == ADMIN_ID;
        let (salt, hash) = if is_admin {
            let salt = random::<SALT_BYTES>()?.to_vec();
            let permit = self.argon2_permits.acquire().await;
            let hash = hash_off_thread(secret, salt.clone()).await?;
            drop(permit);
            (salt, hash)
        } else {
            (Vec::new(), digest)
        };
        let until = self.now_millis().saturating_add(
            i64::try_from(overlap_secs)
                .unwrap_or(i64::MAX)
                .saturating_mul(1000),
        );
        let id = id.to_owned();
        let digests = Arc::clone(&self.admin_digests);
        let swap = move |changed: &bool| {
            if *changed && is_admin {
                let mut digests = digests.lock().unwrap_or_else(PoisonError::into_inner);
                digests.previous = digests.current.replace(digest);
            }
        };
        let changed = self
            .writer
            .write_applied(
                move |conn| {
                    let changed = conn.execute(
                        "UPDATE api_keys SET previous_salt = salt, previous_hash = hash, \
                         previous_until_ms = ?2, salt = ?3, hash = ?4 WHERE id = ?1",
                        (id, until, salt, hash.as_slice()),
                    )? > 0;
                    if changed {
                        record_note(conn, note.as_ref())?;
                    }
                    Ok(changed)
                },
                swap,
            )
            .await?;
        Ok(changed.then_some(token))
    }

    pub async fn sent_today(&self, key_id: &str) -> Result<u32, Error> {
        let key_id = key_id.to_owned();
        let today = self.now_secs() / SECONDS_PER_DAY;
        self.write(move |conn| {
            let sent: i64 = conn.query_row(
                "SELECT COALESCE((SELECT sent FROM key_sends WHERE key_id = ?1 AND day = ?2), 0)",
                (&key_id, today),
                |row| row.get(0),
            )?;
            Ok(u32::try_from(sent).unwrap_or(u32::MAX))
        })
        .await
    }

    pub async fn reserve_send(&self, key_id: &str, cap: u32) -> Result<(), Error> {
        let key_id = key_id.to_owned();
        let now = self.now_secs();
        self.write(move |conn| {
            let day = now / SECONDS_PER_DAY;
            conn.execute(
                "DELETE FROM key_sends WHERE key_id = ?1 AND day < ?2",
                (&key_id, day),
            )?;
            let sent: i64 = conn.query_row(
                "SELECT COALESCE((SELECT sent FROM key_sends WHERE key_id = ?1 AND day = ?2), 0)",
                (&key_id, day),
                |row| row.get(0),
            )?;
            if sent >= i64::from(cap) {
                return Err(Error::SendCapReached {
                    retry_after_secs: u64::try_from((day + 1) * SECONDS_PER_DAY - now).unwrap_or(1),
                });
            }
            conn.execute(
                "INSERT INTO key_sends (key_id, day, sent) VALUES (?1, ?2, 1) \
                 ON CONFLICT(key_id, day) DO UPDATE SET sent = sent + 1",
                (&key_id, day),
            )?;
            Ok(())
        })
        .await
    }
}
