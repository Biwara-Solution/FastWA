use std::collections::HashMap;

use fastwa_server::config::{Config, ConfigError};
use fastwa_tests::rig::{ADMIN_KEY, MASTER_KEY_HEX};

fn read(pairs: &[(&str, String)]) -> Result<Config, ConfigError> {
    let env: HashMap<String, String> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    Config::from_lookup(|name| env.get(name).cloned())
}

fn secret_file(dir: &tempfile::TempDir, name: &str, content: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn the_key_files_are_read_trimmed_and_win_over_the_plain_variables() {
    let dir = tempfile::tempdir().unwrap();
    let admin = secret_file(&dir, "admin", &format!("{ADMIN_KEY}\r\n"));
    let master = secret_file(&dir, "master", &format!("{MASTER_KEY_HEX}\n\n"));
    let config = read(&[
        ("FASTWA_API_KEY_FILE", admin),
        ("FASTWA_API_KEY", "plain-admin".to_owned()),
        ("FASTWA_MASTER_KEY_FILE", master),
        ("FASTWA_MASTER_KEY", "not even hex".to_owned()),
    ])
    .unwrap();
    assert_eq!(config.admin_key.expose(), ADMIN_KEY);
    assert_eq!(config.master_key.unwrap().expose(), MASTER_KEY_HEX);
}

#[test]
fn a_file_alone_is_enough_and_the_plain_variables_still_work_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let admin = secret_file(&dir, "admin", ADMIN_KEY);
    let from_file = read(&[("FASTWA_API_KEY_FILE", admin)]).unwrap();
    assert_eq!(from_file.admin_key.expose(), ADMIN_KEY);
    assert!(from_file.master_key.is_none());
    let plain = read(&[("FASTWA_API_KEY", ADMIN_KEY.to_owned())]).unwrap();
    assert_eq!(plain.admin_key.expose(), ADMIN_KEY);
}

#[test]
fn a_file_that_cannot_be_read_or_is_empty_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent").to_string_lossy().into_owned();
    let empty = secret_file(&dir, "empty", " \n");
    for (name, path) in [
        ("FASTWA_API_KEY_FILE", missing.clone()),
        ("FASTWA_API_KEY_FILE", empty.clone()),
        ("FASTWA_MASTER_KEY_FILE", missing),
        ("FASTWA_MASTER_KEY_FILE", empty),
    ] {
        let error = read(&[
            ("FASTWA_API_KEY", ADMIN_KEY.to_owned()),
            (name, path.clone()),
        ])
        .unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid { name: reported, .. } if *reported == name),
            "{error:?}"
        );
        assert!(!error.to_string().contains(&path));
    }
}

#[test]
fn a_master_key_file_that_is_not_hex_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let master = secret_file(&dir, "master", "too short");
    let error = read(&[
        ("FASTWA_API_KEY", ADMIN_KEY.to_owned()),
        ("FASTWA_MASTER_KEY_FILE", master),
    ])
    .unwrap_err();
    assert!(matches!(
        error,
        ConfigError::Invalid {
            name: "FASTWA_MASTER_KEY",
            ..
        }
    ));
}

#[test]
fn a_key_file_over_4_kib_is_refused_and_one_of_exactly_4_kib_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let exact = secret_file(&dir, "exact", &"a".repeat(4096));
    let over = secret_file(&dir, "over", &"a".repeat(4097));
    let config = read(&[("FASTWA_API_KEY_FILE", exact)]).unwrap();
    assert_eq!(config.admin_key.expose().len(), 4096);
    let error = read(&[("FASTWA_API_KEY_FILE", over)]).unwrap_err();
    assert!(matches!(
        error,
        ConfigError::Invalid {
            name: "FASTWA_API_KEY_FILE",
            ..
        }
    ));
}

#[test]
fn a_directory_and_a_device_are_not_key_files() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_string_lossy().into_owned();
    for path in [folder, "/dev/zero".to_owned()] {
        let error = read(&[("FASTWA_API_KEY_FILE", path)]).unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Invalid {
                name: "FASTWA_API_KEY_FILE",
                ..
            }
        ));
    }
}

#[cfg(unix)]
#[test]
fn a_key_file_open_to_group_or_others_is_reported_by_variable_name() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let admin = secret_file(&dir, "admin", ADMIN_KEY);
    let master = secret_file(&dir, "master", MASTER_KEY_HEX);
    let set_mode = |path: &str, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(&admin, 0o600);
    set_mode(&master, 0o600);
    let tight = read(&[
        ("FASTWA_API_KEY_FILE", admin.clone()),
        ("FASTWA_MASTER_KEY_FILE", master.clone()),
    ])
    .unwrap();
    assert_eq!(tight.loose_secret_files, Vec::<&str>::new());

    set_mode(&master, 0o640);
    set_mode(&admin, 0o604);
    let loose = read(&[
        ("FASTWA_API_KEY_FILE", admin),
        ("FASTWA_MASTER_KEY_FILE", master),
    ])
    .unwrap();
    assert_eq!(
        loose.loose_secret_files,
        ["FASTWA_API_KEY_FILE", "FASTWA_MASTER_KEY_FILE"]
    );
}
