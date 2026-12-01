use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn dependency_name(line: &str) -> Option<&str> {
    let name = line.split(['=', ' ', '.']).next()?;
    (!name.is_empty() && !name.starts_with('#')).then_some(name)
}

fn dependencies(krate: &str) -> Vec<String> {
    let text = fs::read_to_string(root().join("crates").join(krate).join("Cargo.toml")).unwrap();
    let mut inside = false;
    let mut found = Vec::new();
    for line in text.lines() {
        if line.starts_with('[') {
            inside = line == "[dependencies]";
            continue;
        }
        if inside && let Some(name) = dependency_name(line) {
            found.push(name.to_owned());
        }
    }
    found
}

#[test]
fn a_workspace_dependency_line_names_its_crate() {
    assert_eq!(
        dependency_name("rusqlite.workspace = true"),
        Some("rusqlite")
    );
    assert_eq!(
        dependency_name("tokio = { workspace = true, features = [\"rt\"] }"),
        Some("tokio")
    );
    assert_eq!(
        dependency_name("fastwa-core = { path = \"../fastwa-core\" }"),
        Some("fastwa-core")
    );
    assert_eq!(dependency_name(""), None);
}

#[test]
fn each_crate_depends_on_the_crates_the_layout_table_allows() {
    let allowed: [(&str, &[&str]); 5] = [
        ("fastwa-core", &[]),
        ("fastwa-store", &["fastwa-core"]),
        ("fastwa-whatsapp", &["fastwa-core"]),
        (
            "fastwa-server",
            &["fastwa-core", "fastwa-store", "fastwa-whatsapp"],
        ),
        ("fastwa-mcp", &[]),
    ];
    for (krate, internal) in allowed {
        let found: Vec<String> = dependencies(krate)
            .into_iter()
            .filter(|name| name.starts_with("fastwa-"))
            .collect();
        for name in &found {
            assert!(
                internal.contains(&name.as_str()),
                "{krate} depends on {name}"
            );
        }
    }
}

#[test]
fn only_the_store_opens_sqlite_and_only_the_whatsapp_crate_imports_the_library() {
    for krate in [
        "fastwa-core",
        "fastwa-whatsapp",
        "fastwa-server",
        "fastwa-mcp",
    ] {
        assert!(
            !dependencies(krate).iter().any(|name| name == "rusqlite"),
            "{krate}"
        );
    }
    for krate in ["fastwa-core", "fastwa-store", "fastwa-server", "fastwa-mcp"] {
        let names = dependencies(krate);
        assert!(!names.iter().any(|name| name == "whatsapp-rust"), "{krate}");
    }
}

#[test]
fn the_sources_import_only_what_their_crate_may() {
    let forbidden: [(&str, &[&str]); 5] = [
        (
            "fastwa-core",
            &["rusqlite", "whatsapp_rust", "wacore", "axum"],
        ),
        ("fastwa-store", &["whatsapp_rust", "wacore", "axum"]),
        ("fastwa-whatsapp", &["rusqlite", "axum"]),
        ("fastwa-server", &["rusqlite", "whatsapp_rust", "wacore"]),
        (
            "fastwa-mcp",
            &["rusqlite", "whatsapp_rust", "wacore", "fastwa_core"],
        ),
    ];
    for (krate, names) in forbidden {
        for (path, text) in crate_sources(krate) {
            for name in names {
                let used = text.lines().any(|line| {
                    let line = line.trim_start();
                    line.starts_with(&format!("use {name}"))
                        || line.starts_with(&format!("pub use {name}"))
                        || line.contains(&format!(" {name}::"))
                        || line.contains(&format!("({name}::"))
                });
                assert!(!used, "{} uses {name}", path.display());
            }
        }
    }
}

fn crate_sources(krate: &str) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut stack = vec![root().join("crates").join(krate).join("src")];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
                found.push((path, text));
            }
        }
    }
    found
}

#[test]
fn the_shared_helpers_are_written_once() {
    for krate in ["fastwa-store", "fastwa-whatsapp", "fastwa-server"] {
        for (path, text) in crate_sources(krate) {
            for copy in ["fn hex(", "fn locked<", "fn millis(duration"] {
                assert!(
                    !text.contains(copy),
                    "{} carries its own {copy}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn no_port_file_passes_two_hundred_lines() {
    for (path, text) in crate_sources("fastwa-core") {
        if path.components().any(|part| part.as_os_str() == "port") {
            assert!(
                text.lines().count() <= 200,
                "{} is too long",
                path.display()
            );
        }
    }
}
