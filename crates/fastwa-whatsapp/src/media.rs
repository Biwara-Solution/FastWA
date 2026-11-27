use std::io::{self, Read, Write};
use std::sync::Arc;

use fastwa_core::media::MediaKind;
use fastwa_core::port::{OutboundMedia, ProtocolError, Spool, SpoolError, SpoolId};
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::prelude::wa;
use whatsapp_rust::upload::UploadResponse;
use whatsapp_rust::wacore::download::MediaType;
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
        MediaKind::Video => video_message(
            upload,
            VideoOptions {
                caption,
                mimetype,
                jpeg_thumbnail: media.thumbnail.clone(),
                ..VideoOptions::default()
            },
        ),
        MediaKind::Voice => audio_message(
            upload,
            AudioOptions {
                mimetype,
                ptt: Some(true),
                ..AudioOptions::default()
            },
        ),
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
