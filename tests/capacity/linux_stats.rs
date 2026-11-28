use std::fs;
use std::path::Path;

use fastwa_core::port::ResourceStats;
use fastwa_server::resources::LinuxStats;
use tempfile::TempDir;

const MEMINFO: &str =
    "MemTotal:        4194304 kB\nMemFree:          100000 kB\nMemAvailable:    1048576 kB\n";
const STATUS: &str = "Name:\tfastwa\nVmRSS:\t   51200 kB\nThreads:\t8\n";

struct Roots {
    cgroup: TempDir,
    proc_root: TempDir,
    data: TempDir,
}

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn fixture() -> Roots {
    let roots = Roots {
        cgroup: tempfile::tempdir().unwrap(),
        proc_root: tempfile::tempdir().unwrap(),
        data: tempfile::tempdir().unwrap(),
    };
    write(roots.proc_root.path(), "meminfo", MEMINFO);
    write(roots.proc_root.path(), "self/status", STATUS);
    roots
}

fn stats(roots: &Roots) -> LinuxStats {
    LinuxStats::with_roots(
        roots.cgroup.path().to_path_buf(),
        roots.proc_root.path().to_path_buf(),
        roots.data.path().to_path_buf(),
    )
}

#[test]
fn memory_comes_from_the_cgroup_without_the_reclaimable_page_cache() {
    let roots = fixture();
    write(roots.cgroup.path(), "memory.max", "2147483648\n");
    write(roots.cgroup.path(), "memory.current", "1610612736\n");
    write(
        roots.cgroup.path(),
        "memory.stat",
        "anon 1048576\ninactive_file 536870912\nactive_file 4096\n",
    );
    let usage = stats(&roots).sample().unwrap();
    assert_eq!(usage.memory_limit_bytes, 2_147_483_648);
    assert_eq!(usage.memory_used_bytes, 1_073_741_824);
    assert_eq!(usage.rss_bytes, 51_200 * 1024);
}

#[test]
fn memory_falls_back_to_proc_when_the_cgroup_has_no_limit_or_is_missing() {
    let roots = fixture();
    write(roots.cgroup.path(), "memory.max", "max\n");
    write(roots.cgroup.path(), "memory.current", "1610612736\n");
    let unlimited = stats(&roots).sample().unwrap();
    assert_eq!(unlimited.memory_limit_bytes, 4_194_304 * 1024);
    assert_eq!(unlimited.memory_used_bytes, (4_194_304 - 1_048_576) * 1024);

    let missing = LinuxStats::with_roots(
        roots.cgroup.path().join("absent"),
        roots.proc_root.path().to_path_buf(),
        roots.data.path().to_path_buf(),
    )
    .sample()
    .unwrap();
    assert_eq!(missing.memory_limit_bytes, unlimited.memory_limit_bytes);
}

#[test]
fn disk_comes_from_the_filesystem_of_the_data_directory() {
    let roots = fixture();
    write(roots.cgroup.path(), "memory.max", "max\n");
    let usage = stats(&roots).sample().unwrap();
    assert!(usage.disk_total_bytes > 0);
    assert!(usage.disk_used_bytes <= usage.disk_total_bytes);
}

#[test]
fn a_source_that_cannot_be_read_is_an_error_not_a_zero() {
    let roots = fixture();
    fs::remove_file(roots.proc_root.path().join("meminfo")).unwrap();
    assert!(stats(&roots).sample().is_err());

    let roots = fixture();
    fs::remove_file(roots.proc_root.path().join("self/status")).unwrap();
    write(roots.cgroup.path(), "memory.max", "max\n");
    assert!(stats(&roots).sample().is_err());

    let roots = fixture();
    let gone = LinuxStats::with_roots(
        roots.cgroup.path().to_path_buf(),
        roots.proc_root.path().to_path_buf(),
        roots.data.path().join("absent"),
    );
    assert!(gone.sample().is_err());
}
