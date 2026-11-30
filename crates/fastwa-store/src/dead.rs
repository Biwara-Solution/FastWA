use std::sync::Arc;

use fastwa_core::domain::SessionName;
use fastwa_core::port::UnixMillis;

use rusqlite::Connection;

use crate::audit::{AuditNote, record_note};
use crate::outbox::ROW_OVERHEAD;
use crate::statements::DEAD_BEFORE;
use crate::{Error, Store};

const REPLAY_CHUNK: u64 = 1_000;

type DeadColumns = (
    i64,
    String,
    String,
    String,
    i64,
    i64,
    i64,
    Option<i64>,
    Option<String>,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadLetter {
    pub id: u64,
    pub session: SessionName,
    pub event: String,
    pub event_id: String,
    pub attempts: u32,
    pub enqueued_at: u64,
    pub dead_at: u64,
    pub last_status: Option<u16>,
    pub last_failure: Option<String>,
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Store {
    pub async fn dead_letters(
        &self,
        session: Option<&SessionName>,
        limit: usize,
    ) -> Result<Vec<DeadLetter>, Error> {
        let session = session.map(|name| name.as_str().to_owned());
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows: Vec<DeadColumns> = self
            .read(move |reader| {
                let mut statement = reader.prepare(
                    "SELECT seq, session, event, event_id, attempts, enqueued_at_ms, dead_at_ms, \
                     last_status, last_failure FROM dead_letters \
                     WHERE ?1 IS NULL OR session = ?1 ORDER BY seq LIMIT ?2",
                )?;
                let rows = statement
                    .query_map((session, limit), |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                            row.get(8)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        rows.into_iter()
            .map(
                |(
                    id,
                    session,
                    event,
                    event_id,
                    attempts,
                    enqueued_at,
                    dead_at,
                    status,
                    failure,
                )| {
                    Ok(DeadLetter {
                        id: unsigned(id),
                        session: SessionName::try_from(session)?,
                        event,
                        event_id,
                        attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
                        enqueued_at: unsigned(enqueued_at),
                        dead_at: unsigned(dead_at),
                        last_status: status.and_then(|code| u16::try_from(code).ok()),
                        last_failure: failure,
                    })
                },
            )
            .collect()
    }

    pub async fn discard_dead_letters_noted(
        &self,
        session: Option<SessionName>,
        ids: Option<Vec<u64>>,
        note: Option<AuditNote>,
    ) -> Result<u64, Error> {
        let session = session.map(|name| name.as_str().to_owned());
        let wanted = ids.map(|ids| serde_json::to_string(&ids)).transpose()?;
        let mut discarded = 0;
        let mut first = true;
        loop {
            let (session, wanted) = (session.clone(), wanted.clone());
            let note = if first { note.clone() } else { None };
            first = false;
            let chunk = self
                .write(move |conn| {
                    record_note(conn, note.as_ref())?;
                    Ok(conn.execute(
                        "DELETE FROM dead_letters WHERE seq IN (SELECT seq FROM dead_letters                          WHERE (?1 IS NULL OR session = ?1)                          AND (?2 IS NULL OR seq IN (SELECT value FROM json_each(?2))) LIMIT ?3)",
                        (session, wanted, signed(REPLAY_CHUNK)),
                    )? as u64)
                })
                .await?;
            discarded += chunk;
            if chunk < REPLAY_CHUNK {
                return Ok(discarded);
            }
        }
    }

    pub async fn expire_dead_letters(&self, before: UnixMillis) -> Result<u64, Error> {
        let mut removed = 0;
        loop {
            let chunk = self
                .write(move |conn| {
                    Ok(conn
                        .prepare_cached(DEAD_BEFORE)?
                        .execute((signed(before), signed(REPLAY_CHUNK)))?
                        as u64)
                })
                .await?;
            removed += chunk;
            if chunk < REPLAY_CHUNK {
                return Ok(removed);
            }
        }
    }

    pub async fn record_delivery_failure(
        &self,
        id: u64,
        status: Option<u16>,
        kind: &str,
    ) -> Result<(), Error> {
        let kind = kind.to_owned();
        self.write(move |conn| {
            conn.execute(
                "UPDATE outbox SET last_status = ?2, last_failure = ?3 WHERE seq = ?1",
                (signed(id), status.map(i64::from), kind),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn replay_dead_letters(
        &self,
        session: Option<SessionName>,
        ids: Option<Vec<u64>>,
        now: UnixMillis,
    ) -> Result<u64, Error> {
        self.replay_dead_letters_noted(session, ids, now, None)
            .await
    }

    pub async fn replay_dead_letters_noted(
        &self,
        session: Option<SessionName>,
        ids: Option<Vec<u64>>,
        now: UnixMillis,
        note: Option<AuditNote>,
    ) -> Result<u64, Error> {
        let session = session.map(|name| name.as_str().to_owned());
        let wanted = ids.map(|ids| serde_json::to_string(&ids)).transpose()?;
        let mut replayed = 0;
        let mut after = 0_i64;
        loop {
            let (session, wanted) = (session.clone(), wanted.clone());
            let note = if after == 0 { note.clone() } else { None };
            let pending = Arc::clone(&self.outbox_pending);
            let chunk = self
                .writer
                .write_applied(
                    move |conn| {
                        record_note(conn, note.as_ref())?;
                        replay_chunk(conn, after, session, wanted, signed(now))
                    },
                    move |chunk| {
                        pending.add(signed(now), chunk.queued);
                        pending.add_bytes(chunk.bytes);
                    },
                )
                .await?;
            replayed += chunk.removed;
            after = chunk.last;
            if chunk.seen < REPLAY_CHUNK {
                return Ok(replayed);
            }
        }
    }
}

struct Replayed {
    seen: u64,
    last: i64,
    removed: u64,
    queued: u64,
    bytes: u64,
}

fn replay_chunk(
    conn: &Connection,
    after: i64,
    session: Option<String>,
    wanted: Option<String>,
    now: i64,
) -> Result<Replayed, Error> {
    let held: Vec<i64> = conn
        .prepare_cached(
            "SELECT seq FROM dead_letters \
             WHERE seq > ?1 AND (?2 IS NULL OR session = ?2) \
             AND (?3 IS NULL OR seq IN (SELECT value FROM json_each(?3))) \
             ORDER BY seq LIMIT ?4",
        )?
        .query_map((after, session, wanted, signed(REPLAY_CHUNK)), |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let Some(last) = held.last().copied() else {
        return Ok(Replayed {
            seen: 0,
            last: after,
            removed: 0,
            queued: 0,
            bytes: 0,
        });
    };
    let chunk = serde_json::to_string(&held)?;
    let lengths: Vec<i64> = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO outbox \
             (seq, session, chat, event, event_id, body, attempts, due_at_ms, enqueued_at_ms) \
             SELECT seq, session, chat, event, event_id, body, 0, ?2, ?2 \
             FROM dead_letters WHERE seq IN (SELECT value FROM json_each(?1)) \
             RETURNING length(body)",
        )?
        .query_map((&chunk, now), |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let removed = conn.execute(
        "DELETE FROM dead_letters WHERE seq IN (SELECT value FROM json_each(?1))",
        [&chunk],
    )?;
    let queued = lengths.len() as u64;
    Ok(Replayed {
        seen: held.len() as u64,
        last,
        removed: removed as u64,
        queued,
        bytes: lengths.into_iter().map(unsigned).sum::<u64>() + queued * ROW_OVERHEAD,
    })
}
