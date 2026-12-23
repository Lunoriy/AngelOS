//! ANGEL BROWSER HTTP — one response, parsed from bytes.
//!
//! Stage 1 sends one `GET` over one connection and reads until the peer closes.
//! That is enough for the three things the window needs: the status code, the
//! `Content-Type`, and the body. The parser is defensive: a header line without
//! a colon, a chunk size that is not hex, or a body shorter than its own
//! `Content-Length` is reported, never guessed around.
//!
//! Both body framings that a plain-HTTP site actually uses are handled:
//! `Content-Length` and `Transfer-Encoding: chunked`. Anything else is treated
//! as connection-close delimitation, which is what HTTP/1.0 always meant.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Upper bound for the body this stage keeps. The window shows text, not files.
pub const MAX_BODY: usize = 15 * 1024 * 1024;
/// Upper bound for one header block.
pub const MAX_HEAD: usize = 32 * 1024;
/// Redirects followed for one request before giving up.
pub const MAX_REDIRECTS: usize = 5;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Header {
    pub name: String,
    pub value: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<Header>,
    pub body: Vec<u8>,
    /// The body arrived shorter than its framing promised.
    pub truncated: bool,
    /// The body arrived as `Transfer-Encoding: chunked`.
    pub chunked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseError {
    /// No complete header block yet.
    Incomplete,
    /// The status line is not `HTTP/x.y <code> <reason>`.
    BadStatusLine,
    /// A header line is malformed.
    BadHeader,
    /// A chunk header is not hexadecimal.
    BadChunk,
    /// The header block is larger than [`MAX_HEAD`].
    HeadTooLarge,
}

impl Response {
    /// First header with this name, case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
    }

    /// `Content-Type` without its parameters, lower case.
    pub fn media_type(&self) -> String {
        let value = self.header("content-type").unwrap_or("text/plain");
        let base = value.split(';').next().unwrap_or(value).trim();
        base.to_ascii_lowercase()
    }

    /// True when the body can be handed to the HTML-to-text path.
    pub fn is_textual(&self) -> bool {
        let media = self.media_type();
        media.starts_with("text/")
            || matches!(media.as_str(), "application/xhtml+xml" | "application/javascript" | "application/x-javascript"
                | "application/json" | "application/xml" | "image/svg+xml")
            || media.ends_with("+json")
    }

    /// Body as text, replacing anything that is not valid UTF-8 with U+FFFD.
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// One line for the window: `200 OK | text/html | 5321 B`.
    pub fn summary(&self) -> String {
        let framing = if self.chunked {
            String::from("chunked")
        } else {
            alloc::format!("{} B", self.body.len())
        };
        let truncated = if self.truncated { ", truncated" } else { "" };
        alloc::format!(
            "{} {} | {} | {}{}",
            self.status,
            self.reason,
            self.media_type(),
            framing,
            truncated
        )
    }
}

/// Parse a complete-enough response. A response whose header block is still
/// incomplete returns [`ParseError::Incomplete`], so the caller can wait for
/// more bytes instead of failing the fetch.
pub fn parse(bytes: &[u8]) -> Result<Response, ParseError> {
    let (head_end, body_start) = find_head_end(bytes).ok_or(ParseError::Incomplete)?;
    if head_end > MAX_HEAD {
        return Err(ParseError::HeadTooLarge);
    }
    let head = core::str::from_utf8(&bytes[..head_end]).map_err(|_| ParseError::BadHeader)?;
    let mut lines = head.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line));
    let status_line = lines.next().ok_or(ParseError::BadStatusLine)?;
    let (status, reason) = parse_status_line(status_line)?;
    let mut headers = Vec::new();
    let mut seen_content_length = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let colon = line.find(':').ok_or(ParseError::BadHeader)?;
        let name = &line[..colon];
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(ParseError::BadHeader);
        }
        let value = line[colon + 1..].trim_matches([' ', '\t']);
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            || value.bytes().any(|b| b.is_ascii_control() && b != b'\t')
        {
            return Err(ParseError::BadHeader);
        }
        if name.eq_ignore_ascii_case("content-length") {
            if seen_content_length
                || value.is_empty()
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(ParseError::BadHeader);
            }
            seen_content_length = true;
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            let tokens: Vec<&str> = value.split(',').map(|part| part.trim()).collect();
            if tokens.is_empty()
                || !tokens
                    .iter()
                    .all(|token| token.eq_ignore_ascii_case("chunked") || token.eq_ignore_ascii_case("identity"))
                || !tokens
                    .iter()
                    .any(|token| token.eq_ignore_ascii_case("chunked"))
            {
                return Err(ParseError::BadHeader);
            }
        }
        headers.push(Header {
            name: name.to_string(),
            value: value.to_string(),
        });
    }
    let mut response = Response {
        status,
        reason,
        headers,
        body: Vec::new(),
        truncated: false,
        chunked: false,
    };
    if response.header("transfer-encoding").is_some()
        && response.header("content-length").is_some()
    {
        return Err(ParseError::BadHeader);
    }
    let rest = &bytes[body_start..];
    if response.header("transfer-encoding").is_some() {
        response.chunked = true;
        let (body, complete) = decode_chunked(rest)?;
        response.body = body;
        response.truncated = !complete;
        return Ok(response);
    }
    match response.header("content-length").map(|value| value.trim().to_string()) {
        Some(length) => {
            let expected: usize = length.parse().map_err(|_| ParseError::BadHeader)?;
            let available = rest.len().min(expected);
            let available = available.min(MAX_BODY);
            let room = response.body.try_reserve_exact(available).is_ok();
            if room { response.body.extend_from_slice(&rest[..available]); }
            response.truncated = !room || available < expected || expected > MAX_BODY;
        }
        None => {
            // HTTP/1.0 and any server that closes the connection to end the
            // body. The caller stops at FIN or at its own deadline.
            response.body.extend_from_slice(&rest[..rest.len().min(MAX_BODY)]);
            response.truncated = rest.len() > MAX_BODY;
        }
    }
    Ok(response)
}

/// True once `bytes` holds a whole response whose body needs no more segments.
/// Used as the client's stop condition so a keep-alive server cannot make the
/// fetch run until its deadline.
pub fn is_complete(bytes: &[u8]) -> bool {
    parse(bytes).is_ok_and(|response| {
        !response.truncated && (response.chunked || response.header("content-length").is_some())
    })
}

/// A stop condition that looks at new bytes only: [`is_complete`] would read a
/// long body again for every record that arrives.
#[derive(Default)]
pub struct Completion { head: core::cell::Cell<Option<(usize, Option<usize>)>> }

impl Completion {
    pub fn reached(&self, bytes: &[u8]) -> bool {
        if self.head.get().is_none() {
            let Some((end, start)) = find_head_end(bytes) else { return bytes.len() > MAX_HEAD; };
            let head = core::str::from_utf8(&bytes[..end]).unwrap_or("");
            let status: u16 = head.get(9..12).and_then(|code| code.parse().ok()).unwrap_or(0);
            let field = |name: &str| head.split('\n').skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
            });
            let length = if matches!(status, 204 | 304) { Some(0) }
                else if field("transfer-encoding").is_some() { None }
                else { Some(field("content-length").and_then(|value| value.parse().ok()).unwrap_or(usize::MAX)) };
            self.head.set(Some((start, length)));
        }
        let Some((start, length)) = self.head.get() else { return false; };
        match length {
            Some(length) => bytes.len() - start >= length,
            // The last chunk is empty; trailers are rare enough for a full look.
            None => bytes.ends_with(b"\r\n\r\n") && is_complete(bytes),
        }
    }
}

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

fn parse_status_line(line: &str) -> Result<(u16, String), ParseError> {
    let mut parts = line.splitn(3, ' ');
    let version = parts.next().ok_or(ParseError::BadStatusLine)?;
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err(ParseError::BadStatusLine);
    }
    let code = parts.next().ok_or(ParseError::BadStatusLine)?;
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ParseError::BadStatusLine);
    }
    let status = code.parse().map_err(|_| ParseError::BadStatusLine)?;
    Ok((status, parts.next().unwrap_or("").trim().to_string()))
}

/// Decode a chunked body. Returns the bytes decoded so far and whether the
/// terminating zero-size chunk (and its trailers) was seen.
fn decode_chunked(bytes: &[u8]) -> Result<(Vec<u8>, bool), ParseError> {
    let mut body = Vec::new();
    let mut index = 0usize;
    loop {
        if index >= bytes.len() {
            return Ok((body, false));
        }
        let Some((line, next)) = read_line(bytes, index) else {
            return Ok((body, false));
        };
        let text = core::str::from_utf8(line).map_err(|_| ParseError::BadChunk)?;
        let size_text = text.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() || !size_text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ParseError::BadChunk);
        }
        let size = usize::from_str_radix(size_text, 16).map_err(|_| ParseError::BadChunk)?;
        index = next;
        if size == 0 {
            // Trailer headers end with an empty line.
            loop {
                if index >= bytes.len() {
                    return Ok((body, false));
                }
                let Some((trailer, after)) = read_line(bytes, index) else {
                    return Ok((body, false));
                };
                index = after;
                if trailer.is_empty() {
                    return Ok((body, true));
                }
            }
        }
        if size > MAX_BODY - body.len() {
            return Err(ParseError::BadChunk);
        }
        if size > bytes.len() - index {
            return Ok((body, false));
        }
        body.extend_from_slice(&bytes[index..index + size]);
        index += size;
        if bytes.len() - index < 2 {
            return Ok((body, false));
        }
        if !bytes[index..].starts_with(b"\r\n") {
            return Err(ParseError::BadChunk);
        }
        index += 2;
    }
}

/// Read one CRLF- or LF-terminated line. Returns `(line, next_index)`.
fn read_line(bytes: &[u8], start: usize) -> Option<(&[u8], usize)> {
    let mut index = start;
    while index < bytes.len() {
        if bytes[index] == b'\r' {
            if index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                return Some((&bytes[start..index], index + 2));
            }
            return None;
        }
        if bytes[index] == b'\n' {
            return Some((&bytes[start..index], index + 1));
        }
        index += 1;
    }
    None
}

pub fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn normalize_path_segments(path: &str) -> String {
    let (path_part, suffix) = match path.find(['?', '#']) {
        Some(index) => (&path[..index], &path[index..]),
        None => (path, ""),
    };
    let trailing_slash = path_part.ends_with('/') && path_part.len() > 1;
    let mut segments: Vec<&str> = Vec::new();
    for segment in path_part.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let mut out = String::from("/");
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            out.push('/');
        }
        out.push_str(segment);
    }
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out.push_str(suffix);
    out
}

/// Resolve a `Location` header against the URL of the request that produced
/// it. Fragments are removed because HTTP requests never send them.
///
/// Returns an absolute URL with its scheme. Callers still classify and accept
/// only `https://` targets.
pub fn resolve_redirect_url(base_url: &str, location: &str) -> Option<String> {
    let location = location.trim();
    if location.is_empty() {
        return None;
    }
    let location = location.split('#').next().unwrap_or(location);
    if location.starts_with("https://") || location.starts_with("http://") {
        return Some(location.to_string());
    }
    let (scheme, rest) = base_url.split_once("://")?;
    let (authority, base_path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let base_path = base_path.split('#').next().unwrap_or(base_path);
    if let Some(rest) = location.strip_prefix("//") {
        return Some(alloc::format!("{}://{}", scheme, rest));
    }
    if location.starts_with('/') {
        return Some(alloc::format!(
            "{}://{}{}",
            scheme,
            authority,
            normalize_path_segments(location)
        ));
    }
    if location.starts_with('?') {
        let path = base_path.split('?').next().unwrap_or("/");
        return Some(alloc::format!(
            "{}://{}{}{}",
            scheme,
            authority,
            path,
            location
        ));
    }
    let directory = match base_path.split('?').next().unwrap_or("/").rfind('/') {
        Some(index) => &base_path[..=index],
        None => "/",
    };
    Some(alloc::format!(
        "{}://{}{}",
        scheme,
        authority,
        normalize_path_segments(&alloc::format!("{}{}", directory, location))
    ))
}
