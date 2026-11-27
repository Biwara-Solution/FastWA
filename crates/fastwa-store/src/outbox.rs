use std::sync::atomic::Ordering;

use async_trait::async_trait;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{
    Outbox, OutboxEntry, OutboxEvent, Redacted, StateOp, StoreError, UnixMillis,
};
use rusqlite::Connection;

use crate::signal::{SealedOp, write_ops};
use crate::{Error, Store};

const BODY_COLUMN: &str = "outbox.body";
const ROW_OVERHEAD: i64 = 256;

type EntryColumns = (i64, String, String, String, String, Vec<u8>, i64, i64, i64);

struct SealedEvent {
    session: String,
    chat: String,
    event: String,
    key: String,
    sealed_body: Vec<u8>,
}

pub struct PreparedCommit {
    session: String,
    ops: Vec<SealedOp>,
    events: Vec<SealedEvent>,
    now: i64,
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn body_row_id(session: &str, key: &str) -> String {
    format!("{session}\0{key}")
}

impl PreparedCommit {
    pub fn write(&self, conn: &Connection) -> Result<(), Error> {
        write_ops(conn, &self.session, &self.ops)?;
        for event in &self.events {
            conn.execute(
                "INSERT OR IGNORE INTO outbox \
                 (session, chat, event, event_id, body, due_at, enqueued_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                (
                    &event.session,
                    &event.chat,
                    &event.event,
                    &event.key,
                    &event.sealed_body,
                    self.now,
                ),
            )?;
        }
        Ok(())
    }
}

impl Store {
    pub fn prepare_commit(
        &self,
        session: &SessionName,
        ops: &[StateOp],
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<PreparedCommit, Error> {
        let events = events
            .into_iter()
            .map(|event| {
                let sealed_body = self.seal_secret(
                    BODY_COLUMN,
                    &body_row_id(event.session.as_str(), &event.key),
                    event.body.expose().as_bytes(),
                )?;
                Ok(SealedEvent {
                    session: event.session.as_str().to_owned(),
                    chat: event
                        .chat
                        .map_or_else(String::new, |chat| chat.as_str().to_owned()),
                    event: event.event,
                    key: event.key,
                    sealed_body,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(PreparedCommit {
            session: session.as_str().to_owned(),
            ops: self.seal_ops(session.as_str(), ops)?,
            events,
            now: signed(now),
        })
    }

    fn entry_from(&self, columns: EntryColumns) -> Result<OutboxEntry, Error> {
        let (id, session, chat, event, key, sealed, attempts, due_at, enqueued_at) = columns;
        let body = self.open_secret(BODY_COLUMN, &body_row_id(&session, &key), &sealed)?;
        let body = String::from_utf8(body.to_vec())
            .map_err(|_| Error::StoreCorrupt("outbox body is not text".into()))?;
        Ok(OutboxEntry {
            id: unsigned(id),
            event: OutboxEvent {
                session: SessionName::try_from(session)?,
                chat: if chat.is_empty() {
                    None
                } else {
                    Some(ChatId::try_from(chat)?)
                },
                event,
                key,
                body: Redacted::new(body),
            },
            attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
            due_at: unsigned(due_at),
            enqueued_at: unsigned(enqueued_at),
        })
    }
}

#[async_trait]
impl Outbox for Store {
    async fn commit(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<OutboxEvent>,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let prepared = self.prepare_commit(session, &ops, events, now)?;
        self.write(move |conn| prepared.write(conn)).await?;
        if !ops.is_empty() {
            self.bump_signal_generation();
            self.cache_after_write(session.as_str(), ops);
        }
        Ok(())
    }

    async fn due(
        &self,
        now: UnixMillis,
        per_session: usize,
    ) -> Result<Vec<OutboxEntry>, StoreError> {
        let rows: Vec<EntryColumns> = {
            let reader = self.reader();
            let mut statement = reader.prepare(
                "SELECT seq, session, chat, event, event_id, body, attempts, due_at, enqueued_at \
                 FROM (SELECT o.*, ROW_NUMBER() OVER (PARTITION BY session ORDER BY seq) AS place \
                       FROM outbox o \
                       WHERE delivered_at IS NULL AND due_at <= ?1 \
                         AND seq = (SELECT MIN(seq) FROM outbox \
                                    WHERE session = o.session AND chat = o.chat \
                                      AND delivered_at IS NULL)) \
                 WHERE place <= ?2 ORDER BY seq",
            ).map_err(Error::from)?;
            statement
                .query_map(
                    (signed(now), i64::try_from(per_session).unwrap_or(i64::MAX)),
                    |row| {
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
                    },
                )
                .map_err(Error::from)?
                .collect::<rusqlite::Result<_>>()
                .map_err(Error::from)?
        };
        Ok(rows
            .into_iter()
            .map(|columns| self.entry_from(columns))
            .collect::<Result<_, Error>>()?)
    }

    async fn delivered(&self, id: u64, now: UnixMillis) -> Result<(), StoreError> {
        self.write(move |conn| {
            conn.execute(
                "UPDATE outbox SET body = x'', delivered_at = ?2 WHERE seq = ?1",
                (signed(id), signed(now)),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn retry_at(&self, id: u64, at: UnixMillis) -> Result<(), StoreError> {
        self.write(move |conn| {
            conn.execute(
                "UPDATE outbox SET attempts = attempts + 1, due_at = ?2 WHERE seq = ?1",
                (signed(id), signed(at)),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn dead_letter(&self, id: u64) -> Result<(), StoreError> {
        let moved = self
            .write(move |conn| {
                let seq = signed(id);
                let moved = conn.execute(
                    "INSERT OR IGNORE INTO dead_letters \
                     (seq, session, chat, event, event_id, body, attempts, enqueued_at) \
                     SELECT seq, session, chat, event, event_id, body, attempts, enqueued_at \
                     FROM outbox WHERE seq = ?1",
                    [seq],
                )?;
                conn.execute("DELETE FROM outbox WHERE seq = ?1", [seq])?;
                Ok(moved)
            })
            .await?;
        self.dead_letters_moved
            .fetch_add(u64::try_from(moved).unwrap_or_default(), Ordering::Relaxed);
        Ok(())
    }

    async fn compact(
        &self,
        delivered_before: UnixMillis,
        cap_bytes: u64,
    ) -> Result<u64, StoreError> {
        let before = signed(delivered_before);
        let cap = signed(cap_bytes);
        let removed = self
            .write(move |conn| {
                let mut removed = conn.execute(
                    "DELETE FROM outbox WHERE delivered_at IS NOT NULL AND delivered_at < ?1",
                    [before],
                )?;
                let size: i64 = conn.query_row(
                    "SELECT COALESCE(SUM(length(body)), 0) + COUNT(*) * ?1 FROM outbox",
                    [ROW_OVERHEAD],
                    |row| row.get(0),
                )?;
                if size > cap {
                    removed += conn.execute(
                        "DELETE FROM outbox WHERE seq IN (SELECT seq FROM outbox \
                         WHERE delivered_at IS NOT NULL ORDER BY seq LIMIT ?1)",
                        [(size - cap) / ROW_OVERHEAD + 1],
                    )?;
                }
                Ok(removed)
            })
            .await?;
        Ok(u64::try_from(removed).unwrap_or_default())
    }
}
