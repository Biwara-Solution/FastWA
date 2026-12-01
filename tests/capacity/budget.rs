use std::fs;
use std::path::Path;

use fastwa_core::capacity::{
    CONVERSION_HEADROOM_BYTES, CONVERSION_MEMORY_BYTES, CONVERSION_SCRATCH_BYTES, MIB,
    minimum_container_bytes, sessions_that_fit,
};

fn configuration() -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/configuration.md"))
        .unwrap()
}

#[test]
fn the_container_sizes_the_docs_state_are_the_ones_the_code_computes() {
    let page = configuration();
    let plain = minimum_container_bytes(300, false) / MIB;
    let converting = minimum_container_bytes(300, true) / MIB;
    assert!(page.contains(&format!("| Without video conversion | {plain} |")));
    assert!(page.contains(&format!("| With video conversion | {converting} |")));
    assert!(page.contains(&format!(
        "A 384 MiB container holds {} sessions",
        sessions_that_fit(384 * MIB)
    )));
    assert!(page.contains(&format!(
        "{} MiB of ffmpeg memory and up to {} MiB of `/scratch`",
        CONVERSION_MEMORY_BYTES / MIB,
        CONVERSION_SCRATCH_BYTES / MIB
    )));
    assert!(page.contains(&format!(
        "less than {} MiB is free",
        CONVERSION_HEADROOM_BYTES / MIB
    )));
}

#[test]
fn a_conversion_needs_a_container_it_can_run_in_beside_a_full_worker() {
    assert!(minimum_container_bytes(300, true) > minimum_container_bytes(300, false));
    assert!(sessions_that_fit(384 * MIB) < 100);
    assert!(sessions_that_fit(2048 * MIB) > 300);
}
