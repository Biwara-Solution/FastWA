use std::collections::BTreeMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::MessageId;
use fastwa_core::port::{Idempotency, SendState};
use fastwa_server::scopes::SCOPES;
use fastwa_tests::rig::{ADMIN_KEY, working_rig};
use serde_json::{Value, json};

use crate::probe::{CHAT, METHODS, guarded_paths, key_for, open_rig, probe};

const SELF_PATH: &str = "/api/v2/keys/self";
const OVERLAP_SECONDS: u64 = 2;
const AFTER_OVERLAP: Duration = Duration::from_millis(3100);
const ADMIN_ONLY: [&str; 4] = ["/api/v2/unseal", "/api/v2/keys", "webhook-key", "/export"];

#[tokio::test]
async fn every_route_answers_to_at_most_one_scope_and_admin_routes_to_none() {
    let rig = open_rig().await;
    let paths: Vec<String> = guarded_paths(&rig)
        .into_iter()
        .filter(|path| path != SELF_PATH)
        .collect();
    assert!(paths.len() >= 20, "{paths:?}");
    let mut granted: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for scope in SCOPES {
        let key = key_for(&rig, &[scope], &["alpha"], &["*"], None).await;
        for path in &paths {
            for method in &METHODS {
                let reply = probe(&rig, method, path, "alpha", &key).await;
                if reply.status != StatusCode::FORBIDDEN {
                    granted
                        .entry(format!("{method} {path}"))
                        .or_default()
                        .push(scope);
                }
            }
        }
    }
    for (route, scopes) in &granted {
        assert_eq!(scopes.len(), 1, "{route} answers to {scopes:?}");
        assert!(
            !ADMIN_ONLY.iter().any(|part| route.contains(part)),
            "{route} is for the admin key only"
        );
    }
    for (route, scope) in [
        ("POST /api/sendText", "messages:send"),
        ("GET /api/sessions", "sessions:read"),
        ("POST /api/sessions/{name}/stop", "sessions:write"),
        ("GET /api/v2/server/load", "server:read"),
        ("GET /api/{session}/chats/{chat}/messages", "messages:read"),
        ("GET /api/contacts/check-exists", "contacts:read"),
        ("GET /api/{session}/presence/{chat}", "presence:read"),
        ("GET /api/v2/sends/{key}", "messages:send"),
    ] {
        assert_eq!(granted[route], vec![scope], "{route}");
    }
}

#[tokio::test]
async fn a_key_names_its_sessions_and_recipients_or_reaches_none() {
    let rig = working_rig().await;
    let body = json!({"session": "alpha", "chatId": CHAT, "text": "halo"});
    let other_chat = json!({"session": "alpha", "chatId": "628000000002@c.us", "text": "halo"});
    for (sessions, recipients, chat_body, expected) in [
        (vec![], vec!["*"], &body, StatusCode::FORBIDDEN),
        (vec!["alpha"], vec![], &body, StatusCode::FORBIDDEN),
        (
            vec!["alpha"],
            vec!["628000000001"],
            &other_chat,
            StatusCode::FORBIDDEN,
        ),
        (
            vec!["alpha"],
            vec!["628000000001"],
            &body,
            StatusCode::CREATED,
        ),
        (vec!["alpha"], vec!["*"], &other_chat, StatusCode::CREATED),
    ] {
        let key = key_for(&rig, &["messages:send"], &sessions, &recipients, None).await;
        let reply = rig
            .send(
                Method::POST,
                "/api/sendText",
                Some(&key),
                serde_json::to_vec(chat_body).unwrap(),
            )
            .await;
        assert_eq!(reply.status, expected, "{sessions:?} {recipients:?}");
    }
}

#[tokio::test]
async fn a_scoped_key_lists_only_its_own_sessions() {
    let rig = working_rig().await;
    rig.post("/api/sessions", &json!({"name": "beta"})).await;
    let key = key_for(&rig, &["sessions:read"], &["alpha"], &[], None).await;
    let reply = rig
        .send(
            Method::GET,
            "/api/sessions?all=true",
            Some(&key),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    let names: Vec<&str> = reply
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["alpha"]);
    let empty = key_for(&rig, &["sessions:read"], &[], &[], None).await;
    let reply = rig
        .send(
            Method::GET,
            "/api/sessions?all=true",
            Some(&empty),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.body, json!([]));
}

#[tokio::test]
async fn the_daily_send_cap_stops_the_next_send_with_retry_after() {
    let rig = working_rig().await;
    let capped = key_for(&rig, &["messages:send"], &["alpha"], &["*"], Some(2)).await;
    let uncapped = key_for(&rig, &["messages:send"], &["alpha"], &["*"], None).await;
    let body =
        serde_json::to_vec(&json!({"session": "alpha", "chatId": CHAT, "text": "a"})).unwrap();
    for _ in 0..2 {
        let sent = rig
            .send(Method::POST, "/api/sendText", Some(&capped), body.clone())
            .await;
        assert_eq!(sent.status, StatusCode::CREATED);
    }
    let refused = rig
        .send(Method::POST, "/api/sendText", Some(&capped), body.clone())
        .await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("daily send cap")
    );
    let wait: u64 = refused.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=86_400).contains(&wait));
    let seen = rig
        .send(
            Method::POST,
            "/api/sendSeen",
            Some(&capped),
            serde_json::to_vec(&json!({"session": "alpha", "chatId": CHAT})).unwrap(),
        )
        .await;
    assert_ne!(
        seen.status,
        StatusCode::TOO_MANY_REQUESTS,
        "only sends count"
    );
    let other = rig
        .send(Method::POST, "/api/sendText", Some(&uncapped), body)
        .await;
    assert_eq!(other.status, StatusCode::CREATED);
}

#[tokio::test]
async fn keys_are_created_listed_and_revoked_by_the_admin_key_alone() {
    let rig = open_rig().await;
    let created = rig
        .post(
            "/api/v2/keys",
            &json!({
                "scopes": ["sessions:read", "messages:send"],
                "sessions": ["alpha"],
                "recipients": ["628000000001"],
                "dailySendCap": 50,
            }),
        )
        .await;
    assert_eq!(created.0, StatusCode::CREATED, "{}", created.1);
    let key = created.1["key"].as_str().unwrap().to_owned();
    let id = created.1["id"].as_str().unwrap().to_owned();
    assert!(key.starts_with(&format!("fwk_{id}.")));
    assert_eq!(created.1["dailySendCap"], 50);

    let (status, listed) = rig.get("/api/v2/keys").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!listed.to_string().contains(key.split_once('.').unwrap().1));
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == id)
    );

    let version = |key: &str| {
        let key = key.to_owned();
        let rig = &rig;
        async move {
            rig.send(Method::GET, "/api/sessions", Some(&key), Vec::new())
                .await
                .status
        }
    };
    assert_eq!(version(&key).await, StatusCode::OK);
    let by_scoped = rig
        .send(Method::GET, "/api/v2/keys", Some(&key), Vec::new())
        .await;
    assert_eq!(by_scoped.status, StatusCode::FORBIDDEN);

    let revoked = rig
        .send(
            Method::DELETE,
            &format!("/api/v2/keys/{id}"),
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    assert_eq!(version(&key).await, StatusCode::UNAUTHORIZED);
    let again = rig
        .send(
            Method::DELETE,
            &format!("/api/v2/keys/{id}"),
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    let worker = rig
        .send(
            Method::DELETE,
            "/api/v2/keys/admin",
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(worker.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_key_request_that_cannot_be_honoured_is_refused() {
    let rig = open_rig().await;
    for body in [
        json!({"scopes": []}),
        json!({"scopes": ["*"]}),
        json!({"scopes": ["sessions:everything"]}),
        json!({"scopes": ["sessions:read"], "recipients": ["not-a-number"]}),
        json!({"scopes": ["sessions:read"], "dailySendCap": 0}),
        json!({"scopes": ["sessions:read"], "sessions": ["has space"]}),
        json!({"scopes": ["sessions:read"], "extra": 1}),
    ] {
        let (status, reply) = rig.post("/api/v2/keys", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body} {reply}");
    }
    assert_eq!(rig.store.list_api_keys().await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_worker_key_rotates_and_both_keys_work_for_the_overlap() {
    let rig = open_rig().await;
    let replacement = "c".repeat(64);
    let rotate = |body: Value| {
        let rig = &rig;
        async move { rig.post("/api/v2/keys/admin/rotate", &body).await }
    };
    assert_eq!(rotate(json!({})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        rotate(json!({"key": "short"})).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, reply) =
        rotate(json!({"key": replacement, "overlapSeconds": OVERLAP_SECONDS})).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(reply.get("key").is_none());

    let reach = |key: &str| {
        let key = key.to_owned();
        let rig = &rig;
        async move {
            rig.send(Method::GET, "/api/server/version", Some(&key), Vec::new())
                .await
                .status
        }
    };
    assert_eq!(reach(ADMIN_KEY).await, StatusCode::OK);
    assert_eq!(reach(&replacement).await, StatusCode::OK);
    tokio::time::sleep(AFTER_OVERLAP).await;
    assert_eq!(reach(ADMIN_KEY).await, StatusCode::UNAUTHORIZED);
    assert_eq!(reach(&replacement).await, StatusCode::OK);
}

#[tokio::test]
async fn a_scoped_key_rotates_and_both_secrets_work_for_the_overlap() {
    let rig = open_rig().await;
    let old = key_for(&rig, &["sessions:read"], &[], &[], None).await;
    let id = old
        .strip_prefix("fwk_")
        .unwrap()
        .split_once('.')
        .unwrap()
        .0
        .to_owned();
    let path = format!("/api/v2/keys/{id}/rotate");

    let (status, _) = rig.post(&path, &json!({"key": "x".repeat(40)})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .post("/api/v2/keys/0000000000000000/rotate", &json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = rig.post(&path, &json!({"overlapSeconds": 604_801})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, reply) = rig
        .post(&path, &json!({"overlapSeconds": OVERLAP_SECONDS}))
        .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let new = reply["key"].as_str().unwrap().to_owned();
    assert_ne!(new, old);

    let reach = |key: &str| {
        let key = key.to_owned();
        let rig = &rig;
        async move {
            rig.send(Method::GET, "/api/sessions", Some(&key), Vec::new())
                .await
                .status
        }
    };
    assert_eq!(reach(&old).await, StatusCode::OK);
    assert_eq!(reach(&new).await, StatusCode::OK);
    tokio::time::sleep(AFTER_OVERLAP).await;
    assert_eq!(reach(&old).await, StatusCode::UNAUTHORIZED);
    assert_eq!(reach(&new).await, StatusCode::OK);
}

#[tokio::test]
async fn a_webhook_key_rotation_needs_the_admin_key_and_a_session() {
    let rig = working_rig().await;
    let path = "/api/v2/sessions/alpha/webhook-key/rotate";
    let (status, _) = rig.post(path, &json!({"overlapSeconds": 60})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .post(
            "/api/v2/sessions/missing/webhook-key/rotate",
            &json!({"key": "new-secret"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, reply) = rig
        .post(path, &json!({"key": "new-secret", "overlapSeconds": 60}))
        .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let scoped = key_for(&rig, &["sessions:write"], &["alpha"], &[], None).await;
    let refused = rig
        .send(
            Method::POST,
            path,
            Some(&scoped),
            serde_json::to_vec(&json!({"key": "new-secret"})).unwrap(),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_scoped_key_reads_a_send_only_for_its_session_and_recipients() {
    let rig = working_rig().await;
    let id = MessageId::try_from("true_628000000001@c.us_3EB0AAAAAAAAAAAAAAAAAA").unwrap();
    rig.store.begin("k-1", &id, None, 0).await.unwrap();
    rig.store.finish("k-1", SendState::Sent).await.unwrap();
    let own = key_for(
        &rig,
        &["messages:send"],
        &["alpha"],
        &["628000000001"],
        None,
    )
    .await;
    let other_chat = key_for(
        &rig,
        &["messages:send"],
        &["alpha"],
        &["628000000002"],
        None,
    )
    .await;
    let reader = key_for(&rig, &["messages:read"], &["alpha"], &["*"], None).await;
    for (key, path, expected) in [
        (&own, "/api/v2/sends/k-1?session=alpha", StatusCode::OK),
        (&own, "/api/v2/sends/k-1", StatusCode::FORBIDDEN),
        (
            &own,
            "/api/v2/sends/k-1?session=beta",
            StatusCode::FORBIDDEN,
        ),
        (
            &other_chat,
            "/api/v2/sends/k-1?session=alpha",
            StatusCode::NOT_FOUND,
        ),
        (
            &reader,
            "/api/v2/sends/k-1?session=alpha",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let reply = rig.send(Method::GET, path, Some(key), Vec::new()).await;
        assert_eq!(reply.status, expected, "{path}");
    }
}

#[tokio::test]
async fn every_key_reads_its_own_limits_and_the_admin_key_says_admin() {
    let rig = working_rig().await;
    for scope in SCOPES {
        let key = key_for(&rig, &[scope], &["alpha"], &["628000000001"], None).await;
        let reply = rig
            .send(Method::GET, SELF_PATH, Some(&key), Vec::new())
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{scope}");
        assert_eq!(reply.body["scopes"], json!([scope]));
        assert_eq!(reply.body["dailySendCap"], Value::Null);
    }

    let key = key_for(
        &rig,
        &["messages:send"],
        &["alpha"],
        &["628000000001"],
        Some(5),
    )
    .await;
    let body =
        serde_json::to_vec(&json!({"session": "alpha", "chatId": CHAT, "text": "a"})).unwrap();
    let first = rig
        .send(Method::POST, "/api/sendText", Some(&key), body)
        .await;
    assert_eq!(first.status, StatusCode::CREATED);
    let reply = rig
        .send(Method::GET, SELF_PATH, Some(&key), Vec::new())
        .await;
    let secret = key.split_once('.').unwrap().1;
    assert!(!reply.body.to_string().contains(secret));
    assert_eq!(reply.body["id"], &key[4..key.find('.').unwrap()]);
    assert_eq!(reply.body["sessions"], json!(["alpha"]));
    assert_eq!(reply.body["recipients"], json!(["628000000001"]));
    assert_eq!(reply.body["dailySendCap"], 5);
    assert_eq!(reply.body["sentToday"], 1);

    let (status, admin) = rig.get(SELF_PATH).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admin, json!({"admin": true}));

    let anonymous = rig.send(Method::GET, SELF_PATH, None, Vec::new()).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}
