use std::sync::atomic::Ordering;

use async_trait::async_trait;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{MessageStore, RecentMessage, StoreError};
use rusqlite::{Connection, OptionalExtension};

use crate::directory::{SealedChat, note_chat};
use crate::statements::{
    CONTRACT_RECENT, RECENT_BEFORE, RECENT_BEFORE_CURRENT, RECENT_BEFORE_EXPANDING,
};
use crate::{Error, Store};

const CHAT_LABEL: &str = "recent_messages.chat";
const CHATS_KEPT_EXTRA_SECS: i64 = 83 * 24 * 60 * 60;
const SWEEP_CHUNK: i64 = 5_000;
const EXPANDED_AT: &str = "recent_expanded_at_ms";
const EXPANDED_FOR_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;

pub(crate) type SealedRecent = (Vec<u8>, String, bool, i64, SealedChat);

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
        conn.execute_batch(&format!("BEGIN;{CONTRACT_RECENT}COMMIT;"))?;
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
        session: &SessionName,
        rows: &[(ChatId, RecentMessage)],
    ) -> Result<Vec<SealedRecent>, Error> {
        rows.iter()
            .map(|(chat, message)| {
                Ok((
                    self.keyed_hash(CHAT_LABEL, chat.as_str())?,
                    message.id.as_str().to_owned(),
                    message.from_me,
                    seconds(message.at_secs),
                    self.chat_keys(session, chat)?,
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
            .write_applied(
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
                move |due| {
                    if *due {
                        flag.store(true, Ordering::Relaxed);
                    }
                },
            )
            .await
    }
}

fn note_recent_chat(
    conn: &Connection,
    session: &str,
    keys: &SealedChat,
    at: i64,
    from_me: bool,
) -> Result<(), Error> {
    let at_secs = u64::try_from(at).unwrap_or_default();
    note_chat(conn, session, keys, at_secs, u32::from(!from_me))
}

pub(crate) fn insert_recent(
    conn: &Connection,
    session: &str,
    rows: &[SealedRecent],
) -> Result<(), Error> {
    if is_contracted(conn)? {
        let mut current = conn.prepare_cached(
            "INSERT OR REPLACE INTO recent_messages (session, chat, id, from_me, at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (chat, id, from_me, at, keys) in rows {
            current.execute((session, chat, id, from_me, at.saturating_mul(1000)))?;
            note_recent_chat(conn, session, keys, *at, *from_me)?;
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
    for (chat, id, from_me, at, keys) in rows {
        legacy.execute((session, chat, id, from_me, at))?;
        expanding.execute((session, chat, id, from_me, at.saturating_mul(1000)))?;
        note_recent_chat(conn, session, keys, *at, *from_me)?;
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
        let rows = self.seal_recent(session, &[(chat.clone(), message.clone())])?;
        let session = session.as_str().to_owned();
        self.write(move |conn| insert_recent(conn, &session, &rows))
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
        let rows: Vec<(String, bool, i64)> = self
            .read(move |conn| {
                let sql = if is_contracted(conn)? {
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
        let chats_cutoff = cutoff.saturating_sub(CHATS_KEPT_EXTRA_SECS);
        self.write(move |conn| {
            conn.execute("DELETE FROM chats WHERE last_at_secs < ?1", [chats_cutoff])?;
            Ok(())
        })
        .await?;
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
