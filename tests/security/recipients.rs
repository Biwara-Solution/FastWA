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
