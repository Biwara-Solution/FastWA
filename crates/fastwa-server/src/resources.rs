use std::fs;
use std::path::{Path, PathBuf};

use fastwa_core::capacity::Capacity;
use fastwa_core::port::{ResourceStats, ResourceUsage, StatsError};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const PROC_ROOT: &str = "/proc";
const KIB: u64 = 1024;

pub struct LinuxStats {
    cgroup: PathBuf,
    proc_root: PathBuf,
    data_dir: PathBuf,
}

impl LinuxStats {
    #[must_use]
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_roots(CGROUP_ROOT.into(), PROC_ROOT.into(), data_dir)
    }

    #[must_use]
    pub fn with_roots(cgroup: PathBuf, proc_root: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            cgroup,
            proc_root,
            data_dir,
        }
    }

    fn proc_text(&self, file: &str) -> Result<String, StatsError> {
        fs::read_to_string(self.proc_root.join(file))
            .map_err(|error| StatsError(format!("cannot read {file}: {error}")))
    }

    fn memory(&self) -> Result<(u64, u64), StatsError> {
        let limit = read_number(&self.cgroup.join("memory.max"));
        let current = read_number(&self.cgroup.join("memory.current"));
        if let (Some(limit), Some(current)) = (limit, current) {
            let reclaimable = fs::read_to_string(self.cgroup.join("memory.stat"))
                .ok()
                .and_then(|text| field(&text, "inactive_file"))
                .unwrap_or(0);
            return Ok((current.saturating_sub(reclaimable), limit));
        }
        let meminfo = self.proc_text("meminfo")?;
        let kib = |key| {
            field(&meminfo, key)
                .map(|value| value.saturating_mul(KIB))
                .ok_or_else(|| StatsError(format!("meminfo has no {key}")))
        };
        let total = kib("MemTotal:")?;
        Ok((total.saturating_sub(kib("MemAvailable:")?), total))
    }

    fn rss(&self) -> Result<u64, StatsError> {
        field(&self.proc_text("self/status")?, "VmRSS:")
            .map(|value| value.saturating_mul(KIB))
            .ok_or_else(|| StatsError("status has no VmRSS".into()))
    }

    fn disk(&self) -> Result<(u64, u64), StatsError> {
        let stat = rustix::fs::statvfs(&self.data_dir)
            .map_err(|error| StatsError(format!("cannot read disk usage: {error}")))?;
        let used = stat
            .f_blocks
            .saturating_sub(stat.f_bfree)
            .saturating_mul(stat.f_frsize);
        let available = stat.f_bavail.saturating_mul(stat.f_frsize);
        Ok((used, used.saturating_add(available)))
    }
}

fn read_number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        line.strip_prefix(key)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

impl ResourceStats for LinuxStats {
    fn sample(&self) -> Result<ResourceUsage, StatsError> {
        let (memory_used_bytes, memory_limit_bytes) = self.memory()?;
        let (disk_used_bytes, disk_total_bytes) = self.disk()?;
        Ok(ResourceUsage {
            rss_bytes: self.rss()?,
            memory_used_bytes,
            memory_limit_bytes,
            disk_used_bytes,
            disk_total_bytes,
        })
    }
}

pub fn refresh_or_keep(capacity: &Capacity) {
    if let Err(error) = capacity.refresh() {
        tracing::warn!(%error, "resource stats failed; keeping the last capacity decision");
    }
}
