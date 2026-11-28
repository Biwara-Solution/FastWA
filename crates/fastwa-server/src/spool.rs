use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use aes_gcm::aead::{Aead, Nonce};
use aes_gcm::{Aes256Gcm, KeyInit};
use fastwa_core::port::{Spool, SpoolError, SpoolId};
use zeroize::Zeroizing;

pub const CHUNK_BYTES: usize = 64 * 1024;
const TAG_BYTES: usize = 16;
const KEY_BYTES: usize = 32;
const FILE_MODE: u32 = 0o600;

fn nonce(index: u32, last: bool) -> Nonce<Aes256Gcm> {
    let mut bytes = [0_u8; 12];
    bytes[7..11].copy_from_slice(&index.to_be_bytes());
    bytes[11] = u8::from(last);
    Nonce::<Aes256Gcm>::from(bytes)
}

fn failed(error: impl std::fmt::Display) -> SpoolError {
    SpoolError::Failed(error.to_string())
}

fn total_chunks(plain: u64) -> u64 {
    plain.div_ceil(CHUNK_BYTES as u64).max(1)
}

struct Job {
    key: Zeroizing<[u8; KEY_BYTES]>,
    cipher: Aes256Gcm,
    file: File,
    path: PathBuf,
    pending: Vec<u8>,
    chunks: u32,
    stored: u64,
    plain: u64,
    finished: bool,
}

impl Job {
    fn seal_next(&mut self, used: &mut u64, quota: u64, last: bool) -> Result<(), SpoolError> {
        let take = self.pending.len().min(CHUNK_BYTES);
        let cost = (take + TAG_BYTES) as u64;
        if *used + cost > quota {
            return Err(SpoolError::Full);
        }
        let sealed = self
            .cipher
            .encrypt(&nonce(self.chunks, last), &self.pending[..take])
            .map_err(failed)?;
        self.file.write_all(&sealed).map_err(failed)?;
        self.pending.drain(..take);
        self.chunks += 1;
        self.stored += cost;
        *used += cost;
        Ok(())
    }
}

struct Inner {
    jobs: HashMap<u64, Job>,
    kept: HashMap<u64, u64>,
    used: u64,
    next_id: u64,
}

pub struct FileSpool {
    dir: PathBuf,
    quota: u64,
    inner: Mutex<Inner>,
}

impl FileSpool {
    #[must_use]
    pub fn open(dir: &Path, quota: u64) -> Self {
        Self::open_keeping(dir, quota, &[])
    }

    #[must_use]
    pub fn open_keeping(dir: &Path, quota: u64, keep: &[u64]) -> Self {
        let names: HashSet<String> = keep.iter().map(|id| format!("{id}.spool")).collect();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if !names.contains(entry.file_name().to_string_lossy().as_ref()) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let kept: HashMap<u64, u64> = keep
            .iter()
            .filter_map(|id| {
                let stored = fs::metadata(dir.join(format!("{id}.spool"))).ok()?.len();
                Some((*id, stored))
            })
            .collect();
        Self {
            dir: dir.to_owned(),
            quota,
            inner: Mutex::new(Inner {
                jobs: HashMap::new(),
                used: kept.values().sum(),
                kept,
                next_id: keep.iter().max().map_or(1, |id| id + 1),
            }),
        }
    }

    pub fn export_key(&self, id: SpoolId) -> Result<Zeroizing<[u8; KEY_BYTES]>, SpoolError> {
        self.locked()
            .jobs
            .get(&id.0)
            .map(|job| job.key.clone())
            .ok_or(SpoolError::NotFound)
    }

    pub fn adopt(&self, id: SpoolId, key: &[u8], plain: u64) -> Result<(), SpoolError> {
        let mut inner = self.locked();
        if inner.jobs.contains_key(&id.0) {
            return Ok(());
        }
        let mut key_bytes = Zeroizing::new([0_u8; KEY_BYTES]);
        if key.len() != KEY_BYTES {
            return Err(failed("the spool key has the wrong length"));
        }
        key_bytes.copy_from_slice(key);
        let stored = plain + total_chunks(plain) * TAG_BYTES as u64;
        let path = self.dir.join(format!("{}.spool", id.0));
        let file = File::open(&path).map_err(|_| SpoolError::NotFound)?;
        if file.metadata().map_err(failed)?.len() != stored {
            return Err(SpoolError::NotFound);
        }
        if inner.kept.remove(&id.0).is_none() {
            inner.used += stored;
        }
        inner.jobs.insert(
            id.0,
            Job {
                cipher: Aes256Gcm::new_from_slice(key_bytes.as_slice()).map_err(failed)?,
                key: key_bytes,
                file,
                path,
                pending: Vec::new(),
                chunks: u32::try_from(total_chunks(plain)).unwrap_or(u32::MAX),
                stored,
                plain,
                finished: true,
            },
        );
        Ok(())
    }

    fn locked(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn used_bytes(&self) -> u64 {
        self.locked().used
    }

    #[must_use]
    pub fn files(&self) -> usize {
        self.locked().jobs.len()
    }
}

impl Spool for FileSpool {
    fn create(&self) -> Result<SpoolId, SpoolError> {
        let mut key = Zeroizing::new([0_u8; KEY_BYTES]);
        getrandom::fill(key.as_mut_slice()).map_err(failed)?;
        let cipher = Aes256Gcm::new_from_slice(key.as_slice()).map_err(failed)?;
        fs::create_dir_all(&self.dir).map_err(failed)?;
        let mut inner = self.locked();
        let id = inner.next_id;
        inner.next_id += 1;
        let path = self.dir.join(format!("{id}.spool"));
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .mode(FILE_MODE)
            .open(&path)
            .map_err(failed)?;
        inner.jobs.insert(
            id,
            Job {
                key,
                cipher,
                file,
                path,
                pending: Vec::new(),
                chunks: 0,
                stored: 0,
                plain: 0,
                finished: false,
            },
        );
        Ok(SpoolId(id))
    }

    fn append(&self, id: SpoolId, bytes: &[u8]) -> Result<(), SpoolError> {
        let mut guard = self.locked();
        let inner = &mut *guard;
        let job = inner.jobs.get_mut(&id.0).ok_or(SpoolError::NotFound)?;
        if job.finished {
            return Err(SpoolError::Finished);
        }
        job.pending.extend_from_slice(bytes);
        job.plain += bytes.len() as u64;
        while job.pending.len() > CHUNK_BYTES {
            job.seal_next(&mut inner.used, self.quota, false)?;
        }
        Ok(())
    }

    fn reset(&self, id: SpoolId) -> Result<(), SpoolError> {
        let mut guard = self.locked();
        let inner = &mut *guard;
        let job = inner.jobs.get_mut(&id.0).ok_or(SpoolError::NotFound)?;
        if job.finished {
            return Err(SpoolError::Finished);
        }
        job.file.set_len(0).map_err(failed)?;
        inner.used -= job.stored;
        job.stored = 0;
        job.chunks = 0;
        job.plain = 0;
        job.pending.clear();
        Ok(())
    }

    fn finish(&self, id: SpoolId) -> Result<u64, SpoolError> {
        let mut guard = self.locked();
        let inner = &mut *guard;
        let job = inner.jobs.get_mut(&id.0).ok_or(SpoolError::NotFound)?;
        if job.finished {
            return Err(SpoolError::Finished);
        }
        job.seal_next(&mut inner.used, self.quota, true)?;
        job.finished = true;
        Ok(job.plain)
    }

    fn length(&self, id: SpoolId) -> Result<u64, SpoolError> {
        self.locked()
            .jobs
            .get(&id.0)
            .map(|job| job.plain)
            .ok_or(SpoolError::NotFound)
    }

    fn reader_from(&self, id: SpoolId, offset: u64) -> Result<Box<dyn Read + Send>, SpoolError> {
        let inner = self.locked();
        let job = inner.jobs.get(&id.0).ok_or(SpoolError::NotFound)?;
        if !job.finished {
            return Err(SpoolError::Unfinished);
        }
        Ok(Box::new(SpoolReader {
            file: File::open(&job.path).map_err(failed)?,
            cipher: job.cipher.clone(),
            plain: job.plain,
            position: offset.min(job.plain),
            loaded: None,
            buffer: Vec::new(),
        }))
    }

    fn remove(&self, id: SpoolId) {
        let mut inner = self.locked();
        if let Some(job) = inner.jobs.remove(&id.0) {
            inner.used -= job.stored;
            let _ = fs::remove_file(&job.path);
        } else {
            if let Some(stored) = inner.kept.remove(&id.0) {
                inner.used -= stored;
            }
            let _ = fs::remove_file(self.dir.join(format!("{}.spool", id.0)));
        }
    }
}

struct SpoolReader {
    file: File,
    cipher: Aes256Gcm,
    plain: u64,
    position: u64,
    loaded: Option<u64>,
    buffer: Vec<u8>,
}

impl SpoolReader {
    fn load(&mut self, index: u64) -> io::Result<()> {
        let last = index + 1 == total_chunks(self.plain);
        let plain_len = if last {
            self.plain - index * CHUNK_BYTES as u64
        } else {
            CHUNK_BYTES as u64
        };
        let mut sealed = vec![0_u8; usize::try_from(plain_len).unwrap_or_default() + TAG_BYTES];
        self.file
            .read_exact_at(&mut sealed, index * (CHUNK_BYTES + TAG_BYTES) as u64)?;
        let index_in_nonce = u32::try_from(index)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "spool file is too long"))?;
        self.buffer = self
            .cipher
            .decrypt(&nonce(index_in_nonce, last), sealed.as_slice())
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "spool file failed authentication",
                )
            })?;
        self.loaded = Some(index);
        Ok(())
    }
}

impl Read for SpoolReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.plain || out.is_empty() {
            return Ok(0);
        }
        let index = self.position / CHUNK_BYTES as u64;
        if self.loaded != Some(index) {
            self.load(index)?;
        }
        let start = usize::try_from(self.position % CHUNK_BYTES as u64).unwrap_or_default();
        let count = out.len().min(self.buffer.len() - start);
        out[..count].copy_from_slice(&self.buffer[start..start + count]);
        self.position += count as u64;
        Ok(count)
    }
}
