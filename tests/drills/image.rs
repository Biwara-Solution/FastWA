use std::process::Command;
use std::time::Duration;

use crate::harness::{docker, env_or, wait_until};

const ADMIN_KEY: &str = "image-drill-admin-key-000000000000000";
const FIND_WORKER: &str = "for p in /proc/[0-9]*; do [ \"$(cat $p/comm 2>/dev/null)\" = fastwa ] && echo ${p#/proc/}; done | head -n 1";
const CORE_LINE: &str = "Max core file size";

struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
    }
}

fn start(image: &str) -> Container {
    let name = format!("fastwa-image-drill-{}", std::process::id());
    let admin_key = format!("FASTWA_API_KEY={ADMIN_KEY}");
    docker(&[
        "run",
        "-d",
        "--name",
        &name,
        "--ulimit",
        "core=0",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--read-only",
        "--user",
        "10001:10001",
        "--pids-limit",
        "256",
        "--memory",
        "512m",
        "--memory-swap",
        "512m",
        "--tmpfs",
        "/scratch:size=128m,uid=10001,mode=0700",
        "--tmpfs",
        "/data:uid=10001,mode=0700",
        "-e",
        &admin_key,
        image,
    ]);
    Container(name)
}

fn worker_pid(container: &str) -> String {
    Command::new("docker")
        .args(["exec", container, "sh", "-c", FIND_WORKER])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn reads_environ(container: &str, pid: &str) -> bool {
    Command::new("docker")
        .args([
            "exec",
            container,
            "sh",
            "-c",
            &format!("cat /proc/{pid}/environ > /dev/null"),
        ])
        .status()
        .is_ok_and(|status| status.success())
}

fn core_limit_fields(container: &str, pid: &str) -> Vec<String> {
    let limits = docker(&["exec", container, "cat", &format!("/proc/{pid}/limits")]);
    let line = limits
        .lines()
        .find(|line| line.starts_with(CORE_LINE))
        .unwrap_or_else(|| panic!("no core line in the limits of {pid}"));
    line[CORE_LINE.len()..]
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

#[test]
#[ignore = "runs the image under docker, see docs/drills.md"]
fn the_image_runs_with_no_core_file_and_a_non_dumpable_worker() {
    let image = env_or("FASTWA_DRILL_IMAGE", "fastwa:dev");
    let container = start(&image);
    let mut worker = String::new();
    assert!(
        wait_until(Duration::from_secs(30), || {
            worker = worker_pid(&container.0);
            !worker.is_empty() && docker(&["logs", &container.0]).contains("listening")
        }),
        "the worker never started: {}",
        docker(&["logs", &container.0])
    );

    for pid in ["1", worker.as_str()] {
        let fields = core_limit_fields(&container.0, pid);
        assert_eq!(fields[..2], ["0", "0"], "core limit of process {pid}");
    }
    assert!(
        reads_environ(&container.0, "1"),
        "the control process is unreadable"
    );
    assert!(
        !reads_environ(&container.0, &worker),
        "the worker is dumpable: its environment can be read"
    );
}
