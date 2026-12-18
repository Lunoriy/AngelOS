//! Incremental HTTP response decoder for streamed HTTPS downloads.
//!
//! The response head is parsed once it is complete; the body is then decoded
//! from `Content-Length` or chunked framing and handed to a sink slice by
//! slice. The decoder never keeps the whole body in its own buffer, so a
//! download is limited only by the sink.

use crate::browser::http;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest accepted chunk-size or trailer line.
pub const MAX_LINE: usize = 1024;
/// Upper bound for all trailer lines together.
pub const MAX_TRAILER_BYTES: usize = 8192;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    /// The input ended in the middle of the head or body. Feed more bytes.
    NeedMore,
    /// The whole framed response body reached the sink.
    Complete,
    /// The sink refused a slice. Its message is carried back unchanged.
    Aborted(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Head,
    Length,
    ChunkSize,
    ChunkData,
    ChunkEnd,
    Trailers,
    Done,
}

pub struct ResponseStream {
    state: State,
    head: Vec<u8>,
    info: Option<http::Response>,
    remaining: u64,
    line: Vec<u8>,
    chunk_cr: bool,
    trailer_bytes: usize,
    bytes: u64,
}

impl ResponseStream {
    pub fn new() -> Self {
        Self {
            state: State::Head,
            head: Vec::new(),
            info: None,
            remaining: 0,
            line: Vec::new(),
            chunk_cr: false,
            trailer_bytes: 0,
            bytes: 0,
        }
    }

    /// Parsed status, reason and headers, available once the head is complete.
    pub fn head(&self) -> Option<&http::Response> {
        self.info.as_ref()
    }

    /// Body bytes accepted by the sink so far.
    pub fn emitted(&self) -> u64 {
        self.bytes
    }

    /// True after the framed body was completely delivered.
    pub fn is_complete(&self) -> bool {
        self.state == State::Done
    }

    /// Declared body length, when the server sent `Content-Length`.
    pub fn content_length(&self) -> Option<u64> {
        self.info
            .as_ref()?
            .header("content-length")
            .and_then(|value| value.trim().parse::<u64>().ok())
    }

    /// Feed response bytes from the TLS stream. The sink gets body slices in
    /// order; it returns `Err` to abort, and the decoder reports `Aborted`
    /// without buffering the refused slice.
    pub fn feed(
        &mut self,
        input: &[u8],
        sink: &mut dyn FnMut(&[u8]) -> Result<(), &'static str>,
    ) -> Result<Flow, String> {
        if self.state == State::Head {
            self.head.extend_from_slice(input);
            let Some((head_end, body_start)) = find_head_end(&self.head) else {
                if self.head.len() > http::MAX_HEAD {
                    return Err(String::from("HTTP response headers exceed limit"));
                }
                return Ok(Flow::NeedMore);
            };
            if head_end > http::MAX_HEAD {
                return Err(String::from("HTTP response headers exceed limit"));
            }
            let parsed = http::parse(&self.head[..body_start])
                .map_err(|error| format!("HTTP: {:?}", error))?;
            let chunked = parsed.chunked;
            let length = match parsed.header("content-length") {
                Some(value) => Some(
                    value
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| String::from("HTTP: BadHeader"))?,
                ),
                None => None,
            };
            let tail: Vec<u8> = self.head[body_start..].to_vec();
            self.head.clear();
            self.info = Some(parsed);
            if chunked {
                self.state = State::ChunkSize;
            } else if let Some(length) = length {
                if length == 0 {
                    self.state = State::Done;
                    return Ok(Flow::Complete);
                }
                self.remaining = length;
                self.state = State::Length;
            } else {
                return Err(String::from(
                    "HTTP response has no length or chunked framing",
                ));
            }
            if tail.is_empty() {
                return Ok(Flow::NeedMore);
            }
            return self.feed_body(&tail, sink);
        }
        self.feed_body(input, sink)
    }

    fn feed_body(
        &mut self,
        input: &[u8],
        sink: &mut dyn FnMut(&[u8]) -> Result<(), &'static str>,
    ) -> Result<Flow, String> {
        let mut rest = input;
        while !rest.is_empty() {
            match self.state {
                State::Done => return Ok(Flow::Complete),
                State::Head => unreachable!("head is handled before the body loop"),
                State::Length => {
                    let take = (self.remaining.min(rest.len() as u64)) as usize;
                    match sink(&rest[..take]) {
                        Ok(()) => {
                            self.bytes += take as u64;
                            self.remaining -= take as u64;
                            rest = &rest[take..];
                        }
                        Err(message) => return Ok(Flow::Aborted(message)),
                    }
                    if self.remaining == 0 {
                        self.state = State::Done;
                        return Ok(Flow::Complete);
                    }
                }
                State::ChunkSize | State::Trailers => {
                    let Some(newline) = rest.iter().position(|&byte| byte == b'\n') else {
                        let limit = if self.state == State::ChunkSize {
                            MAX_LINE
                        } else {
                            MAX_TRAILER_BYTES
                        };
                        if self.line.len() + rest.len() > limit {
                            return Err(String::from("HTTP: BadChunk"));
                        }
                        self.line.extend_from_slice(rest);
                        return Ok(Flow::NeedMore);
                    };
                    if self.line.len() + newline > MAX_LINE {
                        return Err(String::from("HTTP: BadChunk"));
                    }
                    self.line.extend_from_slice(&rest[..newline]);
                    if self.line.last() == Some(&b'\r') {
                        self.line.pop();
                    }
                    let line = core::mem::take(&mut self.line);
                    rest = &rest[newline + 1..];
                    if self.state == State::ChunkSize {
                        let size = parse_chunk_size(&line)?;
                        if size == 0 {
                            self.state = State::Trailers;
                            self.trailer_bytes = 0;
                        } else {
                            self.remaining = size;
                            self.chunk_cr = false;
                            self.state = State::ChunkData;
                        }
                    } else if line.is_empty() {
                        self.state = State::Done;
                        return Ok(Flow::Complete);
                    } else {
                        self.trailer_bytes += line.len() + 2;
                        if self.trailer_bytes > MAX_TRAILER_BYTES {
                            return Err(String::from("HTTP: BadChunk"));
                        }
                    }
                    self.line = line;
                    self.line.clear();
                }
                State::ChunkData => {
                    let take = (self.remaining.min(rest.len() as u64)) as usize;
                    if take == 0 {
                        self.chunk_cr = false;
                        self.state = State::ChunkEnd;
                        continue;
                    }
                    match sink(&rest[..take]) {
                        Ok(()) => {
                            self.bytes += take as u64;
                            self.remaining -= take as u64;
                            rest = &rest[take..];
                        }
                        Err(message) => return Ok(Flow::Aborted(message)),
                    }
                    if self.remaining == 0 {
                        self.chunk_cr = false;
                        self.state = State::ChunkEnd;
                    }
                }
                State::ChunkEnd => {
                    let byte = rest[0];
                    if !self.chunk_cr {
                        if byte == b'\r' {
                            self.chunk_cr = true;
                            rest = &rest[1..];
                        } else if byte == b'\n' {
                            self.state = State::ChunkSize;
                            rest = &rest[1..];
                        } else {
                            return Err(String::from("HTTP: BadChunk"));
                        }
                    } else if byte == b'\n' {
                        self.chunk_cr = false;
                        self.state = State::ChunkSize;
                        rest = &rest[1..];
                    } else {
                        return Err(String::from("HTTP: BadChunk"));
                    }
                }
            }
        }
        Ok(Flow::NeedMore)
    }
}

impl Default for ResponseStream {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_chunk_size(line: &[u8]) -> Result<u64, String> {
    let text = core::str::from_utf8(line).map_err(|_| String::from("HTTP: BadChunk"))?;
    let size_text = text.split(';').next().unwrap_or("").trim();
    if size_text.is_empty() || !size_text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(String::from("HTTP: BadChunk"));
    }
    u64::from_str_radix(size_text, 16).map_err(|_| String::from("HTTP: BadChunk"))
}

/// Locate the end of the response head. Returns `(head_end, body_start)`.
fn find_head_end(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        if bytes[index] == b'\n' && bytes[index + 1] == b'\n' {
            return Some((index, index + 2));
        }
        if index + 3 < bytes.len()
            && bytes[index] == b'\r'
            && bytes[index + 1] == b'\n'
            && bytes[index + 2] == b'\r'
            && bytes[index + 3] == b'\n'
        {
            return Some((index, index + 4));
        }
        index += 1;
    }
    None
}
