use axum::http::Method;
use fastwa_core::domain::SessionName;
use fastwa_core::port::SessionStore;
use fastwa_server::auth::PUBLIC_PATHS;
use fastwa_store::NewKey;
use fastwa_tests::rig::{Reply, Rig, rig_with, route_paths};
use serde_json::json;

pub const METHODS: [Method; 4] = [Method::GET, Method::POST, Method::PUT, Method::DELETE];
pub const CHAT: &str = "628000000001@c.us";
const CHAT_IN_PATH: &str = "628000000001%40c.us";

pub async fn open_rig() -> Rig {
    rig_with(
        false,
        &[
            ("FASTWA_RATE_LIMIT_PER_SECOND", "100000"),
            ("FASTWA_RATE_LIMIT_BURST", "100000"),
        ],
    )
    .await
}

pub fn guarded_paths(rig: &Rig) -> Vec<String> {
    route_paths(&rig.router)
        .into_iter()
        .filter(|path| !PUBLIC_PATHS.contains(&path.as_str()))
        .collect()
}

pub fn concrete(template: &str, session: &str) -> String {
    template
        .split('/')
        .map(|segment| match segment {
            "{session}" | "{name}" => session,
            "{chat}" => CHAT_IN_PATH,
            other if other.starts_with('{') => "x1",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub async fn probe(rig: &Rig, method: &Method, template: &str, session: &str, key: &str) -> Reply {
    let path = format!(
        "{}?session={session}&chatId={CHAT_IN_PATH}",
        concrete(template, session)
    );
    let body = if *method == Method::GET {
        Vec::new()
    } else {
        serde_json::to_vec(&json!({"session": session, "chatId": CHAT, "text": "halo"})).unwrap()
    };
    rig.send(method.clone(), &path, Some(key), body).await
}

pub async fn key_for(
    rig: &Rig,
    scopes: &[&str],
    sessions: &[&str],
    recipients: &[&str],
    daily_send_cap: Option<u32>,
) -> String {
    for name in sessions {
        let session = SessionName::try_from(*name).unwrap();
        if rig.store.get(&session).await.unwrap().is_none() {
            fastwa_tests::seed::sessions(&rig.store, &[name]).await;
        }
    }
    let (_, token) = rig
        .store
        .create_api_key(NewKey {
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            sessions: sessions
                .iter()
                .map(|name| SessionName::try_from(*name).unwrap())
                .collect(),
            recipients: recipients.iter().map(|entry| (*entry).to_owned()).collect(),
            daily_send_cap,
            session_prefix: None,
        })
        .await
        .unwrap();
    token.expose().to_owned()
}
