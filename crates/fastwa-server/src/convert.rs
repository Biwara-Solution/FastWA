use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::events::hex;
use fastwa_core::media::{Format, SNIFF_BYTES, sniff};
use fastwa_core::port::{ConvertError, Converter, Spool, SpoolError, SpoolId};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::sandbox::{ARGUMENT, OUTPUT_BYTES};

pub const CONVERT_TIMEOUT: Duration = Duration::from_secs(120);
const COPY_BYTES: usize = 64 * 1024;
const SCRATCH_MODE: u32 = 0o700;
const INPUT_NAME: &str = "in";
const OUTPUT_NAME: &str = "out.mp4";

#[derive(Debug, Clone)]
pub enum Launch {
    Sandboxed {
        ffmpeg: PathBuf,
        helper: Option<PathBuf>,
    },
    Direct {
        program: PathBuf,
        args: Vec<OsString>,
    },
}

fn failed(error: impl std::fmt::Display) -> ConvertError {
    ConvertError::Failed(error.to_string())
}

fn demuxer(format: Format) -> Option<&'static str> {
    match format {
        Format::Mp4 | Format::QuickTime | Format::ThreeGp => Some("mov,mp4,m4a,3gp,3g2,mj2"),
        Format::Webm => Some("matroska,webm"),
        Format::Avi => Some("avi"),
        _ => None,
    }
}

fn ffmpeg_arguments(demuxer: &str) -> Vec<OsString> {
    let drefs: &[&str] = if demuxer.starts_with("mov,") {
        &["-enable_drefs", "0"]
    } else {
        &[]
    };
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        demuxer,
    ]
    .into_iter()
    .chain(drefs.iter().copied())
    .chain([
        "-i",
        INPUT_NAME,
        "-threads",
        "1",
        "-map",
        "0:v:0",
        "-map",
        "0:a:0?",
        "-vf",
        "scale=trunc(iw/2)*2:trunc(ih/2)*2",
        "-c:v",
        "libopenh264",
        "-pix_fmt",
        "yuv420p",
        "-b:v",
        "1500k",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
        "-y",
        OUTPUT_NAME,
    ])
    .map(OsString::from)
    .collect()
}

#[must_use]
pub fn is_tmpfs(path: &Path) -> bool {
    let (Ok(target), Ok(mounts)) = (fs::canonicalize(path), fs::read_to_string("/proc/mounts"))
    else {
        return false;
    };
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (_, point, kind) = (fields.next()?, fields.next()?, fields.next()?);
            let point = point.replace("\\040", " ");
            target
                .starts_with(&point)
                .then(|| (point.len(), kind == "tmpfs"))
        })
        .max_by_key(|(depth, _)| *depth)
        .is_some_and(|(_, tmpfs)| tmpfs)
}

struct Workdir(PathBuf);

impl Workdir {
    fn create(scratch: &Path) -> Result<Self, ConvertError> {
        if !is_tmpfs(scratch) {
            return Err(failed("the scratch directory is not a tmpfs"));
        }
        let mut suffix = [0_u8; 8];
        getrandom::fill(&mut suffix).map_err(failed)?;
        let path = scratch.join(format!("job-{}", hex(&suffix)));
        DirBuilder::new()
            .mode(SCRATCH_MODE)
            .create(&path)
            .map_err(failed)?;
        Ok(Self(path))
    }
}

impl Drop for Workdir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_out(spool: &dyn Spool, id: SpoolId, target: &Path) -> Result<(), ConvertError> {
    let mut reader = spool.reader_from(id, 0).map_err(failed)?;
    let mut file = File::create_new(target).map_err(failed)?;
    std::io::copy(&mut reader, &mut file).map_err(failed)?;
    file.flush().map_err(failed)
}

fn copy_in(spool: &dyn Spool, source: &Path) -> Result<SpoolId, ConvertError> {
    let mut file = File::open(source).map_err(|_| ConvertError::Unsupported)?;
    if file.metadata().map_err(failed)?.len() > OUTPUT_BYTES {
        return Err(ConvertError::LimitExceeded);
    }
    let id = spool.create().map_err(failed)?;
    let mut buffer = vec![0_u8; COPY_BYTES];
    let copied = (|| -> Result<(), SpoolError> {
        loop {
            let count = file
                .read(&mut buffer)
                .map_err(|error| SpoolError::Failed(error.to_string()))?;
            if count == 0 {
                return spool.finish(id).map(drop);
            }
            spool.append(id, &buffer[..count])?;
        }
    })();
    if let Err(error) = copied {
        spool.remove(id);
        return Err(match error {
            SpoolError::Full => ConvertError::LimitExceeded,
            other => failed(other),
        });
    }
    Ok(id)
}

pub struct FfmpegConverter {
    spool: Arc<dyn Spool>,
    launch: Launch,
    scratch: PathBuf,
    limit: Duration,
    turn: Mutex<()>,
}

impl FfmpegConverter {
    #[must_use]
    pub fn new(spool: Arc<dyn Spool>, launch: Launch, scratch: PathBuf) -> Self {
        Self {
            spool,
            launch,
            scratch,
            limit: CONVERT_TIMEOUT,
            turn: Mutex::new(()),
        }
    }

    #[must_use]
    pub fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    fn command(&self) -> Result<Command, ConvertError> {
        Ok(match &self.launch {
            Launch::Direct { program, args } => {
                let mut command = Command::new(program);
                command.args(args);
                command
            }
            Launch::Sandboxed { ffmpeg, helper } => {
                let helper = match helper {
                    Some(helper) => helper.clone(),
                    None => std::env::current_exe().map_err(failed)?,
                };
                let mut command = Command::new(helper);
                command.arg(ARGUMENT).arg(ffmpeg);
                command
            }
        })
    }

    fn input_demuxer(&self, input: SpoolId) -> Result<&'static str, ConvertError> {
        let mut head = Vec::new();
        self.spool
            .reader_from(input, 0)
            .map_err(failed)?
            .take(SNIFF_BYTES as u64)
            .read_to_end(&mut head)
            .map_err(failed)?;
        sniff(&head)
            .and_then(demuxer)
            .ok_or(ConvertError::Unsupported)
    }
}

#[async_trait]
impl Converter for FfmpegConverter {
    async fn to_mp4(&self, input: SpoolId) -> Result<SpoolId, ConvertError> {
        let _turn = self.turn.lock().await;
        let demuxer = self.input_demuxer(input)?;
        let mut command = self.command()?;
        let work = Workdir::create(&self.scratch)?;
        let (spool, source) = (Arc::clone(&self.spool), work.0.join(INPUT_NAME));
        tokio::task::spawn_blocking(move || copy_out(&*spool, input, &source))
            .await
            .map_err(failed)??;
        let mut child = command
            .args(ffmpeg_arguments(demuxer))
            .current_dir(&work.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        match timeout(self.limit, child.wait()).await {
            Err(_) => {
                let _ = child.kill().await;
                return Err(ConvertError::LimitExceeded);
            }
            Ok(Ok(status)) if status.success() => {}
            Ok(Ok(status)) => {
                tracing::warn!(%status, "ffmpeg ended without a converted file");
                return Err(ConvertError::Unsupported);
            }
            Ok(Err(error)) => return Err(failed(error)),
        }
        let (spool, produced) = (Arc::clone(&self.spool), work.0.join(OUTPUT_NAME));
        tokio::task::spawn_blocking(move || copy_in(&*spool, &produced))
            .await
            .map_err(failed)?
    }
}
