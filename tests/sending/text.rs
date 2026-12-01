use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{Idempotency, SendKey, SendState};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, rig, working_rig};
use serde_json::{Value, json};

const CHAT: &str = "628000000000@c.us";
const TEXT: &str = "pesanan siap diambil";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn admin_key(key: &str) -> SendKey {
    SendKey {
        key_id: "admin".to_owned(),
        session: name("alpha"),
        key: key.to_owned(),
    }
}

fn chat() -> ChatId {
    ChatId::try_from(CHAT).unwrap()
}

fn text_body() -> Value {
    json!({"session": "alpha", "chatId": CHAT, "text": TEXT})
}

fn sends(rig: &Rig) -> Vec<Call> {
    rig.protocol
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::SendText { .. }))
        .collect()
}

async fn status_of(rig: &Rig, key: &str) -> (StatusCode, Value) {
    rig.get(&format!("/api/v1/sends/{key}")).await
}

#[tokio::test]
async fn send_text_answers_201_with_a_serialized_message_id() {
    let rig = working_rig().await;
    let (status, reply) = rig.post("/api/v1/sendText", &text_body()).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let id = reply["id"].as_str().unwrap();
    assert!(id.starts_with("true_628000000000@c.us_3EB0"), "{id}");
    assert_eq!(reply["fromMe"], true);
    assert_eq!(reply["to"], CHAT);
    let calls = sends(&rig);
    assert_eq!(calls.len(), 1);
    let Call::SendText {
        session,
        chat: sent_to,
        id: bare,
    } = &calls[0]
    else {
        panic!("not a send");
    };
    assert_eq!(*session, name("alpha"));
    assert_eq!(*sent_to, chat());
    assert!(id.ends_with(bare.as_str()));
    assert!(!bare.as_str().contains('_'));
}

#[tokio::test]
async fn the_same_idempotency_key_sends_once_and_answers_the_same_body() {
    let rig = working_rig().await;
    let header = ("Idempotency-Key", "order-1:1");
    let (first_status, first) = rig
        .post_with_header("/api/v1/sendText", header, &text_body())
        .await;
    let (again_status, again) = rig
        .post_with_header("/api/v1/sendText", header, &text_body())
        .await;
    assert_eq!(first_status, StatusCode::CREATED);
    assert_eq!(again_status, StatusCode::CREATED);
    assert_eq!(first, again);
    assert_eq!(sends(&rig).len(), 1);
}

#[tokio::test]
async fn a_send_without_a_key_goes_out_every_time() {
    let rig = working_rig().await;
    rig.post("/api/v1/sendText", &text_body()).await;
    rig.post("/api/v1/sendText", &text_body()).await;
    assert_eq!(sends(&rig).len(), 2);
}

#[tokio::test]
async fn a_key_still_pending_answers_409() {
    let rig = working_rig().await;
    let id = MessageId::try_from("true_628000000000@c.us_3EB0AAAAAAAAAAAAAAAAAA").unwrap();
    rig.store
        .begin(&admin_key("order-2:1"), &id, None, 0)
        .await
        .unwrap();
    let (status, reply) = rig
        .post_with_header(
            "/api/v1/sendText",
            ("Idempotency-Key", "order-2:1"),
            &text_body(),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(reply["message"].as_str().unwrap().contains("in progress"));
    assert_eq!(sends(&rig).len(), 0);
}

#[tokio::test]
async fn whatsapp_refusals_463_and_475_carry_their_code_in_the_message() {
    for code in [463_u16, 475] {
        let rig = working_rig().await;
        rig.protocol.refuse_every_call_with(code);
        let key = format!("order-{code}:1");
        for _ in 0..2 {
            let (status, reply) = rig
                .post_with_header(
                    "/api/v1/sendText",
                    ("Idempotency-Key", key.as_str()),
                    &text_body(),
                )
                .await;
            assert_eq!(status, StatusCode::BAD_GATEWAY);
            let message = reply["message"].as_str().unwrap();
            assert!(message.contains(&format!("error {code}")), "{message}");
        }
        assert_eq!(sends(&rig).len(), 1);
        let (_, record) = status_of(&rig, &key).await;
        assert_eq!(record["status"], "failed");
        assert_eq!(record["code"], code);
    }
}

#[tokio::test]
async fn a_send_to_a_stopped_or_missing_session_is_404() {
    let rig = rig(false).await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    let (stopped, _) = rig.post("/api/v1/sendText", &text_body()).await;
    assert_eq!(stopped, StatusCode::NOT_FOUND);
    let (missing, _) = rig
        .post(
            "/api/v1/sendText",
            &json!({"session": "ghost", "chatId": CHAT, "text": TEXT}),
        )
        .await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
    assert_eq!(sends(&rig).len(), 0);
}

#[tokio::test]
async fn a_session_that_is_not_working_yet_is_422() {
    let rig = rig(false).await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha", "start": true}))
        .await;
    let (status, _) = rig.post("/api/v1/sendText", &text_body()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn bad_requests_are_refused_before_anything_is_sent() {
    let rig = working_rig().await;
    let cases = [
        json!({"session": "alpha", "chatId": "not-a-chat", "text": TEXT}),
        json!({"session": "alpha", "chatId": CHAT, "text": ""}),
        json!({"session": "alpha", "chatId": CHAT}),
    ];
    for body in cases {
        let (status, _) = rig.post("/api/v1/sendText", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    for key in ["", "has space", &"k".repeat(257)] {
        let (status, _) = rig
            .post_with_header("/api/v1/sendText", ("Idempotency-Key", key), &text_body())
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}");
    }
    assert_eq!(sends(&rig).len(), 0);
}

#[tokio::test]
async fn send_seen_passes_bare_message_ids_to_the_protocol() {
    let rig = working_rig().await;
    let (status, _) = rig
        .post(
            "/api/v1/sendSeen",
            &json!({
                "session": "alpha",
                "chatId": CHAT,
                "messageIds": ["false_628000000000@c.us_3EB0AA11", "3EB0BB22"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(rig.protocol.calls().contains(&Call::MarkSeen {
        session: name("alpha"),
        chat: chat(),
        ids: vec![
            MessageId::try_from("3EB0AA11").unwrap(),
            MessageId::try_from("3EB0BB22").unwrap(),
        ],
    }));
}

#[tokio::test]
async fn typing_routes_start_and_stop_typing() {
    let rig = working_rig().await;
    let body = json!({"session": "alpha", "chatId": CHAT});
    let (started, _) = rig.post("/api/v1/startTyping", &body).await;
    let (stopped, _) = rig.post("/api/v1/stopTyping", &body).await;
    assert_eq!(
        (started, stopped),
        (StatusCode::CREATED, StatusCode::CREATED)
    );
    let calls = rig.protocol.calls();
    for typing in [true, false] {
        assert!(calls.contains(&Call::SetTyping {
            session: name("alpha"),
            chat: chat(),
            typing,
        }));
    }
}

#[tokio::test]
async fn seen_and_typing_to_a_stopped_session_are_404() {
    let rig = rig(false).await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    let body = json!({"session": "alpha", "chatId": CHAT});
    for path in [
        "/api/v1/sendSeen",
        "/api/v1/startTyping",
        "/api/v1/stopTyping",
    ] {
        let (status, _) = rig.post(path, &body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn the_status_lookup_reports_sent_failed_unknown_and_pending() {
    let rig = working_rig().await;
    let (_, sent) = rig
        .post_with_header(
            "/api/v1/sendText",
            ("Idempotency-Key", "k-sent"),
            &text_body(),
        )
        .await;
    let (status, reply) = status_of(&rig, "k-sent").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply, json!({"status": "sent", "id": sent["id"]}));

    let id = MessageId::try_from("true_628000000000@c.us_3EB0AAAAAAAAAAAAAAAAAA").unwrap();
    for (key, state) in [
        ("k-failed", SendState::Failed { code: 463 }),
        ("k-unknown", SendState::Unknown),
        ("k-pending", SendState::Pending),
    ] {
        let key = admin_key(key);
        rig.store.begin(&key, &id, None, 0).await.unwrap();
        rig.store.finish(&key, state).await.unwrap();
    }
    let (_, failed) = status_of(&rig, "k-failed").await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["code"], 463);
    let (_, unknown) = status_of(&rig, "k-unknown").await;
    assert_eq!(unknown, json!({"status": "unknown", "id": id}));
    let (_, pending) = status_of(&rig, "k-pending").await;
    assert_eq!(pending["status"], "pending");

    let (missing, _) = status_of(&rig, "k-none").await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_status_lookup_needs_an_api_key() {
    let rig = rig(false).await;
    let reply = rig
        .send(Method::GET, "/api/v1/sends/k-sent", None, Vec::new())
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_hundred_and_one_message_ids_in_a_read_receipt_are_refused_with_400() {
    let rig = fastwa_tests::rig::working_rig().await;
    let ids: Vec<String> = (0..101)
        .map(|number| format!("3EB000000000{number:04}"))
        .collect();

    let (status, _) = rig
        .post(
            "/api/v1/sendSeen",
            &serde_json::json!({"session": "alpha", "chatId": "628000000001@c.us", "messageIds": ids}),
        )
        .await;

    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
}
