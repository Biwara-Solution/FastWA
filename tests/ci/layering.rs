use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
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
        if inside
            && let Some((name, _)) = line.split_once(['=', ' '])
            && !name.is_empty()
        {
            found.push(name.to_owned());
        }
    }
    found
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
    for (krate, forbidden) in [
        ("fastwa-core", ["rusqlite", "whatsapp_rust", "axum"]),
        ("fastwa-server", ["rusqlite", "whatsapp_rust", "wacore"]),
        ("fastwa-mcp", ["rusqlite", "whatsapp_rust", "fastwa_core"]),
    ] {
        let mut stack = vec![root().join("crates").join(krate).join("src")];
        while let Some(directory) = stack.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    let text = fs::read_to_string(&path).unwrap();
                    for name in forbidden {
                        assert!(
                            !text
                                .lines()
                                .any(|line| line.trim_start().starts_with(&format!("use {name}"))),
                            "{} imports {name}",
                            path.display()
                        );
                    }
                }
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
