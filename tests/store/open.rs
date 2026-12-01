use std::fs;
use std::path::PathBuf;

use fastwa_store::{Error, SCHEMA_VERSION, Store};

fn db_path(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("fastwa.db")
}

fn with_suffix(path: &std::path::Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[test]
fn fresh_file_migrates_and_runs_in_wal_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(with_suffix(&path, "-wal").exists());
}

#[test]
fn reopening_keeps_the_schema_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    drop(Store::open(&path).unwrap());
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
}

#[test]
fn a_file_that_is_not_a_database_stops_with_store_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    fs::write(&path, vec![0x5a; 8192]).unwrap();
    assert!(matches!(Store::open(&path), Err(Error::StoreCorrupt(_))));
}

#[test]
fn a_damaged_page_stops_with_store_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    drop(Store::open(&path).unwrap());
    let mut bytes = fs::read(&path).unwrap();
    assert!(bytes.len() >= 8192);
    bytes[4096..8192].fill(0xff);
    fs::write(&path, bytes).unwrap();
    assert!(matches!(Store::open(&path), Err(Error::StoreCorrupt(_))));
}

#[test]
fn a_schema_from_a_newer_build_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    drop(Store::open(&path).unwrap());
    let mut bytes = fs::read(&path).unwrap();
    bytes[60..64].copy_from_slice(&99_u32.to_be_bytes());
    fs::write(&path, bytes).unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(Error::SchemaTooNew { found: 99, .. })
    ));
}

#[tokio::test]
async fn the_full_integrity_check_runs_after_open_and_passes_on_a_clean_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&db_path(&dir)).unwrap();
    store.verify_integrity().await.unwrap();
}

#[test]
fn a_build_names_both_versions_when_it_refuses_a_newer_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(
        None,
        "user_version",
        i64::try_from(SCHEMA_VERSION + 1).unwrap(),
    )
    .unwrap();
    drop(conn);

    let error = Store::open(&path).err().unwrap();

    let text = error.to_string();
    assert!(text.contains(&(SCHEMA_VERSION + 1).to_string()), "{text}");
    assert!(text.contains(&SCHEMA_VERSION.to_string()), "{text}");
}
