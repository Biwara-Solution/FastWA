use std::sync::atomic::Ordering;

use async_trait::async_trait;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{MessageStore, RecentMessage, StoreError};
use rusqlite::{Connection, OptionalExtension};

use crate::statements::{
    CONTRACT_RECENT, RECENT_BEFORE, RECENT_BEFORE_CURRENT, RECENT_BEFORE_EXPANDING,
};
use crate::{Error, Store};

const CHAT_LABEL: &str = "recent_messages.chat";
const SWEEP_CHUNK: i64 = 5_000;
const EXPANDED_AT: &str = "recent_expanded_at_ms";
const EXPANDED_FOR_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;

pub(crate) type SealedRecent = (Vec<u8>, String, bool, i64);

fn seconds(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn contract_if_empty(conn: &Connection) -> Result<(), Error> {
    let expanding: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'recent_messages_v2'",
        [],
        |row| row.get(0),
    )?;
    if expanding == 0 {
        return Ok(());
    }
    let held: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM recent_messages)", [], |row| {
        row.get(0)
    })?;
    if !held {
        conn.execute_batch(CONTRACT_RECENT)?;
    }
    Ok(())
}

pub(crate) fn is_contracted(conn: &Connection) -> Result<bool, Error> {
    let expanding: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'recent_messages_v2'",
        [],
        |row| row.get(0),
    )?;
    Ok(expanding == 0)
}

impl Store {
    pub(crate) fn seal_recent(
        &self,
        rows: &[(ChatId, RecentMessage)],
    ) -> Result<Vec<SealedRecent>, Error> {
        rows.iter()
            .map(|(chat, message)| {
                Ok((
                    self.keyed_hash(CHAT_LABEL, chat.as_str())?,
                    message.id.as_str().to_owned(),
                    message.from_me,
                    seconds(message.at_secs),
                ))
            })
            .collect()
    }

    pub(crate) fn recent_contracted(&self) -> bool {
        self.recent_contracted.load(Ordering::Relaxed)
    }

    pub async fn contract_recent_if_due(&self, now_ms: u64) -> Result<bool, Error> {
        if self.recent_contracted() {
            return Ok(false);
        }
        let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
        let flag = std::sync::Arc::clone(&self.recent_contracted);
        self.writer
            .write_then(
                move |conn| {
                    let since: Option<Vec<u8>> = conn
                        .query_row(
                            "SELECT value FROM meta WHERE key = ?1",
                            [EXPANDED_AT],
                            |row| row.get(0),
                        )
                        .optional()?;
                    let since = since
                        .and_then(|bytes| String::from_utf8(bytes).ok())
                        .and_then(|text| text.parse::<i64>().ok());
                    let due =
                        since.is_some_and(|since| now.saturating_sub(since) >= EXPANDED_FOR_MILLIS);
                    if due {
                        conn.execute_batch(CONTRACT_RECENT)?;
                    }
                    Ok(due)
                },
                || {},
            )
            .await
            .inspect(|&due| {
                if due {
                    flag.store(true, Ordering::Relaxed);
                }
            })
    }
}

pub(crate) fn insert_recent(
    conn: &Connection,
    session: &str,
    rows: &[SealedRecent],
    contracted: bool,
) -> Result<(), Error> {
    if contracted {
        let mut current = conn.prepare_cached(
            "INSERT OR REPLACE INTO recent_messages (session, chat, id, from_me, at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (chat, id, from_me, at) in rows {
            current.execute((session, chat, id, from_me, at.saturating_mul(1000)))?;
        }
        return Ok(());
    }
    let mut legacy = conn.prepare_cached(
        "INSERT OR REPLACE INTO recent_messages (session, chat, id, from_me, at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut expanding = conn.prepare_cached(
        "INSERT OR REPLACE INTO recent_messages_v2 (session, chat, id, from_me, at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (chat, id, from_me, at) in rows {
        legacy.execute((session, chat, id, from_me, at))?;
        expanding.execute((session, chat, id, from_me, at.saturating_mul(1000)))?;
    }
    Ok(())
}

#[async_trait]
impl MessageStore for Store {
    async fn record(
        &self,
        session: &SessionName,
        chat: &ChatId,
        message: &RecentMessage,
    ) -> Result<(), StoreError> {
        let rows = self.seal_recent(&[(chat.clone(), message.clone())])?;
        let (session, contracted) = (session.as_str().to_owned(), self.recent_contracted());
        self.write(move |conn| insert_recent(conn, &session, &rows, contracted))
            .await?;
        Ok(())
    }

    async fn recent(
        &self,
        session: &SessionName,
        chat: &ChatId,
        limit: usize,
    ) -> Result<Vec<RecentMessage>, StoreError> {
        let chat_hash = self.keyed_hash(CHAT_LABEL, chat.as_str())?;
        let session = session.as_str().to_owned();
        let limit = seconds(limit as u64);
        let contracted = self.recent_contracted();
        let rows: Vec<(String, bool, i64)> = self
            .read(move |conn| {
                let sql = if contracted {
                    "SELECT id, from_me, at_ms / 1000 FROM recent_messages \
                     WHERE session = ?1 AND chat = ?2 ORDER BY at_ms DESC, id DESC LIMIT ?3"
                } else {
                    "SELECT id, from_me, at FROM recent_messages \
                     WHERE session = ?1 AND chat = ?2 ORDER BY at DESC, id DESC LIMIT ?3"
                };
                let mut statement = conn.prepare_cached(sql)?;
                let rows = statement
                    .query_map((session, chat_hash, limit), |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        rows.into_iter()
            .map(|(id, from_me, at)| {
                Ok(RecentMessage {
                    id: MessageId::try_from(id).map_err(Error::from)?,
                    from_me,
                    at_secs: u64::try_from(at).unwrap_or_default(),
                })
            })
            .collect::<Result<_, Error>>()
            .map_err(Into::into)
    }

    async fn sweep(&self, older_than_secs: u64) -> Result<u64, StoreError> {
        let now_ms = older_than_secs
            .saturating_mul(1000)
            .saturating_add(u64::try_from(EXPANDED_FOR_MILLIS).unwrap_or_default());
        self.contract_recent_if_due(now_ms).await?;
        let cutoff = seconds(older_than_secs);
        let mut removed = 0;
        let statements: &[(&str, i64)] = if self.recent_contracted() {
            &[(RECENT_BEFORE_CURRENT, cutoff.saturating_mul(1000))]
        } else {
            &[
                (RECENT_BEFORE, cutoff),
                (RECENT_BEFORE_EXPANDING, cutoff.saturating_mul(1000)),
            ]
        };
        for (statement, cutoff) in statements {
            loop {
                let (statement, cutoff) = (*statement, *cutoff);
                let chunk = self
                    .write(move |conn| {
                        Ok(conn
                            .prepare_cached(statement)?
                            .execute((cutoff, SWEEP_CHUNK))? as u64)
                    })
                    .await?;
                removed += chunk;
                if chunk < SWEEP_CHUNK as u64 {
                    break;
                }
            }
        }
        Ok(removed)
    }
}
