//! HTTPS page fetch for the native browser B1.
//!
//! One request goes through the kernel's network stack: DNS A lookup, ARP for
//! the next hop, TCP connect, TLS 1.3 with real certificate verification, one
//! HTTP/1.0 GET and HTML-to-text. Every failure returns a sentence the browser
//! puts on its error page; no failure falls back to plain HTTP and no invalid
//! certificate is shown as a page.

use super::local::HttpRequest;
use super::trust_store;
use super::{http, netwire, tcp, text, tls};
use alloc::string::String;
use alloc::vec::Vec;

pub const ARP_BUDGET_MS: u64 = 1_500;
pub const FETCH_BUDGET_MS: u64 = 10_000;
pub const MAX_TEXT: usize = 16 * 1024;

pub struct FetchedPage {
    pub title: String,
    pub text: Vec<u8>,
    pub summary: String,
}

fn tcp_error(error: tcp::TcpError) -> &'static str {
    match error {
        tcp::TcpError::SendFailed => "the NIC refused the frame",
        tcp::TcpError::Reset => "the peer reset the connection",
        tcp::TcpError::ConnectTimeout => "no answer to the TCP handshake",
        tcp::TcpError::Timeout => "the peer stopped sending",
        tcp::TcpError::TooLarge => "the response is larger than the browser keeps",
    }
}

fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open = lower[start..].find('>')? + start + 1;
    let end = lower[open..].find("</title")? + open;
    let title = text::decode_entities(html.get(open..end)?.trim());
    let clean = title.trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.chars().take(64).collect())
    }
}

fn clean_text(raw: &str) -> Vec<u8> {
    let mut ascii = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\n' => ascii.push('\n'),
            '\t' | '\r' => ascii.push(' '),
            ' '..='~' => ascii.push(ch),
            _ => ascii.push('?'),
        }
    }
    let mut out = Vec::new();
    for line in text::wrap(&ascii, 72) {
        if out.len() >= MAX_TEXT {
            break;
        }
        let mut line = line;
        while out.len() + line.len() + 1 > MAX_TEXT {
            line.pop();
        }
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    if out.is_empty() {
        out.push(b'\n');
    }
    out
}

/// Fetch one HTTPS URL and return its visible text.
///
/// The trusted clock is read from the kernel RTC layer; without it this returns
/// an error before any packet is sent. Certificate and host name failures come
/// from `tls::Client::connect` and are returned verbatim so the error page can
/// name the reason.
pub fn fetch(request: &HttpRequest) -> Result<FetchedPage, String> {
    if !request.url.starts_with("https://") {
        return Err(String::from("Only HTTPS is allowed; plain HTTP is blocked"));
    }
    let Some(now) = crate::clock::trusted_now() else {
        return Err(String::from(
            "TLS: refusing HTTPS because the system clock is not trusted (RTC unavailable or outside 2020-2100)",
        ));
    };
    if !crate::net::ready() {
        return Err(String::from("No network: the NIC is not configured"));
    }
    let peer = netwire::resolve(&request.host).map_err(|error| {
        alloc::format!("DNS: '{}': {}", request.host, error.as_str())
    })?;
    let next_hop = crate::net::route(peer);
    let Some(mac) = crate::net::resolve(next_hop, ARP_BUDGET_MS) else {
        return Err(alloc::format!(
            "ARP: next hop {} did not answer within {} ms",
            crate::net::ip_text(next_hop),
            ARP_BUDGET_MS
        ));
    };
    let wire = netwire::KernelWire::new(peer, mac);
    let local_port = 50000u16.wrapping_add((crate::net::now_ms() & 0x3FFF) as u16);
    let mut connection = tcp::Connection::open(wire, peer, request.port, local_port, FETCH_BUDGET_MS)
        .map_err(|error| alloc::format!("TCP: {}", tcp_error(error)))?;
    let mut random = [0u8; 32];
    let mut private = [0u8; 32];
    if !super::entropy(&mut random) || !super::entropy(&mut private) {
        connection.close();
        return Err(String::from(
            "TLS: the CPU refused to produce random bytes for the handshake; nothing was sent",
        ));
    }
    let mut client = tls::Client::new(&request.host, random, private);
    client
        .connect(&mut connection, Some(now.unix()), trust_store::ROOTS)
        .map_err(|error| String::from(error.text()))?;
    let max = http::MAX_HEAD + http::MAX_BODY + 1024;
    let stop = |bytes: &[u8]| http::is_complete(bytes) || bytes.len() >= max;
    let response = client
        .get(&mut connection, &request.path, &stop, max)
        .map_err(|error| String::from(error.text()))?;
    connection.close();
    let parsed = http::parse(&response).map_err(|error| {
        alloc::format!("Not an HTTP answer ({:?})", error)
    })?;
    if !(200..300).contains(&parsed.status) {
        let location = parsed
            .header("location")
            .map(|value| alloc::format!(" -> {}", value))
            .unwrap_or_default();
        return Err(alloc::format!(
            "HTTP {} {}{} (not a successful page)",
            parsed.status, parsed.reason, location
        ));
    }
    if !parsed.is_textual() {
        return Err(alloc::format!(
            "Not text: {} ({} bytes)",
            parsed.media_type(),
            parsed.body.len()
        ));
    }
    let media = parsed.media_type();
    let body = parsed.body_text();
    let (raw, title) = if media == "text/html" || media == "application/xhtml+xml" {
        let title = extract_title(&body).unwrap_or_else(|| request.host.clone());
        (text::html_to_text(&body), title)
    } else {
        (body, request.host.clone())
    };
    Ok(FetchedPage {
        title,
        text: clean_text(&raw),
        summary: parsed.summary(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_text_are_bounded_ascii() {
        let html = "<html><head><title>A &amp; B</title></head><body><p>Hello \u{2014} world</p></body></html>";
        assert_eq!(extract_title(html).as_deref(), Some("A & B"));
        let bytes = clean_text("Hello \u{2014} world\nsecond");
        assert!(bytes.iter().all(|b| *b == b'\n' || (32..=126).contains(b)));
        assert!(bytes.len() <= MAX_TEXT);
    }
}
