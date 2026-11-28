use std::fmt;
use std::io::Read;
use std::sync::Arc;

use serde::Deserialize;

use async_trait::async_trait;

use crate::domain::SessionName;
use crate::port::{
    ConvertError, Converter, MediaDownloader, MediaIntake, MediaRef, Protocol, ProtocolError,
    ProtocolEvent, Spool, SpoolError, SpoolId,
};

pub const SNIFF_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Voice,
    File,
}

impl fmt::Display for MediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Voice => "voice",
            Self::File => "file",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    Mp4,
    QuickTime,
    ThreeGp,
    Webm,
    Avi,
    Ogg,
    Mp3,
    M4a,
    Aac,
    Amr,
    Wav,
    Pdf,
    Zip,
    Ole,
    Rtf,
    Text,
}

impl Format {
    #[must_use]
    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Mp4 => "video/mp4",
            Self::QuickTime => "video/quicktime",
            Self::ThreeGp => "video/3gpp",
            Self::Webm => "video/webm",
            Self::Avi => "video/x-msvideo",
            Self::Ogg => "audio/ogg",
            Self::Mp3 => "audio/mpeg",
            Self::M4a => "audio/mp4",
            Self::Aac => "audio/aac",
            Self::Amr => "audio/amr",
            Self::Wav => "audio/wav",
            Self::Pdf => "application/pdf",
            Self::Zip => "application/zip",
            Self::Ole => "application/x-ole-storage",
            Self::Rtf => "application/rtf",
            Self::Text => "text/plain",
        }
    }

    fn is_ambiguous(self) -> bool {
        matches!(self, Self::Zip | Self::Ole | Self::Text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("this file type is not accepted as {0}")]
    NotAllowed(MediaKind),
    #[error("the file is empty")]
    Empty,
    #[error("the file is larger than the limit of {limit} bytes")]
    TooLarge { limit: u64 },
}

const REFUSED_TEXT_STARTS: [&str; 6] = ["#!", "<?php", "<script", "<html", "<!doctype", "<svg"];

fn is_plain_text(head: &[u8]) -> bool {
    let text = match std::str::from_utf8(head) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&head[..error.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return false,
    };
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{c}'))
    {
        return false;
    }
    let start = text.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    let lowered: String = start.chars().take(16).collect::<String>().to_lowercase();
    !REFUSED_TEXT_STARTS
        .iter()
        .any(|refused| lowered.starts_with(refused))
}

fn ftyp_format(head: &[u8]) -> Option<Format> {
    match head.get(8..12)? {
        b"M4A " | b"M4B " => Some(Format::M4a),
        b"qt  " => Some(Format::QuickTime),
        [b'3', b'g', b'p' | b'2', _] => Some(Format::ThreeGp),
        b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1" | b"avif" => None,
        _ => Some(Format::Mp4),
    }
}

fn riff_format(head: &[u8]) -> Option<Format> {
    match head.get(8..12)? {
        b"WEBP" => Some(Format::Webp),
        b"AVI " => Some(Format::Avi),
        b"WAVE" => Some(Format::Wav),
        _ => None,
    }
}

fn audio_frame_format(head: &[u8]) -> Option<Format> {
    let (first, second) = (*head.first()?, *head.get(1)?);
    if first != 0xFF || second & 0xE0 != 0xE0 {
        return None;
    }
    if second & 0xF6 == 0xF0 {
        Some(Format::Aac)
    } else if second & 0x06 != 0 {
        Some(Format::Mp3)
    } else {
        None
    }
}

#[must_use]
pub fn sniff(head: &[u8]) -> Option<Format> {
    let signatures: [(&[u8], Format); 12] = [
        (&[0xFF, 0xD8, 0xFF], Format::Jpeg),
        (b"\x89PNG\r\n\x1a\n", Format::Png),
        (b"GIF87a", Format::Gif),
        (b"GIF89a", Format::Gif),
        (&[0x1A, 0x45, 0xDF, 0xA3], Format::Webm),
        (b"OggS", Format::Ogg),
        (b"ID3", Format::Mp3),
        (b"#!AMR", Format::Amr),
        (b"%PDF-", Format::Pdf),
        (b"PK\x03\x04", Format::Zip),
        (
            &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1],
            Format::Ole,
        ),
        (b"{\\rtf", Format::Rtf),
    ];
    if let Some((_, format)) = signatures
        .iter()
        .find(|(signature, _)| head.starts_with(signature))
    {
        return Some(*format);
    }
    if head.starts_with(b"RIFF") {
        return riff_format(head);
    }
    if head.get(4..8) == Some(b"ftyp") {
        return ftyp_format(head);
    }
    audio_frame_format(head).or_else(|| is_plain_text(head).then_some(Format::Text))
}

#[must_use]
pub fn allowed(kind: MediaKind, format: Format) -> bool {
    match kind {
        MediaKind::Image => matches!(
            format,
            Format::Jpeg | Format::Png | Format::Webp | Format::Gif
        ),
        MediaKind::Video => matches!(
            format,
            Format::Mp4 | Format::QuickTime | Format::ThreeGp | Format::Webm | Format::Avi
        ),
        MediaKind::Voice => matches!(
            format,
            Format::Ogg | Format::Mp3 | Format::M4a | Format::Aac | Format::Amr | Format::Wav
        ),
        MediaKind::File => true,
    }
}

pub fn check(kind: MediaKind, head: &[u8]) -> Result<Format, MediaError> {
    if head.is_empty() {
        return Err(MediaError::Empty);
    }
    sniff(head)
        .filter(|format| allowed(kind, *format))
        .ok_or(MediaError::NotAllowed(kind))
}

pub fn check_size(length: u64, limit: u64) -> Result<(), MediaError> {
    if length > limit {
        return Err(MediaError::TooLarge { limit });
    }
    Ok(())
}

fn plausible_mime(text: &str) -> bool {
    text.len() <= 100
        && text.contains('/')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
}

#[must_use]
pub fn mime_for(kind: MediaKind, format: Format, declared: Option<&str>) -> String {
    if kind == MediaKind::Voice && format == Format::Ogg {
        return "audio/ogg; codecs=opus".to_owned();
    }
    declared
        .filter(|declared| format.is_ambiguous() && plausible_mime(declared))
        .unwrap_or(format.mime())
        .to_owned()
}

#[must_use]
pub fn needs_conversion(kind: MediaKind, format: Format, forced: bool) -> bool {
    kind == MediaKind::Video && (forced || format != Format::Mp4)
}

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Spool(#[from] SpoolError),
    #[error(transparent)]
    Convert(#[from] ConvertError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub file: SpoolId,
    pub mimetype: String,
    pub format: Format,
}

pub async fn prepare(
    spool: &dyn Spool,
    converter: &dyn Converter,
    files: &mut SpoolFiles,
    kind: MediaKind,
    file: SpoolId,
    declared_mime: Option<&str>,
    convert: bool,
) -> Result<Prepared, PrepareError> {
    let mut head = Vec::new();
    spool
        .reader_from(file, 0)?
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|error| SpoolError::Failed(error.to_string()))?;
    let format = check(kind, &head)?;
    if needs_conversion(kind, format, convert) {
        let output = converter.to_mp4(file).await?;
        files.adopt(output);
        return Ok(Prepared {
            file: output,
            mimetype: Format::Mp4.mime().to_owned(),
            format: Format::Mp4,
        });
    }
    Ok(Prepared {
        file,
        mimetype: mime_for(kind, format, declared_mime),
        format,
    })
}

pub struct SpoolFiles {
    spool: Arc<dyn Spool>,
    ids: Vec<SpoolId>,
}

impl SpoolFiles {
    #[must_use]
    pub fn new(spool: Arc<dyn Spool>) -> Self {
        Self {
            spool,
            ids: Vec::new(),
        }
    }

    pub fn create(&mut self) -> Result<SpoolId, SpoolError> {
        let id = self.spool.create()?;
        self.ids.push(id);
        Ok(id)
    }

    pub fn adopt(&mut self, id: SpoolId) {
        self.ids.push(id);
    }
}

impl Drop for SpoolFiles {
    fn drop(&mut self) {
        for id in &self.ids {
            self.spool.remove(*id);
        }
    }
}

pub struct SessionDownloads<'a> {
    pub protocol: &'a dyn Protocol,
    pub session: &'a SessionName,
}

#[async_trait]
impl MediaDownloader for SessionDownloads<'_> {
    async fn download(
        &self,
        media: &MediaRef,
        spool: &Arc<dyn Spool>,
        file: SpoolId,
    ) -> Result<(), ProtocolError> {
        self.protocol
            .download_media(self.session, media, spool, file)
            .await
    }
}

pub async fn resolve_media(
    intake: &dyn MediaIntake,
    session: &SessionName,
    downloader: &dyn MediaDownloader,
    event: ProtocolEvent,
) -> ProtocolEvent {
    match event {
        ProtocolEvent::Message {
            id,
            chat,
            from_me,
            timestamp_secs,
            text,
            media: Some(media),
        } => {
            let media = intake.receive(session, &chat, media, downloader).await;
            ProtocolEvent::Message {
                id,
                chat,
                from_me,
                timestamp_secs,
                text,
                media: Some(media),
            }
        }
        other => other,
    }
}
