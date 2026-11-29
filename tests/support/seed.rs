#![allow(clippy::missing_panics_doc)]

use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{SessionRecord, SessionStore};
use fastwa_store::Store;

pub async fn sessions(store: &Store, names: &[&str]) {
    for name in names {
        store
            .put(&SessionRecord {
                name: SessionName::try_from(*name).unwrap(),
                status: SessionStatus::Working,
                config: "{}".to_owned(),
            })
            .await
            .unwrap();
    }
}
