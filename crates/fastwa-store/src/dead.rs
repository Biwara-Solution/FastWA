use fastwa_core::domain::SessionName;
use fastwa_core::port::UnixMillis;

use crate::{Error, Store};

type DeadColumns = (i64, String, String, String, i64, i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadLetter {
    pub id: u64,
    pub session: SessionName,
    pub event: String,
    pub event_id: String,
    pub attempts: u32,
    pub enqueued_at: u64,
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
                    "SELECT seq, session, event, event_id, attempts, enqueued_at FROM dead_letters \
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
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            })
            .await?;
        rows.into_iter()
            .map(|(id, session, event, event_id, attempts, enqueued_at)| {
                Ok(DeadLetter {
                    id: unsigned(id),
                    session: SessionName::try_from(session)?,
                    event,
                    event_id,
                    attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
                    enqueued_at: unsigned(enqueued_at),
                })
            })
            .collect()
    }

    pub async fn replay_dead_letters(
        &self,
        session: Option<SessionName>,
        ids: Option<Vec<u64>>,
        now: UnixMillis,
    ) -> Result<u64, Error> {
        let session = session.map(|name| name.as_str().to_owned());
        let (replayed, queued) = self
            .write(move |conn| {
                let held: Vec<i64> = conn
                    .prepare(
                        "SELECT seq FROM dead_letters WHERE ?1 IS NULL OR session = ?1 ORDER BY seq",
                    )?
                    .query_map([session], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let mut replayed = 0;
                let mut queued = 0;
                for seq in held {
                    if ids
                        .as_ref()
                        .is_some_and(|wanted| !wanted.contains(&unsigned(seq)))
                    {
                        continue;
                    }
                    queued += conn.execute(
                        "INSERT OR IGNORE INTO outbox \
                         (seq, session, chat, event, event_id, body, attempts, due_at, enqueued_at) \
                         SELECT seq, session, chat, event, event_id, body, 0, ?2, ?2 \
                         FROM dead_letters WHERE seq = ?1",
                        (seq, signed(now)),
                    )?;
                    replayed += conn.execute("DELETE FROM dead_letters WHERE seq = ?1", [seq])?;
                }
                Ok((replayed, queued))
            })
            .await?;
        self.outbox_pending
            .add(signed(now), u64::try_from(queued).unwrap_or_default());
        Ok(u64::try_from(replayed).unwrap_or_default())
    }
}
