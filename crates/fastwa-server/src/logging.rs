use std::io;

use tracing::Subscriber;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;

const MIN_DIGIT_RUN: usize = 8;
const MIN_SPLIT_DIGITS: usize = 10;
const MIN_HEX_RUN: usize = 32;
const REPLACEMENT: &[u8] = b"[redacted]";

struct DigitChain {
    first: usize,
    span: usize,
    digits: usize,
}

fn digit_chain(rest: &[u8]) -> DigitChain {
    let mut chain = DigitChain {
        first: 0,
        span: 0,
        digits: 0,
    };
    loop {
        let run = rest[chain.span..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if run == 0 {
            return chain;
        }
        if chain.span == 0 {
            chain.first = run;
        }
        chain.span += run;
        chain.digits += run;
        match (rest.get(chain.span), rest.get(chain.span + 1)) {
            (Some(b' ' | b'-'), Some(next)) if next.is_ascii_digit() => chain.span += 1,
            _ => return chain,
        }
    }
}

#[must_use]
pub fn redact(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        let hex = rest.iter().take_while(|b| b.is_ascii_hexdigit()).count();
        if hex >= MIN_HEX_RUN {
            out.extend_from_slice(REPLACEMENT);
            rest = &rest[hex..];
            continue;
        }
        let chain = digit_chain(rest);
        let cut = if chain.first >= MIN_DIGIT_RUN {
            chain.first
        } else if chain.digits >= MIN_SPLIT_DIGITS {
            chain.span
        } else {
            out.extend_from_slice(&rest[..chain.span.max(1)]);
            rest = &rest[chain.span.max(1)..];
            continue;
        };
        out.extend_from_slice(REPLACEMENT);
        rest = &rest[cut..];
    }
    out
}

pub struct Redacting<M>(pub M);

pub struct RedactingWriter<W: io::Write> {
    inner: W,
    pending: Vec<u8>,
}

impl<W: io::Write> RedactingWriter<W> {
    fn emit(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.inner.write_all(&redact(&self.pending))?;
        self.pending.clear();
        self.inner.flush()
    }
}

impl<W: io::Write> io::Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit()
    }
}

impl<W: io::Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.emit();
    }
}

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for Redacting<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.0.make_writer(),
            pending: Vec::new(),
        }
    }
}

pub fn subscriber<M>(level: LevelFilter, writer: M) -> impl Subscriber + Send + Sync
where
    M: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .json()
        .with_max_level(level)
        .with_writer(Redacting(writer))
        .finish()
}

pub fn init(level: LevelFilter) {
    let _ = tracing::subscriber::set_global_default(subscriber(level, io::stdout));
}
