//! HTTPS page fetch for the native browser B1.
//!
//! One request goes through the kernel's network stack: DNS A lookup, ARP for
//! the next hop, TCP connect, TLS 1.3 with real certificate verification, one
//! HTTP/1.0 GET and HTML-to-text. Every failure returns a sentence the browser
//! puts on its error page; no failure falls back to plain HTTP and no invalid
//! certificate is shown as a page.
//!
//! Revocation policy (see `revocation.rs`): a stapled OCSP response is
//! enforced during the handshake; revoked or invalid staples refuse the page.
//! Without a staple, this module makes one bounded best-effort OCSP fetch over
//! plain HTTP. An authentic revoked answer refuses the page; no URL, an https
//! URL, a timeout and any unverifiable response are logged as `OCSP SOFT-FAIL`
//! and the page proceeds, so public HTTPS stays usable when revocation data is
//! unavailable. When OCSP gives no good answer, it then tries the leaf's first
//! `http://` CRL Distribution Point with the same bounded soft-fail policy; a
//! valid CRL that lists the leaf refuses the page.

use super::address::{self, Target};
use super::local::HttpRequest;
use super::trust_store;
use super::{html, http, image, js, netwire, pk, revocation, tcp, text, tls};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const ARP_BUDGET_MS: u64 = 1_500;
pub const FETCH_BUDGET_MS: u64 = 10_000;
pub const OCSP_BUDGET_MS: u64 = 2_500;
pub const OCSP_ARP_BUDGET_MS: u64 = 750;
pub const CRL_BUDGET_MS: u64 = 2_500;
pub const CRL_ARP_BUDGET_MS: u64 = 750;
pub const MAX_TEXT: usize = 16 * 1024;
pub const MAX_IMAGES: usize = 4;
pub const IMAGE_BUDGET_MS: u64 = 5_000;
pub const MAX_SCRIPTS: usize = 6;
pub const MAX_FETCHES: usize = 8;
pub const SCRIPT_BUDGET_MS: u64 = 5_000;

pub struct FetchedPage {
    pub title: String,
    pub text: Vec<u8>,
    pub summary: String,
    /// Raw HTML for the layout engine, when the response is HTML.
    pub html: Option<String>,
    /// Decoded images keyed by the `src` string from the page.
    pub images: Vec<(String, image::Image)>,
    /// Inline and HTTPS-fetched scripts in document order.
    pub scripts: Vec<js::Script>,
    /// Relative/HTTPS `fetch('...')` JSON resources prefetched for the page.
    pub fetch_resources: Vec<(String, String, u16)>,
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

/// Fetch and classify one OCSP response over plain HTTP. Only a 200 response
/// with `application/ocsp-response` and a bounded body is returned; every
/// other condition is an error the caller treats as soft-fail.
fn fetch_ocsp_body(
    url: &str,
    request_der: &[u8],
    local_port: u16,
) -> Result<Vec<u8>, &'static str> {
    let target = revocation::parse_ocsp_url(url)?;
    let peer = netwire::resolve(&target.host).map_err(|_| "OCSP responder host did not resolve")?;
    let next_hop = crate::net::route(peer);
    let Some(mac) = crate::net::resolve(next_hop, OCSP_ARP_BUDGET_MS) else {
        return Err("OCSP responder next hop did not answer ARP");
    };
    let mut wire = netwire::KernelWire::new(peer, mac);
    let request_bytes = revocation::ocsp_http_request(&target, request_der);
    let max = http::MAX_HEAD + revocation::MAX_RESPONSE_BYTES + 4096;
    let stop = |bytes: &[u8]| http::is_complete(bytes) || bytes.len() >= max;
    let response = tcp::get(
        &mut wire,
        peer,
        target.port,
        local_port.wrapping_add(1),
        &request_bytes,
        OCSP_BUDGET_MS,
        &stop,
    )
    .map_err(|_| "OCSP responder TCP request failed")?;
    let parsed = http::parse(&response).map_err(|_| "OCSP responder returned a malformed HTTP answer")?;
    if parsed.status != 200 {
        return Err("OCSP responder returned a non-200 HTTP status");
    }
    if parsed.media_type() != "application/ocsp-response" {
        return Err("OCSP responder did not return application/ocsp-response");
    }
    if parsed.body.is_empty() || parsed.body.len() > revocation::MAX_RESPONSE_BYTES {
        return Err("OCSP response body has an invalid size");
    }
    Ok(parsed.body)
}

/// Fetch one CRL over plain HTTP. Only a 200 response with a bounded non-empty
/// body is returned; every other condition is an error the caller soft-fails.
fn fetch_crl_body(url: &str, local_port: u16) -> Result<Vec<u8>, &'static str> {
    let target = revocation::parse_crl_url(url)?;
    let peer = netwire::resolve(&target.host).map_err(|_| "CRL distribution point host did not resolve")?;
    let next_hop = crate::net::route(peer);
    let Some(mac) = crate::net::resolve(next_hop, CRL_ARP_BUDGET_MS) else {
        return Err("CRL distribution point next hop did not answer ARP");
    };
    let mut wire = netwire::KernelWire::new(peer, mac);
    let request_bytes = revocation::crl_http_request(&target);
    let max = http::MAX_HEAD + revocation::MAX_CRL_BYTES + 4096;
    let stop = |bytes: &[u8]| http::is_complete(bytes) || bytes.len() >= max;
    let response = tcp::get(
        &mut wire,
        peer,
        target.port,
        local_port.wrapping_add(2),
        &request_bytes,
        CRL_BUDGET_MS,
        &stop,
    )
    .map_err(|_| "CRL distribution point TCP request failed")?;
    let parsed = http::parse(&response)
        .map_err(|_| "CRL distribution point returned a malformed HTTP answer")?;
    if parsed.status != 200 {
        return Err("CRL distribution point returned a non-200 HTTP status");
    }
    if parsed.truncated || parsed.body.len() > revocation::MAX_CRL_BYTES {
        return Err("CRL response is larger than this browser accepts");
    }
    if parsed.body.is_empty() {
        return Err("CRL response body is empty");
    }
    Ok(parsed.body)
}

/// Fetch one HTTPS URL and return its parsed HTTP response. This is the shared
/// path for the page and for each image resource; every connection runs the
/// same DNS, ARP, TCP, TLS, certificate and OCSP checks.
fn fetch_response(request: &HttpRequest, budget_ms: u64) -> Result<http::Response, String> {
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
    let mut connection = tcp::Connection::open(wire, peer, request.port, local_port, budget_ms)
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
    if let Some(server) = client.verified_server() {
        let key = match &server.public_key {
            pk::PublicKey::EcP384 { .. } => "ECDSA P-384",
            pk::PublicKey::EcP256 { .. } => "ECDSA P-256",
            pk::PublicKey::Rsa { .. } => "RSA",
            pk::PublicKey::Ed25519(_) => "Ed25519",
        };
        crate::kprintln!("[web ] TLS leaf key {}", key);
    }

    let mut ocsp_good = false;
    match client.revocation_outcome() {
        tls::RevocationOutcome::StapleGood => {
            crate::kprintln!("[web ] OCSP stapled good");
            ocsp_good = true;
        }
        tls::RevocationOutcome::StapleUnknown => {
            crate::kprintln!("[web ] OCSP SOFT-FAIL: stapled response says unknown");
        }
        tls::RevocationOutcome::NoStaple => {
            let probe = client.verified_server().and_then(|server| {
                server.ocsp_urls.first().map(|url| {
                    (
                        url.clone(),
                        revocation::build_ocsp_request(server, revocation::CertIdHash::Sha1),
                    )
                })
            });
            match probe {
                None => crate::kprintln!("[web ] OCSP SOFT-FAIL: no stapled response and no OCSP URL"),
                Some((url, ocsp_request)) => match fetch_ocsp_body(&url, &ocsp_request, local_port) {
                    Err(reason) => crate::kprintln!("[web ] OCSP SOFT-FAIL: {}", reason),
                    Ok(body) => {
                        let verification = match client.verified_server() {
                            Some(server) => revocation::verify_ocsp_response(&body, server, now.unix()),
                            None => Err(revocation::RevocationError::MalformedResponse),
                        };
                        match verification {
                            Ok(revocation::RevocationStatus::Good) => {
                                crate::kprintln!("[web ] OCSP fetched good");
                                ocsp_good = true;
                            }
                            Ok(revocation::RevocationStatus::Unknown) => {
                                crate::kprintln!("[web ] OCSP SOFT-FAIL: fetched responder says unknown");
                            }
                            Ok(revocation::RevocationStatus::Revoked { .. }) => {
                                connection.close();
                                return Err(String::from(
                                    "TLS: the server certificate has been revoked (OCSP)",
                                ));
                            }
                            Err(error) => crate::kprintln!(
                                "[web ] OCSP SOFT-FAIL: fetched response rejected: {}",
                                error.text()
                            ),
                        }
                    }
                },
            }
        }
    }
    if !ocsp_good {
        let crl_url = client
            .verified_server()
            .and_then(|server| server.crl_urls.first().cloned());
        match crl_url {
            None => crate::kprintln!("[web ] CRL SOFT-FAIL: no CRL distribution point"),
            Some(url) => match fetch_crl_body(&url, local_port) {
                Err(reason) => crate::kprintln!("[web ] CRL SOFT-FAIL: {}", reason),
                Ok(body) => {
                    let verification = match client.verified_server() {
                        Some(server) => revocation::verify_crl_response(&body, server, now.unix()),
                        None => Err(revocation::CrlError::MalformedCrl),
                    };
                    match verification {
                        Ok(revocation::RevocationStatus::Good) => {
                            crate::kprintln!("[web ] CRL fetched good");
                        }
                        Ok(revocation::RevocationStatus::Revoked { .. }) => {
                            connection.close();
                            return Err(String::from(
                                "TLS: the server certificate has been revoked (CRL)",
                            ));
                        }
                        Ok(revocation::RevocationStatus::Unknown) => {
                            crate::kprintln!("[web ] CRL SOFT-FAIL: CRL status is unknown");
                        }
                        Err(error) => crate::kprintln!(
                            "[web ] CRL SOFT-FAIL: fetched CRL rejected: {}",
                            error.text()
                        ),
                    }
                }
            },
        }
    }
    let max = http::MAX_HEAD + http::MAX_BODY + 1024;
    let stop = |bytes: &[u8]| http::is_complete(bytes) || bytes.len() >= max;
    let response = client
        .get(&mut connection, &request.path, &stop, max)
        .map_err(|error| String::from(error.text()))?;
    connection.close();
    http::parse(&response).map_err(|error| alloc::format!("Not an HTTP answer ({:?})", error))
}

fn normalize_path(path: &str) -> String {
    let (path_part, query) = match path.find('?') {
        Some(index) => (&path[..index], &path[index..]),
        None => (path, ""),
    };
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
    out.push_str(query);
    out
}

fn resolve_relative(base_path: &str, src: &str) -> String {
    let base = base_path.split('?').next().unwrap_or(base_path);
    let directory = match base.rfind('/') {
        Some(index) => &base[..=index],
        None => "/",
    };
    normalize_path(&alloc::format!("{}{}", directory, src))
}

fn resolve_image_request(base: &HttpRequest, src: &str) -> Option<HttpRequest> {
    let src = src.trim();
    if src.is_empty()
        || src.starts_with("data:")
        || src.starts_with("http://")
        || src.starts_with("javascript:")
    {
        return None;
    }
    if src.starts_with("https://") {
        if let Some(Target::SecureUrl { host, port, path }) = address::classify(src) {
            return Some(HttpRequest {
                url: src.to_string(),
                host,
                port,
                path,
            });
        }
        return None;
    }
    if let Some(rest) = src.strip_prefix("//") {
        let url = alloc::format!("https://{}", rest);
        if let Some(Target::SecureUrl { host, port, path }) = address::classify(&url) {
            return Some(HttpRequest {
                url,
                host,
                port,
                path,
            });
        }
        return None;
    }
    let path = if src.starts_with('/') {
        normalize_path(src)
    } else {
        resolve_relative(&base.path, src)
    };
    let authority = if base.port == 443 {
        base.host.clone()
    } else {
        alloc::format!("{}:{}", base.host, base.port)
    };
    let url = alloc::format!("https://{}{}", authority, path);
    Some(HttpRequest {
        url,
        host: base.host.clone(),
        port: base.port,
        path,
    })
}

fn extract_fetch_urls(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() && out.len() < MAX_FETCHES {
        let Some(relative) = source[cursor..].find("fetch") else {
            break;
        };
        let mut pos = cursor + relative + 5;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'(') {
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if matches!(bytes.get(pos), Some(b'\'') | Some(b'"') | Some(b'`')) {
                let quote = bytes[pos];
                pos += 1;
                let start = pos;
                let mut invalid = false;
                while pos < bytes.len() && bytes[pos] != quote {
                    if bytes[pos] == b'\n' || bytes[pos] == b'\\' {
                        invalid = true;
                        break;
                    }
                    if bytes[pos] == b'$' && bytes.get(pos + 1) == Some(&b'{') {
                        invalid = true;
                        break;
                    }
                    pos += 1;
                }
                if !invalid && pos < bytes.len() && pos > start {
                    let url = &source[start..pos];
                    if url.len() <= 256
                        && !url.starts_with("data:")
                        && !url.starts_with("http://")
                        && !url.starts_with("javascript:")
                        && !out.iter().any(|existing| existing == url)
                    {
                        out.push(url.to_string());
                    }
                }
            }
        }
        cursor += relative + 5;
    }
    out
}

/// Fetch one HTTPS URL and return its rendered text, raw HTML and images.
///
/// The trusted clock is read from the kernel RTC layer; without it this returns
/// an error before any packet is sent. Certificate and host name failures come
/// from `tls::Client::connect` and are returned verbatim so the error page can
/// name the reason. Revocation follows the policy at the top of this file.
pub fn fetch(request: &HttpRequest) -> Result<FetchedPage, String> {
    let parsed = fetch_response(request, FETCH_BUDGET_MS)?;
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
    let is_html = media == "text/html" || media == "application/xhtml+xml";
    let (raw, title) = if is_html {
        let title = extract_title(&body).unwrap_or_else(|| request.host.clone());
        (text::html_to_text(&body), title)
    } else {
        (body.clone(), request.host.clone())
    };
    let mut images: Vec<(String, image::Image)> = Vec::new();
    let mut scripts: Vec<js::Script> = Vec::new();
    if is_html {
        let document = html::parse(&body);
        for (index, node) in document.nodes.iter().enumerate() {
            if !node.is_element || node.tag != "script" {
                continue;
            }
            if scripts.len() >= MAX_SCRIPTS {
                crate::kprintln!("[web ] script limit reached ({})", MAX_SCRIPTS);
                break;
            }
            let src = document
                .attr(index, "src")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            if let Some(src) = src {
                let Some(script_request) = resolve_image_request(request, &src) else {
                    crate::kprintln!("[web ] script {} skipped (not HTTPS)", src);
                    continue;
                };
                match fetch_response(&script_request, SCRIPT_BUDGET_MS) {
                    Ok(response) if (200..300).contains(&response.status) => {
                        if !response.is_textual() {
                            crate::kprintln!(
                                "[web ] script {} failed: not text ({})",
                                src,
                                response.media_type()
                            );
                        } else if response.body.len() > js::MAX_SCRIPT_BYTES {
                            crate::kprintln!(
                                "[web ] script {} failed: {} bytes exceeds limit {}",
                                src,
                                response.body.len(),
                                js::MAX_SCRIPT_BYTES
                            );
                        } else {
                            let code = response.body_text();
                            crate::kprintln!("[web ] script {} {} B", src, response.body.len());
                            scripts.push(js::Script::external(src, code));
                        }
                    }
                    Ok(response) => crate::kprintln!(
                        "[web ] script {} failed: HTTP {} {}",
                        src,
                        response.status,
                        response.media_type()
                    ),
                    Err(error) => crate::kprintln!("[web ] script {} failed: {}", src, error),
                }
            } else {
                let source = document.text_content(index);
                if source.len() > js::MAX_SCRIPT_BYTES {
                    crate::kprintln!(
                        "[web ] inline script skipped: {} bytes exceeds limit {}",
                        source.len(),
                        js::MAX_SCRIPT_BYTES
                    );
                } else if !source.trim().is_empty() {
                    scripts.push(js::Script::inline(source));
                }
            }
        }
        for (src, _alt) in document.image_sources().into_iter().take(MAX_IMAGES) {
            if images.iter().any(|(key, _)| key == &src) {
                continue;
            }
            let Some(image_request) = resolve_image_request(request, &src) else {
                crate::kprintln!("[web ] image {} skipped (not HTTPS)", src);
                continue;
            };
            match fetch_response(&image_request, IMAGE_BUDGET_MS) {
                Ok(response) if (200..300).contains(&response.status) => {
                    match image::decode(&response.body) {
                        Ok(decoded) => {
                            crate::kprintln!(
                                "[web ] image {} {}x{}",
                                src,
                                decoded.width,
                                decoded.height
                            );
                            images.push((src, decoded));
                        }
                        Err(error) => crate::kprintln!(
                            "[web ] image {} decode failed: {}",
                            src,
                            error.text()
                        ),
                    }
                }
                Ok(response) => crate::kprintln!(
                    "[web ] image {} failed: HTTP {} {}",
                    src,
                    response.status,
                    response.media_type()
                ),
                Err(error) => crate::kprintln!("[web ] image {} failed: {}", src, error),
            }
        }
    }
    let mut fetch_resources: Vec<(String, String, u16)> = Vec::new();
    if is_html {
        let mut urls = Vec::new();
        for script in &scripts {
            for url in extract_fetch_urls(&script.source) {
                if urls.len() >= MAX_FETCHES {
                    break;
                }
                if !urls.iter().any(|existing: &String| existing == &url) {
                    urls.push(url);
                }
            }
        }
        for src in urls {
            let Some(fetch_request) = resolve_image_request(request, &src) else {
                crate::kprintln!("[web ] fetch {} skipped (not HTTPS)", src);
                continue;
            };
            match fetch_response(&fetch_request, SCRIPT_BUDGET_MS) {
                Ok(response) if (200..300).contains(&response.status) => {
                    if response.body.len() <= js::MAX_SCRIPT_BYTES {
                        crate::kprintln!(
                            "[web ] fetch {} HTTP {} {} B",
                            src,
                            response.status,
                            response.body.len()
                        );
                        fetch_resources.push((
                            fetch_request.url,
                            response.body_text(),
                            response.status as u16,
                        ));
                    } else {
                        crate::kprintln!(
                            "[web ] fetch {} skipped: {} bytes exceeds limit",
                            src,
                            response.body.len()
                        );
                    }
                }
                Ok(response) => crate::kprintln!(
                    "[web ] fetch {} failed: HTTP {} {}",
                    src,
                    response.status,
                    response.media_type()
                ),
                Err(error) => crate::kprintln!("[web ] fetch {} failed: {}", src, error),
            }
        }
    }
    Ok(FetchedPage {
        title,
        text: clean_text(&raw),
        summary: parsed.summary(),
        html: if is_html { Some(body) } else { None },
        images,
        scripts,
        fetch_resources,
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
