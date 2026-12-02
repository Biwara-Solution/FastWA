use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, MessageId, MessageRef, SessionName};
use fastwa_store::NewKey;
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, working_rig};
use serde_json::{Value, json};

const CHAT: &str = "628000000000@c.us";
const TARGET: &str = "false_628000000000@c.us_AAAAAAAAAAAAAAAA";

fn chat() -> ChatId {
    ChatId::try_from(CHAT).unwrap()
}

fn target() -> MessageRef {
    MessageRef {
        from_me: false,
        chat: chat(),
        id: MessageId::try_from("AAAAAAAAAAAAAAAA").unwrap(),
        participant: None,
    }
}

fn contents(rig: &Rig) -> Vec<String> {
    rig.protocol
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::SendContent { summary, .. } => Some(summary),
            _ => None,
        })
        .collect()
}

async fn put(rig: &Rig, path: &str, body: &Value) -> (StatusCode, Value) {
    rig.call(Method::PUT, path, Some(body)).await
}

#[test]
fn a_serialized_message_id_names_its_chat_id_and_group_participant() {
    assert_eq!(MessageRef::parse(TARGET).unwrap(), target());
    let group = MessageRef::parse("true_120363000000000001@g.us_BBBB_628000000001@c.us").unwrap();
    assert!(group.from_me);
    assert_eq!(group.chat.as_str(), "120363000000000001@g.us");
    assert_eq!(group.id.as_str(), "BBBB");
    assert_eq!(group.participant.unwrap().as_str(), "628000000001@c.us");
    for bad in [
        "",
        "AAAA",
        "maybe_628000000000@c.us_AAAA",
        "false_nochat_AAAA",
        "false_628000000000@c.us_A_628000000001@c.us_x",
    ] {
        assert!(MessageRef::parse(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn send_location_answers_201_and_sends_the_point_and_title() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            "/api/v1/sendLocation",
            &json!({"session": "alpha", "chatId": CHAT, "latitude": -6.2, "longitude": 106.8, "title": "Our office"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert!(
        reply["id"]
            .as_str()
            .unwrap()
            .starts_with("true_628000000000@c.us_3EB0")
    );
    assert_eq!(contents(&rig), ["location -6.2 106.8 Our office"]);
}

#[tokio::test]
async fn send_contact_vcard_builds_a_vcard_from_the_fields_or_passes_one_through() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            "/api/v1/sendContactVcard",
            &json!({"session": "alpha", "chatId": CHAT, "contacts": [
                {"fullName": "John Doe", "organization": "Company Name", "phoneNumber": "+91 11111 11111", "whatsappId": "911111111111"},
                {"vcard": "BEGIN:VCARD\nVERSION:3.0\nFN:Jane Doe\nEND:VCARD"}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(
        contents(&rig),
        [
            "contacts John Doe|BEGIN:VCARD\nVERSION:3.0\nFN:John Doe\nORG:Company Name;\nTEL;type=CELL;type=VOICE;waid=911111111111:+91 11111 11111\nEND:VCARD;Jane Doe|BEGIN:VCARD\nVERSION:3.0\nFN:Jane Doe\nEND:VCARD"
        ]
    );
    let (empty, _) = rig
        .post(
            "/api/v1/sendContactVcard",
            &json!({"session": "alpha", "chatId": CHAT, "contacts": []}),
        )
        .await;
    assert_eq!(empty, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn send_text_with_reply_to_and_mentions_quotes_the_message() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            "/api/v1/sendText",
            &json!({"session": "alpha", "chatId": CHAT, "text": "ok", "reply_to": TARGET, "mentions": ["628000000001@c.us"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(
        contents(&rig),
        ["text ok reply false 628000000000@c.us AAAAAAAAAAAAAAAA mentions 628000000001@c.us"]
    );
    let (plain, _) = rig
        .post(
            "/api/v1/sendText",
            &json!({"session": "alpha", "chatId": CHAT, "text": "ok", "reply_to": null, "mentions": null}),
        )
        .await;
    assert_eq!(plain, StatusCode::CREATED);
    assert_eq!(
        contents(&rig).len(),
        1,
        "a text without a quote takes the plain path"
    );
}

#[tokio::test]
async fn reaction_and_star_act_on_the_message_the_serialized_id_names() {
    let rig = working_rig().await;
    let session = SessionName::try_from("alpha").unwrap();
    let (status, reply) = put(
        &rig,
        "/api/v1/reaction",
        &json!({"session": "alpha", "messageId": TARGET, "reaction": "👍"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let (starred, _) = put(
        &rig,
        "/api/v1/star",
        &json!({"session": "alpha", "chatId": CHAT, "messageId": TARGET, "star": true}),
    )
    .await;
    assert_eq!(starred, StatusCode::OK);
    let calls = rig.protocol.calls();
    assert!(calls.contains(&Call::React {
        session: session.clone(),
        target: target(),
        emoji: "👍".to_owned(),
    }));
    assert!(calls.contains(&Call::Star {
        session,
        target: target(),
        star: true,
    }));
    let (bad, _) = put(
        &rig,
        "/api/v1/reaction",
        &json!({"session": "alpha", "messageId": "AAAA", "reaction": "👍"}),
    )
    .await;
    assert_eq!(bad, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_key_cannot_react_in_a_chat_outside_its_recipients() {
    let rig = working_rig().await;
    let (_, token) = rig
        .store
        .create_api_key(NewKey {
            scopes: vec!["messages:send".to_owned()],
            sessions: vec![SessionName::try_from("alpha").unwrap()],
            recipients: vec!["628000000001".to_owned()],
            daily_send_cap: None,
            session_prefix: None,
        })
        .await
        .unwrap();
    let body = json!({"session": "alpha", "messageId": TARGET, "reaction": "👍"});
    let reply = rig
        .send(
            Method::PUT,
            "/api/v1/reaction",
            Some(token.expose()),
            serde_json::to_vec(&body).unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn send_poll_sends_the_name_and_options_and_answers_with_the_poll_id() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            "/api/v1/sendPoll",
            &json!({"session": "alpha", "chatId": CHAT, "poll": {"name": "Lunch?", "options": ["Soto", "Bakso"], "multipleAnswers": false}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert!(
        reply["id"]
            .as_str()
            .unwrap()
            .ends_with("3EB0POLLFAKE000001")
    );
    assert!(rig.protocol.calls().contains(&Call::SendPoll {
        session: SessionName::try_from("alpha").unwrap(),
        chat: chat(),
        name: "Lunch?".to_owned(),
        options: vec!["Soto".to_owned(), "Bakso".to_owned()],
        selectable: 1,
    }));
    let (few, _) = rig
        .post(
            "/api/v1/sendPoll",
            &json!({"session": "alpha", "chatId": CHAT, "poll": {"name": "Lunch?", "options": ["Soto"], "multipleAnswers": true}}),
        )
        .await;
    assert_eq!(few, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn send_link_custom_preview_sends_the_text_with_the_preview() {
    let rig = working_rig().await;
    let (status, reply) = rig
        .post(
            "/api/v1/send/link-custom-preview",
            &json!({"session": "alpha", "chatId": CHAT, "text": "see https://example.com",
                "preview": {"url": "https://example.com", "title": "Example", "description": "A page"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(
        contents(&rig),
        ["preview see https://example.com https://example.com Example"]
    );
}
