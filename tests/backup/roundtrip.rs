use std::path::Path;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::SessionName;
use fastwa_core::port::SessionStore;
use fastwa_store::{Error, MasterKey, NewKey, Store};
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig};
use serde_json::json;

async fn key_with(rig: &Rig, scopes: &[&str]) -> (String, String) {
    let scopes = scopes.iter().map(|scope| (*scope).to_owned()).collect();
    let new = NewKey {
        scopes,
        ..NewKey::default()
    };
    let (info, token) = rig.store.create_api_key(new).await.unwrap();
    (info.id, token.expose().to_owned())
}

async fn download(rig: &Rig, key: &str) -> Vec<u8> {
    let reply = rig
        .send(Method::GET, "/api/v1/backup", Some(key), Vec::new())
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.bytes
}

fn write_snapshot(dir: &Path, bytes: &[u8]) -> std::path::PathBuf {
    let file = dir.join("snapshot.db");
    std::fs::write(&file, bytes).unwrap();
    file
}

#[tokio::test]
async fn a_restored_store_opens_with_the_same_master_key_and_fails_with_another() {
    let rig = rig(false).await;
    let (status, _) = rig
        .post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, token) = key_with(&rig, &["backup:export"]).await;
    let snapshot = write_snapshot(rig.dir.path(), &download(&rig, &token).await);

    let target_dir = tempfile::tempdir().unwrap();
    let target = target_dir.path().join("fastwa.db");
    Store::restore(&snapshot, &target).unwrap();

    let wrong = Store::open(&target).unwrap();
    assert!(matches!(
        wrong.unseal(MasterKey::from_bytes([2; 32])).await,
        Err(Error::WrongMasterKey)
    ));
    drop(wrong);

    let restored = Store::open(&target).unwrap();
    restored
        .unseal(MasterKey::from_bytes([1; 32]))
        .await
        .unwrap();
    let names: Vec<SessionName> = restored
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.name)
        .collect();
    assert_eq!(names, [SessionName::try_from("alpha").unwrap()]);
}

#[tokio::test]
async fn restore_refuses_a_file_that_is_not_a_snapshot() {
    let target_dir = tempfile::tempdir().unwrap();
    let target = target_dir.path().join("fastwa.db");
    let junk = target_dir.path().join("junk.db");
    std::fs::write(&junk, b"not a database, just text").unwrap();
    assert!(Store::restore(&junk, &target).is_err());
    assert!(!target.exists());
}

#[tokio::test]
async fn restore_moves_an_existing_store_aside_with_its_wal_files() {
    let rig = rig(false).await;
    let snapshot = write_snapshot(rig.dir.path(), &download(&rig, ADMIN_KEY).await);
    let target_dir = tempfile::tempdir().unwrap();
    let target = target_dir.path().join("fastwa.db");
    assert_eq!(Store::restore(&snapshot, &target).unwrap(), None);

    std::fs::write(target_dir.path().join("fastwa.db-wal"), b"old wal").unwrap();
    let before = std::fs::read(&target).unwrap();
    let moved = Store::restore(&snapshot, &target).unwrap().unwrap();

    let name = moved.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("fastwa.db.before-restore-"), "{name}");
    assert_eq!(std::fs::read(&moved).unwrap(), before);
    assert_eq!(
        std::fs::read(format!("{}-wal", moved.display())).unwrap(),
        b"old wal"
    );
    assert!(!target_dir.path().join("fastwa.db-wal").exists());
    assert!(Store::open(&target).is_ok());
}

#[tokio::test]
async fn opening_a_store_sweeps_leftover_snapshots_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let leftover = dir.path().join("fastwa.db.snapshot-00ff00ff00ff00ff");
    let other = dir.path().join("fastwa.db.before-restore-1");
    std::fs::write(&leftover, b"half a snapshot").unwrap();
    std::fs::write(&other, b"kept").unwrap();
    let _store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    assert!(!leftover.exists());
    assert!(other.exists());
}

#[tokio::test]
async fn a_key_without_the_scope_gets_403_and_the_scoped_key_reaches_only_the_backup() {
    let rig = rig(false).await;
    let (_, other) = key_with(&rig, &["sessions:read"]).await;
    let (_, backup) = key_with(&rig, &["backup:export"]).await;

    let refused = rig
        .send(Method::GET, "/api/v1/backup", Some(&other), Vec::new())
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let anonymous = rig
        .send(Method::GET, "/api/v1/backup", None, Vec::new())
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let elsewhere = rig
        .send(Method::GET, "/api/v1/sessions", Some(&backup), Vec::new())
        .await;
    assert_eq!(elsewhere.status, StatusCode::FORBIDDEN);

    let bytes = download(&rig, &backup).await;
    assert!(bytes.starts_with(b"SQLite format 3\0"));
}

#[tokio::test]
async fn every_served_call_leaves_an_audit_row() {
    let rig = rig(false).await;
    let (id, token) = key_with(&rig, &["backup:export"]).await;
    download(&rig, &token).await;
    download(&rig, ADMIN_KEY).await;
    let (_, other) = key_with(&rig, &[]).await;
    let refused = rig
        .send(Method::GET, "/api/v1/backup", Some(&other), Vec::new())
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    let conn = rusqlite::Connection::open(rig.dir.path().join("fastwa.db")).unwrap();
    let mut statement = conn
        .prepare("SELECT key_id, action FROM audit ORDER BY id")
        .unwrap();
    let rows: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            (id, "backup.export".to_owned()),
            ("admin".to_owned(), "backup.export".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_second_backup_is_refused_while_the_first_one_streams() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let rig = rig(false).await;
    let ask = || {
        Request::get("/api/v1/backup")
            .header("X-Api-Key", ADMIN_KEY)
            .body(Body::empty())
            .unwrap()
    };
    let first = rig.router.clone().oneshot(ask()).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);

    let second = rig.router.clone().oneshot(ask()).await.unwrap();
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);

    let bytes = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(!bytes.is_empty());
    let third = rig.router.clone().oneshot(ask()).await.unwrap();
    assert_eq!(third.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_snapshot_is_no_larger_than_the_live_pages_of_the_store() {
    let rig = rig(false).await;
    let path = rig.dir.path().join("fastwa.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (name, config, status) VALUES ('alpha', '{}', 'WORKING'); \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000) \
         INSERT INTO outbox (session, event, event_id, body, due_at_ms, enqueued_at_ms) \
         SELECT 'alpha', 'message', 'e' || i, zeroblob(2000), 1, 1 FROM n; \
         DELETE FROM outbox;",
    )
    .unwrap();
    let pages: i64 = conn
        .pragma_query_value(None, "page_count", |row| row.get(0))
        .unwrap();
    let free: i64 = conn
        .pragma_query_value(None, "freelist_count", |row| row.get(0))
        .unwrap();
    let size: i64 = conn
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .unwrap();
    assert!(free > 100, "the test needs free pages: {free}");

    let snapshot = download(&rig, ADMIN_KEY).await;

    let live = u64::try_from((pages - free + 1) * size).unwrap();
    assert!(snapshot.len() as u64 <= live, "{} > {live}", snapshot.len());
}

#[tokio::test]
async fn the_backup_time_moves_only_when_a_snapshot_was_made() {
    let rig = rig(false).await;
    let (_, token) = key_with(&rig, &["backup:export"]).await;
    assert_eq!(rig.store.last_backup_at().await.unwrap(), None);

    rig.store.audit("admin", "backup.export", "").await.unwrap();
    assert_eq!(rig.store.last_backup_at().await.unwrap(), None);

    download(&rig, &token).await;
    assert!(rig.store.last_backup_at().await.unwrap().is_some());
}
