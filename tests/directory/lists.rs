use axum::http::{Method, StatusCode};
use fastwa_core::directory::{Directory, DirectoryChange};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{ProtocolEvent, Redacted};
use fastwa_store::NewKey;
use fastwa_tests::rig::working_rig;
use serde_json::json;

const SITI: &str = "628000000000@c.us";
const BUDI: &str = "628000000009@c.us";

fn alpha() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn chat(text: &str) -> ChatId {
    ChatId::try_from(text).unwrap()
}

fn text(value: &str) -> Redacted {
    Redacted::new(value.to_owned())
}

#[tokio::test]
async fn a_sent_message_puts_its_chat_in_the_list() {
    let rig = working_rig().await;
    let (status, _) = rig
        .post(
            "/api/v1/sendText",
            &json!({"session": "alpha", "chatId": SITI, "text": "halo"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, listed) = rig.get("/api/v1/alpha/chats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed[0]["id"], SITI);
    assert_eq!(listed[0]["name"], SITI);
    assert_eq!(listed[0]["lastMessage"], json!(null));
    assert_eq!(listed[0]["_chat"]["unreadCount"], 0);
}

#[tokio::test]
async fn pinned_chats_come_first_and_carry_the_contact_name() {
    let rig = working_rig().await;
    for who in [SITI, BUDI] {
        rig.post(
            "/api/v1/sendText",
            &json!({"session": "alpha", "chatId": who, "text": "halo"}),
        )
        .await;
    }
    rig.store
        .apply(&alpha(), &DirectoryChange::ChatPinned(chat(SITI), true))
        .await
        .unwrap();
    rig.store
        .apply(&alpha(), &DirectoryChange::ChatArchived(chat(BUDI), true))
        .await
        .unwrap();
    rig.store
        .apply(
            &alpha(),
            &DirectoryChange::ContactNamed {
                id: chat(SITI),
                name: text("Siti"),
                pn: None,
            },
        )
        .await
        .unwrap();
    let (_, listed) = rig.get("/api/v1/alpha/chats").await;
    assert_eq!(listed[0]["id"], SITI);
    assert_eq!(listed[0]["name"], "Siti");
    assert_eq!(listed[0]["_chat"]["pinned"], true);
    assert_eq!(listed[1]["_chat"]["archived"], true);
    let (_, narrowed) = rig
        .get(&format!("/api/v1/alpha/chats/overview?ids={BUDI}"))
        .await;
    assert_eq!(narrowed.as_array().unwrap().len(), 1);
    let (status, posted) = rig
        .post(
            "/api/v1/alpha/chats/overview",
            &json!({"pagination": {"limit": 1}, "filter": {"ids": [SITI]}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(posted[0]["id"], SITI);
}

#[tokio::test]
async fn reading_a_chat_clears_its_unread_count() {
    let rig = working_rig().await;
    rig.store
        .apply(&alpha(), &DirectoryChange::ChatRead(chat(SITI), false))
        .await
        .unwrap();
    let (_, unread) = rig.get("/api/v1/alpha/chats").await;
    assert_eq!(unread[0]["_chat"]["unreadCount"], 1);
    rig.store
        .apply(&alpha(), &DirectoryChange::ChatRead(chat(SITI), true))
        .await
        .unwrap();
    let (_, read) = rig.get("/api/v1/alpha/chats").await;
    assert_eq!(read[0]["_chat"]["unreadCount"], 0);
    rig.store
        .apply(&alpha(), &DirectoryChange::ChatDeleted(chat(SITI)))
        .await
        .unwrap();
    let (_, gone) = rig.get("/api/v1/alpha/chats").await;
    assert_eq!(gone, json!([]));
}

#[tokio::test]
async fn contacts_are_listed_read_and_paired_with_their_lids() {
    let rig = working_rig().await;
    let lid = "202323578073217@lid";
    rig.store
        .apply(
            &alpha(),
            &DirectoryChange::ContactNamed {
                id: chat(lid),
                name: text("Siti"),
                pn: Some(chat(SITI)),
            },
        )
        .await
        .unwrap();
    rig.store
        .apply(
            &alpha(),
            &DirectoryChange::PushName {
                id: chat(SITI),
                name: text("Siti A"),
            },
        )
        .await
        .unwrap();
    let (_, all) = rig.get("/api/v1/contacts/all?session=alpha").await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    let (status, one) = rig
        .get(&format!("/api/v1/contacts?session=alpha&contactId={SITI}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one["pushname"], "Siti A");
    assert_eq!(one["number"], "628000000000");
    let (_, by_path) = rig.get(&format!("/api/v1/alpha/contacts/{lid}")).await;
    assert_eq!(by_path["number"], "628000000000");
    let (missing, _) = rig.get(&format!("/api/v1/alpha/contacts/{BUDI}")).await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
    let (_, lids) = rig.get("/api/v1/alpha/lids").await;
    assert_eq!(lids, json!([{"lid": lid, "pn": SITI}]));
    let (_, count) = rig.get("/api/v1/alpha/lids/count").await;
    assert_eq!(count, json!({"count": 1}));
}

#[tokio::test]
async fn a_scoped_key_sees_only_the_chats_in_its_recipients() {
    let rig = working_rig().await;
    for who in [SITI, BUDI] {
        rig.store
            .apply(&alpha(), &DirectoryChange::ChatPinned(chat(who), false))
            .await
            .unwrap();
    }
    let (_, token) = rig
        .store
        .create_api_key(NewKey {
            scopes: vec!["messages:read".to_owned()],
            sessions: vec![alpha()],
            recipients: vec!["628000000009".to_owned()],
            daily_send_cap: None,
            session_prefix: None,
        })
        .await
        .unwrap();
    let reply = rig
        .send(
            Method::GET,
            "/api/v1/alpha/chats",
            Some(token.expose()),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    let ids: Vec<&str> = reply
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [BUDI]);
}

#[tokio::test]
async fn a_directory_event_from_the_worker_reaches_the_lists() {
    let rig = working_rig().await;
    rig.protocol
        .emit(
            &alpha(),
            ProtocolEvent::Directory(DirectoryChange::PushName {
                id: chat(SITI),
                name: text("Siti"),
            }),
        )
        .await;
    for _ in 0..100 {
        let (_, all) = rig.get("/api/v1/contacts/all?session=alpha").await;
        if all.as_array().is_some_and(|rows| !rows.is_empty()) {
            assert_eq!(all[0]["pushname"], "Siti");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the directory event never arrived");
}
