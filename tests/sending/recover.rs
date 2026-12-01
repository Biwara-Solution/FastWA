use fastwa_core::domain::MessageId;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{Idempotency, Redacted, SendKey, SendState};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{MASTER_KEY_HEX, rig_on};
use serde_json::json;

const KEY: &str = "order-1:1";
const KEY_ID: &str = "admin";

fn send_key() -> SendKey {
    SendKey {
        key_id: KEY_ID.to_owned(),
        session: SessionName::try_from("alpha").unwrap(),
        key: KEY.to_owned(),
    }
}

async fn dir_with_a_pending_send() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    store.unseal(MasterKey::from_bytes([1; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["alpha"]).await;
    let id = MessageId::try_from("true_628000000000@c.us_3EB0AAAAAAAAAAAAAAAAAA").unwrap();
    let request = Redacted::new("alpha\n628000000000@c.us\npesanan siap".to_owned());
    store
        .begin(&send_key(), &id, Some(&request), 0)
        .await
        .unwrap();
    dir
}

fn sends(rig: &fastwa_tests::rig::Rig) -> usize {
    rig.protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::SendText { .. }))
        .count()
}

#[tokio::test]
async fn a_worker_that_starts_sealed_resends_the_pending_send_after_unseal() {
    let rig = rig_on(
        dir_with_a_pending_send().await,
        true,
        &[("FASTWA_RESEND_PENDING", "true")],
        Vec::new(),
    )
    .await;
    assert!(rig.state.messages.recover().await.is_err());
    assert_eq!(sends(&rig), 0);
    let unseal = json!({"masterKey": MASTER_KEY_HEX});
    let (status, _) = rig.post("/api/v1/unseal", &unseal).await;
    assert_eq!(status, 200);
    assert_eq!(sends(&rig), 1);
    assert_eq!(
        rig.store.get(KEY_ID, KEY).await.unwrap().unwrap().state,
        SendState::Sent
    );
    let (again, _) = rig.post("/api/v1/unseal", &unseal).await;
    assert_eq!(again, 200);
    assert_eq!(sends(&rig), 1);
}

#[tokio::test]
async fn without_the_flag_unseal_resends_nothing() {
    let rig = rig_on(dir_with_a_pending_send().await, true, &[], Vec::new()).await;
    let (status, _) = rig
        .post("/api/v1/unseal", &json!({"masterKey": MASTER_KEY_HEX}))
        .await;
    assert_eq!(status, 200);
    assert_eq!(sends(&rig), 0);
    assert_eq!(
        rig.store.get(KEY_ID, KEY).await.unwrap().unwrap().state,
        SendState::Pending
    );
}

#[tokio::test]
async fn a_resend_before_the_session_is_connected_leaves_the_send_unknown_not_unsent() {
    let rig = rig_on(
        dir_with_a_pending_send().await,
        false,
        &[("FASTWA_RESEND_PENDING", "true")],
        Vec::new(),
    )
    .await;
    rig.protocol.disconnect_every_call();

    rig.state.messages.recover().await.unwrap();

    assert_eq!(
        rig.store.get(KEY_ID, KEY).await.unwrap().unwrap().state,
        SendState::Unknown
    );
}
