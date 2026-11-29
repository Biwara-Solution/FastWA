use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::{SessionName, SessionStatus};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::audit::{AuditNote, record_note};
use crate::crypto::{MasterKey, decrypt, encrypt};
use crate::sessions::{HMAC_COLUMN, PROXY_COLUMN, network_columns, status_text};
use crate::signal::{VALUE_COLUMN, clear_cache, row_id};
use crate::{Error, Store};

const BUNDLE_CONTEXT: &[u8] = b"fastwa.session_move";
const HOLD_PREFIX: &str = "export_hold:";

#[derive(Serialize, Deserialize)]
struct SignalRow {
    kind: String,
    key: String,
    value: String,
}

impl Zeroize for SignalRow {
    fn zeroize(&mut self) {
        self.kind.zeroize();
        self.key.zeroize();
        self.value.zeroize();
    }
}

impl Drop for SignalRow {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
pub struct SessionBundle {
    name: SessionName,
    config: String,
    proxy: Option<String>,
    webhook_url: Option<String>,
    webhook_hmac_key: Option<String>,
    signal: Vec<SignalRow>,
}

impl Zeroize for SessionBundle {
    fn zeroize(&mut self) {
        self.config.zeroize();
        self.proxy.zeroize();
        self.webhook_url.zeroize();
        self.webhook_hmac_key.zeroize();
        self.signal.zeroize();
    }
}

impl Drop for SessionBundle {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for SessionBundle {}

impl SessionBundle {
    #[must_use]
    pub fn name(&self) -> &SessionName {
        &self.name
    }

    #[must_use]
    pub fn webhook_url(&self) -> Option<&str> {
        self.webhook_url.as_deref()
    }
}

fn hold_key(name: &SessionName) -> String {
    format!("{HOLD_PREFIX}{}", name.as_str())
}

impl Store {
    pub async fn export_session(
        &self,
        name: &SessionName,
        transfer_key: &MasterKey,
    ) -> Result<Vec<u8>, Error> {
        let owned = name.as_str().to_owned();
        let (config, network, rows) = self
            .read(move |conn| {
                let config: String = conn
                    .query_row(
                        "SELECT config FROM sessions WHERE name = ?1",
                        [&owned],
                        |row| row.get(0),
                    )
                    .map_err(|error| match error {
                        rusqlite::Error::QueryReturnedNoRows => Error::NoSuchSession,
                        other => Error::Sqlite(other),
                    })?;
                let network = network_columns(conn, &owned)?;
                let mut statement = conn.prepare(
                    "SELECT kind, key, value FROM signal_state WHERE session = ?1 \
                     ORDER BY kind, key",
                )?;
                let rows: Vec<(String, String, Vec<u8>)> = statement
                    .query_map([&owned], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok((config, network, rows))
            })
            .await?;
        let network = self.network_from(name, network)?.unwrap_or_default();
        let signal = rows
            .into_iter()
            .map(|(kind, key, sealed)| {
                let plain =
                    self.open_secret(VALUE_COLUMN, &row_id(name.as_str(), &kind, &key), &sealed)?;
                Ok(SignalRow {
                    kind,
                    key,
                    value: STANDARD.encode(plain.as_slice()),
                })
            })
            .collect::<Result<_, Error>>()?;
        let bundle = SessionBundle {
            name: name.clone(),
            config,
            proxy: network.proxy.map(|secret| secret.expose().to_owned()),
            webhook_url: network.webhook_url,
            webhook_hmac_key: network
                .webhook_hmac_key
                .map(|secret| secret.expose().to_owned()),
            signal,
        };
        let plain = Zeroizing::new(serde_json::to_vec(&bundle)?);
        encrypt(transfer_key.0.as_slice(), BUNDLE_CONTEXT, &plain)
    }

    pub fn open_session_bundle(
        sealed: &[u8],
        transfer_key: &MasterKey,
    ) -> Result<SessionBundle, Error> {
        let plain = decrypt(transfer_key.0.as_slice(), BUNDLE_CONTEXT, sealed)?;
        Ok(serde_json::from_slice(&plain)?)
    }

    pub async fn import_session(&self, bundle: SessionBundle) -> Result<(), Error> {
        self.import_session_noted(bundle, None).await
    }

    pub async fn import_session_noted(
        &self,
        mut bundle: SessionBundle,
        note: Option<AuditNote>,
    ) -> Result<(), Error> {
        let name = bundle.name.as_str().to_owned();
        let seal = |column: &str, value: Option<&String>| {
            value
                .map(|text| self.seal_secret(column, &name, text.as_bytes()))
                .transpose()
        };
        let proxy = seal(PROXY_COLUMN, bundle.proxy.as_ref())?;
        let hmac_key = seal(HMAC_COLUMN, bundle.webhook_hmac_key.as_ref())?;
        let signal = std::mem::take(&mut bundle.signal)
            .into_iter()
            .map(|mut row| {
                let plain =
                    Zeroizing::new(STANDARD.decode(&row.value).map_err(|_| Error::Tampered)?);
                let sealed =
                    self.seal_secret(VALUE_COLUMN, &row_id(&name, &row.kind, &row.key), &plain)?;
                Ok((
                    std::mem::take(&mut row.kind),
                    std::mem::take(&mut row.key),
                    sealed,
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let status = status_text(SessionStatus::Stopped)?;
        let config = std::mem::take(&mut bundle.config);
        let webhook_url = bundle.webhook_url.take();
        let cache = Arc::clone(&self.signal_cache);
        let imported = name.clone();
        self.writer
            .write_then(
                move |conn| {
                    conn.execute(
                        "INSERT INTO sessions (name, config, status, proxy, webhook_url, webhook_hmac_key) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![name, config, status, proxy, webhook_url, hmac_key],
                    )?;
                    for (kind, key, sealed) in signal {
                        conn.execute(
                            "INSERT INTO signal_state (session, kind, key, value) VALUES (?1, ?2, ?3, ?4)",
                            params![name, kind, key, sealed],
                        )?;
                    }
                    record_note(conn, note.as_ref())
                },
                move || clear_cache(&cache, &imported),
            )
            .await?;
        Ok(())
    }

    pub async fn hold_session(&self, name: &SessionName) -> Result<(), Error> {
        self.hold_session_noted(name, None).await
    }

    pub async fn hold_session_noted(
        &self,
        name: &SessionName,
        note: Option<AuditNote>,
    ) -> Result<(), Error> {
        let key = hold_key(name);
        self.write(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, x'01')",
                [key],
            )?;
            record_note(conn, note.as_ref())
        })
        .await
    }

    pub async fn mark_export_returned(&self, name: &SessionName) -> Result<(), Error> {
        let key = hold_key(name);
        self.write(move |conn| {
            conn.execute("UPDATE meta SET value = x'02' WHERE key = ?1", [key])?;
            Ok(())
        })
        .await
    }

    pub async fn export_returned(&self, name: &SessionName) -> Result<bool, Error> {
        let key = hold_key(name);
        let returned: i64 = self
            .read(move |conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM meta WHERE key = ?1 AND value = x'02'",
                    [key],
                    |row| row.get(0),
                )?)
            })
            .await?;
        Ok(returned > 0)
    }

    pub async fn release_session(&self, name: &SessionName) -> Result<bool, Error> {
        self.release_session_noted(name, None).await
    }

    pub async fn release_session_noted(
        &self,
        name: &SessionName,
        note: Option<AuditNote>,
    ) -> Result<bool, Error> {
        let key = hold_key(name);
        self.write(move |conn| {
            let released = conn.execute("DELETE FROM meta WHERE key = ?1", [key])? > 0;
            record_note(conn, note.as_ref())?;
            Ok(released)
        })
        .await
    }

    pub async fn confirm_export(
        &self,
        name: &SessionName,
        note: Option<AuditNote>,
    ) -> Result<(), Error> {
        let key = hold_key(name);
        let text = name.as_str().to_owned();
        let cache = Arc::clone(&self.signal_cache);
        let cleared = text.clone();
        self.writer
            .write_then(
                move |conn| {
                    conn.execute("DELETE FROM signal_state WHERE session = ?1", [&text])?;
                    conn.execute("DELETE FROM recent_messages WHERE session = ?1", [&text])?;
                    conn.execute("DELETE FROM sessions WHERE name = ?1", [&text])?;
                    conn.execute("DELETE FROM meta WHERE key = ?1", [key])?;
                    record_note(conn, note.as_ref())
                },
                move || clear_cache(&cache, &cleared),
            )
            .await
    }

    pub async fn is_session_held(&self, name: &SessionName) -> Result<bool, Error> {
        let key = hold_key(name);
        let held: i64 = self
            .read(move |conn| {
                Ok(
                    conn.query_row("SELECT COUNT(*) FROM meta WHERE key = ?1", [key], |row| {
                        row.get(0)
                    })?,
                )
            })
            .await?;
        Ok(held > 0)
    }
}
