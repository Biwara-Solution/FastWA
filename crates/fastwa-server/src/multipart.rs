use std::time::Duration;

use axum::body::Body;
use http_body_util::BodyExt;
use tokio::time::{Instant, timeout};

use crate::error::ApiError;

pub const MAX_HEADER_BYTES: usize = 8 * 1024;
pub const STALL_LIMIT: Duration = Duration::from_secs(10);
pub const RATE_GRACE: Duration = Duration::from_secs(10);
pub const MIN_BYTES_PER_SECOND: u64 = 64 * 1024;
pub const DEADLINE: Duration = Duration::from_secs(300);
const MAX_HEADER_LINES: usize = 16;
const MAX_BOUNDARY: usize = 70;
const LINE_END: &[u8] = b"\r\n";
const HEADER_END: &[u8] = b"\r\n\r\n";
const CLOSE: &[u8] = b"--";

fn malformed(reason: &str) -> ApiError {
    ApiError::BadRequest(format!("the multipart body is not valid: {reason}"))
}

#[must_use]
pub fn boundary_of(content_type: &str) -> Option<String> {
    let mut pieces = content_type.split(';');
    if !pieces
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    pieces
        .filter_map(|piece| piece.split_once('='))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case("boundary"))
        .map(|(_, value)| value.trim().trim_matches('"').to_owned())
        .filter(|boundary| {
            !boundary.is_empty()
                && boundary.len() <= MAX_BOUNDARY
                && boundary
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"'()+_,-./:=?".contains(&byte))
        })
}

struct Intake {
    body: Body,
    started: Instant,
    received: u64,
}

impl Intake {
    async fn pull(&mut self) -> Result<Option<Vec<u8>>, ApiError> {
        loop {
            let left = DEADLINE
                .checked_sub(self.started.elapsed())
                .ok_or(ApiError::RequestTimeout)?;
            let next = timeout(left.min(STALL_LIMIT), self.body.frame())
                .await
                .map_err(|_| ApiError::RequestTimeout)?;
            let Some(frame) = next else {
                return Ok(None);
            };
            let frame = frame.map_err(|_| malformed("the upload was interrupted"))?;
            let Ok(data) = frame.into_data() else {
                continue;
            };
            self.received += data.len() as u64;
            let elapsed = self.started.elapsed();
            let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
            if elapsed > RATE_GRACE
                && self.received.saturating_mul(1000) < MIN_BYTES_PER_SECOND.saturating_mul(millis)
            {
                return Err(ApiError::RequestTimeout);
            }
            return Ok(Some(data.to_vec()));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartHeader {
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Opening,
    Headers,
    Body,
    Delimiter,
    End,
}

pub struct Parts {
    intake: Intake,
    buffer: Vec<u8>,
    opening: Vec<u8>,
    delimiter: Vec<u8>,
    stage: Stage,
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn form_data_name(disposition: &str) -> Option<String> {
    let mut pieces: Vec<String> = vec![String::new()];
    let mut quoted = false;
    for character in disposition.chars() {
        match character {
            '"' => {
                quoted = !quoted;
                pieces.last_mut()?.push(character);
            }
            ';' if !quoted => pieces.push(String::new()),
            other => pieces.last_mut()?.push(other),
        }
    }
    let mut pieces = pieces.into_iter();
    if !pieces.next()?.trim().eq_ignore_ascii_case("form-data") {
        return None;
    }
    pieces.find_map(|piece| {
        let (key, value) = piece.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("name")
            .then(|| value.trim().trim_matches('"').to_owned())
    })
}

fn parse_header(block: &[u8]) -> Result<PartHeader, ApiError> {
    let text = std::str::from_utf8(block).map_err(|_| malformed("part headers are not text"))?;
    let mut name = None;
    for (index, line) in text.split("\r\n").enumerate() {
        if index >= MAX_HEADER_LINES {
            return Err(malformed("a part has too many headers"));
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| malformed("a part header has no colon"))?;
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "content-disposition" => {
                name = Some(
                    form_data_name(value)
                        .ok_or_else(|| malformed("a part has no form-data name"))?,
                );
            }
            "content-type" if value.to_ascii_lowercase().starts_with("multipart/") => {
                return Err(malformed("nested multipart is not accepted"));
            }
            "content-transfer-encoding"
                if !["7bit", "8bit", "binary"].contains(&value.to_ascii_lowercase().as_str()) =>
            {
                return Err(malformed("transfer encodings are not accepted"));
            }
            _ => {}
        }
    }
    name.map(|name| PartHeader { name })
        .ok_or_else(|| malformed("a part has no Content-Disposition"))
}

impl Parts {
    #[must_use]
    pub fn new(body: Body, boundary: &str) -> Self {
        Self {
            intake: Intake {
                body,
                started: Instant::now(),
                received: 0,
            },
            buffer: Vec::new(),
            opening: format!("--{boundary}").into_bytes(),
            delimiter: format!("\r\n--{boundary}").into_bytes(),
            stage: Stage::Opening,
        }
    }

    async fn more(&mut self) -> Result<(), ApiError> {
        let data = self
            .intake
            .pull()
            .await?
            .ok_or_else(|| malformed("the body ended inside a part"))?;
        self.buffer.extend_from_slice(&data);
        Ok(())
    }

    async fn take_trailer(&mut self, after: usize) -> Result<(), ApiError> {
        while self.buffer.len() < after + 2 {
            self.more().await?;
        }
        let trailer: Vec<u8> = self.buffer.drain(..after + 2).skip(after).collect();
        self.stage = if trailer == LINE_END {
            Stage::Headers
        } else if trailer == CLOSE {
            Stage::End
        } else {
            return Err(malformed("a boundary is followed by unexpected bytes"));
        };
        Ok(())
    }

    pub async fn next_part(&mut self) -> Result<Option<PartHeader>, ApiError> {
        if self.stage == Stage::Opening {
            while self.buffer.len() < self.opening.len() + 2 {
                self.more().await?;
            }
            if !self.buffer.starts_with(&self.opening) {
                return Err(malformed("the body does not start with the boundary"));
            }
            self.take_trailer(self.opening.len()).await?;
        }
        match self.stage {
            Stage::End => return Ok(None),
            Stage::Headers => {}
            _ => return Err(malformed("the previous part was not read to its end")),
        }
        loop {
            if self.buffer.starts_with(LINE_END) {
                return Err(malformed("a part has no headers"));
            }
            if let Some(end) = find(&self.buffer, HEADER_END) {
                if end > MAX_HEADER_BYTES {
                    return Err(malformed("part headers are larger than 8 KB"));
                }
                let header = parse_header(&self.buffer[..end])?;
                self.buffer.drain(..end + HEADER_END.len());
                self.stage = Stage::Body;
                return Ok(Some(header));
            }
            if self.buffer.len() > MAX_HEADER_BYTES {
                return Err(malformed("part headers are larger than 8 KB"));
            }
            self.more().await?;
        }
    }

    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, ApiError> {
        loop {
            match self.stage {
                Stage::Body => {
                    if let Some(end) = find(&self.buffer, &self.delimiter) {
                        let chunk: Vec<u8> = self.buffer.drain(..end).collect();
                        self.stage = Stage::Delimiter;
                        if !chunk.is_empty() {
                            return Ok(Some(chunk));
                        }
                    } else {
                        let held_back = self.delimiter.len() - 1;
                        if self.buffer.len() > held_back {
                            let cut = self.buffer.len() - held_back;
                            return Ok(Some(self.buffer.drain(..cut).collect()));
                        }
                        self.more().await?;
                    }
                }
                Stage::Delimiter => {
                    self.take_trailer(self.delimiter.len()).await?;
                    return Ok(None);
                }
                _ => return Ok(None),
            }
        }
    }
}
