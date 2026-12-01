use async_trait::async_trait;
use fastwa_core::domain::{MessageId, SessionName};
use fastwa_core::port::{
    Idempotency, Redacted, Reservation, SendKey, SendRecord, SendState, StoreError, UnixMillis,
};
use rusqlite::{Connection, OptionalExtension, Row};

use crate::statements::{SEND_STATUS, SENDS_BEFORE};
use crate::{Error, Store};

const REQUEST_COLUMN: &str = "sends.request";
const SWEEP_CHUNK: i64 = 5_000;

type Columns = (String, String, String, Option<u16>, i64);
type PendingRow = (String, String, Columns, Option<Vec<u8>>);

fn row_id(key: &SendKey) -> String {
    format!("{}\n{}\n{}", key.key_id, key.session, key.key)
}

fn state_text(state: &SendState) -> (&'static str, Option<u16>) {
    match state {
        SendState::Pending => ("pending", None),
        SendState::Sent => ("sent", None),
        SendState::Failed { code } => ("failed", Some(*code)),
        SendState::Unknown => ("unknown", None),
    }
}

fn record_from(columns: Columns, request: Option<Redacted>) -> Result<SendRecord, Error> {
    let (session, message_id, state, code, created_at) = columns;
    let state = match (state.as_str(), code) {
        ("pending", _) => SendState::Pending,
        ("sent", _) => SendState::Sent,
        ("failed", Some(code)) => SendState::Failed { code },
        ("unknown", _) => SendState::Unknown,
        _ => return Err(Error::StoreCorrupt("send state is unreadable".into())),
    };
    Ok(SendRecord {
        session: SessionName::try_from(session)?,
        message_id: MessageId::try_from(message_id)?,
        state,
        created_at: UnixMillis::try_from(created_at).unwrap_or_default(),
        request,
    })
}

fn columns_at(row: &Row<'_>, first: usize) -> rusqlite::Result<Columns> {
    Ok((
        row.get(first)?,
        row.get(first + 1)?,
        row.get(first + 2)?,
        row.get(first + 3)?,
        row.get(first + 4)?,
    ))
}

fn columns(conn: &Connection, key: &SendKey) -> Result<Option<Columns>, Error> {
    Ok(conn
        .query_row(
            "SELECT session, message_id, state, code, created_at_ms FROM sends \
             WHERE key_id = ?1 AND session = ?2 AND key = ?3",
            (&key.key_id, key.session.as_str(), &key.key),
            |row| columns_at(row, 0),
        )
        .optional()?)
}

#[async_trait]
impl Idempotency for Store {
    async fn begin(
        &self,
        key: &SendKey,
        message_id: &MessageId,
        request: Option<&Redacted>,
        now: UnixMillis,
    ) -> Result<Reservation, StoreError> {
        let sealed = request
            .map(|text| self.seal_secret(REQUEST_COLUMN, &row_id(key), text.expose().as_bytes()))
            .transpose()?;
        let key = key.clone();
        let message_id = message_id.as_str().to_owned();
        let created_at = i64::try_from(now).unwrap_or(i64::MAX);
        let reservation = self
            .write(move |conn| {
                let inserted = conn.execute(
                    "INSERT OR IGNORE INTO sends \
                     (key_id, session, key, message_id, state, created_at_ms, request) \
                     VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6)",
                    (
                        &key.key_id,
                        key.session.as_str(),
                        &key.key,
                        message_id,
                        created_at,
                        sealed,
                    ),
                )?;
                if inserted == 1 {
                    return Ok(Reservation::Fresh);
                }
                let existing = columns(conn, &key)?
                    .ok_or_else(|| Error::StoreCorrupt("send row vanished".into()))?;
                Ok(Reservation::Existing(record_from(existing, None)?))
            })
            .await?;
        Ok(reservation)
    }

    async fn finish(&self, key: &SendKey, state: SendState) -> Result<(), StoreError> {
        let key = key.clone();
        let (text, code) = state_text(&state);
        self.write(move |conn| {
            conn.execute(
                "UPDATE sends SET state = ?4, code = ?5, request = NULL \
                 WHERE key_id = ?1 AND session = ?2 AND key = ?3",
                (&key.key_id, key.session.as_str(), &key.key, text, code),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn get(&self, key_id: &str, key: &str) -> Result<Option<SendRecord>, StoreError> {
        let (key_id, key) = (key_id.to_owned(), key.to_owned());
        let found = self
            .read(move |conn| {
                Ok(conn
                    .prepare_cached(SEND_STATUS)?
                    .query_row((key_id, key), |row| columns_at(row, 0))
                    .optional()?)
            })
            .await?;
        Ok(found.map(|found| record_from(found, None)).transpose()?)
    }

    async fn pending(&self) -> Result<Vec<(SendKey, SendRecord)>, StoreError> {
        let rows: Vec<PendingRow> = self
            .read(|conn| {
                let mut statement = conn.prepare(
                    "SELECT key_id, key, session, message_id, state, code, created_at_ms, request \
                     FROM sends WHERE state = 'pending' ORDER BY created_at_ms",
                )?;
                let rows = statement
                    .query_map([], |row| {
                        Ok((row.get(0)?, row.get(1)?, columns_at(row, 2)?, row.get(7)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        let mut pending = Vec::with_capacity(rows.len());
        for (key_id, key, found, sealed) in rows {
            let record = record_from(found, None)?;
            let send_key = SendKey {
                key_id,
                session: record.session.clone(),
                key,
            };
            let request = sealed
                .map(|bytes| {
                    let plain = self.open_secret(REQUEST_COLUMN, &row_id(&send_key), &bytes)?;
                    String::from_utf8(plain.to_vec())
                        .map(Redacted::new)
                        .map_err(|_| Error::Tampered)
                })
                .transpose()?;
            pending.push((send_key, SendRecord { request, ..record }));
        }
        Ok(pending)
    }

    async fn sweep(&self, created_before: UnixMillis) -> Result<u64, StoreError> {
        let cutoff = i64::try_from(created_before).unwrap_or(i64::MAX);
        let mut removed = 0;
        loop {
            let chunk = self
                .write(move |conn| {
                    Ok(conn
                        .prepare_cached(SENDS_BEFORE)?
                        .execute((cutoff, SWEEP_CHUNK))? as u64)
                })
                .await?;
            removed += chunk;
            if chunk < SWEEP_CHUNK as u64 {
                break;
            }
        }
        Ok(removed)
    }
}
