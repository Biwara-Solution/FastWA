use async_trait::async_trait;
use fastwa_core::domain::MessageId;
use fastwa_core::port::{
    Idempotency, Redacted, Reservation, SendRecord, SendState, StoreError, UnixMillis,
};
use rusqlite::{Connection, OptionalExtension};

use crate::{Error, Store};

const REQUEST_COLUMN: &str = "sends.request";

type Columns = (String, String, Option<u16>, i64);
type PendingRow = (String, Columns, Option<Vec<u8>>);

fn state_text(state: &SendState) -> (&'static str, Option<u16>) {
    match state {
        SendState::Pending => ("pending", None),
        SendState::Sent => ("sent", None),
        SendState::Failed { code } => ("failed", Some(*code)),
        SendState::Unknown => ("unknown", None),
    }
}

fn record_from(columns: Columns, request: Option<Redacted>) -> Result<SendRecord, Error> {
    let (message_id, state, code, created_at) = columns;
    let state = match (state.as_str(), code) {
        ("pending", _) => SendState::Pending,
        ("sent", _) => SendState::Sent,
        ("failed", Some(code)) => SendState::Failed { code },
        ("unknown", _) => SendState::Unknown,
        _ => return Err(Error::StoreCorrupt("send state is unreadable".into())),
    };
    Ok(SendRecord {
        message_id: MessageId::try_from(message_id)?,
        state,
        created_at: UnixMillis::try_from(created_at).unwrap_or_default(),
        request,
    })
}

fn columns(conn: &Connection, key: &str) -> Result<Option<Columns>, Error> {
    Ok(conn
        .query_row(
            "SELECT message_id, state, code, created_at FROM sends WHERE key = ?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?)
}

#[async_trait]
impl Idempotency for Store {
    async fn begin(
        &self,
        key: &str,
        message_id: &MessageId,
        request: Option<&Redacted>,
        now: UnixMillis,
    ) -> Result<Reservation, StoreError> {
        let sealed = request
            .map(|text| self.seal_secret(REQUEST_COLUMN, key, text.expose().as_bytes()))
            .transpose()?;
        let key = key.to_owned();
        let message_id = message_id.as_str().to_owned();
        let created_at = i64::try_from(now).unwrap_or(i64::MAX);
        let reservation = self
            .write(move |conn| {
                let inserted = conn.execute(
                    "INSERT OR IGNORE INTO sends (key, message_id, state, created_at, request) \
                     VALUES (?1, ?2, 'pending', ?3, ?4)",
                    (&key, message_id, created_at, sealed),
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

    async fn finish(&self, key: &str, state: SendState) -> Result<(), StoreError> {
        let key = key.to_owned();
        let (text, code) = state_text(&state);
        self.write(move |conn| {
            conn.execute(
                "UPDATE sends SET state = ?2, code = ?3, request = NULL WHERE key = ?1",
                (key, text, code),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<SendRecord>, StoreError> {
        let key = key.to_owned();
        let found = self.read(move |conn| columns(conn, &key)).await?;
        Ok(found.map(|found| record_from(found, None)).transpose()?)
    }

    async fn pending(&self) -> Result<Vec<(String, SendRecord)>, StoreError> {
        let rows: Vec<PendingRow> = self
            .read(|conn| {
                let mut statement = conn.prepare(
                    "SELECT key, message_id, state, code, created_at, request FROM sends \
                     WHERE state = 'pending' ORDER BY created_at",
                )?;
                let rows = statement
                    .query_map([], |row| {
                        Ok((
                            row.get(0)?,
                            (row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?),
                            row.get(5)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        let mut pending = Vec::with_capacity(rows.len());
        for (key, found, sealed) in rows {
            let request = sealed
                .map(|bytes| {
                    let plain = self.open_secret(REQUEST_COLUMN, &key, &bytes)?;
                    String::from_utf8(plain.to_vec())
                        .map(Redacted::new)
                        .map_err(|_| Error::Tampered)
                })
                .transpose()?;
            pending.push((key, record_from(found, request)?));
        }
        Ok(pending)
    }

    async fn sweep(&self, created_before: UnixMillis) -> Result<u64, StoreError> {
        let cutoff = i64::try_from(created_before).unwrap_or(i64::MAX);
        let removed = self
            .write(move |conn| {
                Ok(conn.execute("DELETE FROM sends WHERE created_at < ?1", [cutoff])? as u64)
            })
            .await?;
        Ok(removed)
    }
}
