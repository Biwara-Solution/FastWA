use async_trait::async_trait;
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{MessageStore, RecentMessage, StoreError};

use crate::statements::RECENT_BEFORE;
use crate::{Error, Store};

const SWEEP_CHUNK: i64 = 5_000;

const CHAT_LABEL: &str = "recent_messages.chat";

pub(crate) type SealedRecent = (Vec<u8>, String, bool, i64);

fn seconds(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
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
}

pub(crate) fn insert_recent(
    conn: &rusqlite::Connection,
    session: &str,
    rows: &[SealedRecent],
) -> Result<(), Error> {
    let mut statement = conn.prepare_cached(
        "INSERT OR REPLACE INTO recent_messages (session, chat, id, from_me, at)          VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (chat, id, from_me, at) in rows {
        statement.execute((session, chat, id, from_me, at))?;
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
        let row = (
            session.as_str().to_owned(),
            self.keyed_hash(CHAT_LABEL, chat.as_str())?,
            message.id.as_str().to_owned(),
            message.from_me,
            seconds(message.at_secs),
        );
        self.write(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO recent_messages (session, chat, id, from_me, at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                row,
            )?;
            Ok(())
        })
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
                let mut statement = conn.prepare(
                    "SELECT id, from_me, at FROM recent_messages \
                     WHERE session = ?1 AND chat = ?2 ORDER BY at DESC, id DESC LIMIT ?3",
                )?;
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
        let cutoff = seconds(older_than_secs);
        let mut removed = 0;
        loop {
            let chunk = self
                .write(move |conn| {
                    Ok(conn
                        .prepare_cached(RECENT_BEFORE)?
                        .execute((cutoff, SWEEP_CHUNK))? as u64)
                })
                .await?;
            removed += chunk;
            if chunk < SWEEP_CHUNK as u64 {
                return Ok(removed);
            }
        }
    }
}
