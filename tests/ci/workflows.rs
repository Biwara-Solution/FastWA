use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn workflows() -> Vec<(String, String)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root().join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "yml") {
            let text = fs::read_to_string(&path).unwrap();
            found.push((
                path.file_name().unwrap().to_string_lossy().into_owned(),
                text,
            ));
        }
    }
    assert!(found.len() >= 3);
    found
}

#[test]
fn every_cargo_command_in_a_workflow_is_locked() {
    for (name, text) in workflows() {
        for line in text.lines().map(str::trim) {
            let command = line
                .trim_start_matches("- run: ")
                .trim_start_matches("run: ");
            let builds = ["build", "test", "clippy", "check", "install"]
                .iter()
                .any(|verb| command.starts_with(&format!("cargo {verb}")));
            if builds {
                assert!(command.contains("--locked"), "{name}: {line}");
            }
        }
    }
}

#[test]
fn every_action_and_image_in_a_workflow_is_pinned_by_digest() {
    for (name, text) in workflows() {
        for line in text.lines().map(str::trim) {
            if let Some(action) = line
                .strip_prefix("- uses: ")
                .or_else(|| line.strip_prefix("uses: "))
            {
                if action.starts_with("./") {
                    continue;
                }
                let (_, version) = action.split_once('@').unwrap_or((action, ""));
                assert!(
                    version.len() == 40 && version.bytes().all(|byte| byte.is_ascii_hexdigit()),
                    "{name}: {line}"
                );
            }
            if let Some(image) = line.strip_prefix("TRIVY: ") {
                assert!(image.contains("@sha256:"), "{name}: {line}");
            }
        }
    }
}

#[test]
fn the_release_waits_for_the_gates_and_scans_what_it_pushes() {
    let release = fs::read_to_string(root().join(".github/workflows/release.yml")).unwrap();
    assert!(release.contains("uses: ./.github/workflows/checks.yml"));
    assert!(release.contains("needs: gates"));
    assert!(release.contains("push-by-digest=true"));
    assert!(release.contains("git merge-base --is-ancestor"));
    assert!(!release.contains("/var/run/docker.sock"));
    assert!(release.contains("ubuntu-24.04-arm"));
    assert!(release.contains("^version = \\\"${GITHUB_REF_NAME#v}\\\"\" Cargo.toml"));
    assert!(release.contains("grep -q \"fastwa:${GITHUB_REF_NAME#v}\" README.md"));
}

#[test]
fn the_nightly_fuzz_runs_only_when_the_code_changed() {
    let nightly = fs::read_to_string(root().join(".github/workflows/nightly.yml")).unwrap();
    assert!(nightly.contains("needs: changes"));
    assert!(nightly.contains("git log --since=25.hours"));
    assert!(!nightly.contains("rust-toolchain@nightly"));
}

#[test]
fn the_pull_request_gate_runs_on_every_change_and_cancels_what_it_replaces() {
    let checks = fs::read_to_string(root().join(".github/workflows/checks.yml")).unwrap();
    assert!(!checks.contains("paths-ignore"));
    assert!(checks.contains("cancel-in-progress: true"));
    assert!(checks.contains("--all-features"));
    assert!(checks.contains("fuzz/Cargo.toml"));
    assert!(checks.contains("docker/build-push-action"));
}

#[test]
fn the_declared_rust_version_is_the_toolchain_the_gate_runs() {
    let manifest = fs::read_to_string(root().join("Cargo.toml")).unwrap();
    let toolchain = fs::read_to_string(root().join("rust-toolchain.toml")).unwrap();
    let declared = manifest
        .lines()
        .find_map(|line| line.strip_prefix("rust-version = \""))
        .unwrap()
        .trim_end_matches('"')
        .to_owned();
    let channel = toolchain
        .lines()
        .find_map(|line| line.strip_prefix("channel = \""))
        .unwrap()
        .trim_end_matches('"')
        .to_owned();
    let minor: Vec<&str> = channel.split('.').take(2).collect();
    assert_eq!(declared, minor.join("."));
}

#[test]
fn the_tests_crate_declares_no_dependency_it_does_not_use() {
    let manifest = fs::read_to_string(root().join("tests/Cargo.toml")).unwrap();
    assert!(!manifest.contains("http-body-util"));
}
