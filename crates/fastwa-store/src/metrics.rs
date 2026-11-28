use std::sync::atomic::Ordering;

use crate::{Error, Store};

const BACKUP_ACTION: &str = "backup.export";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxStats {
    pub pending: u64,
    pub oldest_pending_at: Option<u64>,
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

impl Store {
    pub fn outbox_stats(&self) -> Result<OutboxStats, Error> {
        let (pending, oldest): (i64, Option<i64>) = self.reader().query_row(
            "SELECT COUNT(*), MIN(enqueued_at) FROM outbox WHERE delivered_at IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(OutboxStats {
            pending: unsigned(pending),
            oldest_pending_at: oldest.map(unsigned),
        })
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
    pub fn dead_letters_moved(&self) -> u64 {
        self.dead_letters_moved.load(Ordering::Relaxed)
    }

    pub async fn last_backup_at(&self) -> Result<Option<u64>, Error> {
        let at: Option<i64> = self
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT MAX(at) FROM audit WHERE action = ?1",
                    [BACKUP_ACTION],
                    |row| row.get(0),
                )?)
            })
            .await?;
        Ok(at.map(unsigned))
    }
}
