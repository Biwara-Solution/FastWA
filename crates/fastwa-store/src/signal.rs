use async_trait::async_trait;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{SignalState, StateOp, StoreError};
use rusqlite::{Connection, OptionalExtension};
use zeroize::Zeroizing;

use crate::{Error, Store};

pub(crate) const VALUE_COLUMN: &str = "signal_state.value";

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
                 AND substr(key, 1, length(?3)) = ?3",
                (session, kind, prefix),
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
                     AND substr(key, 1, length(?3)) = ?3 ORDER BY key",
                )?;
                let rows = statement
                    .query_map((owned_session, owned_kind, owned_prefix), |row| {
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

    pub(crate) fn cache_after_write(&self, session: &str, ops: Vec<StateOp>) {
        let mut cache = self.signal_cache();
        for op in ops {
            match op {
                StateOp::Put { kind, key, value } => {
                    cache.insert(&row_id(session, kind, &key), value);
                }
                StateOp::Delete { kind, key } => cache.remove(&row_id(session, kind, &key)),
                StateOp::DeletePrefix { kind, prefix } => {
                    cache.remove_prefix(&row_id(session, kind, &prefix));
                }
            }
        }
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
        if let Some(hit) = self.signal_cache().get(&id) {
            return Ok(Some(hit));
        }
        let generation = self.signal_generation();
        let found = self
            .read_state(session.as_str(), kind, key)
            .await?
            .map(|plain| plain.to_vec());
        if let Some(value) = &found
            && generation == self.signal_generation()
        {
            self.signal_cache().insert(&id, value.clone());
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
        self.write(move |conn| write_ops(conn, &name, &sealed))
            .await?;
        self.bump_signal_generation();
        self.cache_after_write(session.as_str(), ops);
        Ok(())
    }

    async fn clear(&self, session: &SessionName) -> Result<(), StoreError> {
        let name = session.as_str().to_owned();
        self.write(move |conn| {
            conn.execute("DELETE FROM signal_state WHERE session = ?1", [name])?;
            Ok(())
        })
        .await?;
        self.bump_signal_generation();
        self.signal_cache()
            .remove_prefix(&format!("{}\0", session.as_str()));
        Ok(())
    }
}
