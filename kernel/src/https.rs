//! Small verified HTTPS entry point for kernel clients such as the shell and a
//! future browser service. It uses the existing DNS, TCP, TLS and root store.

use crate::browser::{self, http, netwire, tcp, tls, trust_store};
pub use crate::https_url::{parse_url, Url};
use crate::https_stream::{Flow, ResponseStream};
use alloc::format;
use alloc::string::{String, ToString};

const ARP_BUDGET_MS: u64 = 1_500;
const REDIRECT_LIMIT: usize = 5;

/// Outcome of one streamed HTTPS download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadReport {
    pub status: u16,
    pub reason: String,
    /// Body bytes handed to the sink.
    pub bytes: u64,
    /// Declared length from `Content-Length`, when present.
    pub content_length: Option<u64>,
}

enum HopResult {
    Response(DownloadReport),
    Redirect(String),
}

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

fn stream_once(
    url: &Url,
    timeout_ms: u64,
    progress: &mut dyn FnMut(u64),
    sink: &mut dyn FnMut(&[u8]) -> Result<(), &'static str>,
) -> Result<HopResult, String> {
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
        let mut parser = ResponseStream::new();
        let mut stream_error: Option<String> = None;
        let mut sink_error: Option<&'static str> = None;
        let mut redirect: Option<String> = None;
        let mut status_only = false;
        let mut last_reported = 0u64;
        {
            let mut on_plain = |plain: &[u8]| -> bool {
                match parser.feed(plain, sink) {
                    Ok(Flow::Complete) => return false,
                    Ok(Flow::Aborted(message)) => {
                        sink_error = Some(message);
                        return false;
                    }
                    Ok(Flow::NeedMore) => {}
                    Err(message) => {
                        stream_error = Some(message);
                        return false;
                    }
                }
                if let Some(head) = parser.head() {
                    let status = head.status;
                    if matches!(status, 301 | 302 | 303 | 307 | 308) {
                        match head.header("location") {
                            Some(location) => redirect = Some(location.to_string()),
                            None => stream_error = Some(String::from("redirect has no Location")),
                        }
                        return false;
                    }
                    if status != 200 {
                        status_only = true;
                        return false;
                    }
                }
                let emitted = parser.emitted();
                if emitted >= last_reported + 65536 {
                    last_reported = emitted;
                    progress(emitted);
                }
                true
            };
            client
                .stream(&mut connection, request.as_bytes(), &mut on_plain)
                .map_err(|error| error.text().to_string())?;
        }
        if let Some(message) = stream_error {
            return Err(message);
        }
        if let Some(message) = sink_error {
            return Err(format!(
                "download aborted after {} bytes: {}",
                parser.emitted(),
                message
            ));
        }
        if let Some(location) = redirect {
            return Ok(HopResult::Redirect(location));
        }
        let head = parser.head().ok_or_else(|| String::from("HTTP response has no headers"))?;
        let status = head.status;
        let reason = head.reason.clone();
        let content_length = parser.content_length();
        if status_only || status != 200 {
            return Ok(HopResult::Response(DownloadReport {
                status,
                reason,
                bytes: 0,
                content_length,
            }));
        }
        if !parser.is_complete() {
            return Err(format!(
                "HTTP response is truncated after {} bytes",
                parser.emitted()
            ));
        }
        let bytes = parser.emitted();
        progress(bytes);
        Ok(HopResult::Response(DownloadReport {
            status,
            reason,
            bytes,
            content_length,
        }))
    })();
    connection.close();
    result
}

/// Download one HTTPS URL into `sink` as the verified TLS stream delivers it.
/// Redirects stay on HTTPS and are capped. `progress` receives the number of
/// body bytes accepted so far at intervals and at completion. A sink error
/// stops the download and is returned with the delivered byte count; a
/// connection that ends before the framed body is complete is an error too.
/// The body is never held in memory by this layer.
pub fn download<F, S>(
    input: &str,
    timeout_ms: u64,
    mut progress: F,
    mut sink: S,
) -> Result<DownloadReport, String>
where
    F: FnMut(u64),
    S: FnMut(&[u8]) -> Result<(), &'static str>,
{
    let mut url = parse_url(input).map_err(String::from)?;
    for redirects in 0..=REDIRECT_LIMIT {
        let progress_ref: &mut dyn FnMut(u64) = &mut progress;
        let sink_ref: &mut dyn FnMut(&[u8]) -> Result<(), &'static str> = &mut sink;
        match stream_once(&url, timeout_ms, progress_ref, sink_ref)? {
            HopResult::Response(report) => return Ok(report),
            HopResult::Redirect(location) => {
                if redirects == REDIRECT_LIMIT {
                    return Err(String::from("too many HTTPS redirects"));
                }
                let next = if location.starts_with("https://") {
                    location
                } else if location.starts_with('/') && !location.starts_with("//") {
                    let authority = if url.port == 443 {
                        url.host.clone()
                    } else {
                        format!("{}:{}", url.host, url.port)
                    };
                    format!("https://{}{}", authority, location)
                } else {
                    return Err(String::from("redirect target is not an HTTPS URL"));
                };
                url = parse_url(&next).map_err(String::from)?;
            }
        }
    }
    Err(String::from("too many HTTPS redirects"))
}
