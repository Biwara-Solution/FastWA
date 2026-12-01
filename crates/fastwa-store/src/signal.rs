use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{SignalState, StateOp, StoreError};
use rusqlite::{Connection, OptionalExtension};
use zeroize::Zeroizing;

use crate::cache::ByteLru;
use crate::{Error, Store};

pub(crate) const VALUE_COLUMN: &str = "signal_state.value";
const CACHED_KINDS: [&str; 8] = [
    "session",
    "identity",
    "sender_key",
    "signed_prekey",
    "device_list",
    "lid",
    "pn_lid",
    "sync_key",
];
const KEY_END: &str = "\u{10FFFF}";

pub(crate) type SharedCache = Arc<Mutex<ByteLru>>;

pub(crate) fn lock_cache(cache: &SharedCache) -> MutexGuard<'_, ByteLru> {
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn update_cache(cache: &SharedCache, session: &str, ops: Vec<StateOp>) {
    if ops.is_empty() {
        return;
    }
    let mut cache = lock_cache(cache);
    cache.bump(session);
    for op in ops {
        match op {
            StateOp::Put { kind, key, value } => {
                let id = row_id(session, kind, &key);
                if CACHED_KINDS.contains(&kind) {
                    cache.insert(&id, value);
                } else {
                    cache.remove(&id);
                }
            }
            StateOp::Delete { kind, key } => cache.remove(&row_id(session, kind, &key)),
            StateOp::DeletePrefix { kind, prefix } => {
                cache.remove_prefix(&row_id(session, kind, &prefix));
            }
        }
    }
}

pub(crate) fn clear_cache(cache: &SharedCache, session: &str) {
    let mut cache = lock_cache(cache);
    cache.bump(session);
    cache.remove_prefix(&format!("{session}\0"));
}

pub(crate) enum SealedOp {
    Put {
        kind: &'static str,
        key: String,
        sealed: Vec<u8>,
    },
    Delete {
        kind: &'static str,
        key: String,
    },
    DeletePrefix {
        kind: &'static str,
        prefix: String,
    },
}

pub(crate) fn row_id(session: &str, kind: &str, key: &str) -> String {
    format!("{session}\0{kind}\0{key}")
}

pub(crate) fn write_ops(conn: &Connection, session: &str, ops: &[SealedOp]) -> Result<(), Error> {
    for op in ops {
        match op {
            SealedOp::Put { kind, key, sealed } => conn.execute(
                "INSERT INTO signal_state (session, kind, key, value) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(session, kind, key) DO UPDATE SET value = excluded.value",
                (session, kind, key, sealed),
            )?,
            SealedOp::Delete { kind, key } => conn.execute(
                "DELETE FROM signal_state WHERE session = ?1 AND kind = ?2 AND key = ?3",
                (session, kind, key),
            )?,
            SealedOp::DeletePrefix { kind, prefix } => conn.execute(
                "DELETE FROM signal_state WHERE session = ?1 AND kind = ?2 \
                 AND key >= ?3 AND key < ?3 || ?4",
                (session, kind, prefix, KEY_END),
            )?,
        };
    }
    Ok(())
}

impl Store {
    pub(crate) fn seal_ops(&self, session: &str, ops: &[StateOp]) -> Result<Vec<SealedOp>, Error> {
        ops.iter()
            .map(|op| {
                Ok(match op {
                    StateOp::Put { kind, key, value } => SealedOp::Put {
                        kind,
                        key: key.clone(),
                        sealed: self.seal_secret(
                            VALUE_COLUMN,
                            &row_id(session, kind, key),
                            value,
                        )?,
                    },
                    StateOp::Delete { kind, key } => SealedOp::Delete {
                        kind,
                        key: key.clone(),
                    },
                    StateOp::DeletePrefix { kind, prefix } => SealedOp::DeletePrefix {
                        kind,
                        prefix: prefix.clone(),
                    },
                })
            })
            .collect()
    }

    async fn read_state(
        &self,
        session: &str,
        kind: &str,
        key: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let (owned_session, owned_kind, owned_key) =
            (session.to_owned(), kind.to_owned(), key.to_owned());
        let sealed: Option<Vec<u8>> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT value FROM signal_state \
                         WHERE session = ?1 AND kind = ?2 AND key = ?3",
                        (owned_session, owned_kind, owned_key),
                        |row| row.get(0),
                    )
                    .optional()?)
            })
            .await?;
        sealed
            .map(|bytes| self.open_secret(VALUE_COLUMN, &row_id(session, kind, key), &bytes))
            .transpose()
    }

    async fn read_states(
        &self,
        session: &str,
        kind: &str,
        prefix: &str,
    ) -> Result<Vec<(String, Vec<u8>)>, Error> {
        let (owned_session, owned_kind, owned_prefix) =
            (session.to_owned(), kind.to_owned(), prefix.to_owned());
        let rows: Vec<(String, Vec<u8>)> = self
            .read(move |reader| {
                let mut statement = reader.prepare(
                    "SELECT key, value FROM signal_state WHERE session = ?1 AND kind = ?2 \
                     AND key >= ?3 AND key < ?3 || ?4 ORDER BY key",
                )?;
                let rows = statement
                    .query_map((owned_session, owned_kind, owned_prefix, KEY_END), |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        rows.into_iter()
            .map(|(key, sealed)| {
                let plain =
                    self.open_secret(VALUE_COLUMN, &row_id(session, kind, &key), &sealed)?;
                Ok((key, plain.to_vec()))
            })
            .collect()
    }

    pub(crate) fn cache_updater(
        &self,
        session: &str,
        ops: Vec<StateOp>,
    ) -> impl FnOnce() + Send + 'static {
        let (cache, session) = (Arc::clone(&self.signal_cache), session.to_owned());
        move || update_cache(&cache, &session, ops)
    }
}

#[async_trait]
impl SignalState for Store {
    async fn get(
        &self,
        session: &SessionName,
        kind: &'static str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let id = row_id(session.as_str(), kind, key);
        let generation = {
            let mut cache = self.signal_cache();
            if let Some(hit) = cache.get(&id) {
                return Ok(Some(hit));
            }
            cache.generation(session.as_str())
        };
        let found = self
            .read_state(session.as_str(), kind, key)
            .await?
            .map(|plain| plain.to_vec());
        if let Some(value) = &found {
            self.signal_cache()
                .insert_if_current(generation, &id, value.clone());
        }
        Ok(found)
    }

    async fn list(
        &self,
        session: &SessionName,
        kind: &'static str,
        prefix: &str,
    ) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        Ok(self.read_states(session.as_str(), kind, prefix).await?)
    }

    async fn apply(&self, session: &SessionName, ops: Vec<StateOp>) -> Result<(), StoreError> {
        let sealed = self.seal_ops(session.as_str(), &ops)?;
        let name = session.as_str().to_owned();
        let after = self.cache_updater(session.as_str(), ops);
        self.writer
            .write_then(move |conn| write_ops(conn, &name, &sealed), after)
            .await?;
        Ok(())
    }

    async fn clear(&self, session: &SessionName) -> Result<(), StoreError> {
        let name = session.as_str().to_owned();
        let cache = Arc::clone(&self.signal_cache);
        let cleared = name.clone();
        self.writer
            .write_then(
                move |conn| {
                    conn.execute("DELETE FROM signal_state WHERE session = ?1", [name])?;
                    Ok(())
                },
                move || clear_cache(&cache, &cleared),
            )
            .await?;
        Ok(())
    }
}
