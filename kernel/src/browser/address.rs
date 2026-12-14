//! ANGEL BROWSER ADDRESS — what the user typed and what it means.
//!
//! Stage 1 has one text field and two possible readings of it: a URL to fetch
//! over plain HTTP, or a phrase to search for. Nothing else. The decision is
//! made here, in one function, so the window, the fetch layer and the host tests
//! all agree on it.
//!
//! The search template is fixed and documented in `docs/architecture/browser.md`:
//!
//! ```text
//! http://html.duckduckgo.com/html/?q=<percent-encoded query>
//! ```
//!
//! `https` is a target of its own: the fetch layer runs it over the TLS 1.3
//! client in `tls.rs`. A scheme that is neither is reported as unsupported
//! instead of being searched as a phrase.

use alloc::string::{String, ToString};

/// Where a phrase goes. The query is percent-encoded for a URL query string.
pub const SEARCH_TEMPLATE: &str = "http://html.duckduckgo.com/html/?q=";

/// Longest address the bar accepts. A longer line is truncated, not dropped.
pub const MAX_ADDRESS: usize = 512;

/// What the user asked for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// A plain-HTTP URL that this stage can fetch.
    Url {
        host: String,
        port: u16,
        /// Path including the query, always starting with `/`.
        path: String,
    },
    /// An HTTPS URL. The fetch path runs the TLS client and refuses a host
    /// that has no pinned certificate.
    SecureUrl {
        host: String,
        port: u16,
        path: String,
    },
    /// A phrase. The caller turns this into [`SEARCH_TEMPLATE`] plus the query.
    Search { query: String },
    /// A scheme that is out of scope, spelled out so the window can say so.
    Unsupported { scheme: String },
}

/// The address bar itself: a printable-ASCII line with append and backspace.
///
/// The key bytes come from `input::try_read()`, which already translates the
/// PS/2 scancodes; this module never looks at a scancode.
#[derive(Clone)]
pub struct AddressBar {
    text: String,
}

/// What a byte did to the bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarOutcome {
    /// The byte changed the line or did nothing.
    Edited,
    /// Enter: the line is ready to be resolved.
    Submit,
    /// Escape: the line was cleared.
    Cleared,
}

impl AddressBar {
    pub fn new() -> Self {
        AddressBar {
            text: String::new(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
    }

    pub fn push_str(&mut self, text: &str) {
        for byte in text.bytes() {
            if self.text.len() >= MAX_ADDRESS {
                return;
            }
            if byte.is_ascii_graphic() || byte == b' ' {
                self.text.push(byte as char);
            }
        }
    }

    /// Feed one byte from the input driver.
    ///
    /// `0x08` and `0x7F` are the two backspace codes the driver can produce,
    /// `\r` is Enter and `0x1B` is Escape. Every other non-printable byte is
    /// ignored, so an arrow-key escape sequence cannot corrupt the line.
    pub fn feed(&mut self, byte: u8) -> BarOutcome {
        match byte {
            0x08 | 0x7F => {
                self.text.pop();
                BarOutcome::Edited
            }
            b'\r' | b'\n' => BarOutcome::Submit,
            0x1B => {
                self.text.clear();
                BarOutcome::Cleared
            }
            0x20..=0x7E => {
                if self.text.len() < MAX_ADDRESS {
                    self.text.push(byte as char);
                }
                BarOutcome::Edited
            }
            _ => BarOutcome::Edited,
        }
    }
}

/// Decide whether the line is a URL or a search phrase.
///
/// `None` means the line is empty and there is nothing to do.
pub fn classify(input: &str) -> Option<Target> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(marker) = text.find("://") {
        let scheme = &text[..marker];
        let secure = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return Some(Target::Unsupported {
                scheme: scheme.to_ascii_lowercase(),
            });
        };
        // A URL whose host part is unusable has no target at all; the status
        // line then says so instead of fetching a made-up host.
        let (host, port, path) = authority(&text[marker + 3..], if secure { 443 } else { 80 })?;
        return Some(if secure {
            Target::SecureUrl { host, port, path }
        } else {
            Target::Url { host, port, path }
        });
    }
    // No scheme: a single token that looks like a host is a URL, anything else
    // is a search. "example.com" is a URL, "example com" and "hello" are not.
    if !text.chars().any(|c| c.is_whitespace()) && looks_like_host(text) {
        if let Some((host, port, path)) = authority(text, 80) {
            return Some(Target::Url { host, port, path });
        }
    }
    Some(Target::Search {
        query: text.to_string(),
    })
}

/// Split `host[:port][/path]` into its three parts. Returns `None` when the host
/// part is empty or the port is not a number. `default_port` is 80 for `http`
/// and 443 for `https`.
fn authority(rest: &str, default_port: u16) -> Option<(String, u16, String)> {
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return None;
    }
    let (host, port) = match authority.rfind(':') {
        Some(index) => {
            let digits = &authority[index + 1..];
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let port: u32 = digits.parse().ok()?;
            if port == 0 || port > 65535 {
                return None;
            }
            (&authority[..index], port as u16)
        }
        None => (authority, default_port),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), port, path.to_string()))
}

/// A host has no space, no scheme and at least one dot, or it is `localhost`.
fn looks_like_host(text: &str) -> bool {
    let host = match text.find('/') {
        Some(index) => &text[..index],
        None => text,
    };
    if host.is_empty() || host.contains('@') {
        return false;
    }
    let address = host.split(':').next().unwrap_or(host);
    if address.is_empty() || !address.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return false;
    }
    address == "localhost" || address.contains('.')
}

/// Build the search URL for a phrase.
pub fn search_url(query: &str) -> String {
    let mut url = String::from(SEARCH_TEMPLATE);
    url.push_str(&encode_query(query));
    url
}

/// Percent-encode a query string. Space becomes `+`; unreserved characters are
/// passed through; everything else becomes `%XX` over its UTF-8 bytes.
pub fn encode_query(query: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for byte in query.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// The path and query of a target, for the `GET` line.
pub fn request_path(target: &Target) -> Option<String> {
    match target {
        Target::Url { path, .. } | Target::SecureUrl { path, .. } => Some(path.clone()),
        Target::Search { query } => Some(String::from("/html/?q=") + &encode_query(query)),
        Target::Unsupported { .. } => None,
    }
}

/// Host name for a target, empty for a search phrase until the URL is built.
pub fn request_host(target: &Target) -> Option<&str> {
    match target {
        Target::Url { host, .. } | Target::SecureUrl { host, .. } => Some(host),
        Target::Search { .. } => Some("html.duckduckgo.com"),
        Target::Unsupported { .. } => None,
    }
}
