use rustix::io::Errno;
use rustix::process::{DumpableBehavior, Resource, Rlimit, set_dumpable_behavior, setrlimit};

#[derive(Debug, thiserror::Error)]
pub enum HardeningError {
    #[error("core dumps could not be disabled: {0}")]
    CoreLimit(Errno),
    #[error("the process could not be marked non-dumpable: {0}")]
    Dumpable(Errno),
}

pub fn apply() -> Result<(), HardeningError> {
    setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(HardeningError::CoreLimit)?;
    set_dumpable_behavior(DumpableBehavior::NotDumpable).map_err(HardeningError::Dumpable)
}
