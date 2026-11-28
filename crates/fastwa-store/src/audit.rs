use crate::{Error, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    pub id: u64,
    pub at: u64,
    pub key_id: String,
    pub action: String,
    pub subject: String,
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Store {
    pub async fn audit_rows(
        &self,
        limit: usize,
        before: Option<u64>,
    ) -> Result<Vec<AuditRow>, Error> {
        let before = before.map_or(i64::MAX, signed);
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.read(move |reader| {
            let mut statement = reader.prepare(
                "SELECT id, at, key_id, action, subject FROM audit WHERE id < ?1 \
                 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = statement
                .query_map((before, limit), |row| {
                    Ok(AuditRow {
                        id: unsigned(row.get(0)?),
                        at: unsigned(row.get(1)?),
                        key_id: row.get(2)?,
                        action: row.get(3)?,
                        subject: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
        .await
    }

    pub async fn sweep_audit(&self, older_than_millis: u64) -> Result<u64, Error> {
        self.write(move |conn| {
            let removed = conn.execute(
                "DELETE FROM audit WHERE at < ?1",
                [signed(older_than_millis)],
            )?;
            Ok(u64::try_from(removed).unwrap_or_default())
        })
        .await
    }
}
