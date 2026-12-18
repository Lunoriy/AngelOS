//! Small verified HTTPS entry point for kernel clients such as the shell and a
//! future browser service. It uses the existing DNS, TCP, TLS and root store.

use crate::browser::{self, http, netwire, tcp, tls, trust_store};
pub use crate::https_url::{parse_url, Url};
use alloc::format;
use alloc::string::{String, ToString};

const ARP_BUDGET_MS: u64 = 1_500;
const REDIRECT_LIMIT: usize = 5;

fn fetch_once(url: &Url, max_body: usize, timeout_ms: u64) -> Result<http::Response, String> {
    let now = crate::clock::trusted_now().ok_or_else(|| String::from("TLS: system clock is not trusted"))?;
    if !crate::net::ready() { return Err(String::from("network is not configured")); }
    let mut random = [0u8; 32];
    let mut private = [0u8; 32];
    if !browser::entropy(&mut random) || !browser::entropy(&mut private) {
        return Err(String::from("TLS: CPU random source failed"));
    }
    let peer = netwire::resolve(&url.host)
        .map_err(|error| format!("DNS: {}", error.as_str()))?;
    let hop = crate::net::route(peer);
    let mac = crate::net::resolve(hop, ARP_BUDGET_MS)
        .ok_or_else(|| String::from("ARP: next hop did not answer"))?;
    let wire = netwire::KernelWire::new(peer, mac);
    let local_port = 49152u16.wrapping_add((crate::net::now_ms() & 0x3fff) as u16);
    let mut connection = tcp::Connection::open(wire, peer, url.port, local_port, timeout_ms)
        .map_err(|error| format!("TCP: {:?}", error))?;
    let result = (|| {
        let mut client = tls::Client::new(&url.host, random, private);
        client.connect(&mut connection, Some(now.unix()), trust_store::ROOTS)
            .map_err(|error| error.text().to_string())?;
        let authority = if url.port == 443 { url.host.clone() }
            else { format!("{}:{}", url.host, url.port) };
        let request = format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AngelOS-wget/0.1\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n", url.path, authority);
        let limit = max_body.saturating_add(http::MAX_HEAD).saturating_add(1024);
        let raw = client.request(&mut connection, request.as_bytes(), &http::is_complete, limit)
            .map_err(|error| error.text().to_string())?;
        if raw.len() >= limit { return Err(String::from("HTTP response exceeds download limit")); }
        let response = http::parse(&raw).map_err(|error| format!("HTTP: {:?}", error))?;
        if response.truncated { return Err(String::from("HTTP response is truncated")); }
        if !response.chunked && response.header("content-length").is_none() {
            return Err(String::from("HTTP response has no length or chunked framing"));
        }
        if response.body.len() > max_body { return Err(String::from("HTTP body exceeds download limit")); }
        Ok(response)
    })();
    connection.close();
    result
}

/// Fetch one bounded response. Redirects stay on HTTPS and are capped. The
/// returned body is ready for a caller to display or save after checking status.
pub fn get(input: &str, max_body: usize, timeout_ms: u64) -> Result<http::Response, String> {
    let mut url = parse_url(input).map_err(String::from)?;
    for redirects in 0..=REDIRECT_LIMIT {
        let response = fetch_once(&url, max_body, timeout_ms)?;
        if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        if redirects == REDIRECT_LIMIT { return Err(String::from("too many HTTPS redirects")); }
        let location = response.header("location").ok_or_else(|| String::from("redirect has no Location"))?;
        let next = if location.starts_with("https://") { location.to_string() }
            else if location.starts_with('/') && !location.starts_with("//") {
                let authority = if url.port == 443 { url.host.clone() }
                    else { format!("{}:{}", url.host, url.port) };
                format!("https://{}{}", authority, location)
            } else { return Err(String::from("redirect target is not an HTTPS URL")); };
        url = parse_url(&next).map_err(String::from)?;
    }
    Err(String::from("too many HTTPS redirects"))
}
