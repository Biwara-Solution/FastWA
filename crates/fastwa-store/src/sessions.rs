use async_trait::async_trait;
use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::port::{
    FailureReason, Me, OutboxEvent, Redacted, SessionProxies, SessionRecord, SessionStore,
    StoreError, UnixMillis,
};
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::{Value, json};

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::audit::{AuditNote, record_note};
use crate::moves::hold_key;
use crate::outbox::{PendingOutbox, PendingSnapshot};
use crate::signal::clear_cache;
use crate::{Error, Store};

pub(crate) const PROXY_COLUMN: &str = "sessions.proxy";
pub(crate) const HMAC_COLUMN: &str = "sessions.webhook_hmac_key";
const ME_COLUMN: &str = "sessions.me";
const REASON_COLUMN: &str = "sessions.reason";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionNetwork {
    pub proxy: Option<Redacted>,
    pub webhook_url: Option<String>,
    pub webhook_hmac_key: Option<Redacted>,
    pub webhook_hmac_previous: Option<Redacted>,
}

type RecordColumns = (String, String, String);
pub(crate) type NetworkColumns = (
    Option<Vec<u8>>,
    Option<String>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<i64>,
);

pub(crate) fn network_columns(
    conn: &Connection,
    name: &str,
) -> Result<Option<NetworkColumns>, Error> {
    Ok(conn
        .query_row(
            "SELECT proxy, webhook_url, webhook_hmac_key, webhook_hmac_previous, \
             webhook_hmac_previous_until_ms FROM sessions WHERE name = ?1",
            [name],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?)
}

pub(crate) fn status_text(status: SessionStatus) -> Result<String, Error> {
    match serde_json::to_value(status)? {
        Value::String(text) => Ok(text),
        _ => Err(Error::StoreCorrupt("status is not text".into())),
    }
}

fn status_from_text(text: String) -> Result<SessionStatus, Error> {
    Ok(serde_json::from_value(Value::String(text))?)
}

fn record_columns(row: &Row) -> rusqlite::Result<RecordColumns> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn record_from(columns: RecordColumns) -> Result<SessionRecord, Error> {
    let (name, config, status) = columns;
    Ok(SessionRecord {
        name: SessionName::try_from(name)?,
        status: status_from_text(status)?,
        config,
    })
}

impl Store {
    pub async fn set_session_network(
        &self,
        name: &SessionName,
        network: &SessionNetwork,
    ) -> Result<(), Error> {
        let seal = |column: &str, value: Option<&Redacted>| {
            value
                .map(|secret| self.seal_secret(column, name.as_str(), secret.expose().as_bytes()))
                .transpose()
        };
        let proxy = seal(PROXY_COLUMN, network.proxy.as_ref())?;
        let hmac_key = seal(HMAC_COLUMN, network.webhook_hmac_key.as_ref())?;
        let webhook_url = network.webhook_url.clone();
        let name = name.as_str().to_owned();
        self.write_settings(move |conn| {
            let changed = conn.execute(
                "UPDATE sessions SET proxy = ?2, webhook_url = ?3, webhook_hmac_key = ?4 \
                 WHERE name = ?1",
                (name, proxy, webhook_url, hmac_key),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            Ok(())
        })
        .await
    }

    pub async fn purge_session(
        &self,
        name: &SessionName,
        note: Option<AuditNote>,
    ) -> Result<Vec<u64>, Error> {
        let text = name.as_str().to_owned();
        let hold = hold_key(name);
        let cache = Arc::clone(&self.signal_cache);
        let cleared = text.clone();
        let generation = Arc::clone(&self.settings_generation);
        let pending = Arc::clone(&self.outbox_pending);
        let (spooled, _): (Vec<i64>, PendingSnapshot) = self
            .writer
            .write_applied(
                move |conn| {
                    let spooled = conn
                        .prepare("SELECT spool_id FROM inbound_files WHERE session = ?1")?
                        .query_map([&text], |row| row.get(0))?
                        .collect::<rusqlite::Result<_>>()?;
                    if !crate::recent::is_contracted(conn)? {
                        conn.execute("DELETE FROM recent_messages WHERE session = ?1", [&text])?;
                    }
                    for table in ["chats", "contacts", "labels", "chat_labels"] {
                        conn.execute(&format!("DELETE FROM {table} WHERE session = ?1"), [&text])?;
                    }
                    conn.execute("DELETE FROM sessions WHERE name = ?1", [&text])?;
                    conn.execute("DELETE FROM meta WHERE key = ?1", [hold])?;
                    record_note(conn, note.as_ref())?;
                    Ok((spooled, PendingOutbox::snapshot(conn)?))
                },
                move |(_, fresh)| {
                    clear_cache(&cache, &cleared);
                    generation.fetch_add(1, Ordering::SeqCst);
                    pending.replace(fresh.clone());
                },
            )
            .await?;
        Ok(spooled
            .into_iter()
            .map(|id| u64::try_from(id).unwrap_or_default())
            .collect())
    }

    pub async fn replace_session_settings(
        &self,
        name: &SessionName,
        config: &str,
        network: &SessionNetwork,
    ) -> Result<(), Error> {
        let seal = |column: &str, value: Option<&Redacted>| {
            value
                .map(|secret| self.seal_secret(column, name.as_str(), secret.expose().as_bytes()))
                .transpose()
        };
        let proxy = seal(PROXY_COLUMN, network.proxy.as_ref())?;
        let hmac_key = seal(HMAC_COLUMN, network.webhook_hmac_key.as_ref())?;
        let webhook_url = network.webhook_url.clone();
        let config = config.to_owned();
        let name = name.as_str().to_owned();
        self.write_settings(move |conn| {
            let changed = conn.execute(
                "UPDATE sessions SET config = ?2, proxy = ?3, webhook_url = ?4,                  webhook_hmac_key = ?5 WHERE name = ?1",
                (name, config, proxy, webhook_url, hmac_key),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            Ok(())
        })
        .await
    }

    async fn set_identity_column(
        &self,
        column: &'static str,
        name: &SessionName,
        sealed: Option<Vec<u8>>,
    ) -> Result<(), StoreError> {
        let name = name.as_str().to_owned();
        self.write(move |conn| {
            let changed = conn.execute(
                &format!("UPDATE sessions SET {column} = ?2 WHERE name = ?1"),
                (name, sealed),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    pub fn session_network(&self, name: &SessionName) -> Result<Option<SessionNetwork>, Error> {
        let row = network_columns(&self.reader(), name.as_str())?;
        self.network_from(name, row)
    }

    pub(crate) fn network_from(
        &self,
        name: &SessionName,
        row: Option<NetworkColumns>,
    ) -> Result<Option<SessionNetwork>, Error> {
        let Some((proxy, webhook_url, hmac_key, previous, previous_until)) = row else {
            return Ok(None);
        };
        let open = |column: &str, sealed: Option<Vec<u8>>| {
            sealed
                .map(|bytes| {
                    let plain = self.open_secret(column, name.as_str(), &bytes)?;
                    String::from_utf8(plain.to_vec())
                        .map(Redacted::new)
                        .map_err(|_| Error::Tampered)
                })
                .transpose()
        };
        Ok(Some(SessionNetwork {
            proxy: open(PROXY_COLUMN, proxy)?,
            webhook_url,
            webhook_hmac_key: open(HMAC_COLUMN, hmac_key)?,
            webhook_hmac_previous: open(
                HMAC_COLUMN,
                previous.filter(|_| previous_until.is_some_and(|until| until > self.now_millis())),
            )?,
        }))
    }

    pub async fn rotate_webhook_key(
        &self,
        name: &SessionName,
        key: &Redacted,
        overlap_secs: u64,
    ) -> Result<(), Error> {
        self.rotate_webhook_key_noted(name, key, overlap_secs, None)
            .await
    }

    pub async fn rotate_webhook_key_noted(
        &self,
        name: &SessionName,
        key: &Redacted,
        overlap_secs: u64,
        note: Option<AuditNote>,
    ) -> Result<(), Error> {
        let sealed = self.seal_secret(HMAC_COLUMN, name.as_str(), key.expose().as_bytes())?;
        let until = self.now_millis().saturating_add(
            i64::try_from(overlap_secs)
                .unwrap_or(i64::MAX)
                .saturating_mul(1000),
        );
        let name = name.as_str().to_owned();
        self.write_settings(move |conn| {
            let changed = conn.execute(
                "UPDATE sessions SET webhook_hmac_previous = webhook_hmac_key, \
                 webhook_hmac_previous_until_ms = ?2, webhook_hmac_key = ?3 WHERE name = ?1",
                (name, until, sealed),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            record_note(conn, note.as_ref())
        })
        .await
    }
}

impl SessionProxies for Store {
    fn proxy(&self, session: &SessionName) -> Result<Option<Redacted>, StoreError> {
        Ok(self
            .session_network(session)?
            .and_then(|network| network.proxy))
    }
}

#[async_trait]
impl SessionStore for Store {
    async fn put(&self, record: &SessionRecord) -> Result<(), StoreError> {
        let name = record.name.as_str().to_owned();
        let config = record.config.clone();
        let status = status_text(record.status)?;
        self.write_settings(move |conn| {
            conn.execute(
                "INSERT INTO sessions (name, config, status) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(name) DO UPDATE SET config = excluded.config, status = excluded.status",
                (name, config, status),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn get(&self, name: &SessionName) -> Result<Option<SessionRecord>, StoreError> {
        let name = name.as_str().to_owned();
        let columns = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT name, config, status FROM sessions WHERE name = ?1",
                        [name],
                        record_columns,
                    )
                    .optional()?)
            })
            .await?;
        Ok(columns.map(record_from).transpose()?)
    }

    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError> {
        let rows = self
            .read(|conn| {
                let mut statement =
                    conn.prepare("SELECT name, config, status FROM sessions ORDER BY name")?;
                let rows = statement
                    .query_map([], record_columns)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(record_from)
            .collect::<Result<_, Error>>()?)
    }

    async fn set_status(
        &self,
        name: &SessionName,
        status: SessionStatus,
    ) -> Result<(), StoreError> {
        let name = name.as_str().to_owned();
        let status = status_text(status)?;
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE sessions SET status = ?2 WHERE name = ?1",
                (name, status),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn set_state(
        &self,
        name: &SessionName,
        status: SessionStatus,
        me: Option<&Me>,
        reason: Option<FailureReason>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let status = status_text(status)?;
        let me = me
            .map(|me| {
                let plain = json!({"id": me.id.as_str(), "pushName": me.push_name.expose()});
                self.seal_secret(ME_COLUMN, name.as_str(), plain.to_string().as_bytes())
            })
            .transpose()?;
        let reason = reason
            .map(|reason| {
                let plain = serde_json::to_vec(&reason).map_err(Error::from)?;
                self.seal_secret(REASON_COLUMN, name.as_str(), &plain)
            })
            .transpose()?;
        let prepared = self.prepare_commit(name, &[], events, now)?;
        let text = name.as_str().to_owned();
        let inserted = self
            .write(move |conn| {
                let changed = conn.execute(
                    "UPDATE sessions SET status = ?2, me = ?3, reason = ?4 WHERE name = ?1",
                    (text, status, me, reason),
                )?;
                if changed == 0 {
                    return Err(Error::NoSuchSession);
                }
                prepared
                    .write_keys(conn)
                    .map(|inserted| (prepared.stamp(), inserted))
            })
            .await?;
        self.record_inserted(inserted.0, &inserted.1);
        Ok(())
    }

    async fn set_config(&self, name: &SessionName, config: &str) -> Result<(), StoreError> {
        let name = name.as_str().to_owned();
        let config = config.to_owned();
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE sessions SET config = ?2 WHERE name = ?1",
                (name, config),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn set_me(&self, name: &SessionName, me: Option<&Me>) -> Result<(), StoreError> {
        let sealed = me
            .map(|me| {
                let plain = json!({"id": me.id.as_str(), "pushName": me.push_name.expose()});
                self.seal_secret(ME_COLUMN, name.as_str(), plain.to_string().as_bytes())
            })
            .transpose()?;
        self.set_identity_column("me", name, sealed).await
    }

    async fn set_reason(
        &self,
        name: &SessionName,
        reason: Option<FailureReason>,
    ) -> Result<(), StoreError> {
        let sealed = reason
            .map(|reason| {
                let plain = serde_json::to_vec(&reason).map_err(Error::from)?;
                self.seal_secret(REASON_COLUMN, name.as_str(), &plain)
            })
            .transpose()?;
        self.set_identity_column("reason", name, sealed).await
    }

    async fn identity(
        &self,
        name: &SessionName,
    ) -> Result<(Option<Me>, Option<FailureReason>), StoreError> {
        let owned = name.as_str().to_owned();
        let row: Option<(Option<Vec<u8>>, Option<Vec<u8>>)> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT me, reason FROM sessions WHERE name = ?1",
                        [owned],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?)
            })
            .await?;
        let Some((me, reason)) = row else {
            return Ok((None, None));
        };
        let me = me
            .map(|sealed| {
                let plain = self.open_secret(ME_COLUMN, name.as_str(), &sealed)?;
                let value: Value = serde_json::from_slice(&plain)?;
                let id = value["id"].as_str().ok_or(Error::Tampered)?;
                let push_name = value["pushName"].as_str().ok_or(Error::Tampered)?;
                Ok::<_, Error>(Me {
                    id: ChatId::try_from(id)?,
                    push_name: Redacted::new(push_name.to_owned()),
                })
            })
            .transpose()?;
        let reason = reason
            .map(|sealed| {
                let plain = self.open_secret(REASON_COLUMN, name.as_str(), &sealed)?;
                Ok::<_, Error>(serde_json::from_slice(&plain)?)
            })
            .transpose()?;
        Ok((me, reason))
    }

    async fn delete(&self, name: &SessionName) -> Result<(), StoreError> {
        self.purge_session(name, None).await?;
        Ok(())
    }
}
