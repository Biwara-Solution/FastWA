use std::io::Read;
use std::time::Duration;

use crate::port::{Spool, SpoolId};

const OPUS_RATE: u64 = 48_000;
const OGG_TAIL_BYTES: u64 = 65_536;
const HEAD_BYTES: u64 = 512;
const BOX_HEADER_BYTES: u64 = 16;
const MVHD_BYTES: u64 = 32;
const ELEMENT_HEADER_BYTES: u64 = 12;
const MAX_ELEMENTS: usize = 256;
const DEFAULT_TIMESTAMP_SCALE: u64 = 1_000_000;
const NANOS_PER_SECOND: f64 = 1e9;

const EBML_HEADER: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x002A_D7B1;
const DURATION: u32 = 0x4489;

struct Source<'a> {
    spool: &'a dyn Spool,
    id: SpoolId,
    length: u64,
}

impl Source<'_> {
    fn read(&self, offset: u64, len: u64) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        self.spool
            .reader_from(self.id, offset)
            .ok()?
            .take(len)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(bytes)
    }
}

fn be(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |value, byte| (value << 8) | u64::from(*byte))
}

fn rounded(numerator: u64, denominator: u64) -> Option<u64> {
    let half = denominator / 2;
    numerator.checked_add(half)?.checked_div(denominator)
}

fn ogg_opus_seconds(source: &Source<'_>, head: &[u8]) -> Option<u64> {
    let opus_head = head.windows(8).position(|window| window == b"OpusHead")?;
    let pre_skip = u64::from(u16::from_le_bytes(
        head.get(opus_head + 10..opus_head + 12)?.try_into().ok()?,
    ));
    let from = source.length.saturating_sub(OGG_TAIL_BYTES);
    let tail = source.read(from, OGG_TAIL_BYTES)?;
    let page = tail.windows(5).rposition(|window| window == b"OggS\0")?;
    let granule = u64::from_le_bytes(tail.get(page + 6..page + 14)?.try_into().ok()?);
    if granule == u64::MAX {
        return None;
    }
    rounded(granule.saturating_sub(pre_skip), OPUS_RATE)
}

fn mp4_child(source: &Source<'_>, from: u64, to: u64, name: [u8; 4]) -> Option<(u64, u64)> {
    let mut at = from;
    while at + 8 <= to {
        let header = source.read(at, BOX_HEADER_BYTES)?;
        let size = be(header.get(..4)?);
        let (payload, end) = match size {
            0 => (at + 8, to),
            1 => (
                at + BOX_HEADER_BYTES,
                at.checked_add(be(header.get(8..16)?))?,
            ),
            _ => (at + 8, at.checked_add(size)?),
        };
        if end < payload {
            return None;
        }
        if header.get(4..8)? == name.as_slice() {
            return Some((payload, end.min(to)));
        }
        at = end;
    }
    None
}

fn mp4_seconds(source: &Source<'_>) -> Option<u64> {
    let (moov, moov_end) = mp4_child(source, 0, source.length, *b"moov")?;
    let (mvhd, _) = mp4_child(source, moov, moov_end, *b"mvhd")?;
    let body = source.read(mvhd, MVHD_BYTES)?;
    let (scale, duration) = match *body.first()? {
        0 => (be(body.get(12..16)?), be(body.get(16..20)?)),
        1 => (be(body.get(20..24)?), be(body.get(24..32)?)),
        _ => return None,
    };
    rounded(duration, scale)
}

fn vint_length(first: u8) -> Option<usize> {
    let length = usize::try_from(first.leading_zeros()).ok()? + 1;
    (length <= 8).then_some(length)
}

fn element_child(source: &Source<'_>, from: u64, to: u64, wanted: u32) -> Option<(u64, u64)> {
    let mut at = from;
    for _ in 0..MAX_ELEMENTS {
        if at + 2 > to {
            return None;
        }
        let header = source.read(at, ELEMENT_HEADER_BYTES)?;
        let id_length = vint_length(*header.first()?)?;
        if id_length > 4 {
            return None;
        }
        let id = u32::try_from(be(header.get(..id_length)?)).ok()?;
        let size_length = vint_length(*header.get(id_length)?)?;
        let size_bytes = header.get(id_length..id_length + size_length)?;
        let mask = (1_u64 << (7 * size_length)) - 1;
        let size = be(size_bytes) & mask;
        let payload = at + u64::try_from(id_length + size_length).ok()?;
        let end = if size == mask {
            to
        } else {
            payload.checked_add(size)?.min(to)
        };
        if id == wanted {
            return Some((payload, end));
        }
        at = end;
    }
    None
}

fn webm_seconds(source: &Source<'_>) -> Option<u64> {
    let (_, header_end) = element_child(source, 0, source.length, EBML_HEADER)?;
    let (segment, segment_end) = element_child(source, header_end, source.length, SEGMENT)?;
    let (info, info_end) = element_child(source, segment, segment_end, INFO)?;
    let scale = element_child(source, info, info_end, TIMESTAMP_SCALE)
        .and_then(|(start, end)| source.read(start, end - start))
        .map_or(DEFAULT_TIMESTAMP_SCALE, |bytes| be(&bytes));
    let (start, end) = element_child(source, info, info_end, DURATION)?;
    let bytes = source.read(start, end - start)?;
    let ticks = match bytes.len() {
        4 => f64::from(f32::from_be_bytes(bytes.as_slice().try_into().ok()?)),
        8 => f64::from_be_bytes(bytes.as_slice().try_into().ok()?),
        _ => return None,
    };
    let seconds = ticks * f64::from(u32::try_from(scale).ok()?) / NANOS_PER_SECOND;
    Duration::try_from_secs_f64(seconds + 0.5)
        .ok()
        .map(|duration| duration.as_secs())
}

#[must_use]
pub fn duration_seconds(spool: &dyn Spool, id: SpoolId) -> Option<u32> {
    let source = Source {
        spool,
        id,
        length: spool.length(id).ok()?,
    };
    let head = source.read(0, HEAD_BYTES)?;
    let seconds = if head.starts_with(b"OggS") {
        ogg_opus_seconds(&source, &head)
    } else if head.get(4..8) == Some(b"ftyp") {
        mp4_seconds(&source)
    } else if head.starts_with(&EBML_HEADER.to_be_bytes()) {
        webm_seconds(&source)
    } else {
        None
    }?;
    u32::try_from(seconds).ok()
}
