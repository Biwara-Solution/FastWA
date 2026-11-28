use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};

use fastwa_core::port::{Spool, SpoolId};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageReader, Limits};

pub const MAX_PIXELS: u64 = 40_000_000;
pub const EDGE_PIXELS: u32 = 100;
const JPEG_QUALITY: u8 = 75;
const DECODE_MEMORY_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ThumbnailError {
    #[error("the image is {width} by {height} pixels, more than the limit of 40 megapixels")]
    TooLarge { width: u32, height: u32 },
    #[error("the image could not be read")]
    Unreadable,
}

struct SpoolFile<'a> {
    spool: &'a dyn Spool,
    id: SpoolId,
    length: u64,
    position: u64,
    reader: Option<Box<dyn Read + Send>>,
}

impl<'a> SpoolFile<'a> {
    fn open(spool: &'a dyn Spool, id: SpoolId) -> Result<Self, ThumbnailError> {
        let length = spool.length(id).map_err(|_| ThumbnailError::Unreadable)?;
        Ok(Self {
            spool,
            id,
            length,
            position: 0,
            reader: None,
        })
    }
}

impl Read for SpoolFile<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.length {
            return Ok(0);
        }
        if self.reader.is_none() {
            self.reader = Some(
                self.spool
                    .reader_from(self.id, self.position)
                    .map_err(io::Error::other)?,
            );
        }
        let Some(reader) = self.reader.as_mut() else {
            return Ok(0);
        };
        let count = reader.read(out)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for SpoolFile<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.length.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        if target != self.position {
            self.reader = None;
            self.position = target;
        }
        Ok(target)
    }
}

fn reader(
    spool: &dyn Spool,
    id: SpoolId,
) -> Result<ImageReader<BufReader<SpoolFile<'_>>>, ThumbnailError> {
    ImageReader::new(BufReader::new(SpoolFile::open(spool, id)?))
        .with_guessed_format()
        .map_err(|_| ThumbnailError::Unreadable)
}

pub fn jpeg_thumbnail(spool: &dyn Spool, id: SpoolId) -> Result<Vec<u8>, ThumbnailError> {
    let (width, height) = reader(spool, id)?
        .into_dimensions()
        .map_err(|_| ThumbnailError::Unreadable)?;
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(ThumbnailError::TooLarge { width, height });
    }
    let mut decoder = reader(spool, id)?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(DECODE_MEMORY_BYTES);
    decoder.limits(limits);
    let small = decoder
        .decode()
        .map_err(|_| ThumbnailError::Unreadable)?
        .thumbnail(EDGE_PIXELS, EDGE_PIXELS)
        .to_rgb8();
    let mut jpeg = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(
            small.as_raw(),
            small.width(),
            small.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|_| ThumbnailError::Unreadable)?;
    Ok(jpeg.into_inner())
}
