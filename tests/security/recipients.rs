use axum::http::{Method, StatusCode};
use fastwa_tests::rig::working_rig;

use crate::probe::key_for;

#[tokio::test]
async fn recipient_lists_also_limit_check_exists_and_profile_pictures() {
    let rig = working_rig().await;
    let narrow = key_for(
        &rig,
        &["contacts:read"],
        &["alpha"],
        &["628000000001"],
        None,
    )
    .await;
    let empty = key_for(&rig, &["contacts:read"], &["alpha"], &[], None).await;
    let wide = key_for(&rig, &["contacts:read"], &["alpha"], &["*"], None).await;
    for (key, path, expected) in [
        (
            &narrow,
            "/api/v1/contacts/check-exists?session=alpha&phone=628000000002",
            StatusCode::FORBIDDEN,
        ),
        (
            &narrow,
            "/api/v1/contacts/profile-picture?session=alpha&contactId=628000000002%40c.us",
            StatusCode::FORBIDDEN,
        ),
        (
            &empty,
            "/api/v1/contacts/check-exists?session=alpha&phone=628000000001",
            StatusCode::FORBIDDEN,
        ),
        (
            &narrow,
            "/api/v1/contacts/check-exists?session=alpha&phone=628000000001",
            StatusCode::OK,
        ),
        (
            &narrow,
            "/api/v1/contacts/profile-picture?session=alpha&contactId=628000000001%40c.us",
            StatusCode::OK,
        ),
        (
            &wide,
            "/api/v1/contacts/check-exists?session=alpha&phone=628000000002",
            StatusCode::OK,
        ),
    ] {
        let reply = rig.send(Method::GET, path, Some(key), Vec::new()).await;
        assert_eq!(reply.status, expected, "{path}");
    }
}

#[tokio::test]
async fn a_recipient_limited_key_cannot_turn_a_lid_into_someone_elses_number() {
    let rig = working_rig().await;
    let lid = fastwa_core::domain::ChatId::try_from("12345@lid").unwrap();
    rig.protocol.know_lid(
        &lid,
        fastwa_core::domain::ChatId::try_from("628000000002@c.us").unwrap(),
    );
    let narrow = key_for(
        &rig,
        &["contacts:read"],
        &["alpha"],
        &["628000000001"],
        None,
    )
    .await;
    let wide = key_for(&rig, &["contacts:read"], &["alpha"], &["*"], None).await;

    let refused = rig
        .send(
            Method::GET,
            "/api/v1/alpha/lids/12345",
            Some(&narrow),
            Vec::new(),
        )
        .await;
    let allowed = rig
        .send(
            Method::GET,
            "/api/v1/alpha/lids/12345",
            Some(&wide),
            Vec::new(),
        )
        .await;

    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    assert_eq!(allowed.status, StatusCode::OK);
}

#[tokio::test]
async fn a_phone_number_does_not_unlock_the_same_digits_on_another_server() {
    let rig = working_rig().await;
    let narrow = key_for(
        &rig,
        &["contacts:read"],
        &["alpha"],
        &["628000000001"],
        None,
    )
    .await;
    for (contact, expected) in [
        ("628000000001%40c.us", StatusCode::OK),
        ("628000000001%40lid", StatusCode::FORBIDDEN),
        ("628000000001%40newsletter", StatusCode::FORBIDDEN),
        ("628000000001%40broadcast", StatusCode::FORBIDDEN),
    ] {
        let path = format!("/api/v1/contacts/profile-picture?session=alpha&contactId={contact}");
        let reply = rig
            .send(Method::GET, &path, Some(&narrow), Vec::new())
            .await;
        assert_eq!(reply.status, expected, "{contact}");
    }
}
