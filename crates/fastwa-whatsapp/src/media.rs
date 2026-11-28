use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::media::MediaKind;
use fastwa_core::port::{
    MediaDownloader, MediaRef, OutboundMedia, ProtocolError, Spool, SpoolError, SpoolId,
};
use sha2::{Digest, Sha256};
use whatsapp_rust::download::DownloadParams;
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::prelude::Client;
use whatsapp_rust::prelude::wa;
use whatsapp_rust::upload::UploadResponse;
use whatsapp_rust::wacore::download::{DownloadWriter, MediaType};
use whatsapp_rust::wacore::upload::{EncryptedMediaInfo, UploadSource, encrypt_media_streaming};

pub(crate) fn media_type(kind: MediaKind) -> MediaType {
    match kind {
        MediaKind::Image => MediaType::Image,
        MediaKind::Video => MediaType::Video,
        MediaKind::Voice => MediaType::Audio,
        MediaKind::File => MediaType::Document,
    }
}

fn not_staged(_: impl std::any::Any) -> ProtocolError {
    ProtocolError::NotSent("could not stage the media".into())
}

struct SpoolSink {
    spool: Arc<dyn Spool>,
    id: SpoolId,
}

impl Write for SpoolSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.spool
            .append(self.id, bytes)
            .map_err(io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn stage_encrypted(
    spool: &Arc<dyn Spool>,
    plain: SpoolId,
    staged: SpoolId,
    media_type: MediaType,
) -> Result<EncryptedMediaInfo, ProtocolError> {
    let reader = spool.reader_from(plain, 0).map_err(not_staged)?;
    let sink = SpoolSink {
        spool: Arc::clone(spool),
        id: staged,
    };
    let info = encrypt_media_streaming(reader, sink, media_type).map_err(not_staged)?;
    spool.finish(staged).map_err(not_staged)?;
    Ok(info)
}

pub struct SpoolSource {
    spool: Arc<dyn Spool>,
    id: SpoolId,
    length: u64,
}

impl SpoolSource {
    pub fn new(spool: Arc<dyn Spool>, id: SpoolId) -> Result<Self, SpoolError> {
        let length = spool.length(id)?;
        Ok(Self { spool, id, length })
    }
}

impl UploadSource for SpoolSource {
    fn len(&self) -> u64 {
        self.length
    }

    fn reader_from(&self, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        self.spool
            .reader_from(self.id, offset)
            .map_err(io::Error::other)
    }
}

#[must_use]
pub fn video_options(media: &OutboundMedia) -> VideoOptions {
    VideoOptions {
        caption: media.caption.as_ref().map(|text| text.expose().to_owned()),
        mimetype: Some(media.mimetype.clone()),
        jpeg_thumbnail: media.thumbnail.clone(),
        duration_seconds: media.seconds,
        ..VideoOptions::default()
    }
}

#[must_use]
pub fn voice_options(media: &OutboundMedia) -> AudioOptions {
    AudioOptions {
        mimetype: Some(media.mimetype.clone()),
        ptt: Some(true),
        duration_seconds: media.seconds,
        ..AudioOptions::default()
    }
}

#[must_use]
pub fn message_for(media: &OutboundMedia, upload: UploadResponse) -> wa::Message {
    let caption = media.caption.as_ref().map(|text| text.expose().to_owned());
    let mimetype = Some(media.mimetype.clone());
    match media.kind {
        MediaKind::Image => image_message(
            upload,
            ImageOptions {
                caption,
                mimetype,
                jpeg_thumbnail: media.thumbnail.clone(),
                context_info: None,
            },
        ),
        MediaKind::Video => video_message(upload, video_options(media)),
        MediaKind::Voice => audio_message(upload, voice_options(media)),
        MediaKind::File => document_message(
            upload,
            DocumentOptions {
                mimetype,
                file_name: media.file_name.clone(),
                title: media.file_name.clone(),
                caption,
                ..DocumentOptions::default()
            },
        ),
    }
}

pub struct SpoolWriter {
    spool: Arc<dyn Spool>,
    id: SpoolId,
    hasher: Sha256,
}

impl SpoolWriter {
    #[must_use]
    pub fn new(spool: Arc<dyn Spool>, id: SpoolId) -> Self {
        Self {
            spool,
            id,
            hasher: Sha256::new(),
        }
    }
}

impl Write for SpoolWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.spool
            .append(self.id, bytes)
            .map_err(io::Error::other)?;
        self.hasher.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for SpoolWriter {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match to {
            SeekFrom::Start(0) => Ok(0),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a spool file is written once, front to back",
            )),
        }
    }
}

impl DownloadWriter for SpoolWriter {
    fn truncate(&mut self, length: u64) -> io::Result<()> {
        if length != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a spool file can only be emptied",
            ));
        }
        self.spool.reset(self.id).map_err(io::Error::other)?;
        self.hasher = Sha256::new();
        Ok(())
    }
}

fn not_downloaded() -> ProtocolError {
    ProtocolError::Failed("could not download the media".into())
}

pub async fn download_to_spool<Fetch, Pending, Failure>(
    media: &MediaRef,
    spool: Arc<dyn Spool>,
    file: SpoolId,
    fetch: Fetch,
) -> Result<(), ProtocolError>
where
    Fetch: FnOnce(DownloadParams, SpoolWriter) -> Pending,
    Pending: Future<Output = Result<SpoolWriter, Failure>>,
{
    let params = DownloadParams::encrypted(
        media.direct_path.clone(),
        &media.key,
        &media.file_sha256,
        &media.file_enc_sha256,
        media.length,
        media_type(media.kind),
    );
    let writer = fetch(params, SpoolWriter::new(Arc::clone(&spool), file))
        .await
        .map_err(|_| not_downloaded())?;
    if writer.hasher.finalize().as_slice() != media.file_sha256.as_slice() {
        return Err(not_downloaded());
    }
    spool.finish(file).map(drop).map_err(|_| not_downloaded())
}

pub struct ClientDownloader(pub Arc<Client>);

#[async_trait]
impl MediaDownloader for ClientDownloader {
    async fn download(
        &self,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError> {
        let client = Arc::clone(&self.0);
        download_to_spool(
            media,
            Arc::clone(spool),
            file,
            |params, writer| async move { client.download_to_writer(&params, writer).await },
        )
        .await
    }
}
