//! Strict JSONL framing for pi's RPC stream.
//!
//! pi frames records as one JSON object per line, terminated by LF. Two rules matter and are
//! easy to get wrong:
//!
//! 1. **Split only on `\n`.** `U+2028` (LINE SEPARATOR) and `U+2029` (PARAGRAPH SEPARATOR) are
//!    valid unescaped inside JSON strings, so a generic line reader (Node's `readline`, Rust's
//!    `BufRead::lines` folded into `str::lines`) corrupts records that contain them.
//! 2. **A record is bytes, not text.** A chunk from the pipe can end in the middle of a UTF-8
//!    sequence, so decoding waits until the terminating LF arrives.
//!
//! The decoder never grows past [`MAX_FRAME_BYTES`]: a peer that never sends LF is reported once
//! and then skipped until the next LF, so a runaway writer cannot exhaust memory.

/// Largest single record accepted. pi's own records are far smaller; a tool result that large is
/// already a bug, and dropping it beats an OOM.
pub const MAX_FRAME_BYTES: usize = 64 << 20;

/// A drained buffer larger than this gives its memory back.
///
/// Without this the decoder keeps the high-water mark of the largest record it ever saw: one
/// 40 MiB tool result would pin 40 MiB for the life of the connection, on a pipe that is idle
/// almost all the time.
const SHRINK_ABOVE: usize = 1 << 20;
/// What a shrunk buffer keeps, enough for the next few records without reallocating.
const KEEP: usize = 8 << 10;

/// Why a frame could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// No LF arrived within [`MAX_FRAME_BYTES`]. Every byte of that frame is discarded.
    #[error("frame exceeded {cap} bytes")]
    TooLarge { cap: usize },
    /// The frame's bytes are not valid UTF-8.
    #[error("frame is not valid UTF-8")]
    NotUtf8,
}

/// Incremental JSONL decoder. Feed it whatever the pipe returns; it yields whole records.
#[derive(Debug)]
pub struct Decoder {
    buf: Vec<u8>,
    /// Bytes already scanned for a LF, so a frame arriving in many small chunks is scanned once.
    scanned: usize,
    /// Inside an oversized frame: bytes up to the next LF are dropped without buffering.
    discarding: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self { buf: Vec::with_capacity(8 << 10), scanned: 0, discarding: false }
    }

    /// Bytes held for the frame still being assembled (`0` between frames).
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Allocated bytes held for framing. Exposed so a test can prove the buffer shrinks back.
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    /// True while skipping the remainder of an oversized frame.
    pub fn is_discarding(&self) -> bool {
        self.discarding
    }

    /// Appends `chunk` and calls `on_frame` once per complete record, in arrival order.
    ///
    /// A blank line is not a record and is skipped. A trailing CR is stripped, so CRLF peers work.
    pub fn feed(&mut self, chunk: &[u8], on_frame: &mut impl FnMut(Result<&str, FrameError>)) {
        if self.discarding {
            if let Some(i) = memchr_lf(chunk) {
                self.discarding = false;
                self.buf.clear();
                self.scanned = 0;
                self.feed(&chunk[i + 1..], on_frame);
            }
            return;
        }

        self.buf.extend_from_slice(chunk);

        // `from` resumes the LF search where the last feed stopped: the tail it left behind has no
        // LF in it, so rescanning those bytes every chunk would be wasted work. `next` is the
        // start of the frame being assembled, which is 0 until a frame is consumed.
        let mut from = self.scanned;
        let mut next = 0;
        while let Some(rel) = memchr_lf(&self.buf[from..]) {
            let end = from + rel;
            let line = strip_cr(&self.buf[next..end]);
            if !line.is_empty() {
                match std::str::from_utf8(line) {
                    Ok(text) => on_frame(Ok(text)),
                    Err(_) => on_frame(Err(FrameError::NotUtf8)),
                }
            }
            next = end + 1;
            from = next;
        }

        self.buf.drain(..next);
        self.scanned = self.buf.len();

        if self.buf.len() > MAX_FRAME_BYTES {
            self.buf = Vec::new();
            self.scanned = 0;
            self.discarding = true;
            on_frame(Err(FrameError::TooLarge { cap: MAX_FRAME_BYTES }));
        } else if self.buf.is_empty() && self.buf.capacity() > SHRINK_ABOVE {
            self.buf.shrink_to(KEEP);
        }
    }
}

fn strip_cr(mut line: &[u8]) -> &[u8] {
    if line.last() == Some(&b'\r') {
        line = &line[..line.len() - 1];
    }
    line
}

fn memchr_lf(haystack: &[u8]) -> Option<usize> {
    haystack.iter().position(|b| *b == b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(chunks: &[&str]) -> Vec<Result<String, FrameError>> {
        let mut d = Decoder::new();
        let mut out = Vec::new();
        for c in chunks {
            d.feed(c.as_bytes(), &mut |frame| {
                out.push(frame.map(str::to_owned));
            });
        }
        out
    }

    #[test]
    fn several_records_in_one_chunk() {
        let got = decode_all(&["{\"a\":1}\n{\"b\":2}\n"]);
        assert_eq!(got, vec![Ok("{\"a\":1}".into()), Ok("{\"b\":2}".into())]);
    }

    #[test]
    fn record_split_across_chunks() {
        let got = decode_all(&["{\"a\"", ":1}", "\n{\"b\":2}\n"]);
        assert_eq!(got, vec![Ok("{\"a\":1}".into()), Ok("{\"b\":2}".into())]);
    }

    #[test]
    fn utf8_split_mid_codepoint() {
        let text = "{\"t\":\"中文\"}\n";
        let bytes = text.as_bytes();
        // Cut inside the first CJK codepoint.
        let cut = text.find('中').unwrap_or(0) + 1;
        let mut d = Decoder::new();
        let mut out = Vec::new();
        for chunk in [&bytes[..cut], &bytes[cut..]] {
            d.feed(chunk, &mut |frame| out.push(frame.map(str::to_owned)));
        }
        assert_eq!(out, vec![Ok(text.trim_end().to_owned())]);
    }

    #[test]
    fn line_and_paragraph_separators_do_not_split() {
        let record = "{\"t\":\"a\u{2028}b\u{2029}c\"}";
        let input = format!("{record}\n");
        let got = decode_all(&[&input]);
        assert_eq!(got, vec![Ok(record.to_owned())]);
    }

    #[test]
    fn crlf_is_accepted() {
        let got = decode_all(&["{\"a\":1}\r\n"]);
        assert_eq!(got, vec![Ok("{\"a\":1}".into())]);
    }

    #[test]
    fn blank_lines_are_skipped() {
        let got = decode_all(&["\n\n{\"a\":1}\n\n"]);
        assert_eq!(got, vec![Ok("{\"a\":1}".into())]);
    }

    #[test]
    fn invalid_utf8_is_reported_and_stream_continues() {
        let mut d = Decoder::new();
        let mut out: Vec<Result<String, FrameError>> = Vec::new();
        d.feed(b"\xff\xfe\n{\"ok\":1}\n", &mut |f| out.push(f.map(str::to_owned)));
        assert_eq!(out, vec![Err(FrameError::NotUtf8), Ok("{\"ok\":1}".into())]);
    }

    #[test]
    fn oversized_frame_is_reported_once_and_skipped() {
        let mut d = Decoder::new();
        let mut out: Vec<Result<String, FrameError>> = Vec::new();
        let big = vec![b'x'; MAX_FRAME_BYTES + 16];
        d.feed(&big, &mut |f| out.push(f.map(str::to_owned)));
        assert_eq!(out, vec![Err(FrameError::TooLarge { cap: MAX_FRAME_BYTES })]);
        assert!(d.is_discarding());
        // The rest of the runaway frame, then a valid record.
        d.feed(b"still-going\n{\"a\":1}\n", &mut |f| out.push(f.map(str::to_owned)));
        assert!(!d.is_discarding());
        assert_eq!(out.last(), Some(&Ok("{\"a\":1}".into())));
    }

    #[test]
    fn a_drained_buffer_gives_its_memory_back() {
        let mut d = Decoder::new();
        let mut big = vec![b' '; 4 << 20];
        big.push(b'\n');
        d.feed(&big, &mut |_| {});
        assert!(d.buffered() == 0);
        assert!(
            d.capacity() <= 8 << 10,
            "a 4 MiB record left a {} byte buffer behind",
            d.capacity()
        );
    }

    #[test]
    fn an_oversized_frame_frees_rather_than_clears() {
        let mut d = Decoder::new();
        let big = vec![b'x'; MAX_FRAME_BYTES + 16];
        d.feed(&big, &mut |_| {});
        assert!(d.is_discarding());
        assert!(d.capacity() <= 8 << 10, "capacity {}", d.capacity());
    }

    #[test]
    fn no_partial_record_is_emitted() {
        let mut d = Decoder::new();
        let mut out = Vec::new();
        d.feed(b"{\"a\":", &mut |f| out.push(f.map(str::to_owned)));
        assert!(out.is_empty());
        assert_eq!(d.buffered(), 5);
    }
}
