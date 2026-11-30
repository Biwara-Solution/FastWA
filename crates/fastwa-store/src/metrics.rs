use std::sync::atomic::Ordering;

use rusqlite::OptionalExtension;

use crate::{Error, Store};

const BACKUP_DONE_KEY: &str = "last_backup_ok_ms";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalCacheStats {
    pub used: u64,
    pub budget: u64,
    pub hits: u64,
    pub misses: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxStats {
    pub pending: u64,
    pub oldest_pending_at: Option<u64>,
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

impl Store {
    #[must_use]
    pub fn outbox_stats(&self) -> OutboxStats {
        self.outbox_pending.stats()
    }

    pub async fn dead_letter_count(&self) -> Result<u64, Error> {
        let rows: i64 = self
            .read(|conn| {
                Ok(conn.query_row("SELECT COUNT(*) FROM dead_letters", [], |row| row.get(0))?)
            })
            .await?;
        Ok(unsigned(rows))
    }

    #[must_use]
    pub fn outbox_bytes(&self) -> u64 {
        self.outbox_pending.bytes()
    }

    #[must_use]
    pub fn outbox_undecodable(&self) -> u64 {
        self.outbox_undecodable.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn dead_letters_moved(&self) -> u64 {
        self.dead_letters_moved.load(Ordering::Relaxed)
    }

    pub async fn last_backup_at(&self) -> Result<Option<u64>, Error> {
        let stored: Option<Vec<u8>> = self
            .read(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT value FROM meta WHERE key = ?1",
                        [BACKUP_DONE_KEY],
                        |row| row.get(0),
                    )
                    .optional()?)
            })
            .await?;
        Ok(stored
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| text.parse().ok()))
    }

    pub async fn mark_backup_done(&self) -> Result<(), Error> {
        let at = self.now_millis().to_string().into_bytes();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)                  ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (BACKUP_DONE_KEY, at),
            )?;
            Ok(())
        })
        .await
    }
}
