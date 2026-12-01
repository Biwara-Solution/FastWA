use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{
    Outbox, OutboxEntry, OutboxEvent, OutboxQueue, RecentMessage, Redacted, StateOp, StoreError,
    UnixMillis,
};
use rusqlite::{Connection, OptionalExtension};

use crate::recent::insert_recent;
use crate::signal::{SealedOp, write_ops};
use crate::statements::{OUTBOX_DELIVERED_BEFORE, OUTBOX_DUE, OUTBOX_OLDEST_DELIVERED};
use crate::{Error, OutboxStats, Store};

const BODY_COLUMN: &str = "outbox.body";
const CHAT_LABEL: &str = "outbox.chat";
pub(crate) const ROW_OVERHEAD: u64 = 256;
const COMPACT_CHUNK: i64 = 5_000;

type EntryColumns = (i64, String, String, String, Vec<u8>, i64, i64, i64);

struct SealedEvent {
    session: String,
    chat: Option<Vec<u8>>,
    event: String,
    key: String,
    sealed_body: Vec<u8>,
    held: bool,
}

pub(crate) struct PendingOutbox {
    held: Mutex<BTreeMap<i64, u64>>,
    bytes: AtomicU64,
}

pub(crate) type PendingSnapshot = (BTreeMap<i64, u64>, u64);

impl PendingOutbox {
    pub(crate) fn replace(&self, snapshot: PendingSnapshot) {
        *self.held() = snapshot.0;
        self.bytes.store(snapshot.1, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(conn: &Connection) -> Result<PendingSnapshot, Error> {
        let mut statement = conn.prepare(
            "SELECT enqueued_at_ms, COUNT(*) FROM outbox WHERE delivered_at_ms IS NULL \
             GROUP BY enqueued_at_ms",
        )?;
        let held = statement
            .query_map([], |row| Ok((row.get(0)?, unsigned(row.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?;
        let bytes: i64 = conn.query_row(
            "SELECT COALESCE(SUM(length(body)), 0) + COUNT(*) * ?1 FROM outbox",
            [signed(ROW_OVERHEAD)],
            |row| row.get(0),
        )?;
        Ok((held, unsigned(bytes)))
    }

    pub(crate) fn load(conn: &Connection) -> Result<Self, Error> {
        let (held, bytes) = Self::snapshot(conn)?;
        Ok(Self {
            held: Mutex::new(held),
            bytes: AtomicU64::new(bytes),
        })
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn add_bytes(&self, bytes: u64) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn remove_bytes(&self, bytes: u64) {
        let mut held = self.bytes.load(Ordering::Relaxed);
        while let Err(current) = self.bytes.compare_exchange_weak(
            held,
            held.saturating_sub(bytes),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            held = current;
        }
    }

    fn held(&self) -> MutexGuard<'_, BTreeMap<i64, u64>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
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

impl Store {
    pub(crate) fn record_inserted(&self, at: i64, inserted: &Inserted) {
        self.outbox_pending
            .add(at, u64::try_from(inserted.keys.len()).unwrap_or_default());
        self.outbox_pending.add_bytes(inserted.bytes);
    }
}

impl PreparedCommit {
    pub(crate) fn stamp(&self) -> i64 {
        self.now
    }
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

pub(crate) struct Inserted {
    keys: Vec<String>,
    bytes: u64,
}

impl PreparedCommit {
    pub fn write(&self, conn: &Connection) -> Result<usize, Error> {
        self.write_keys(conn).map(|inserted| inserted.keys.len())
    }

    pub(crate) fn write_keys(&self, conn: &Connection) -> Result<Inserted, Error> {
        write_ops(conn, &self.session, &self.ops)?;
        self.insert_events(conn)
    }

    fn insert_events(&self, conn: &Connection) -> Result<Inserted, Error> {
        let mut inserted = Inserted {
            keys: Vec::new(),
            bytes: 0,
        };
        for event in &self.events {
            let changed = conn.execute(
                "INSERT OR IGNORE INTO outbox \
                 (session, chat, event, event_id, body, due_at_ms, held, enqueued_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                (
                    &event.session,
                    &event.chat,
                    &event.event,
                    &event.key,
                    &event.sealed_body,
                    self.now,
                    i64::from(event.held),
                    self.now,
                ),
            )?;
            if changed > 0 {
                inserted.keys.push(event.key.clone());
                inserted.bytes += event.sealed_body.len() as u64 + ROW_OVERHEAD;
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
                    chat: event
                        .chat
                        .map(|chat| self.keyed_hash(CHAT_LABEL, chat.as_str()))
                        .transpose()?,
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
                    "UPDATE outbox SET held = 0, due_at_ms = ?1 \
                     WHERE held = 1 AND enqueued_at_ms <= ?2 AND delivered_at_ms IS NULL",
                    (signed(now), signed(held_before)),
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
        let after = self.cache_updater(session.as_str(), ops);
        let pending = Arc::clone(&self.outbox_pending);
        self.writer
            .write_applied(
                move |conn| prepared.write_keys(conn),
                move |inserted| {
                    after();
                    pending.add(at, u64::try_from(inserted.keys.len()).unwrap_or_default());
                    pending.add_bytes(inserted.bytes);
                },
            )
            .await?;
        Ok(())
    }

    async fn commit_held(
        &self,
        session: &SessionName,
        ops: Vec<StateOp>,
        events: Vec<(OutboxEvent, bool)>,
        recent: Vec<(ChatId, RecentMessage)>,
        now: UnixMillis,
    ) -> Result<Vec<String>, StoreError> {
        let prepared = self.prepare_held_commit(session, &ops, events, now)?;
        let recent = self.seal_recent(session, &recent)?;
        let at = prepared.now;
        let after = self.cache_updater(session.as_str(), ops);
        let pending = Arc::clone(&self.outbox_pending);
        let inserted = self
            .writer
            .write_applied(
                move |conn| {
                    let inserted = prepared.write_keys(conn)?;
                    insert_recent(conn, &prepared.session, &recent)?;
                    Ok(inserted)
                },
                move |inserted| {
                    after();
                    pending.add(at, u64::try_from(inserted.keys.len()).unwrap_or_default());
                    pending.add_bytes(inserted.bytes);
                },
            )
            .await?;
        Ok(inserted.keys)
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
        let grown = sealed.len() as u64;
        let pending = Arc::clone(&self.outbox_pending);
        self.writer
            .write_applied(
                move |conn| {
                    let old: Option<i64> = conn
                        .query_row(
                            "SELECT length(body) FROM outbox \
                         WHERE session = ?1 AND event_id = ?2 AND held = 1 \
                         AND delivered_at_ms IS NULL",
                            (&session, &key),
                            |row| row.get(0),
                        )
                        .optional()?;
                    conn.execute(
                        "UPDATE outbox SET body = ?3, due_at_ms = ?4, held = 0 \
                     WHERE session = ?1 AND event_id = ?2 AND held = 1 AND delivered_at_ms IS NULL",
                        (session, key, sealed, signed(now)),
                    )?;
                    Ok(old.map(unsigned))
                },
                move |replaced| {
                    if let Some(old) = replaced {
                        pending.remove_bytes(*old);
                        pending.add_bytes(grown);
                    }
                },
            )
            .await?;
        Ok(())
    }
}

#[async_trait]
impl OutboxQueue for Store {
    async fn due_excluding(
        &self,
        now: UnixMillis,
        per_session: usize,
        limit: usize,
        in_flight: &[u64],
    ) -> Result<Vec<OutboxEntry>, StoreError> {
        Ok(self.due_for(now, per_session, limit, in_flight).await?)
    }

    async fn delivered(&self, id: u64, now: UnixMillis) -> Result<(), StoreError> {
        let pending = Arc::clone(&self.outbox_pending);
        self.writer
            .write_applied(
                move |conn| {
                let length: Option<i64> = conn
                    .query_row(
                        "SELECT length(body) FROM outbox WHERE seq = ?1 AND delivered_at_ms IS NULL",
                        [signed(id)],
                        |row| row.get(0),
                    )
                    .optional()?;
                let enqueued_at = conn
                    .query_row(
                        "UPDATE outbox SET body = x'', delivered_at_ms = ?2 \
                         WHERE seq = ?1 AND delivered_at_ms IS NULL RETURNING enqueued_at_ms",
                        (signed(id), signed(now)),
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?;
                Ok(enqueued_at.map(|at| (at, length.map_or(0, unsigned))))
                },
                move |settled| {
                    if let Some((enqueued_at, length)) = settled {
                        pending.remove(*enqueued_at);
                        pending.remove_bytes(*length);
                    }
                },
            )
            .await?;
        Ok(())
    }

    async fn retry_at(&self, id: u64, at: UnixMillis) -> Result<(), StoreError> {
        self.write(move |conn| {
            conn.execute(
                "UPDATE outbox SET attempts = attempts + 1, due_at_ms = ?2 WHERE seq = ?1",
                (signed(id), signed(at)),
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn dead_letter(&self, id: u64) -> Result<(), StoreError> {
        let pending = Arc::clone(&self.outbox_pending);
        let moved_total = Arc::clone(&self.dead_letters_moved);
        self.writer
            .write_applied(
                move |conn| {
                let seq = signed(id);
                let removed: Option<(Option<i64>, i64, i64)> = conn
                    .query_row(
                        "SELECT delivered_at_ms, enqueued_at_ms, length(body) FROM outbox WHERE seq = ?1",
                        [seq],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?;
                let moved = conn.execute(
                    "INSERT OR IGNORE INTO dead_letters \
                     (seq, session, chat, event, event_id, body, attempts, enqueued_at_ms, dead_at_ms, \
                      last_status, last_failure) \
                     SELECT seq, session, chat, event, event_id, body, attempts, enqueued_at_ms, \
                     CAST(unixepoch('subsec') * 1000 AS INTEGER), last_status, last_failure \
                     FROM outbox WHERE seq = ?1",
                    [seq],
                )?;
                conn.execute("DELETE FROM outbox WHERE seq = ?1", [seq])?;
                Ok((moved, removed))
                },
                move |(moved, removed)| {
                    if let Some((delivered_at, enqueued_at, length)) = removed {
                        if delivered_at.is_none() {
                            pending.remove(*enqueued_at);
                        }
                        pending.remove_bytes(unsigned(*length) + ROW_OVERHEAD);
                    }
                    moved_total.fetch_add(u64::try_from(*moved).unwrap_or_default(), Ordering::Relaxed);
                },
            )
            .await?;
        Ok(())
    }

    async fn compact(
        &self,
        delivered_before: UnixMillis,
        cap_bytes: u64,
    ) -> Result<u64, StoreError> {
        let before = signed(delivered_before);
        let mut removed = 0;
        loop {
            let pending = Arc::clone(&self.outbox_pending);
            let (rows, _) = self
                .writer
                .write_applied(
                    move |conn| {
                        delete_chunk(conn, OUTBOX_DELIVERED_BEFORE, (before, COMPACT_CHUNK))
                    },
                    move |(_, bytes)| pending.remove_bytes(*bytes),
                )
                .await?;
            removed += rows;
            if rows < COMPACT_CHUNK as u64 {
                break;
            }
        }
        while self.outbox_pending.bytes() > cap_bytes {
            let excess = self.outbox_pending.bytes() - cap_bytes;
            let rows = i64::try_from(excess / ROW_OVERHEAD + 1)
                .unwrap_or(COMPACT_CHUNK)
                .min(COMPACT_CHUNK);
            let pending = Arc::clone(&self.outbox_pending);
            let (dropped, _) = self
                .writer
                .write_applied(
                    move |conn| delete_chunk(conn, OUTBOX_OLDEST_DELIVERED, [rows]),
                    move |(_, bytes)| pending.remove_bytes(*bytes),
                )
                .await?;
            removed += dropped;
            if dropped == 0 {
                break;
            }
        }
        removed += self.expire_dead_letters(delivered_before).await?;
        if removed > 0 {
            self.write(|conn| {
                let _ = conn.execute_batch("PRAGMA incremental_vacuum(4000)");
                Ok(())
            })
            .await?;
        }
        Ok(removed)
    }
}

fn delete_chunk(
    conn: &Connection,
    statement: &str,
    params: impl rusqlite::Params,
) -> Result<(u64, u64), Error> {
    let lengths: Vec<i64> = conn
        .prepare_cached(statement)?
        .query_map(params, |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let rows = lengths.len() as u64;
    let bytes = lengths.into_iter().map(unsigned).sum::<u64>() + rows * ROW_OVERHEAD;
    Ok((rows, bytes))
}

impl Store {
    pub async fn due_for(
        &self,
        now: UnixMillis,
        per_session: usize,
        limit: usize,
        in_flight: &[u64],
    ) -> Result<Vec<OutboxEntry>, Error> {
        let in_flight = serde_json::to_string(in_flight)?;
        let rows: Vec<EntryColumns> = self
            .read(move |reader| {
                let mut statement = reader.prepare_cached(OUTBOX_DUE)?;
                let rows = statement
                    .query_map(
                        (
                            signed(now),
                            i64::try_from(per_session).unwrap_or(i64::MAX),
                            i64::try_from(limit).unwrap_or(i64::MAX),
                            in_flight,
                        ),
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
        let mut entries = Vec::with_capacity(rows.len());
        for columns in rows {
            let id = unsigned(columns.0);
            match self.entry_from(columns) {
                Ok(entry) => entries.push(entry),
                Err(error @ (Error::Sealed | Error::CryptoFailed)) => return Err(error),
                Err(error) => {
                    tracing::error!(seq = id, %error, "an outbox row cannot be decoded; it moves to the dead letters");
                    self.outbox_undecodable.fetch_add(1, Ordering::Relaxed);
                    OutboxQueue::dead_letter(self, id)
                        .await
                        .map_err(|failure| {
                            Error::StoreCorrupt(format!(
                                "an undecodable row cannot move: {failure}"
                            ))
                        })?;
                }
            }
        }
        Ok(entries)
    }
}
