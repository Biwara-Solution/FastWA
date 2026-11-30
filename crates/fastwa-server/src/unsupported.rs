const NOT_PROVIDED: &[(&str, &str)] = &[
    ("POST", "/api/sendPollVote"),
    ("POST", "/api/forwardMessage"),
    ("POST", "/api/sendSticker"),
    ("POST", "/api/sendList"),
    ("POST", "/api/sendButtons"),
    ("POST", "/api/send/buttons/reply"),
    ("POST", "/api/sendLinkPreview"),
    ("GET", "/api/sendText"),
    ("GET", "/api/messages"),
    ("GET", "/api/checkNumberStatus"),
    ("POST", "/api/reply"),
    ("GET", "/api/{x}/chats/{x}/messages/{x}"),
    ("POST", "/api/{x}/chats/{x}/messages/{x}/pin"),
    ("POST", "/api/{x}/chats/{x}/messages/{x}/unpin"),
    ("GET", "/api/{x}/groups/{x}/participants/v2/tags"),
    ("GET", "/api/{x}/groups/{x}/participants/v2/tags/my"),
    ("GET", "/api/{x}/groups/{x}/participants/v2/tags/{x}"),
    ("POST", "/api/{x}/status/image"),
    ("POST", "/api/{x}/status/voice"),
    ("POST", "/api/{x}/status/video"),
    ("POST", "/api/{x}/events"),
    ("DELETE", "/api/{x}/channels/{x}"),
    ("GET", "/api/{x}/channels/{x}/messages/preview"),
    ("POST", "/api/{x}/channels/search/by-view"),
    ("POST", "/api/{x}/channels/search/by-text"),
    ("GET", "/api/{x}/channels/search/views"),
    ("GET", "/api/{x}/channels/search/countries"),
    ("GET", "/api/{x}/channels/search/categories"),
    ("POST", "/api/{x}/media/convert/voice"),
    ("POST", "/api/{x}/media/convert/video"),
    ("GET", "/api/sessions/{x}/timelock"),
    ("POST", "/api/sessions/start"),
    ("POST", "/api/sessions/stop"),
    ("POST", "/api/sessions/logout"),
    ("GET", "/api/{x}/auth/passkey/challenge"),
    ("POST", "/api/{x}/auth/passkey"),
    ("GET", "/api/{x}/auth/passkey/confirmation"),
    ("POST", "/api/{x}/auth/passkey/confirm"),
    ("GET", "/api/screenshot"),
    ("*", "/api/keys"),
    ("*", "/api/keys/*"),
    ("GET", "/health"),
    ("GET", "/api/server/environment"),
    ("GET", "/api/server/status"),
    ("POST", "/api/server/stop"),
    ("GET", "/api/server/debug/*"),
    ("GET", "/api/version"),
    ("*", "/api/apps"),
    ("*", "/api/apps/*"),
    ("POST", "/mcp"),
];

fn segments_match(pattern: &str, path: &str) -> bool {
    let mut wanted = pattern.split('/');
    let mut actual = path.split('/');
    loop {
        match (wanted.next(), actual.next()) {
            (Some("*"), Some(_)) | (None, None) => return true,
            (Some(pattern), Some(segment)) if pattern == "{x}" || pattern == segment => {}
            _ => return false,
        }
    }
}

#[must_use]
pub fn is_not_provided(method: &str, path: &str) -> bool {
    NOT_PROVIDED.iter().any(|(wanted_method, pattern)| {
        (*wanted_method == "*" || *wanted_method == method) && segments_match(pattern, path)
    })
}

#[must_use]
pub fn patterns() -> &'static [(&'static str, &'static str)] {
    NOT_PROVIDED
}
