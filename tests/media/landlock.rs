use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fastwa_server::sandbox::{Boundary, confine_filesystem};

const CHILD_DIR: &str = "FASTWA_LANDLOCK_DIR";
const UNAVAILABLE_EXIT: i32 = 3;

#[test]
fn landlock_child() {
    let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) else {
        return;
    };
    let work = dir.join("work");
    let boundary = confine_filesystem(&work, Path::new("/bin/sh")).unwrap();
    if boundary == Boundary::Unavailable {
        std::process::exit(UNAVAILABLE_EXIT);
    }
    assert!(fs::read(dir.join("secret")).is_err());
    assert!(fs::read("/etc/passwd").is_err());
    assert!(fs::write(dir.join("elsewhere"), b"x").is_err());
    assert!(fs::read_dir(&dir).is_err());
    assert_eq!(fs::read(work.join("in")).unwrap(), b"input");
    fs::write(work.join("out.mp4"), b"output").unwrap();
    assert!(fs::read_dir("/usr/lib").is_ok());
    assert!(fs::read("/bin/sh").is_ok());
}

#[test]
fn a_confined_process_reads_and_writes_only_its_work_folder() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("work")).unwrap();
    fs::write(dir.path().join("work/in"), b"input").unwrap();
    fs::write(dir.path().join("secret"), b"secret").unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "landlock::landlock_child", "--nocapture"])
        .env(CHILD_DIR, dir.path())
        .output()
        .unwrap();

    match output.status.code() {
        Some(0) => {
            assert_eq!(
                fs::read(dir.path().join("work/out.mp4")).unwrap(),
                b"output"
            );
            assert!(!dir.path().join("elsewhere").exists());
        }
        Some(UNAVAILABLE_EXIT) => eprintln!("landlock is not available on this kernel"),
        other => panic!(
            "{other:?}\n{}",
            String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr)
        ),
    }
}
