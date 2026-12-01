use axum::http::StatusCode;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, rig};
use serde_json::json;

const PHONE: &str = "628000000001";
const PICTURE: &str = "https://pps.whatsapp.net/v/fixture/picture.jpg";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn chat(text: &str) -> ChatId {
    ChatId::try_from(text).unwrap()
}

async fn working_rig() -> Rig {
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    rig
}

#[tokio::test]
async fn check_exists_answers_with_the_chat_id_for_a_registered_number() {
    let rig = working_rig().await;
    rig.protocol.know_number(PHONE, chat("628000000001@c.us"));
    let (status, body) = rig
        .get(&format!(
            "/api/v1/contacts/check-exists?phone={PHONE}&session=alpha"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"numberExists": true, "chatId": "628000000001@c.us"})
    );
    assert!(rig.protocol.calls().contains(&Call::NumberExists {
        session: name("alpha"),
        phone: PHONE.to_owned(),
    }));
}

#[tokio::test]
async fn check_exists_answers_false_without_a_chat_id_for_an_unknown_number() {
    let rig = working_rig().await;
    let (status, body) = rig
        .get("/api/v1/contacts/check-exists?phone=628000000002&session=alpha")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"numberExists": false}));
}

#[tokio::test]
async fn check_exists_refuses_a_bad_phone_a_missing_session_and_a_session_that_is_not_working() {
    let rig = working_rig().await;
    rig.post("/api/v1/sessions", &json!({"name": "idle"})).await;
    for path in [
        "/api/v1/contacts/check-exists?session=alpha",
        "/api/v1/contacts/check-exists?phone=&session=alpha",
        "/api/v1/contacts/check-exists?phone=%2B628000000001&session=alpha",
        "/api/v1/contacts/check-exists?phone=62800&session=alpha",
        "/api/v1/contacts/check-exists?phone=628000000001",
        "/api/v1/contacts/check-exists?phone=628000000001&session=ghost",
        "/api/v1/contacts/check-exists?phone=628000000001&session=idle",
    ] {
        let (status, body) = rig.get(path).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
    }
    let asked = rig
        .protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::NumberExists { .. }))
        .count();
    assert_eq!(asked, 0);
}

#[tokio::test]
async fn check_exists_maps_a_whatsapp_refusal_to_502() {
    let rig = working_rig().await;
    rig.protocol.refuse_every_call_with(429);
    let (status, _) = rig
        .get(&format!(
            "/api/v1/contacts/check-exists?phone={PHONE}&session=alpha"
        ))
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn profile_picture_returns_the_url_or_null_and_accepts_refresh() {
    let rig = working_rig().await;
    let path = "/api/v1/contacts/profile-picture?contactId=202323578073217%40lid&session=alpha";
    let (status, body) = rig.get(path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"profilePictureURL": null}));

    rig.protocol.set_picture_url(PICTURE);
    let (status, body) = rig.get(&format!("{path}&refresh=true")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"profilePictureURL": PICTURE}));
    assert!(rig.protocol.calls().contains(&Call::ProfilePictureUrl {
        session: name("alpha"),
        chat: chat("202323578073217@lid"),
    }));
}

#[tokio::test]
async fn profile_picture_refuses_a_bad_contact_id_and_a_session_that_is_not_working() {
    let rig = working_rig().await;
    for path in [
        "/api/v1/contacts/profile-picture?session=alpha",
        "/api/v1/contacts/profile-picture?contactId=not-a-chat&session=alpha",
        "/api/v1/contacts/profile-picture?contactId=628000000001%40c.us",
        "/api/v1/contacts/profile-picture?contactId=628000000001%40c.us&session=ghost",
    ] {
        let (status, body) = rig.get(path).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
    }
}

#[tokio::test]
async fn a_lid_resolves_to_its_phone_chat_or_to_null() {
    let rig = working_rig().await;
    rig.protocol
        .know_lid(&chat("123123123@lid"), chat("628000000001@c.us"));
    let (status, body) = rig.get("/api/v1/alpha/lids/123123123").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"lid": "123123123@lid", "pn": "628000000001@c.us"})
    );
    let (_, with_server) = rig.get("/api/v1/alpha/lids/123123123%40lid").await;
    assert_eq!(with_server, body);
    assert!(rig.protocol.calls().contains(&Call::LookupLid {
        session: name("alpha"),
        id: chat("123123123@lid"),
    }));

    let (status, unknown) = rig.get("/api/v1/alpha/lids/999").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unknown, json!({"lid": "999@lid", "pn": null}));
}

#[tokio::test]
async fn a_lid_lookup_refuses_ids_that_are_not_lids_and_sessions_that_are_not_working() {
    let rig = working_rig().await;
    for path in [
        "/api/v1/alpha/lids/628000000001%40c.us",
        "/api/v1/alpha/lids/not%20a%20lid",
        "/api/v1/ghost/lids/123",
    ] {
        let (status, body) = rig.get(path).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
    }
}

#[tokio::test]
async fn a_phone_resolves_to_its_lid_or_to_null() {
    let rig = working_rig().await;
    rig.protocol
        .know_lid(&chat("628000000001@c.us"), chat("123123123@lid"));
    let expected = json!({"lid": "123123123@lid", "pn": "628000000001@c.us"});
    for path in [
        "/api/v1/alpha/lids/pn/628000000001",
        "/api/v1/alpha/lids/pn/628000000001%40c.us",
    ] {
        let (status, body) = rig.get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(body, expected, "{path}");
    }
    assert!(rig.protocol.calls().contains(&Call::LookupLid {
        session: name("alpha"),
        id: chat("628000000001@c.us"),
    }));

    let (status, unknown) = rig.get("/api/v1/alpha/lids/pn/628000000002").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unknown, json!({"lid": null, "pn": "628000000002@c.us"}));
}

#[tokio::test]
async fn a_phone_lookup_refuses_ids_that_are_not_phones_and_sessions_that_are_not_working() {
    let rig = working_rig().await;
    for path in [
        "/api/v1/alpha/lids/pn/123123123%40lid",
        "/api/v1/alpha/lids/pn/62800",
        "/api/v1/alpha/lids/pn/not-a-number",
        "/api/v1/ghost/lids/pn/628000000001",
    ] {
        let (status, body) = rig.get(path).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
    }
}
