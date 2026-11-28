use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};

use landlock::{
    ABI, Access, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, path_beneath_rules,
};
use rustix::process::{Resource, Rlimit, setrlimit};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, SeccompRule, apply_filter};

pub const ARGUMENT: &str = "sandbox-run";
pub const MEMORY_BYTES: u64 = 512 * 1024 * 1024;
pub const CPU_SECONDS: u64 = 120;
pub const OUTPUT_BYTES: u64 = 128 * 1024 * 1024;
const OPEN_FILES: u64 = 64;
const LANDLOCK_ABI: ABI = ABI::V3;
const READ_ONLY_PATHS: [&str; 7] = [
    "/lib",
    "/lib64",
    "/usr/lib",
    "/usr/lib64",
    "/etc/ld.so.cache",
    "/proc/self",
    "/dev/urandom",
];
const LSM_LIST: &str = "/sys/kernel/security/lsm";

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("a resource limit could not be set")]
    Limit,
    #[error("the syscall filter could not be built or applied")]
    Filter,
    #[error("the filesystem boundary could not be built: {0}")]
    Boundary(&'static str),
    #[error("the program could not be started: {0}")]
    Exec(std::io::Error),
    #[error("no program was given")]
    NoProgram,
}

fn allowed_syscalls() -> Vec<i64> {
    let portable = [
        libc::SYS_brk,
        libc::SYS_clock_gettime,
        libc::SYS_clock_nanosleep,
        libc::SYS_clone,
        libc::SYS_clone3,
        libc::SYS_close,
        libc::SYS_dup,
        libc::SYS_dup3,
        libc::SYS_execve,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_fallocate,
        libc::SYS_fcntl,
        libc::SYS_fdatasync,
        libc::SYS_fstat,
        libc::SYS_fstatfs,
        libc::SYS_fsync,
        libc::SYS_ftruncate,
        libc::SYS_futex,
        libc::SYS_getcwd,
        libc::SYS_getdents64,
        libc::SYS_getpid,
        libc::SYS_getrandom,
        libc::SYS_getrlimit,
        libc::SYS_getrusage,
        libc::SYS_gettid,
        libc::SYS_ioctl,
        libc::SYS_lseek,
        libc::SYS_madvise,
        libc::SYS_membarrier,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_mremap,
        libc::SYS_munmap,
        libc::SYS_nanosleep,
        libc::SYS_newfstatat,
        libc::SYS_openat,
        libc::SYS_pipe2,
        libc::SYS_ppoll,
        libc::SYS_pread64,
        libc::SYS_prctl,
        libc::SYS_prlimit64,
        libc::SYS_pwrite64,
        libc::SYS_read,
        libc::SYS_readlinkat,
        libc::SYS_readv,
        libc::SYS_renameat,
        libc::SYS_rseq,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sched_getaffinity,
        libc::SYS_sched_yield,
        libc::SYS_set_robust_list,
        libc::SYS_set_tid_address,
        libc::SYS_sigaltstack,
        libc::SYS_statx,
        libc::SYS_tgkill,
        libc::SYS_uname,
        libc::SYS_unlinkat,
        libc::SYS_write,
        libc::SYS_writev,
    ];
    #[cfg(target_arch = "x86_64")]
    let legacy = [
        libc::SYS_access,
        libc::SYS_arch_prctl,
        libc::SYS_open,
        libc::SYS_poll,
        libc::SYS_readlink,
        libc::SYS_stat,
        libc::SYS_lstat,
        libc::SYS_unlink,
    ];
    #[cfg(not(target_arch = "x86_64"))]
    let legacy: [i64; 0] = [];
    portable.into_iter().chain(legacy).collect()
}

fn filter() -> Result<BpfProgram, SandboxError> {
    let rules: BTreeMap<i64, Vec<SeccompRule>> = allowed_syscalls()
        .into_iter()
        .map(|number| (number, Vec::new()))
        .collect();
    let architecture = std::env::consts::ARCH
        .try_into()
        .map_err(|_| SandboxError::Filter)?;
    SeccompFilter::new(
        rules,
        SeccompAction::KillProcess,
        SeccompAction::Allow,
        architecture,
    )
    .map_err(|_| SandboxError::Filter)?
    .try_into()
    .map_err(|_| SandboxError::Filter)
}

fn limit(resource: Resource, value: u64) -> Result<(), SandboxError> {
    setrlimit(
        resource,
        Rlimit {
            current: Some(value),
            maximum: Some(value),
        },
    )
    .map_err(|_| SandboxError::Limit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    Enforced,
    Partial,
    Unavailable,
}

pub fn confine_filesystem(workdir: &Path, program: &Path) -> Result<Boundary, SandboxError> {
    if workdir.parent().is_none() {
        return Err(SandboxError::Boundary("the working folder is the root"));
    }
    let abi = LANDLOCK_ABI;
    let restricted = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))
        .and_then(landlock::Ruleset::create)
        .and_then(|ruleset| {
            ruleset.add_rules(path_beneath_rules(
                READ_ONLY_PATHS,
                AccessFs::from_read(abi),
            ))
        })
        .and_then(|ruleset| {
            ruleset.add_rules(path_beneath_rules([program], AccessFs::from_read(abi)))
        })
        .and_then(|ruleset| {
            ruleset.add_rules(path_beneath_rules([workdir], AccessFs::from_all(abi)))
        })
        .and_then(landlock::RulesetCreated::restrict_self);
    Ok(match restricted.map(|status| status.ruleset) {
        Ok(landlock::RulesetStatus::FullyEnforced) => Boundary::Enforced,
        Ok(landlock::RulesetStatus::PartiallyEnforced) => Boundary::Partial,
        Ok(landlock::RulesetStatus::NotEnforced) | Err(_) => Boundary::Unavailable,
    })
}

#[must_use]
pub fn landlock_missing_from_kernel() -> bool {
    std::fs::read_to_string(LSM_LIST)
        .is_ok_and(|list| !list.split(',').any(|lsm| lsm.trim() == "landlock"))
}

#[must_use]
pub fn exec_confined(program: &OsStr, args: &[OsString]) -> SandboxError {
    let confined = (|| {
        limit(Resource::As, MEMORY_BYTES)?;
        limit(Resource::Cpu, CPU_SECONDS)?;
        limit(Resource::Fsize, OUTPUT_BYTES)?;
        limit(Resource::Nofile, OPEN_FILES)?;
        limit(Resource::Core, 0)?;
        let workdir = std::env::current_dir().map_err(SandboxError::Exec)?;
        if confine_filesystem(&workdir, Path::new(program))? == Boundary::Unavailable {
            eprintln!("landlock is not available; the program runs without a filesystem boundary");
        }
        let program_filter = filter()?;
        apply_filter(&program_filter).map_err(|_| SandboxError::Filter)
    })();
    if let Err(error) = confined {
        return error;
    }
    let failure = Command::new(program)
        .args(args)
        .env_clear()
        .env("MALLOC_ARENA_MAX", "1")
        .exec();
    SandboxError::Exec(failure)
}

#[must_use]
pub fn run(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let Some(program) = args.next() else {
        eprintln!("{}", SandboxError::NoProgram);
        return ExitCode::FAILURE;
    };
    let rest: Vec<OsString> = args.collect();
    eprintln!("{}", exec_confined(&program, &rest));
    ExitCode::FAILURE
}
