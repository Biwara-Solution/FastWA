use fastwa_core::domain::{ChatId, DomainError, Engine, MessageId, SessionName, SessionStatus};

#[test]
fn accepts_session_names() {
    for name in ["default", "tenant-1", "Tenant_2", "a", &"x".repeat(54)] {
        assert_eq!(SessionName::try_from(name).unwrap().as_str(), name);
    }
}

#[test]
fn refuses_session_names() {
    let too_long = "x".repeat(55);
    for name in [
        "",
        "..",
        ".",
        "a/b",
        r"a\b",
        "../etc",
        "a b",
        "a.b",
        "name\n",
        "caf\u{e9}",
        "import",
        "keys",
        "sends",
        too_long.as_str(),
    ] {
        assert_eq!(
            SessionName::try_from(name),
            Err(DomainError::InvalidSessionName),
            "{name:?}"
        );
    }
}

#[test]
fn accepts_chat_ids() {
    for id in [
        "628000000000@c.us",
        "628000000000@s.whatsapp.net",
        "100000000000001@lid",
        "120363000000000001@g.us",
        "628000000000-1600000000@g.us",
        "status@broadcast",
        "120363000000000002@newsletter",
    ] {
        assert_eq!(ChatId::try_from(id).unwrap().as_str(), id);
    }
}

#[test]
fn refuses_chat_ids() {
    for id in [
        "",
        "628000000000",
        "@c.us",
        "628000000000@",
        "628000000000@example.com",
        "628000000000@c.us@c.us",
        "6280 00000000@c.us",
        "../628000000000@c.us",
        "628000000000@c.us\n",
    ] {
        assert_eq!(
            ChatId::try_from(id),
            Err(DomainError::InvalidChatId),
            "{id:?}"
        );
    }
}

#[test]
fn only_person_chats_are_direct() {
    let direct = [
        "628000000000@c.us",
        "628000000000@s.whatsapp.net",
        "100000000000001@lid",
    ];
    let other = [
        "120363000000000001@g.us",
        "status@broadcast",
        "120363000000000002@newsletter",
    ];
    for id in direct {
        assert!(ChatId::try_from(id).unwrap().is_direct(), "{id}");
    }
    for id in other {
        assert!(!ChatId::try_from(id).unwrap().is_direct(), "{id}");
    }
}

#[test]
fn message_ids() {
    for id in [
        "3EB0C767D0F1A2B3C4D5",
        "false_628000000000@c.us_3EB0C767D0F1A2B3C4D5",
    ] {
        assert_eq!(MessageId::try_from(id).unwrap().as_str(), id);
    }
    for id in ["", "a b", "a/b", &"x".repeat(129)] {
        assert_eq!(MessageId::try_from(id), Err(DomainError::InvalidMessageId));
    }
}

#[test]
fn status_and_engine_use_the_wire_spelling() {
    let spelled = [
        (SessionStatus::Stopped, "\"STOPPED\""),
        (SessionStatus::Starting, "\"STARTING\""),
        (SessionStatus::ScanQrCode, "\"SCAN_QR_CODE\""),
        (SessionStatus::Working, "\"WORKING\""),
        (SessionStatus::Failed, "\"FAILED\""),
    ];
    for (status, json) in spelled {
        assert_eq!(serde_json::to_string(&status).unwrap(), json);
        assert_eq!(serde_json::from_str::<SessionStatus>(json).unwrap(), status);
    }
    assert_eq!(
        serde_json::to_string(&Engine::Fastwa).unwrap(),
        "\"FASTWA\""
    );
    assert!(serde_json::from_str::<Engine>("\"NOWEB\"").is_err());
}

#[test]
fn validated_types_round_trip_through_json() {
    let name = SessionName::try_from("default").unwrap();
    assert_eq!(serde_json::to_string(&name).unwrap(), "\"default\"");
    assert_eq!(
        serde_json::from_str::<SessionName>("\"default\"").unwrap(),
        name
    );
    assert!(serde_json::from_str::<SessionName>("\"../x\"").is_err());
    assert!(serde_json::from_str::<ChatId>("\"nope\"").is_err());
}
