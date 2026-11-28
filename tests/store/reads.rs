use std::time::Duration;

use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{SessionRecord, SessionStore};
use fastwa_store::Store;
use futures_util::future::join_all;

fn record(text: &str) -> SessionRecord {
    SessionRecord {
        name: SessionName::try_from(text).unwrap(),
        status: SessionStatus::Stopped,
        config: format!(r#"{{"name":"{text}"}}"#),
    }
}

#[tokio::test]
async fn reads_run_off_the_async_thread_and_in_parallel() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    for name in ["alpha", "beta", "gamma"] {
        store.put(&record(name)).await.unwrap();
    }

    let ticks = tokio::spawn(async {
        let mut ticks = 0_u32;
        while ticks < 5 {
            tokio::time::sleep(Duration::from_millis(1)).await;
            ticks += 1;
        }
        ticks
    });
    let reads = (0..64).map(|_| store.list());
    for listed in join_all(reads).await {
        assert_eq!(listed.unwrap().len(), 3);
    }
    assert_eq!(ticks.await.unwrap(), 5);
}
