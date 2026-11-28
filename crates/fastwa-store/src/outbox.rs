use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{
    Outbox, OutboxEntry, OutboxEvent, Redacted, StateOp, StoreError, UnixMillis,
};
use rusqlite::{Connection, OptionalExtension};

use crate::signal::{SealedOp, write_ops};
use crate::{Error, OutboxStats, Store};

const BODY_COLUMN: &str = "outbox.body";
const CHAT_LABEL: &str = "outbox.chat";
const ROW_OVERHEAD: i64 = 256;
const HELD: i64 = i64::MAX;

type EntryColumns = (i64, String, String, String, Vec<u8>, i64, i64, i64);

struct SealedEvent {
    session: String,
    chat: Vec<u8>,
    event: String,
    key: String,
    sealed_body: Vec<u8>,
    held: bool,
}

pub(crate) struct PendingOutbox(Mutex<BTreeMap<i64, u64>>);

impl PendingOutbox {
    pub(crate) fn load(conn: &Connection) -> Result<Self, Error> {
        let mut statement = conn.prepare(
            "SELECT enqueued_at, COUNT(*) FROM outbox WHERE delivered_at IS NULL \
             GROUP BY enqueued_at",
        )?;
        let held = statement
            .query_map([], |row| Ok((row.get(0)?, unsigned(row.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self(Mutex::new(held)))
    }

    fn held(&self) -> MutexGuard<'_, BTreeMap<i64, u64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, enqueued_at: i64, rows: u64) {
        if rows > 0 {
            *self.held().entry(enqueued_at).or_default() += rows;
        }
    }

    pub(crate) fn remove(&self, enqueued_at: i64) {
        let mut held = self.held();
        if let Some(rows) = held.get_mut(&enqueued_at) {
            *rows -= 1;
            if *rows == 0 {
                held.remove(&enqueued_at);
            }
        }
    }

    pub(crate) fn stats(&self) -> OutboxStats {
        let held = self.held();
        OutboxStats {
            pending: held.values().sum(),
            oldest_pending_at: held.keys().next().map(|at| unsigned(*at)),
        }
    }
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
    pub fn write(&self, conn: &Connection) -> Result<usize, Error> {
        self.write_keys(conn).map(|keys| keys.len())
    }

    fn write_keys(&self, conn: &Connection) -> Result<Vec<String>, Error> {
        write_ops(conn, &self.session, &self.ops)?;
        self.insert_events(conn)
    }

    fn insert_events(&self, conn: &Connection) -> Result<Vec<String>, Error> {
        let mut inserted = Vec::new();
        for event in &self.events {
            let changed = conn.execute(
                "INSERT OR IGNORE INTO outbox \
                 (session, chat, event, event_id, body, due_at, enqueued_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                (
                    &event.session,
                    &event.chat,
                    &event.event,
                    &event.key,
                    &event.sealed_body,
                    if event.held { HELD } else { self.now },
                    self.now,
                ),
            )?;
            if changed > 0 {
                inserted.push(event.key.clone());
            }
        }
        Ok(inserted)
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
        let events = events.into_iter().map(|event| (event, false)).collect();
        self.prepare_held_commit(session, ops, events, now)
    }

    fn prepare_held_commit(
        &self,
        session: &SessionName,
        ops: &[StateOp],
        events: Vec<(OutboxEvent, bool)>,
        now: UnixMillis,
    ) -> Result<PreparedCommit, Error> {
        let events = events
            .into_iter()
            .map(|(event, held)| {
                let sealed_body = self.seal_secret(
                    BODY_COLUMN,
                    &body_row_id(event.session.as_str(), &event.key),
                    event.body.expose().as_bytes(),
                )?;
                Ok(SealedEvent {
                    session: event.session.as_str().to_owned(),
                    chat: event.chat.map_or_else(
                        || Ok(Vec::new()),
                        |chat| self.keyed_hash(CHAT_LABEL, chat.as_str()),
                    )?,
                    event: event.event,
                    key: event.key,
                    sealed_body,
                    held,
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

    pub async fn release_held(
        &self,
        now: UnixMillis,
        held_before: UnixMillis,
    ) -> Result<u64, Error> {
        let released = self
            .write(move |conn| {
                Ok(conn.execute(
                    "UPDATE outbox SET due_at = ?1 \
                     WHERE due_at = ?2 AND enqueued_at <= ?3 AND delivered_at IS NULL",
                    (signed(now), HELD, signed(held_before)),
                )?)
            })
            .await?;
        Ok(u64::try_from(released).unwrap_or_default())
    }

    fn entry_from(&self, columns: EntryColumns) -> Result<OutboxEntry, Error> {
        let (id, session, event, key, sealed, attempts, due_at, enqueued_at) = columns;
        let body = self.open_secret(BODY_COLUMN, &body_row_id(&session, &key), &sealed)?;
        let body = String::from_utf8(body.to_vec())
            .map_err(|_| Error::StoreCorrupt("outbox body is not text".into()))?;
        Ok(OutboxEntry {
            id: unsigned(id),
            event: OutboxEvent {
                session: SessionName::try_from(session)?,
                chat: None,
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
        let at = prepared.now;
        let inserted = self.write(move |conn| prepared.write(conn)).await?;
        self.outbox_pending
            .add(at, u64::try_from(inserted).unwrap_or_default());
        if !ops.is_empty() {
            self.bump_signal_generation();
            self.cache_after_write(session.as_str(), ops);
        }
        Ok(())
    }

    async fn commit_held(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<(OutboxEvent, bool)>,
        now: UnixMillis,
    ) -> Result<Vec<String>, StoreError> {
        let prepared = self.prepare_held_commit(session, &ops, events, now)?;
        let at = prepared.now;
        let inserted = self.write(move |conn| prepared.write_keys(conn)).await?;
        self.outbox_pending
            .add(at, u64::try_from(inserted.len()).unwrap_or_default());
        if !ops.is_empty() {
            self.bump_signal_generation();
            self.cache_after_write(session.as_str(), ops);
        }
        Ok(inserted)
    }

    async fn release(
        &self,
        session: &SessionName,
        key: &str,
        body: Redacted,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let sealed = self.seal_secret(
            BODY_COLUMN,
            &body_row_id(session.as_str(), key),
            body.expose().as_bytes(),
        )?;
        let (session, key) = (session.as_str().to_owned(), key.to_owned());
        self.write(move |conn| {
            conn.execute(
                "UPDATE outbox SET body = ?3, due_at = ?4 \
                 WHERE session = ?1 AND event_id = ?2 AND due_at = ?5 AND delivered_at IS NULL",
                (session, key, sealed, signed(now), HELD),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn due(
        &self,
        now: UnixMillis,
        per_session: usize,
    ) -> Result<Vec<OutboxEntry>, StoreError> {
        let rows: Vec<EntryColumns> = self
            .read(move |reader| {
                let mut statement = reader.prepare(
                    "SELECT seq, session, event, event_id, body, attempts, due_at, enqueued_at \
                 FROM (SELECT o.*, ROW_NUMBER() OVER (PARTITION BY session ORDER BY seq) AS place \
                       FROM outbox o \
                       WHERE delivered_at IS NULL AND due_at <= ?1 \
                         AND seq = (SELECT MIN(seq) FROM outbox \
                                    WHERE session = o.session AND chat = o.chat \
                                      AND delivered_at IS NULL)) \
                 WHERE place <= ?2 ORDER BY seq",
                )?;
                let rows = statement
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
                            ))
                        },
                    )?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|columns| self.entry_from(columns))
            .collect::<Result<_, Error>>()?)
    }

    async fn delivered(&self, id: u64, now: UnixMillis) -> Result<(), StoreError> {
        let enqueued_at = self
            .write(move |conn| {
                Ok(conn
                    .query_row(
                        "UPDATE outbox SET body = x'', delivered_at = ?2 \
                         WHERE seq = ?1 AND delivered_at IS NULL RETURNING enqueued_at",
                        (signed(id), signed(now)),
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?)
            })
            .await?;
        if let Some(enqueued_at) = enqueued_at {
            self.outbox_pending.remove(enqueued_at);
        }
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
        let (moved, was_pending) = self
            .write(move |conn| {
                let seq = signed(id);
                let was_pending: Option<i64> = conn
                    .query_row(
                        "SELECT enqueued_at FROM outbox WHERE seq = ?1 AND delivered_at IS NULL",
                        [seq],
                        |row| row.get(0),
                    )
                    .optional()?;
                let moved = conn.execute(
                    "INSERT OR IGNORE INTO dead_letters \
                     (seq, session, chat, event, event_id, body, attempts, enqueued_at) \
                     SELECT seq, session, chat, event, event_id, body, attempts, enqueued_at \
                     FROM outbox WHERE seq = ?1",
                    [seq],
                )?;
                conn.execute("DELETE FROM outbox WHERE seq = ?1", [seq])?;
                Ok((moved, was_pending))
            })
            .await?;
        if let Some(enqueued_at) = was_pending {
            self.outbox_pending.remove(enqueued_at);
        }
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
