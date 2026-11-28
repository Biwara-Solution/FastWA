use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fastwa_store::{Error, Store};
use rusqlite::Connection;
use tokio::task::JoinSet;

fn insert(key: String) -> impl FnOnce(&Connection) -> Result<(), Error> + Send + 'static {
    move |conn| {
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            (key, b"v".as_slice()),
        )?;
        Ok(())
    }
}

fn count_rows(path: &Path) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM meta WHERE key <> 'key_mac_secret'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[tokio::test]
async fn a_thousand_concurrent_writes_land_in_under_a_hundred_commits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let before = store.commit_count();
    let mut writes = JoinSet::new();
    for n in 0..1000 {
        let store = Arc::clone(&store);
        writes.spawn(async move { store.write(insert(format!("k{n}"))).await });
    }
    while let Some(done) = writes.join_next().await {
        done.unwrap().unwrap();
    }
    let commits = store.commit_count() - before;
    assert!(commits < 100, "{commits} commits");
    assert_eq!(count_rows(&path), 1000);
}

#[tokio::test]
async fn a_write_is_on_disk_when_its_future_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = Store::open(&path).unwrap();
    store.write(insert("durable".into())).await.unwrap();
    let crashed = dir.path().join("crashed");
    fs::create_dir(&crashed).unwrap();
    let copy = crashed.join("fastwa.db");
    fs::copy(&path, &copy).unwrap();
    fs::copy(with_suffix(&path, "-wal"), with_suffix(&copy, "-wal")).unwrap();
    let reopened = Store::open(&copy).unwrap();
    drop(reopened);
    assert_eq!(count_rows(&copy), 1);
}

#[tokio::test]
async fn a_failing_write_rolls_back_alone_and_its_neighbours_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let good_before = store.write(insert("before".into()));
    let failing = store.write(|conn| {
        conn.execute("INSERT INTO meta (key, value) VALUES ('half', x'00')", [])?;
        Err::<(), _>(Error::Tampered)
    });
    let good_after = store.write(insert("after".into()));
    let (a, b, c) = tokio::join!(good_before, failing, good_after);
    a.unwrap();
    assert!(matches!(b, Err(Error::Tampered)));
    c.unwrap();
    assert_eq!(count_rows(&path), 2);
}
