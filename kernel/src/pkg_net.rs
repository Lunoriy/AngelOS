//! ANGEL PKG NET — mirror configuration, HTTP downloads and package checks.
//!
//! This module is the network side of `pkg`. It has no kernel dependency: the
//! shell plugs in a `Fetcher` over the kernel TCP/TLS client, and the host
//! tests plug in recorded responses. Everything that decides whether bytes are
//! acceptable lives here, so the same rules run in both places:
//!
//! - `/etc/pkg.conf` holds one `mirror=...` line, with optional `#` comments and
//!   trailing slashes ignored;
//! - every download has a 5000 ms attempt timeout, and a stall, timeout or
//!   truncated response is retried at most twice;
//! - package archives stream to the volume in chunks of at most
//!   `pkg::STREAM_BUFFER_BYTES`; the SHA-256 and the optional minisign
//!   signature are checked from the stored file, and a partial file is removed
//!   on any transport error, size mismatch or hash mismatch;
//! - the index signature is checked with the release key compiled into the
//!   kernel image; an unsigned index needs a typed `yes` and stays a warning.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::pkg;
use crate::pkg_sig::{self, PublicKey, SigError};

/// The mirror configuration file on the persistent volume.
pub const CONFIG_PATH: &str = "/etc/pkg.conf";
/// One fetch attempt gets this long before it counts as stalled.
pub const ATTEMPT_TIMEOUT_MS: u64 = 5_000;
/// A stall, timeout or truncated body is retried this many times (3 tries).
pub const MAX_RETRIES: usize = 2;
/// Upper bound for the downloaded index.
pub const MAX_INDEX_BYTES: usize = 64 * 1024;
/// Upper bound for a minisign signature file.
pub const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
/// The release public key that ships in this kernel image.
pub const RELEASE_KEY_TEXT: &str = include_str!("../../docs/keys/angelos-release.pub");

/// Parse the release public key compiled into the image.
pub fn release_public_key() -> Result<PublicKey, SigError> {
    pkg_sig::parse_public_key(RELEASE_KEY_TEXT)
}

/// A parsed HTTP or HTTPS URL. Only IPv4 names/addresses and absolute paths are
/// supported, matching what the kernel network stack can reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    /// Rebuild the URL text for messages and for the host header.
    pub fn text(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        let default_port = if self.secure { 443 } else { 80 };
        if self.port == default_port {
            format!("{}://{}{}", scheme, self.host, self.path)
        } else {
            format!("{}://{}:{}{}", scheme, self.host, self.port, self.path)
        }
    }

    /// Value for the `Host:` request header. The TLS client sends only the host
    /// name, so the port is omitted for HTTPS there; plain HTTP includes a
    /// non-default port.
    pub fn host_header(&self) -> String {
        let default_port = if self.secure { 443 } else { 80 };
        if self.port == default_port {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// True when this URL is acceptable to the kernel's TLS client. That client
    /// verifies only pinned leaf certificates, so an HTTPS mirror host must be
    /// on the pin list.
    pub fn is_default_port(&self) -> bool {
        self.port == if self.secure { 443 } else { 80 }
    }
}

/// Parse `http://` or `https://` with an optional port and path. A trailing
/// slash on the path is removed so a mirror URL and its file names join with
/// one slash. Query strings, fragments, user info and IPv6 brackets are
/// refused instead of being dropped silently.
pub fn parse_url(text: &str) -> Result<Url, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(String::from("empty URL"));
    }
    if trimmed
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(format!(
            "URL '{}' contains whitespace or control characters",
            trimmed
        ));
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(format!(
            "URL '{}' must start with http:// or https://",
            trimmed
        ));
    };
    let secure = if scheme.eq_ignore_ascii_case("http") {
        false
    } else if scheme.eq_ignore_ascii_case("https") {
        true
    } else {
        return Err(format!(
            "unsupported URL scheme '{}': use http:// or https://",
            scheme
        ));
    };
    if rest.is_empty() {
        return Err(String::from("URL has no host"));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(String::from(
            "URL query strings and fragments are not supported",
        ));
    }
    let (authority, path_part) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(String::from("URL has no host"));
    }
    if authority.contains('@') {
        return Err(String::from("URL user information is not supported"));
    }
    if authority.contains('[') || authority.contains(']') || authority.matches(':').count() > 1 {
        return Err(String::from("IPv6 addresses are not supported"));
    }
    let (host_part, port_part) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if host_part.is_empty() || host_part.len() > 253 {
        return Err(format!("invalid host name '{}'", host_part));
    }
    if !host_part
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return Err(format!("invalid host name '{}'", host_part));
    }
    let host = host_part.to_ascii_lowercase();
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err(format!("invalid host name '{}'", host_part));
    }
    let port = match port_part {
        Some(value) => {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(format!("invalid port '{}'", value));
            }
            let port: u16 = value
                .parse()
                .map_err(|_| format!("invalid port '{}'", value))?;
            if port == 0 {
                return Err(String::from("port 0 is not usable"));
            }
            port
        }
        None => {
            if secure {
                443
            } else {
                80
            }
        }
    };
    let mut path = String::from(path_part);
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path == "/" {
        path.clear();
    }
    Ok(Url {
        secure,
        host,
        port,
        path,
    })
}

/// One configured mirror: scheme, host, port and base path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mirror {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

impl Mirror {
    pub fn from_url(text: &str) -> Result<Mirror, String> {
        let url = parse_url(text)?;
        Ok(Mirror {
            secure: url.secure,
            host: url.host,
            port: url.port,
            base_path: url.path,
        })
    }

    /// The mirror address without a trailing slash.
    pub fn display(&self) -> String {
        Url {
            secure: self.secure,
            host: self.host.clone(),
            port: self.port,
            path: self.base_path.clone(),
        }
        .text()
    }

    /// Build a URL for one file below the mirror base path.
    pub fn url_for(&self, file: &str) -> Url {
        let file = file.trim_start_matches('/');
        let path = if self.base_path.is_empty() {
            format!("/{}", file)
        } else {
            format!("{}/{}", self.base_path.trim_end_matches('/'), file)
        };
        Url {
            secure: self.secure,
            host: self.host.clone(),
            port: self.port,
            path,
        }
    }

    pub fn index_url(&self) -> Url {
        self.url_for("index")
    }

    pub fn index_signature_url(&self) -> Url {
        self.url_for("index.minisig")
    }

    pub fn package_url(&self, name: &str, version: &str) -> Url {
        self.url_for(&format!("{}-{}.tar", name, version))
    }

    pub fn package_signature_url(&self, name: &str, version: &str) -> Url {
        self.url_for(&format!("{}-{}.tar.minisig", name, version))
    }
}

/// Parse `/etc/pkg.conf`. Blank lines and `#` comments are skipped. One line
/// holds `mirror=URL` (or a bare URL); trailing slashes on the URL are ignored.
/// A second mirror line is an error, so the mirror choice is never ambiguous.
pub fn parse_config(text: &str) -> Result<Option<Mirror>, String> {
    let mut mirror: Option<Mirror> = None;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let value = if let Some(rest) = line.strip_prefix("mirror") {
            let rest = rest.trim_start();
            match rest.strip_prefix('=') {
                Some(value) => value.trim(),
                None => {
                    return Err(format!(
                        "{} line {}: expected mirror=URL",
                        CONFIG_PATH, line_no
                    ));
                }
            }
        } else if line.contains("://") {
            line
        } else {
            return Err(format!(
                "{} line {}: expected mirror=URL",
                CONFIG_PATH, line_no
            ));
        };
        if value.is_empty() {
            return Err(format!(
                "{} line {}: mirror URL is empty",
                CONFIG_PATH, line_no
            ));
        }
        if mirror.is_some() {
            return Err(format!(
                "{} line {}: more than one mirror line; keep one mirror",
                CONFIG_PATH, line_no
            ));
        }
        let parsed = Mirror::from_url(value)
            .map_err(|error| format!("{} line {}: {}", CONFIG_PATH, line_no, error))?;
        mirror = Some(parsed);
    }
    Ok(mirror)
}

/// Bytes and time for the end-of-command transfer line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub bytes: u64,
    pub elapsed_ms: u64,
}

impl Transfer {
    pub fn new(bytes: u64, elapsed_ms: u64) -> Self {
        Transfer { bytes, elapsed_ms }
    }

    pub fn summary(&self) -> String {
        format_transfer(self.bytes, self.elapsed_ms)
    }
}

fn rate_text(bytes_per_second: u64) -> String {
    if bytes_per_second >= 1024 * 1024 {
        let tenths = bytes_per_second.saturating_mul(10) / (1024 * 1024);
        format!("{}.{} MiB/s", tenths / 10, tenths % 10)
    } else if bytes_per_second >= 1024 {
        let tenths = bytes_per_second.saturating_mul(10) / 1024;
        format!("{}.{} KiB/s", tenths / 10, tenths % 10)
    } else {
        format!("{} B/s", bytes_per_second)
    }
}

/// Format a transfer for the shell: exact bytes, elapsed time and rate.
pub fn format_transfer(bytes: u64, elapsed_ms: u64) -> String {
    let elapsed = if elapsed_ms == 0 {
        String::from("under 1 ms")
    } else {
        format!("{} ms", elapsed_ms)
    };
    let rate = bytes.saturating_mul(1000) / elapsed_ms.max(1);
    format!("{} bytes in {} ({})", bytes, elapsed, rate_text(rate))
}

/// One fetch attempt failed. The shell's adapter turns transport errors into
/// these, and the host tests return them (or recorded responses) directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// The network stack is not up. Not retried; one line is enough.
    NoNetwork,
    /// DNS, ARP, TCP or TLS failed before an HTTP response arrived.
    Network(String),
    /// The peer stopped sending, closed early or missed the attempt deadline.
    Stall,
    /// The attempt deadline passed with no usable response.
    Timeout,
    /// A response arrived but its body ended before it was complete.
    Truncated { expected: usize, got: usize },
    /// A response or body exceeded the caller's byte limit.
    TooLarge { limit: usize },
    /// The server answered HTTP 404.
    NotFound,
    /// The server answered with a status other than 200 or 404.
    Status(u16),
    /// The bytes are not a usable HTTP response.
    BadResponse(String),
    /// Writing a received chunk to storage failed.
    Storage(String),
}

/// Why a `pkg update` or mirror install did not finish. Every message says what
/// failed and that no partial file was kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    NoNetwork,
    Config(String),
    NoMirror,
    Network(String),
    NotFound {
        url: String,
    },
    PackageNotFound {
        name: String,
        version: String,
        url: String,
    },
    HttpStatus {
        url: String,
        status: u16,
    },
    Stalled {
        url: String,
        timeout_ms: u64,
        attempts: usize,
    },
    TimedOut {
        url: String,
        timeout_ms: u64,
        attempts: usize,
    },
    Truncated {
        url: String,
        expected: usize,
        got: usize,
        attempts: usize,
    },
    TooLarge {
        url: String,
        limit: usize,
    },
    IndexTooLarge {
        size: usize,
        limit: usize,
    },
    BadResponse {
        url: String,
        detail: String,
    },
    BadIndex(String),
    BadIndexSignature {
        url: String,
        detail: String,
    },
    PackageNotInIndex {
        name: String,
        version: Option<String>,
        index_url: String,
    },
    SizeMismatch {
        name: String,
        version: String,
        expected: u64,
        got: u64,
    },
    Sha256Mismatch {
        name: String,
        version: String,
        expected: String,
        got: String,
    },
    BadPackageSignature {
        url: String,
        detail: String,
    },
    UnsignedRefused,
    Write(String),
    Local(String),
}

impl NetError {
    /// One or two plain sentences for the shell.
    pub fn text(&self) -> String {
        match self {
            NetError::NoNetwork => String::from(
                "no network: the network stack is not up; nothing was downloaded",
            ),
            NetError::Config(error) => error.clone(),
            NetError::NoMirror => format!(
                "no mirror configured: {} is missing or has no mirror line; install from files on the local volume or add one to {}",
                CONFIG_PATH, CONFIG_PATH
            ),
            NetError::Network(detail) => detail.clone(),
            NetError::NotFound { url } => format!(
                "not on the mirror: {} answered HTTP 404; no partial file was kept",
                url
            ),
            NetError::PackageNotFound {
                name,
                version,
                url,
            } => format!(
                "package '{}' {} is not on the mirror: {} answered HTTP 404; nothing was installed",
                name, version, url
            ),
            NetError::HttpStatus { url, status } => {
                format!("{} answered HTTP {}; no partial file was kept", url, status)
            }
            NetError::Stalled {
                url,
                timeout_ms,
                attempts,
            } => format!(
                "download stalled at {} ({} attempts, {} ms each); no partial file was kept",
                url, attempts, timeout_ms
            ),
            NetError::TimedOut {
                url,
                timeout_ms,
                attempts,
            } => format!(
                "download timed out at {} ({} attempts, {} ms each); no partial file was kept",
                url, attempts, timeout_ms
            ),
            NetError::Truncated {
                url,
                expected,
                got,
                attempts,
            } => {
                if *expected > 0 {
                    format!(
                        "download from {} was truncated: the response promised {} bytes, {} arrived ({} attempts); no partial file was kept",
                        url, expected, got, attempts
                    )
                } else {
                    format!(
                        "download from {} was truncated after {} bytes ({} attempts); no partial file was kept",
                        url, got, attempts
                    )
                }
            }
            NetError::TooLarge { url, limit } => format!(
                "download from {} is larger than the {} byte limit; no partial file was kept",
                url, limit
            ),
            NetError::IndexTooLarge { size, limit } => format!(
                "the package index is {} bytes and does not fit the volume limit of {} bytes; nothing was written",
                size, limit
            ),
            NetError::BadResponse { url, detail } => format!(
                "{} did not answer with a usable HTTP response: {}; no partial file was kept",
                url, detail
            ),
            NetError::BadIndex(detail) => format!(
                "the package index from the mirror is invalid: {}; nothing was written",
                detail
            ),
            NetError::BadIndexSignature { url, detail } => format!(
                "the index signature from {} is not valid: {}; the index was refused and nothing was written",
                url, detail
            ),
            NetError::PackageNotInIndex {
                name,
                version,
                index_url,
            } => match version {
                Some(version) => format!(
                    "package '{}' {} is not in the mirror index {}; nothing was installed",
                    name, version, index_url
                ),
                None => format!(
                    "package '{}' is not in the mirror index {}; nothing was installed",
                    name, index_url
                ),
            },
            NetError::SizeMismatch {
                name,
                version,
                expected,
                got,
            } => format!(
                "size mismatch for '{}' {}: the index says {} bytes, the mirror sent {} bytes; the partial download was removed and nothing was installed",
                name, version, expected, got
            ),
            NetError::Sha256Mismatch {
                name,
                version,
                expected,
                got,
            } => format!(
                "sha256 mismatch for '{}' {}: the index says {}, the download has {}; the partial download was removed and nothing was installed",
                name, version, expected, got
            ),
            NetError::BadPackageSignature { url, detail } => format!(
                "the package signature from {} is not valid: {}; the partial download was removed and nothing was installed",
                url, detail
            ),
            NetError::UnsignedRefused => String::from(
                "the index is not signed and was not confirmed with 'yes'; nothing was written",
            ),
            NetError::Write(error) => error.clone(),
            NetError::Local(error) => error.clone(),
        }
    }
}

fn find_header_end(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index..].starts_with(b"\r\n\r\n") {
            return Some((index + 4, 4));
        }
        if bytes[index..].starts_with(b"\n\n") {
            return Some((index + 2, 2));
        }
        index += 1;
    }
    None
}

#[derive(Clone, Copy)]
struct ResponseHead {
    status: u16,
    content_length: Option<usize>,
    chunked: bool,
}

fn parse_head(raw: &[u8]) -> Result<(ResponseHead, usize), FetchError> {
    if raw.is_empty() {
        return Err(FetchError::BadResponse(String::from(
            "the response is empty",
        )));
    }
    let Some((end, separator)) = find_header_end(raw) else {
        return Err(FetchError::Truncated {
            expected: 0,
            got: raw.len(),
        });
    };
    let header_bytes = &raw[..end - separator];
    let header_text = core::str::from_utf8(header_bytes)
        .map_err(|_| FetchError::BadResponse(String::from("the HTTP header is not valid UTF-8")))?;
    let mut lines = header_text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(FetchError::BadResponse(format!(
            "the status line '{}' is not HTTP/1.x",
            status_line
        )));
    }
    let status_text = parts.next().unwrap_or("");
    if status_text.len() != 3 || !status_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FetchError::BadResponse(format!(
            "the status code '{}' is not a three-digit number",
            status_text
        )));
    }
    let status: u16 = status_text.parse().map_err(|_| {
        FetchError::BadResponse(format!("the status code '{}' is not a number", status_text))
    })?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(FetchError::BadResponse(format!(
                "malformed header line '{}'",
                line
            )));
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(FetchError::BadResponse(format!(
                    "invalid Content-Length '{}'",
                    value
                )));
            }
            let length: usize = value.parse().map_err(|_| {
                FetchError::BadResponse(format!("Content-Length '{}' is too large", value))
            })?;
            match content_length {
                Some(previous) if previous != length => {
                    return Err(FetchError::BadResponse(String::from(
                        "the response has two different Content-Length values",
                    )));
                }
                _ => content_length = Some(length),
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value
                .split(',')
                .any(|coding| coding.trim().eq_ignore_ascii_case("chunked"))
        {
            chunked = true;
        }
    }
    Ok((
        ResponseHead {
            status,
            content_length,
            chunked,
        },
        end,
    ))
}

fn find_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|window| window == b"\r\n")
}

fn decode_chunked(body: &[u8], max_body: usize) -> Result<Vec<u8>, FetchError> {
    let mut out = Vec::new();
    let mut position = 0usize;
    loop {
        let Some(line_end) = find_crlf(&body[position..]) else {
            return Err(FetchError::Truncated {
                expected: 0,
                got: out.len(),
            });
        };
        let size_line = &body[position..position + line_end];
        let size_text = size_line
            .split(|byte| *byte == b';')
            .next()
            .unwrap_or(&[])
            .iter()
            .map(|byte| *byte as char)
            .collect::<String>();
        let size_text = size_text.trim();
        if size_text.is_empty() {
            return Err(FetchError::BadResponse(String::from(
                "an HTTP chunk has no size",
            )));
        }
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            FetchError::BadResponse(format!("invalid HTTP chunk size '{}'", size_text))
        })?;
        position += line_end + 2;
        if size == 0 {
            loop {
                if position + 2 > body.len() {
                    return Err(FetchError::Truncated {
                        expected: 0,
                        got: out.len(),
                    });
                }
                if body[position..].starts_with(b"\r\n") {
                    return Ok(out);
                }
                let Some(trailer_end) = find_crlf(&body[position..]) else {
                    return Err(FetchError::Truncated {
                        expected: 0,
                        got: out.len(),
                    });
                };
                position += trailer_end + 2;
            }
        }
        if out.len().saturating_add(size) > max_body {
            return Err(FetchError::TooLarge { limit: max_body });
        }
        if position.saturating_add(size) > body.len() {
            return Err(FetchError::Truncated {
                expected: out.len().saturating_add(size),
                got: out
                    .len()
                    .saturating_add(body.len().saturating_sub(position)),
            });
        }
        out.extend_from_slice(&body[position..position + size]);
        position += size;
        if position + 2 > body.len() {
            return Err(FetchError::Truncated {
                expected: out.len(),
                got: out.len(),
            });
        }
        if !body[position..].starts_with(b"\r\n") {
            return Err(FetchError::BadResponse(String::from(
                "an HTTP chunk is not followed by CRLF",
            )));
        }
        position += 2;
    }
}

/// Parse one raw HTTP response. Returns the body only for status 200; 404 and
/// other statuses become their own errors, and a short body is `Truncated`.
pub fn parse_http_response(raw: &[u8], max_body: usize) -> Result<Vec<u8>, FetchError> {
    let (head, body_start) = parse_head(raw)?;
    if head.status == 404 {
        return Err(FetchError::NotFound);
    }
    if head.status != 200 {
        return Err(FetchError::Status(head.status));
    }
    let body = &raw[body_start..];
    if head.chunked {
        return decode_chunked(body, max_body);
    }
    match head.content_length {
        Some(length) => {
            if length > max_body {
                return Err(FetchError::TooLarge { limit: max_body });
            }
            if body.len() < length {
                return Err(FetchError::Truncated {
                    expected: length,
                    got: body.len(),
                });
            }
            Ok(body[..length].to_vec())
        }
        None => {
            if body.len() > max_body {
                return Err(FetchError::TooLarge { limit: max_body });
            }
            Ok(body.to_vec())
        }
    }
}

/// Stop condition for the kernel TCP/TLS fetch loop: true when the buffered
/// bytes already hold a complete response or a terminal status.
pub fn response_complete(raw: &[u8], max_body: usize) -> bool {
    let Ok((head, body_start)) = parse_head(raw) else {
        return false;
    };
    if head.status != 200 {
        return true;
    }
    if head.chunked {
        return match parse_http_response(raw, max_body) {
            Ok(_) | Err(FetchError::TooLarge { .. }) => true,
            _ => false,
        };
    }
    match head.content_length {
        Some(length) => length > max_body || raw.len().saturating_sub(body_start) >= length,
        None => false,
    }
}

/// The transport `pkg` uses. The kernel adapter performs one HTTP GET per call
/// and returns the raw response bytes; the host tests return recorded bytes.
/// Every implementation must enforce `timeout_ms` for one attempt.
pub trait Fetcher {
    fn fetch(
        &mut self,
        url: &Url,
        max_bytes: usize,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, FetchError>;
    /// Deliver a response body in chunks of at most
    /// `pkg::STREAM_BUFFER_BYTES`. Implementations must not collect the whole
    /// body before calling `sink`: the package archive is written and hashed
    /// chunk by chunk.
    fn fetch_stream(
        &mut self,
        url: &Url,
        max_bytes: usize,
        timeout_ms: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), FetchError>,
    ) -> Result<usize, FetchError>;
    /// Monotonic milliseconds, for the transfer speed line only.
    fn now_ms(&mut self) -> u64;
}

#[derive(Clone, Copy)]
enum StreamState {
    Plain,
    ChunkSize,
    ChunkData(usize),
    ChunkCrLf,
    Trailer,
    Done,
}

/// Largest HTTP response header the streaming decoder keeps.
const MAX_HTTP_HEADER_BYTES: usize = 8 * 1024;
/// Largest HTTP chunk-size or trailer line the streaming decoder keeps.
const MAX_HTTP_LINE_BYTES: usize = 1024;

/// Incrementally decode one HTTP response. Body bytes reach the sink in
/// chunks of at most [`pkg::STREAM_BUFFER_BYTES`]; the complete body is never
/// kept in memory.
pub struct HttpStream {
    header: Vec<u8>,
    head: Option<ResponseHead>,
    pending: Vec<u8>,
    state: StreamState,
    received: usize,
    limit: usize,
}

fn emit_chunks(
    received: &mut usize,
    limit: usize,
    bytes: &[u8],
    sink: &mut dyn FnMut(&[u8]) -> Result<(), FetchError>,
) -> Result<(), FetchError> {
    for chunk in bytes.chunks(pkg::STREAM_BUFFER_BYTES) {
        if chunk.len() > limit.saturating_sub(*received) {
            return Err(FetchError::TooLarge { limit });
        }
        sink(chunk)?;
        *received += chunk.len();
    }
    Ok(())
}

impl HttpStream {
    pub fn new(limit: usize) -> Self {
        Self {
            header: Vec::new(),
            head: None,
            pending: Vec::new(),
            state: StreamState::Plain,
            received: 0,
            limit,
        }
    }

    pub fn done(&self) -> bool {
        matches!(self.state, StreamState::Done)
    }

    pub fn received_bytes(&self) -> usize {
        self.received
    }

    pub fn feed(
        &mut self,
        raw: &[u8],
        sink: &mut dyn FnMut(&[u8]) -> Result<(), FetchError>,
    ) -> Result<(), FetchError> {
        if self.done() {
            return Ok(());
        }
        let body = if self.head.is_none() {
            let mut consumed = 0usize;
            let mut header_done = false;
            while consumed < raw.len() {
                let byte = raw[consumed];
                consumed += 1;
                self.header.push(byte);
                if self.header.len() > MAX_HTTP_HEADER_BYTES {
                    return Err(FetchError::BadResponse(String::from(
                        "HTTP header exceeds the 8192 byte limit",
                    )));
                }
                if byte == b'\n' && find_header_end(&self.header).is_some() {
                    header_done = true;
                    break;
                }
            }
            if !header_done {
                return Ok(());
            }
            let (head, body_start) = parse_head(&self.header)?;
            if body_start != self.header.len() {
                return Err(FetchError::BadResponse(String::from(
                    "invalid HTTP header terminator",
                )));
            }
            if head.status == 404 {
                return Err(FetchError::NotFound);
            }
            if head.status != 200 {
                return Err(FetchError::Status(head.status));
            }
            if let Some(length) = head.content_length {
                if length > self.limit {
                    return Err(FetchError::TooLarge { limit: self.limit });
                }
            }
            self.state = if head.chunked {
                StreamState::ChunkSize
            } else if head.content_length == Some(0) {
                StreamState::Done
            } else {
                StreamState::Plain
            };
            self.header.clear();
            self.head = Some(head);
            &raw[consumed..]
        } else {
            raw
        };
        self.feed_body(body, sink)
    }

    fn feed_body(
        &mut self,
        mut input: &[u8],
        sink: &mut dyn FnMut(&[u8]) -> Result<(), FetchError>,
    ) -> Result<(), FetchError> {
        const PENDING_CAP: usize = pkg::STREAM_BUFFER_BYTES + MAX_HTTP_LINE_BYTES;
        loop {
            self.advance(sink)?;
            if self.done() || input.is_empty() {
                return Ok(());
            }
            if self.pending.len() >= PENDING_CAP {
                return Err(FetchError::BadResponse(String::from(
                    "HTTP framing buffer exceeds the stream buffer limit",
                )));
            }
            let take = input.len().min(PENDING_CAP - self.pending.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
        }
    }

    fn advance(
        &mut self,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), FetchError>,
    ) -> Result<(), FetchError> {
        loop {
            match self.state {
                StreamState::Done => break,
                StreamState::Plain => {
                    if self.pending.is_empty() {
                        break;
                    }
                    let wanted = self
                        .head
                        .as_ref()
                        .and_then(|head| head.content_length)
                        .map(|length| length.saturating_sub(self.received))
                        .unwrap_or(self.pending.len());
                    let take = self.pending.len().min(wanted);
                    if take == 0 {
                        break;
                    }
                    emit_chunks(
                        &mut self.received,
                        self.limit,
                        &self.pending[..take],
                        sink,
                    )?;
                    self.pending.drain(..take);
                    if let Some(length) = self
                        .head
                        .as_ref()
                        .and_then(|head| head.content_length)
                    {
                        if self.received == length {
                            self.state = StreamState::Done;
                            break;
                        }
                    }
                }
                StreamState::ChunkSize => {
                    let Some(end) = find_crlf(&self.pending) else {
                        if self.pending.len() > MAX_HTTP_LINE_BYTES {
                            return Err(FetchError::BadResponse(String::from(
                                "HTTP chunk size line is too long",
                            )));
                        }
                        break;
                    };
                    let line = &self.pending[..end];
                    let size_text = core::str::from_utf8(
                        line.split(|byte| *byte == b';').next().unwrap_or(&[]),
                    )
                    .map_err(|_| {
                        FetchError::BadResponse(String::from("invalid HTTP chunk size"))
                    })?
                    .trim();
                    if size_text.is_empty() {
                        return Err(FetchError::BadResponse(String::from(
                            "an HTTP chunk has no size",
                        )));
                    }
                    let size = usize::from_str_radix(size_text, 16).map_err(|_| {
                        FetchError::BadResponse(format!("invalid HTTP chunk size '{}'", size_text))
                    })?;
                    if size > self.limit {
                        return Err(FetchError::TooLarge { limit: self.limit });
                    }
                    self.pending.drain(..end + 2);
                    self.state = if size == 0 {
                        StreamState::Trailer
                    } else {
                        StreamState::ChunkData(size)
                    };
                }
                StreamState::ChunkData(remaining) => {
                    if self.pending.is_empty() {
                        break;
                    }
                    let take = remaining.min(self.pending.len());
                    emit_chunks(
                        &mut self.received,
                        self.limit,
                        &self.pending[..take],
                        sink,
                    )?;
                    self.pending.drain(..take);
                    self.state = if take == remaining {
                        StreamState::ChunkCrLf
                    } else {
                        StreamState::ChunkData(remaining - take)
                    };
                }
                StreamState::ChunkCrLf => {
                    if self.pending.len() < 2 {
                        break;
                    }
                    if !self.pending.starts_with(b"\r\n") {
                        return Err(FetchError::BadResponse(String::from(
                            "an HTTP chunk is not followed by CRLF",
                        )));
                    }
                    self.pending.drain(..2);
                    self.state = StreamState::ChunkSize;
                }
                StreamState::Trailer => {
                    let Some(end) = find_crlf(&self.pending) else {
                        if self.pending.len() > MAX_HTTP_HEADER_BYTES {
                            return Err(FetchError::BadResponse(String::from(
                                "HTTP trailer is too long",
                            )));
                        }
                        break;
                    };
                    self.pending.drain(..end + 2);
                    if end == 0 {
                        self.state = StreamState::Done;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<usize, FetchError> {
        let Some(head) = self.head else {
            return Err(FetchError::Truncated {
                expected: 0,
                got: self.received,
            });
        };
        if head.chunked && !self.done() {
            return Err(FetchError::Truncated {
                expected: 0,
                got: self.received,
            });
        }
        if let Some(expected) = head.content_length {
            if self.received != expected {
                return Err(FetchError::Truncated {
                    expected,
                    got: self.received,
                });
            }
        }
        Ok(self.received)
    }
}

/// Asked before an unsigned index is accepted. Only `true` (a typed `yes` in
/// the shell) lets it through, and the result stays a warning.
pub trait Prompter {
    fn confirm_unsigned_index(&mut self, mirror: &Mirror, key_id: &str) -> bool;
}

fn attempt_error(url: &str, error: FetchError, attempts: usize) -> NetError {
    match error {
        FetchError::NoNetwork => NetError::NoNetwork,
        FetchError::Network(detail) => NetError::Network(detail),
        FetchError::NotFound => NetError::NotFound {
            url: url.to_string(),
        },
        FetchError::Status(status) => NetError::HttpStatus {
            url: url.to_string(),
            status,
        },
        FetchError::TooLarge { limit } => NetError::TooLarge {
            url: url.to_string(),
            limit,
        },
        FetchError::BadResponse(detail) => NetError::BadResponse {
            url: url.to_string(),
            detail,
        },
        FetchError::Stall => NetError::Stalled {
            url: url.to_string(),
            timeout_ms: ATTEMPT_TIMEOUT_MS,
            attempts,
        },
        FetchError::Timeout => NetError::TimedOut {
            url: url.to_string(),
            timeout_ms: ATTEMPT_TIMEOUT_MS,
            attempts,
        },
        FetchError::Truncated { expected, got } => NetError::Truncated {
            url: url.to_string(),
            expected,
            got,
            attempts,
        },
        FetchError::Storage(detail) => NetError::Write(detail),
    }
}

/// Fetch one URL, parse the HTTP response, and retry a stall, timeout or
/// truncated response at most [`MAX_RETRIES`] times. Other failures are final.
fn fetch_retry<F: Fetcher + ?Sized>(
    fetcher: &mut F,
    url: &Url,
    max_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let mut attempts = 0usize;
    let mut retries = 0usize;
    loop {
        attempts += 1;
        let outcome = match fetcher.fetch(url, max_bytes, ATTEMPT_TIMEOUT_MS) {
            Ok(raw) => parse_http_response(&raw, max_bytes),
            Err(error) => Err(error),
        };
        match outcome {
            Ok(body) => return Ok(body),
            Err(error) => {
                let retryable = matches!(
                    &error,
                    FetchError::Stall | FetchError::Timeout | FetchError::Truncated { .. }
                );
                if retryable && retries < MAX_RETRIES {
                    retries += 1;
                    continue;
                }
                return Err(attempt_error(&url.text(), error, attempts));
            }
        }
    }
}

struct IndexFetch {
    body: Vec<u8>,
    entries: Vec<pkg::IndexEntry>,
    signed: bool,
    warning: Option<String>,
    bytes: u64,
}

fn fetch_index<F: Fetcher + ?Sized, P: Prompter + ?Sized>(
    fetcher: &mut F,
    mirror: &Mirror,
    public_key: &PublicKey,
    prompter: &mut P,
    volume_limit: usize,
) -> Result<IndexFetch, NetError> {
    let index_url = mirror.index_url();
    let body = fetch_retry(fetcher, &index_url, MAX_INDEX_BYTES)?;
    let mut bytes = body.len() as u64;
    if body.len() > volume_limit {
        return Err(NetError::IndexTooLarge {
            size: body.len(),
            limit: volume_limit,
        });
    }
    let text = String::from_utf8(body.clone())
        .map_err(|_| NetError::BadIndex(String::from("it is not valid UTF-8")))?;
    let entries = pkg::parse_index(&text).map_err(NetError::BadIndex)?;

    let signature_url = mirror.index_signature_url();
    let (signed, warning) = match fetch_retry(fetcher, &signature_url, MAX_SIGNATURE_BYTES) {
        Ok(signature) => {
            bytes += signature.len() as u64;
            let signature_text =
                String::from_utf8(signature).map_err(|_| NetError::BadIndexSignature {
                    url: signature_url.text(),
                    detail: String::from("the signature file is not valid UTF-8"),
                })?;
            pkg_sig::verify_minisign(public_key, &signature_text, &body).map_err(|error| {
                NetError::BadIndexSignature {
                    url: signature_url.text(),
                    detail: String::from(error.text()),
                }
            })?;
            (true, None)
        }
        Err(NetError::NotFound { .. }) => {
            let key_id = public_key.key_id_text();
            if !prompter.confirm_unsigned_index(mirror, &key_id) {
                return Err(NetError::UnsignedRefused);
            }
            (
                false,
                Some(format!(
                    "WARNING: the index at {} is UNSIGNED (no index.minisig on the mirror); it was accepted only because you typed yes",
                    index_url.text()
                )),
            )
        }
        Err(other) => return Err(other),
    };
    Ok(IndexFetch {
        body,
        entries,
        signed,
        warning,
        bytes,
    })
}

/// Result of `pkg update`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub entries: usize,
    pub index_url: String,
    pub index_signed: bool,
    pub warning: Option<String>,
    pub transfer: Transfer,
}

/// Fetch the mirror index, verify it and write it to `/system/packages/index`.
pub fn update<F: Fetcher + ?Sized, P: Prompter + ?Sized>(
    volume: &mut dyn pkg::Volume,
    fetcher: &mut F,
    mirror: &Mirror,
    public_key: &PublicKey,
    prompter: &mut P,
) -> Result<UpdateOutcome, NetError> {
    let index_url = mirror.index_url().text();
    let start = fetcher.now_ms();
    let fetched = fetch_index(
        fetcher,
        mirror,
        public_key,
        prompter,
        volume.max_file_bytes(),
    )?;
    volume
        .write(pkg::INDEX_PATH, &fetched.body)
        .map_err(|error| NetError::Write(format!("cannot write {}: {}", pkg::INDEX_PATH, error)))?;
    let elapsed = fetcher.now_ms().saturating_sub(start);
    Ok(UpdateOutcome {
        entries: fetched.entries.len(),
        index_url,
        index_signed: fetched.signed,
        warning: fetched.warning,
        transfer: Transfer::new(fetched.bytes, elapsed),
    })
}

/// Result of one `pkg install`, whether it came from the volume or the mirror.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallOutcome {
    pub installed: pkg::InstalledPackage,
    pub from_mirror: bool,
    pub mirror: Option<String>,
    pub index_signed: bool,
    pub package_signed: bool,
    pub warning: Option<String>,
    pub transfer: Transfer,
}

fn find_entry<'a>(
    index: &'a [pkg::IndexEntry],
    name: &str,
    version: Option<&str>,
) -> Option<&'a pkg::IndexEntry> {
    let candidates: Vec<&pkg::IndexEntry> = index.iter().filter(|entry| entry.name == name).collect();
    if candidates.is_empty() {
        return None;
    }
    match version {
        Some(wanted) => candidates
            .iter()
            .find(|entry| entry.version == wanted)
            .copied(),
        None => {
            let mut best = candidates[0];
            for candidate in candidates.iter().skip(1) {
                if pkg::compare_versions(&candidate.version, &best.version) == core::cmp::Ordering::Greater {
                    best = candidate;
                }
            }
            Some(best)
        }
    }
}

fn local_ready(volume: &mut dyn pkg::Volume, name: &str, version: Option<&str>) -> bool {
    let Ok(entries) = pkg::available(volume) else {
        return false;
    };
    let Some(entry) = find_entry(&entries, name, version) else {
        return false;
    };
    let archive = format!("{}/{}-{}.tar", pkg::PACKAGE_ROOT, entry.name, entry.version);
    let sidecar = format!("{}.sha256", archive);
    volume.exists(&archive) && volume.exists(&sidecar)
}

/// Install a package. The local volume is tried first and keeps its exact
/// behaviour: when the index row, archive and sidecar are all present, the
/// existing `pkg::install` runs and its result or error is returned unchanged.
/// Only when one of those files is missing does the mirror get used.
pub fn install<F: Fetcher + ?Sized, P: Prompter + ?Sized>(
    volume: &mut dyn pkg::Volume,
    fetcher: &mut F,
    mirror: &Mirror,
    public_key: &PublicKey,
    prompter: &mut P,
    name: &str,
    version: Option<&str>,
    is_root: bool,
) -> Result<InstallOutcome, NetError> {
    pkg::authorize(is_root, "install").map_err(NetError::Local)?;
    if !pkg::valid_package_name(name) {
        return Err(NetError::Local(format!("invalid package name '{}'", name)));
    }
    if let Some(version) = version {
        if !pkg::valid_version(version) {
            return Err(NetError::Local(format!(
                "invalid package version '{}'",
                version
            )));
        }
    }

    if local_ready(volume, name, version) {
        let installed = pkg::install(volume, name, version, is_root).map_err(NetError::Local)?;
        return Ok(InstallOutcome {
            installed,
            from_mirror: false,
            mirror: None,
            index_signed: false,
            package_signed: false,
            warning: None,
            transfer: Transfer::new(0, 0),
        });
    }

    let start = fetcher.now_ms();
    let fetched = fetch_index(
        fetcher,
        mirror,
        public_key,
        prompter,
        volume.max_file_bytes(),
    )?;
    let mut bytes = fetched.bytes;
    let index_url = mirror.index_url().text();
    let Some(entry) = find_entry(&fetched.entries, name, version) else {
        return Err(NetError::PackageNotInIndex {
            name: name.to_string(),
            version: version.map(|value| value.to_string()),
            index_url: index_url.clone(),
        });
    };
    let entry = entry.clone();

    let archive_url = mirror.package_url(&entry.name, &entry.version);
    let volume_limit = volume.max_file_bytes();
    let archive_size = usize::try_from(entry.size).map_err(|_| NetError::Write(
        String::from("package size cannot be represented on this machine")))?;
    if archive_size > volume_limit {
        return Err(NetError::Write(format!(
            "the package archive is {} bytes and does not fit the volume limit of {} bytes",
            archive_size, volume_limit
        )));
    }
    let archive_path = format!("{}/{}-{}.tar", pkg::PACKAGE_ROOT, entry.name, entry.version);
    let mut attempts = 0usize;
    let (downloaded, digest) = loop {
        attempts += 1;
        volume.write(&archive_path, &[])
            .map_err(|error| NetError::Write(format!("cannot create {}: {}", archive_path, error)))?;
        let mut hash = pkg::Sha256::new();
        let mut written = 0usize;
        let fetched = fetcher.fetch_stream(&archive_url, archive_size.saturating_add(1),
            ATTEMPT_TIMEOUT_MS, &mut |chunk| {
                if chunk.len() > pkg::STREAM_BUFFER_BYTES {
                    return Err(FetchError::BadResponse(format!(
                        "the transport delivered a {} byte chunk, over the {} byte stream buffer limit",
                        chunk.len(),
                        pkg::STREAM_BUFFER_BYTES
                    )));
                }
                let next = written.checked_add(chunk.len())
                    .filter(|next| *next <= archive_size)
                    .ok_or(FetchError::TooLarge { limit: archive_size })?;
                volume.write_at(&archive_path, written, chunk).map_err(|error| {
                    FetchError::Storage(format!("cannot write {}: {}", archive_path, error))
                })?;
                hash.update(chunk);
                written = next;
                Ok(())
            });
        match fetched {
            Ok(size) => {
                if size != written {
                    let _ = volume.remove(&archive_path);
                    return Err(NetError::SizeMismatch {
                        name: entry.name.clone(), version: entry.version.clone(),
                        expected: written as u64, got: size as u64,
                    });
                }
                break (size, hash.finish());
            }
            Err(error) => {
                let _ = volume.remove(&archive_path);
                if matches!(error, FetchError::Stall | FetchError::Timeout | FetchError::Truncated { .. })
                    && attempts <= MAX_RETRIES { continue; }
                if matches!(error, FetchError::NotFound) {
                    return Err(NetError::PackageNotFound {
                        name: entry.name.clone(), version: entry.version.clone(), url: archive_url.text(),
                    });
                }
                return Err(attempt_error(&archive_url.text(), error, attempts));
            }
        }
    };
    bytes += downloaded as u64;
    if downloaded as u64 != entry.size {
        let _ = volume.remove(&archive_path);
        return Err(NetError::SizeMismatch {
            name: entry.name.clone(), version: entry.version.clone(),
            expected: entry.size, got: downloaded as u64,
        });
    }
    let mut digest_text = String::with_capacity(64);
    for byte in digest { digest_text.push_str(&format!("{:02x}", byte)); }
    if digest_text != entry.sha256 {
        let _ = volume.remove(&archive_path);
        return Err(NetError::Sha256Mismatch {
            name: entry.name.clone(), version: entry.version.clone(),
            expected: entry.sha256.clone(), got: digest_text,
        });
    }

    let signature_url = mirror.package_signature_url(&entry.name, &entry.version);
    let package_signed = match fetch_retry(fetcher, &signature_url, MAX_SIGNATURE_BYTES) {
        Ok(signature) => {
            bytes += signature.len() as u64;
            let signature_text = match String::from_utf8(signature) {
                Ok(text) => text,
                Err(_) => {
                    let _ = volume.remove(&archive_path);
                    return Err(NetError::BadPackageSignature {
                        url: signature_url.text(), detail: String::from("the signature file is not valid UTF-8"),
                    });
                }
            };
            if let Err(error) = pkg_sig::verify_minisign_reader(public_key, &signature_text,
                archive_size, |offset, out| volume.read_at(&archive_path, offset, out).map_err(|_| ())) {
                let _ = volume.remove(&archive_path);
                return Err(NetError::BadPackageSignature {
                    url: signature_url.text(), detail: String::from(error.text()),
                });
            }
            true
        }
        Err(NetError::NotFound { .. }) => false,
        Err(other) => { let _ = volume.remove(&archive_path); return Err(other); }
    };

    let sidecar_path = format!("{}.sha256", archive_path);
    let sidecar = format!("{}  {}-{}.tar\n", entry.sha256, entry.name, entry.version);
    if let Err(error) = volume.write(&sidecar_path, sidecar.as_bytes()) {
        let _ = volume.remove(&archive_path);
        return Err(NetError::Write(format!(
            "cannot write {}: {}",
            sidecar_path, error
        )));
    }
    if let Err(error) = volume.write(pkg::INDEX_PATH, &fetched.body) {
        let _ = volume.remove(&archive_path);
        let _ = volume.remove(&sidecar_path);
        return Err(NetError::Write(format!(
            "cannot write {}: {}",
            pkg::INDEX_PATH,
            error
        )));
    }

    let installed = pkg::install(volume, &entry.name, Some(&entry.version), is_root)
        .map_err(NetError::Local)?;
    let elapsed = fetcher.now_ms().saturating_sub(start);
    Ok(InstallOutcome {
        installed,
        from_mirror: true,
        mirror: Some(mirror.display()),
        index_signed: fetched.signed,
        package_signed,
        warning: fetched.warning,
        transfer: Transfer::new(bytes, elapsed),
    })
}
