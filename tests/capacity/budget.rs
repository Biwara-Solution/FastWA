use fastwa_core::capacity::{MIB, minimum_container_bytes, sessions_that_fit};

#[test]
fn a_conversion_needs_a_container_it_can_run_in_beside_a_full_worker() {
    assert!(minimum_container_bytes(300, true) > minimum_container_bytes(300, false));
    assert!(sessions_that_fit(384 * MIB) < 100);
    assert!(sessions_that_fit(2048 * MIB) > 300);
}
