use axum::http::StatusCode;
use fastwa_server::scopes::{SCOPES, rule_for};
use serde_json::json;

use crate::probe::{METHODS, guarded_paths, key_for, open_rig, probe};

const CROSS_SESSION_SCOPE: &str = "backup:export";

fn names_a_session(template: &str) -> bool {
    template.contains("{session}") || template.contains("{name}")
}

#[tokio::test]
async fn a_key_for_one_session_is_refused_on_every_route_of_another() {
    let rig = open_rig().await;
    for name in ["alpha", "beta"] {
        let (status, _) = rig.post("/api/v1/sessions", &json!({"name": name})).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let scopes: Vec<&str> = SCOPES
        .into_iter()
        .filter(|scope| *scope != CROSS_SESSION_SCOPE)
        .collect();
    let key = key_for(&rig, &scopes, &["alpha"], &["*"], None).await;
    let paths = guarded_paths(&rig);
    assert!(paths.len() >= 20, "{paths:?}");

    for path in &paths {
        for method in &METHODS {
            let reply = probe(&rig, method, path, "beta", &key).await;
            let route = format!("{method} {path}");
            if reply.status == StatusCode::FORBIDDEN {
                continue;
            }
            assert!(!names_a_session(path), "{route} answered {}", reply.status);
            assert!(
                rule_for(method, path).is_some_and(|rule| !rule.bound_to_session),
                "{route} answered {}",
                reply.status
            );
            assert!(
                !reply.body.to_string().contains("beta"),
                "{route} leaked the other session"
            );
        }
    }

    let mut reached_own_session = 0;
    for path in &paths {
        for method in &METHODS {
            if rule_for(method, path).is_some_and(|rule| rule.bound_to_session) {
                let reply = probe(&rig, method, path, "alpha", &key).await;
                assert_ne!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
                reached_own_session += 1;
            }
        }
    }
    assert!(reached_own_session >= 15);
}
