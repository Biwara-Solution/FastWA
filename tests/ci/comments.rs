use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn sources() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack: Vec<PathBuf> = ["crates", "tests", "fuzz", "spikes"]
        .iter()
        .map(|folder| root().join(folder))
        .collect();
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "target" && name != "fixtures" && name != "out" && name != "data" {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }
    found
}

fn comment_at(text: &str) -> Option<usize> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    let mut line = 1;
    while index < chars.len() {
        let current = chars[index];
        if current == '\n' {
            line += 1;
        }
        if current == '/' && matches!(chars.get(index + 1), Some('/' | '*')) {
            return Some(line);
        }
        if current == '"' {
            index += 1;
            while index < chars.len() && chars[index] != '"' {
                if chars[index] == '\\' {
                    index += 1;
                }
                if chars.get(index) == Some(&'\n') {
                    line += 1;
                }
                index += 1;
            }
        } else if current == 'r'
            && index
                .checked_sub(1)
                .is_none_or(|before| !chars[before].is_alphanumeric() && chars[before] != '_')
            && matches!(chars.get(index + 1), Some('"' | '#'))
        {
            let mut hashes = 0;
            let mut cursor = index + 1;
            while chars.get(cursor) == Some(&'#') {
                hashes += 1;
                cursor += 1;
            }
            if chars.get(cursor) == Some(&'"') {
                let closing: String = std::iter::once('"')
                    .chain(std::iter::repeat_n('#', hashes))
                    .collect();
                let closing: Vec<char> = closing.chars().collect();
                cursor += 1;
                while cursor < chars.len()
                    && chars[cursor..]
                        .iter()
                        .take(closing.len())
                        .ne(closing.iter())
                {
                    if chars[cursor] == '\n' {
                        line += 1;
                    }
                    cursor += 1;
                }
                index = cursor + closing.len() - 1;
            }
        } else if current == '\'' {
            if chars.get(index + 1) == Some(&'\\') {
                index += 2;
                while index < chars.len() && chars[index] != '\'' {
                    index += 1;
                }
            } else if chars.get(index + 2) == Some(&'\'') {
                index += 2;
            }
        }
        index += 1;
    }
    None
}

#[test]
fn no_source_file_carries_a_comment() {
    let files = sources();
    assert!(files.len() > 100, "{}", files.len());
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        if let Some(line) = comment_at(&text) {
            panic!("{}:{line} holds a comment", file.display());
        }
    }
}

#[test]
fn no_crate_carries_its_own_tests() {
    for file in sources() {
        if file.strip_prefix(root().join("crates")).is_err() {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("#[cfg(test)]"), "{}", file.display());
        for marker in ["#[test]", "::test]", "cfg(any(test", "cfg(all(test"] {
            assert!(!text.contains(marker), "{} holds {marker}", file.display());
        }
    }
}

#[test]
fn no_source_file_holds_a_raw_control_byte() {
    for file in sources() {
        let bytes = fs::read(&file).unwrap();
        let found = bytes
            .iter()
            .any(|byte| *byte < 0x09 || (0x0E..0x20).contains(byte));
        assert!(!found, "{} holds a raw control byte", file.display());
    }
}
