use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags};
use tokio::task::spawn_blocking;

use crate::crypto::random;
use crate::db::{SCHEMA_VERSION, classify, schema_version};
use crate::{Error, Store};

const PAGES_PER_STEP: i32 = 4096;
const NO_PAUSE: Duration = Duration::ZERO;

fn copy_database(source: &Connection, destination: &Path) -> Result<(), Error> {
    let mut target = Connection::open(destination)?;
    Backup::new(source, &mut target)?.run_to_completion(PAGES_PER_STEP, NO_PAUSE, None)?;
    Ok(())
}

fn snapshot_path(database: &Path) -> Result<PathBuf, Error> {
    let suffix = u64::from_le_bytes(random::<8>()?);
    let name = database
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    Ok(database.with_file_name(format!("{name}.snapshot-{suffix:016x}")))
}

impl Store {
    pub async fn snapshot(&self) -> Result<PathBuf, Error> {
        let source = self.path.clone();
        let target = snapshot_path(&source)?;
        let written = target.clone();
        let outcome = spawn_blocking(move || {
            let reader = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            copy_database(&reader, &written)
        })
        .await
        .map_err(|_| Error::WriterStopped)?;
        if let Err(error) = outcome {
            let _ = std::fs::remove_file(&target);
            return Err(error);
        }
        Ok(target)
    }

    pub fn restore(snapshot: &Path, target: &Path) -> Result<(), Error> {
        if target.exists() {
            return Err(Error::RestoreTargetExists);
        }
        let source = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let verdict: String = source
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(classify)?;
        if verdict != "ok" {
            return Err(Error::StoreCorrupt(verdict));
        }
        let version = schema_version(&source)?;
        if version == 0 {
            return Err(Error::StoreCorrupt("the file is not a FastWA store".into()));
        }
        if version > SCHEMA_VERSION {
            return Err(Error::SchemaTooNew {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        let staged = target.with_extension("restoring");
        let _ = std::fs::remove_file(&staged);
        let copied = copy_database(&source, &staged)
            .and_then(|()| std::fs::rename(&staged, target).map_err(Error::from));
        if copied.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        copied
    }

    pub async fn audit(&self, key_id: &str, action: &str, subject: &str) -> Result<(), Error> {
        let (key_id, action, subject) = (key_id.to_owned(), action.to_owned(), subject.to_owned());
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO audit (key_id, action, subject) VALUES (?1, ?2, ?3)",
                (key_id, action, subject),
            )?;
            Ok(())
        })
        .await
    }
}
