use std::collections::BTreeMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::{MessageId, SessionName};
use fastwa_core::port::{Idempotency, SendKey, SendState};
use fastwa_server::scopes::SCOPES;
use fastwa_store::NewKey;
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{ADMIN_KEY, Rig, working_rig};
use serde_json::{Value, json};

use crate::probe::{CHAT, METHODS, guarded_paths, key_for, open_rig, probe};

const SELF_PATH: &str = "/api/v1/keys/self";
const OVERLAP_SECONDS: u64 = 2;
const AFTER_OVERLAP: Duration = Duration::from_millis(3100);
const ADMIN_ONLY: [&str; 4] = ["/api/v1/unseal", "/api/v1/keys", "webhook-key", "/export"];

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
        ("POST /api/v1/sendText", "messages:send"),
        ("GET /api/v1/sessions", "sessions:read"),
        ("POST /api/v1/sessions/{name}/stop", "sessions:write"),
        ("GET /api/v1/server/load", "server:read"),
        (
            "GET /api/v1/{session}/chats/{chat}/messages",
            "messages:read",
        ),
        ("GET /api/v1/contacts/check-exists", "contacts:read"),
        ("GET /api/v1/{session}/lids/pn/{phone}", "contacts:read"),
        (
            "GET /api/v1/{session}/groups/{chat}/participants/v2",
            "contacts:read",
        ),
        ("GET /api/v1/{session}/presence/{chat}", "presence:read"),
        ("GET /api/v1/sends/{key}", "messages:send"),
    ] {
        let found = granted
            .get(route)
            .unwrap_or_else(|| panic!("{route} was granted to no scope"));
        assert_eq!(*found, vec![scope], "{route}");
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
                "/api/v1/sendText",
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
    rig.post("/api/v1/sessions", &json!({"name": "beta"})).await;
    let key = key_for(&rig, &["sessions:read"], &["alpha"], &[], None).await;
    let reply = rig
        .send(
            Method::GET,
            "/api/v1/sessions?all=true",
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
            "/api/v1/sessions?all=true",
            Some(&empty),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.body, json!([]));
}

async fn prefixed_key(rig: &Rig, prefix: &str) -> String {
    let (status, reply) = rig
        .post(
            "/api/v1/keys",
            &json!({
                "scopes": ["sessions:read", "messages:send"],
                "recipients": ["*"],
                "sessionPrefix": prefix,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    reply["key"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_key_made_with_a_session_prefix_shows_it_in_every_reply() {
    let rig = open_rig().await;
    let (status, created) = rig
        .post(
            "/api/v1/keys",
            &json!({"scopes": ["sessions:read"], "sessions": [], "sessionPrefix": "app-"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["sessionPrefix"], "app-");
    assert_eq!(created["sessions"], json!([]));
    let (_, listed) = rig.get("/api/v1/keys").await;
    let entry = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == created["id"])
        .unwrap();
    assert_eq!(entry["sessionPrefix"], "app-");
    let own = rig
        .send(Method::GET, SELF_PATH, created["key"].as_str(), Vec::new())
        .await;
    assert_eq!(own.body["sessionPrefix"], "app-");
    let (_, plain) = rig
        .post("/api/v1/keys", &json!({"scopes": ["sessions:read"]}))
        .await;
    assert_eq!(plain["sessionPrefix"], Value::Null);
}

#[tokio::test]
async fn a_prefix_key_uses_sessions_inside_its_prefix_and_gets_403_outside_it() {
    let rig = working_rig().await;
    rig.working_session("app-one").await;
    let key = prefixed_key(&rig, "app-").await;
    for (session, sent, shown) in [
        ("app-one", StatusCode::CREATED, StatusCode::OK),
        ("alpha", StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
    ] {
        let body = json!({"session": session, "chatId": CHAT, "text": "halo"});
        let reply = rig
            .send(
                Method::POST,
                "/api/v1/sendText",
                Some(&key),
                serde_json::to_vec(&body).unwrap(),
            )
            .await;
        assert_eq!(reply.status, sent, "send on {session}");
        let reply = rig
            .send(
                Method::GET,
                &format!("/api/v1/sessions/{session}"),
                Some(&key),
                Vec::new(),
            )
            .await;
        assert_eq!(reply.status, shown, "read of {session}");
    }
}

#[tokio::test]
async fn a_prefix_key_lists_only_sessions_that_start_with_its_prefix() {
    let rig = working_rig().await;
    for name in ["app-two", "app-one", "apple", "shop-one"] {
        rig.post("/api/v1/sessions", &json!({"name": name})).await;
    }
    let key = prefixed_key(&rig, "app-").await;
    let reply = rig
        .send(
            Method::GET,
            "/api/v1/sessions?all=true",
            Some(&key),
            Vec::new(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    let mut names: Vec<&str> = reply
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["app-one", "app-two"]);
}

#[tokio::test]
async fn a_key_with_sessions_and_a_prefix_or_a_bad_prefix_is_refused() {
    let rig = open_rig().await;
    fastwa_tests::seed::sessions(&rig.store, &["app-one"]).await;
    let too_long = format!("{}-", "a".repeat(40));
    for body in [
        json!({"scopes": ["sessions:read"], "sessions": ["app-one"], "sessionPrefix": "app-"}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": "app"}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": "App-"}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": "app_-"}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": "a b-"}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": "-"}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": ""}),
        json!({"scopes": ["sessions:read"], "sessionPrefix": too_long}),
    ] {
        let (status, reply) = rig.post("/api/v1/keys", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body} {reply}");
    }
    assert_eq!(rig.store.list_api_keys().await.unwrap().len(), 1);
    let longest = format!("{}-", "a".repeat(39));
    let (status, reply) = rig
        .post(
            "/api/v1/keys",
            &json!({"scopes": ["sessions:read"], "sessionPrefix": longest}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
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
            .send(
                Method::POST,
                "/api/v1/sendText",
                Some(&capped),
                body.clone(),
            )
            .await;
        assert_eq!(sent.status, StatusCode::CREATED);
    }
    let refused = rig
        .send(
            Method::POST,
            "/api/v1/sendText",
            Some(&capped),
            body.clone(),
        )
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
            "/api/v1/sendSeen",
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
        .send(Method::POST, "/api/v1/sendText", Some(&uncapped), body)
        .await;
    assert_eq!(other.status, StatusCode::CREATED);
}

#[tokio::test]
async fn keys_are_created_listed_and_revoked_by_the_admin_key_alone() {
    let rig = open_rig().await;
    fastwa_tests::seed::sessions(&rig.store, &["alpha"]).await;
    let created = rig
        .post(
            "/api/v1/keys",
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

    let (status, listed) = rig.get("/api/v1/keys").await;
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
            rig.send(Method::GET, "/api/v1/sessions", Some(&key), Vec::new())
                .await
                .status
        }
    };
    assert_eq!(version(&key).await, StatusCode::OK);
    let by_scoped = rig
        .send(Method::GET, "/api/v1/keys", Some(&key), Vec::new())
        .await;
    assert_eq!(by_scoped.status, StatusCode::FORBIDDEN);

    let revoked = rig
        .send(
            Method::DELETE,
            &format!("/api/v1/keys/{id}"),
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    assert_eq!(version(&key).await, StatusCode::UNAUTHORIZED);
    let again = rig
        .send(
            Method::DELETE,
            &format!("/api/v1/keys/{id}"),
            Some(ADMIN_KEY),
            Vec::new(),
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    let worker = rig
        .send(
            Method::DELETE,
            "/api/v1/keys/admin",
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
        let (status, reply) = rig.post("/api/v1/keys", &body).await;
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
        async move { rig.post("/api/v1/keys/admin/rotate", &body).await }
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
            rig.send(
                Method::GET,
                "/api/v1/server/version",
                Some(&key),
                Vec::new(),
            )
            .await
            .status
        }
    };
    assert_eq!(reach(ADMIN_KEY).await, StatusCode::OK);
    assert_eq!(reach(&replacement).await, StatusCode::OK);
    rig.clock.advance(AFTER_OVERLAP);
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
    let path = format!("/api/v1/keys/{id}/rotate");

    let (status, _) = rig.post(&path, &json!({"key": "x".repeat(40)})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .post("/api/v1/keys/0000000000000000/rotate", &json!({}))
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
            rig.send(Method::GET, "/api/v1/sessions", Some(&key), Vec::new())
                .await
                .status
        }
    };
    assert_eq!(reach(&old).await, StatusCode::OK);
    assert_eq!(reach(&new).await, StatusCode::OK);
    rig.clock.advance(AFTER_OVERLAP);
    assert_eq!(reach(&old).await, StatusCode::UNAUTHORIZED);
    assert_eq!(reach(&new).await, StatusCode::OK);
}

#[tokio::test]
async fn a_webhook_key_rotation_needs_the_admin_key_and_a_session() {
    let rig = working_rig().await;
    let path = "/api/v1/sessions/alpha/webhook-key/rotate";
    let (status, _) = rig.post(path, &json!({"overlapSeconds": 60})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .post(
            "/api/v1/sessions/missing/webhook-key/rotate",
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

struct Worker {
    id: String,
    token: String,
}

async fn worker(rig: &Rig, sessions: &[&str], recipients: &[&str]) -> Worker {
    let (info, token) = rig
        .store
        .create_api_key(NewKey {
            scopes: vec!["messages:send".to_owned()],
            sessions: sessions
                .iter()
                .map(|name| SessionName::try_from(*name).unwrap())
                .collect(),
            recipients: recipients.iter().map(|entry| (*entry).to_owned()).collect(),
            daily_send_cap: None,
            session_prefix: None,
        })
        .await
        .unwrap();
    Worker {
        id: info.id,
        token: token.expose().to_owned(),
    }
}

async fn send_with_key(rig: &Rig, worker: &Worker, key: &str) -> Value {
    let body = json!({"session": "alpha", "chatId": "628000000001@c.us", "text": "pesanan siap"});
    let reply = rig
        .send_with(
            Method::POST,
            "/api/v1/sendText",
            Some(&worker.token),
            &[("Idempotency-Key", key)],
            serde_json::to_vec(&body).unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body
}

#[tokio::test]
async fn the_same_idempotency_key_under_another_api_key_is_a_different_send() {
    let rig = working_rig().await;
    let first = worker(&rig, &["alpha"], &["628000000001"]).await;
    let second = worker(&rig, &["alpha"], &["628000000001"]).await;
    let one = send_with_key(&rig, &first, "k-1").await;
    let two = send_with_key(&rig, &second, "k-1").await;
    assert_ne!(one["id"], two["id"]);
    let sends = rig
        .protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::SendText { .. }))
        .count();
    assert_eq!(sends, 2);
    for (worker, sent) in [(&first, &one), (&second, &two)] {
        let reply = rig
            .send(
                Method::GET,
                "/api/v1/sends/k-1",
                Some(&worker.token),
                Vec::new(),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body["id"], sent["id"]);
    }
}

#[tokio::test]
async fn a_key_reads_a_send_by_the_session_the_ledger_stored() {
    let rig = working_rig().await;
    let own = worker(&rig, &["alpha"], &["*"]).await;
    let id = MessageId::try_from("true_628000000001@c.us_3EB0AAAAAAAAAAAAAAAAAA").unwrap();
    fastwa_tests::seed::sessions(&rig.store, &["alpha", "beta"]).await;
    for session in ["alpha", "beta"] {
        let key = SendKey {
            key_id: own.id.clone(),
            session: SessionName::try_from(session).unwrap(),
            key: format!("k-{session}"),
        };
        rig.store.begin(&key, &id, None, 0).await.unwrap();
        rig.store.finish(&key, SendState::Sent).await.unwrap();
    }
    for (path, expected) in [
        ("/api/v1/sends/k-alpha", StatusCode::OK),
        ("/api/v1/sends/k-alpha?session=beta", StatusCode::OK),
        ("/api/v1/sends/k-beta", StatusCode::NOT_FOUND),
        ("/api/v1/sends/k-beta?session=alpha", StatusCode::NOT_FOUND),
        ("/api/v1/sends/k-none", StatusCode::NOT_FOUND),
    ] {
        let reply = rig
            .send(Method::GET, path, Some(&own.token), Vec::new())
            .await;
        assert_eq!(reply.status, expected, "{path}");
    }
    let reader = key_for(&rig, &["messages:read"], &["alpha"], &["*"], None).await;
    let refused = rig
        .send(
            Method::GET,
            "/api/v1/sends/k-alpha",
            Some(&reader),
            Vec::new(),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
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
        .send(Method::POST, "/api/v1/sendText", Some(&key), body)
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

#[tokio::test]
async fn a_session_write_key_cannot_point_the_proxy_at_the_worker_itself() {
    let rig = fastwa_tests::rig::working_rig().await;
    let key = crate::probe::key_for(&rig, &["sessions:write"], &["alpha"], &["*"], None).await;
    for server in ["127.0.0.1:5432", "169.254.169.254:80", "[::1]:5432"] {
        let body =
            serde_json::to_vec(&serde_json::json!({"config": {"proxy": {"server": server}}}))
                .unwrap();
        let scoped = rig
            .send(
                axum::http::Method::PUT,
                "/api/v1/sessions/alpha",
                Some(&key),
                body.clone(),
            )
            .await;
        assert_eq!(scoped.status, axum::http::StatusCode::FORBIDDEN, "{server}");
        let admin = rig
            .send(
                axum::http::Method::PUT,
                "/api/v1/sessions/alpha",
                Some(fastwa_tests::rig::ADMIN_KEY),
                body,
            )
            .await;
        assert_eq!(
            admin.status,
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "{server}"
        );
    }
}

#[tokio::test]
async fn every_route_has_a_scope_row_or_is_named_admin_only_and_every_row_is_live() {
    use fastwa_server::auth::PUBLIC_PATHS;
    use fastwa_server::scopes::{ADMIN_ONLY as ADMIN_ROUTES, rules};
    let rig = open_rig().await;
    let live = fastwa_tests::rig::route_pairs(&rig.router);
    let mut gaps = Vec::new();
    for (method, path) in &live {
        if PUBLIC_PATHS.contains(&path.as_str()) {
            continue;
        }
        let ruled = rules().any(|(m, p)| m == method && p == path);
        let admin = ADMIN_ROUTES.iter().any(|(m, p)| m == method && p == path);
        if ruled == admin {
            gaps.push(format!(
                "{method} {path}: ruled {ruled}, admin only {admin}"
            ));
        }
    }
    for (method, path) in rules().chain(ADMIN_ROUTES.iter().copied()) {
        if !live.contains(&(method.to_owned(), path.to_owned())) {
            gaps.push(format!("{method} {path} names no live route"));
        }
    }
    assert!(gaps.is_empty(), "{gaps:#?}");
}

#[tokio::test]
async fn an_admin_only_route_refuses_every_scoped_key() {
    use fastwa_server::scopes::ADMIN_ONLY as ADMIN_ROUTES;
    let rig = open_rig().await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    for scope in SCOPES {
        let key = key_for(&rig, &[scope], &["alpha"], &["*"], None).await;
        for (method, path) in ADMIN_ROUTES {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            let reply = probe(&rig, &method, path, "alpha", &key).await;
            assert_eq!(
                reply.status,
                StatusCode::FORBIDDEN,
                "{method} {path} {scope}"
            );
        }
    }
}

#[tokio::test]
async fn a_sessions_write_key_cannot_set_the_webhook_key_or_the_proxy_and_keeps_both() {
    let rig = open_rig().await;
    let (status, reply) = rig
        .post(
            "/api/v1/sessions",
            &json!({"name": "alpha", "config": {
                "webhooks": [{"url": "http://channels:8080/h", "hmac": {"key": "stored-secret"}}],
                "proxy": {"server": "proxy.example:3128"},
            }}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let key = key_for(&rig, &["sessions:write"], &["alpha"], &[], None).await;
    let put = |config: Value| {
        let rig = &rig;
        let key = key.clone();
        async move {
            rig.send(
                Method::PUT,
                "/api/v1/sessions/alpha",
                Some(&key),
                serde_json::to_vec(&json!({"config": config})).unwrap(),
            )
            .await
        }
    };

    let with_hmac =
        put(json!({"webhooks": [{"url": "http://channels:8080/h", "hmac": {"key": "mine"}}]}))
            .await;
    assert_eq!(with_hmac.status, StatusCode::FORBIDDEN);
    let with_proxy = put(json!({"proxy": {"server": "other.example:3128"}})).await;
    assert_eq!(with_proxy.status, StatusCode::FORBIDDEN);

    let metadata = put(json!({
        "metadata": {"note": "x"},
        "webhooks": [{"url": "http://channels:8080/h"}],
    }))
    .await;
    assert_eq!(metadata.status, StatusCode::OK, "{}", metadata.body);
    let network = rig
        .store
        .session_network(&SessionName::try_from("alpha").unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(network.webhook_hmac_key.unwrap().expose(), "stored-secret");
    assert!(network.proxy.is_some());
}
