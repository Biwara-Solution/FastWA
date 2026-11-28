#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use fastwa_spikes::{
    STORE_FILE, builder, data_dir, init_logging, open_store, pair_number_if_needed, peak_growth_kb,
    verdict,
};
use whatsapp_rust::download::DownloadParams;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::upload::{UploadSource, encrypt_media_streaming};

const FILE_BYTES: u64 = 25 * 1024 * 1024;
const PASS_BELOW_KB: u64 = 8 * 1024;
const SETTLE: Duration = Duration::from_secs(10);

struct FileSource {
    path: PathBuf,
    len: u64,
}

impl UploadSource for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn reader_from(&self, offset: u64) -> std::io::Result<Box<dyn Read + Send>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(Box::new(file))
    }
}

fn write_plain(path: &Path, len: u64) -> std::io::Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut chunk = [0u8; 8192];
    let mut left = len;
    while left > 0 {
        for word in chunk.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            word.copy_from_slice(&state.to_le_bytes()[..word.len()]);
        }
        let take = left.min(chunk.len() as u64) as usize;
        out.write_all(&chunk[..take])?;
        left -= take as u64;
    }
    out.flush()
}

fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut left, mut right) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let read = a.read(&mut left)?;
        if read == 0 {
            return Ok(true);
        }
        b.read_exact(&mut right[..read])?;
        if left[..read] != right[..read] {
            return Ok(false);
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let dir = data_dir()?;
    let (store, paired) = open_store(&dir.join(STORE_FILE)).await?;
    let number = pair_number_if_needed(paired)?;
    let bot = builder(store, number).build().await?;
    let handle = bot.spawn();
    let client = handle.client();
    client.wait_for_connected(Duration::from_secs(120)).await?;
    tokio::time::sleep(SETTLE).await;

    let plain = dir.join("s4-plain.bin");
    let encrypted = dir.join("s4-encrypted.bin");
    let downloaded = dir.join("s4-downloaded.bin");
    write_plain(&plain, FILE_BYTES)?;

    let upload_input = (plain.clone(), encrypted.clone());
    let (uploaded, upload_growth_kb) = peak_growth_kb(async {
        let (plain, encrypted) = upload_input;
        let info = tokio::task::spawn_blocking(move || {
            encrypt_media_streaming(
                File::open(plain)?,
                File::create(encrypted)?,
                MediaType::Document,
            )
        })
        .await??;
        let source = FileSource {
            path: dir.join("s4-encrypted.bin"),
            len: std::fs::metadata(dir.join("s4-encrypted.bin"))?.len(),
        };
        client
            .upload_stream(source, info, MediaType::Document)
            .await
    })
    .await;
    let uploaded = uploaded?;

    let params = DownloadParams::encrypted(
        uploaded.direct_path.clone(),
        &uploaded.media_key,
        &uploaded.file_sha256,
        &uploaded.file_enc_sha256,
        uploaded.file_length,
        MediaType::Document,
    );
    let (fetched, download_growth_kb) = peak_growth_kb(async {
        client
            .download_to_writer(&params, File::create(&downloaded)?)
            .await
    })
    .await;
    fetched?;

    let identical = same_content(&plain, &downloaded)?;
    for path in [&plain, &encrypted, &downloaded] {
        std::fs::remove_file(path)?;
    }
    handle.shutdown().await;
    verdict(
        "s4",
        identical && upload_growth_kb < PASS_BELOW_KB && download_growth_kb < PASS_BELOW_KB,
        &format!(
            "{} MB file: upload added {} KB rss, download added {} KB rss (limit {} KB each), round trip identical={identical}",
            FILE_BYTES / 1024 / 1024,
            upload_growth_kb,
            download_growth_kb,
            PASS_BELOW_KB,
        ),
    );
    Ok(())
}
