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

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn move_aside(target: &Path) -> Result<Option<PathBuf>, Error> {
    if !target.exists() {
        return Ok(None);
    }
    let moved = with_suffix(target, &format!(".before-restore-{}", now_secs()));
    std::fs::rename(target, &moved)?;
    for journal in ["-wal", "-shm"] {
        let old = with_suffix(target, journal);
        if old.exists() {
            std::fs::rename(old, with_suffix(&moved, journal))?;
        }
    }
    Ok(Some(moved))
}

pub(crate) fn sweep_snapshots(database: &Path) {
    let (Some(directory), Some(name)) = (database.parent(), database.file_name()) else {
        return;
    };
    let prefix = format!("{}.snapshot-", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

impl Store {
    pub async fn snapshot(&self) -> Result<PathBuf, Error> {
        let source = self.path.clone();
        let target = snapshot_path(&source)?;
        let written = target.clone();
        let outcome = spawn_blocking(move || {
            let reader = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            reader.execute("VACUUM INTO ?1", [written.to_string_lossy().as_ref()])?;
            Ok(())
        })
        .await
        .map_err(|_| Error::WriterStopped)?;
        if let Err(error) = outcome {
            let _ = std::fs::remove_file(&target);
            return Err(error);
        }
        Ok(target)
    }

    pub fn restore(snapshot: &Path, target: &Path) -> Result<Option<PathBuf>, Error> {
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
        let copied = copy_database(&source, &staged).and_then(|()| {
            let moved = move_aside(target)?;
            std::fs::rename(&staged, target)?;
            Ok(moved)
        });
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
