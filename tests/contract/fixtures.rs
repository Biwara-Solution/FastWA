use std::fs;
use std::path::PathBuf;

use serde_json::{Map, Value};

pub struct Fixture {
    pub file: PathBuf,
    pub json: Value,
}

pub fn load(folder: &str) -> Vec<Fixture> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("contract/fixtures")
        .join(folder);
    let mut files: Vec<PathBuf> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no fixtures in {}", directory.display());
    files
        .into_iter()
        .map(|file| {
            let json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            Fixture { file, json }
        })
        .collect()
}

pub fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let members: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", Value::from(key.as_str()), canonical(&map[key])))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

pub fn mask_volatile(body: &mut Value, volatile: &Value) {
    let empty = Map::new();
    for (pointer, prefix) in volatile.as_object().unwrap_or(&empty) {
        let prefix = prefix.as_str().unwrap();
        let shown = body.to_string();
        let slot = body
            .pointer_mut(pointer)
            .unwrap_or_else(|| panic!("{pointer} is missing from {shown}"));
        let text = slot.as_str().unwrap_or_default();
        assert!(
            text.starts_with(prefix),
            "{pointer} is {slot}, not {prefix}..."
        );
        *slot = Value::from(prefix);
    }
}
