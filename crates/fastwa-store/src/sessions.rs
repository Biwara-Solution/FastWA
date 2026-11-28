use async_trait::async_trait;
use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::port::{
    FailureReason, Me, Redacted, SessionProxies, SessionRecord, SessionStore, StoreError,
};
use rusqlite::{OptionalExtension, Row};
use serde_json::{Value, json};

use crate::keys::now_secs;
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
type NetworkColumns = (
    Option<Vec<u8>>,
    Option<String>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<i64>,
);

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
        self.write(move |conn| {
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
        let row: Option<NetworkColumns> = self
            .reader()
            .query_row(
                "SELECT proxy, webhook_url, webhook_hmac_key, webhook_hmac_previous, \
                 webhook_hmac_previous_until FROM sessions WHERE name = ?1",
                [name.as_str()],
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
            .optional()?;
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
                previous.filter(|_| previous_until.is_some_and(|until| until > now_secs())),
            )?,
        }))
    }

    pub async fn rotate_webhook_key(
        &self,
        name: &SessionName,
        key: &Redacted,
        overlap_secs: u64,
    ) -> Result<(), Error> {
        let sealed = self.seal_secret(HMAC_COLUMN, name.as_str(), key.expose().as_bytes())?;
        let until = now_secs().saturating_add(i64::try_from(overlap_secs).unwrap_or(i64::MAX));
        let name = name.as_str().to_owned();
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE sessions SET webhook_hmac_previous = webhook_hmac_key, \
                 webhook_hmac_previous_until = ?2, webhook_hmac_key = ?3 WHERE name = ?1",
                (name, until, sealed),
            )?;
            if changed == 0 {
                return Err(Error::NoSuchSession);
            }
            Ok(())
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
        self.write(move |conn| {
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
        let columns = self
            .reader()
            .query_row(
                "SELECT name, config, status FROM sessions WHERE name = ?1",
                [name.as_str()],
                record_columns,
            )
            .optional()
            .map_err(Error::from)?;
        Ok(columns.map(record_from).transpose()?)
    }

    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError> {
        let rows = {
            let conn = self.reader();
            let mut statement = conn
                .prepare("SELECT name, config, status FROM sessions ORDER BY name")
                .map_err(Error::from)?;
            statement
                .query_map([], record_columns)
                .map_err(Error::from)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Error::from)?
        };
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
        let row: Option<(Option<Vec<u8>>, Option<Vec<u8>>)> = self
            .reader()
            .query_row(
                "SELECT me, reason FROM sessions WHERE name = ?1",
                [name.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Error::from)?;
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
        let name = name.as_str().to_owned();
        self.write(move |conn| {
            conn.execute("DELETE FROM recent_messages WHERE session = ?1", [&name])?;
            conn.execute("DELETE FROM sessions WHERE name = ?1", [name])?;
            Ok(())
        })
        .await?;
        Ok(())
    }
}
