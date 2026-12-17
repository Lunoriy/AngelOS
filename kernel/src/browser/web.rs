//! HTTPS page fetch for the native browser.
//!
//! One request goes through the kernel's network stack: DNS A lookup, ARP for
//! the next hop, TCP connect, TLS 1.3 with real certificate verification, one
//! HTTP/1.1 request and HTML-to-text. Every failure returns a sentence the
//! browser puts on its error page; no failure falls back to plain HTTP and no
//! invalid certificate is shown as a page.
//!
//! HTTP/1.1 responses handle chunked framing, gzip and deflate, redirects
//! (301/302/303/307/308, bounded), in-memory cookies per host, and clean
//! connection close per request. Revocation policy (see `revocation.rs`): a
//! stapled OCSP response is enforced during the handshake; revoked or invalid
//! staples refuse the page. Without a staple, this module makes one bounded
//! best-effort OCSP fetch over plain HTTP. An authentic revoked answer refuses
//! the page; no URL, an https URL, a timeout and any unverifiable response are
//! logged as `OCSP SOFT-FAIL` and the page proceeds, so public HTTPS stays
//! usable when revocation data is unavailable. When OCSP gives no good answer,
//! it then tries the leaf's first `http://` CRL Distribution Point with the
//! same bounded soft-fail policy; a valid CRL that lists the leaf refuses the
//! page.

use super::address::{self, Target};
use super::cookies::CookieJar;
use super::local::HttpRequest;
use super::trust_store;
use super::{compress, html, http, image, js, netwire, pk, revocation, tcp, text, tls};
use alloc::format;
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
pub const MAX_STYLESHEETS: usize = 4;
pub const MAX_STYLESHEET_BYTES: usize = 128 * 1024;
pub const MAX_FETCHES: usize = 8;
pub const SCRIPT_BUDGET_MS: u64 = 5_000;

pub struct FetchedPage {
    pub title: String,
    pub text: Vec<u8>,
    pub summary: String,
    /// Raw HTML for the layout engine, when the response is HTML.
    pub html: Option<String>,
    /// Decoded images keyed by the `src` or CSS URL string from the page.
    pub images: Vec<(String, image::Image)>,
    /// Inline and HTTPS-fetched scripts in document order.
    pub scripts: Vec<js::Script>,
    /// Prefetched `fetch()` resources with method, body and CORS metadata.
    pub fetch_resources: Vec<js::FetchedResource>,
    /// URL after following redirects.
    pub final_url: String,
}

#[derive(Clone, Debug)]
pub struct RequestSpec {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl RequestSpec {
    pub fn get(url: &str) -> Option<Self> {
        let Some(Target::SecureUrl { host, port, path }) = address::classify(url) else {
            return None;
        };
        Some(RequestSpec {
            url: url.to_string(),
            host,
            port,
            path,
            method: String::from("GET"),
            headers: Vec::new(),
            body: None,
        })
    }

    fn from_http_request(request: &HttpRequest) -> Self {
        RequestSpec {
            url: request.url.clone(),
            host: request.host.clone(),
            port: request.port,
            path: request.path.clone(),
            method: String::from("GET"),
            headers: Vec::new(),
            body: None,
        }
    }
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

fn build_http_request(spec: &RequestSpec, jar: &CookieJar, now: u64) -> Vec<u8> {
    let authority = if spec.port == 443 {
        spec.host.clone()
    } else {
        format!("{}:{}", spec.host, spec.port)
    };
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AngelOS-Browser/0.2\r\nAccept: */*\r\nAccept-Encoding: gzip, deflate\r\nConnection: close\r\n",
        spec.method, spec.path, authority
    );
    let mut has_content_type = spec
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    for (name, value) in &spec.headers {
        if name.eq_ignore_ascii_case("host")
            || name.eq_ignore_ascii_case("cookie")
            || name.eq_ignore_ascii_case("connection")
            || name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }
        if value.bytes().any(|b| b == b'\r' || b == b'\n')
            || name.bytes().any(|b| b == b'\r' || b == b'\n' || b == b':')
        {
            continue;
        }
        has_content_type |= name.eq_ignore_ascii_case("content-type");
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    if let Some(body) = &spec.body {
        if !has_content_type {
            head.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if let Some(cookie) = jar.header(&spec.host, &spec.path, now) {
        head.push_str("Cookie: ");
        head.push_str(&cookie);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    if let Some(body) = &spec.body {
        out.extend_from_slice(body);
    }
    out
}

/// One HTTPS exchange: TCP connect, verified TLS 1.3, revocation checks, one
/// HTTP/1.1 request with cookies, response parse, store `Set-Cookie`.
fn fetch_once(spec: &RequestSpec, jar: &mut CookieJar, budget_ms: u64) -> Result<http::Response, String> {
    if !spec.url.starts_with("https://") {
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
    let peer = netwire::resolve(&spec.host).map_err(|error| {
        format!("DNS: '{}': {}", spec.host, error.as_str())
    })?;
    let next_hop = crate::net::route(peer);
    let Some(mac) = crate::net::resolve(next_hop, ARP_BUDGET_MS) else {
        return Err(format!(
            "ARP: next hop {} did not answer within {} ms",
            crate::net::ip_text(next_hop),
            ARP_BUDGET_MS
        ));
    };
    let wire = netwire::KernelWire::new(peer, mac);
    let local_port = 50000u16.wrapping_add((crate::net::now_ms() & 0x3FFF) as u16);
    let mut connection = tcp::Connection::open(wire, peer, spec.port, local_port, budget_ms)
        .map_err(|error| format!("TCP: {}", tcp_error(error)))?;
    let mut random = [0u8; 32];
    let mut private = [0u8; 32];
    if !super::entropy(&mut random) || !super::entropy(&mut private) {
        connection.close();
        return Err(String::from(
            "TLS: the CPU refused to produce random bytes for the handshake; nothing was sent",
        ));
    }
    let mut client = tls::Client::new(&spec.host, random, private);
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
    let now_unix = now.unix().max(0) as u64;
    jar.prune(now_unix);
    let request_bytes = build_http_request(spec, jar, now_unix);
    let max = http::MAX_HEAD + http::MAX_BODY + 1024;
    let stop = |bytes: &[u8]| http::is_complete(bytes) || bytes.len() >= max;
    let response = client
        .request(&mut connection, &request_bytes, &stop, max)
        .map_err(|error| String::from(error.text()))?;
    connection.close();
    let mut parsed =
        http::parse(&response).map_err(|error| format!("Not an HTTP answer ({:?})", error))?;
    let set_cookies: Vec<String> = parsed
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("set-cookie"))
        .map(|header| header.value.clone())
        .collect();
    jar.store_response(&spec.host, &spec.path, now_unix, set_cookies.iter().map(|s| s.as_str()));
    Ok(parsed)
}

/// Fetch one HTTPS request, follow redirects up to the limit, decompress the
/// final body according to `Content-Encoding`, and return the response and the
/// request that produced it (the final URL after redirects).
pub fn fetch_spec(
    spec: &RequestSpec,
    jar: &mut CookieJar,
    budget_ms: u64,
) -> Result<(http::Response, RequestSpec), String> {
    if !spec.url.starts_with("https://") {
        return Err(String::from("Only HTTPS is allowed; plain HTTP is blocked"));
    }
    if crate::clock::trusted_now().is_none() {
        return Err(String::from(
            "TLS: refusing HTTPS because the system clock is not trusted (RTC unavailable or outside 2020-2100)",
        ));
    }
    if !crate::net::ready() {
        return Err(String::from("No network: the NIC is not configured"));
    }
    let mut current = spec.clone();
    let mut hops = 0usize;
    loop {
        let mut response = fetch_once(&current, jar, budget_ms)?;
        if response.truncated
            && (response.chunked || response.header("content-length").is_some())
        {
            return Err(format!(
                "HTTP response body is incomplete ({} bytes decoded)",
                response.body.len()
            ));
        }
        if http::is_redirect(response.status) {
            if hops >= http::MAX_REDIRECTS {
                return Err(format!(
                    "Too many redirects (limit {})",
                    http::MAX_REDIRECTS
                ));
            }
            let Some(location) = response.header("location").map(|value| value.to_string()) else {
                return Err(format!(
                    "HTTP {} redirect without a Location header",
                    response.status
                ));
            };
            let Some(next_url) = http::resolve_redirect_url(&current.url, &location) else {
                return Err(String::from("Redirect has an invalid Location"));
            };
            let Some(Target::SecureUrl { host, port, path }) = address::classify(&next_url) else {
                return Err(format!(
                    "Redirect to a non-HTTPS URL is blocked: {}",
                    next_url
                ));
            };
            crate::kprintln!(
                "[web ] redirect {} {} -> {}",
                response.status,
                current.url,
                next_url
            );
            let mut next = RequestSpec {
                url: next_url,
                host,
                port,
                path,
                method: current.method.clone(),
                headers: current.headers.clone(),
                body: current.body.clone(),
            };
            if next.host != current.host {
                next.headers
                    .retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
            }
            let make_get = response.status == 303
                || ((response.status == 301 || response.status == 302) && current.method == "POST");
            if make_get {
                next.method = String::from("GET");
                next.body = None;
                next.headers.retain(|(name, _)| {
                    !name.eq_ignore_ascii_case("content-type")
                        && !name.eq_ignore_ascii_case("content-length")
                });
            }
            hops += 1;
            current = next;
            continue;
        }
        let encoding = response
            .header("content-encoding")
            .unwrap_or("")
            .trim()
            .to_string();
        if !encoding.is_empty() && !response.body.is_empty() {
            let decoded = compress::decode_content_encoding(
                &response.body,
                &encoding,
                compress::MAX_DECOMPRESSED,
            )
            .map_err(|error| format!("Content decoding failed: {}", error.text()))?;
            crate::kprintln!(
                "[web ] decompressed {} {} B -> {} B",
                encoding,
                response.body.len(),
                decoded.len()
            );
            response.body = decoded;
        }
        response
            .headers
            .retain(|header| !header.name.eq_ignore_ascii_case("content-encoding"));
        return Ok((response, current));
    }
}

fn resolve_resource_spec(base: &RequestSpec, reference: &str) -> Option<RequestSpec> {
    let reference = reference.trim();
    if reference.is_empty()
        || reference.starts_with("data:")
        || reference.starts_with('#')
        || reference.starts_with("javascript:")
        || reference.starts_with("mailto:")
    {
        return None;
    }
    let joined = http::resolve_redirect_url(&base.url, reference)?;
    if joined.starts_with("http://") {
        return None;
    }
    if !joined.starts_with("https://") {
        return None;
    }
    RequestSpec::get(&joined)
}

struct FetchCall {
    url: String,
    method: String,
    body: Option<String>,
    headers: Vec<(String, String)>,
}

fn skip_space(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

fn parse_js_string(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    let quote = *bytes.first()?;
    if !matches!(quote, b'\'' | b'"' | b'`') || bytes.last() != Some(&quote) || bytes.len() < 2 {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
        } else if ch == '$' {
            if chars.clone().next() == Some('{') {
                return None;
            }
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn matching_brace(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut pos = open;
    let mut quote: Option<u8> = None;
    while pos < bytes.len() {
        let byte = bytes[pos];
        if let Some(q) = quote {
            if byte == b'\\' {
                pos += 2;
                continue;
            }
            if byte == q {
                quote = None;
            }
        } else if matches!(byte, b'\'' | b'"' | b'`') {
            quote = Some(byte);
        } else if byte == b'{' {
            depth += 1;
        } else if byte == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(pos);
            }
        }
        pos += 1;
    }
    None
}

/// Find a top-level field in a JS object literal and return its raw value text.
fn object_field<'a>(object: &'a str, key: &str) -> Option<&'a str> {
    let bytes = object.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if bytes[pos] == b'{' || bytes[pos] == b'}' || bytes[pos] == b',' || bytes[pos].is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        let name = if matches!(bytes[pos], b'\'' | b'"') {
            let quote = bytes[pos];
            let start = pos + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != quote {
                if bytes[end] == b'\\' {
                    end += 1;
                }
                end += 1;
            }
            if end >= bytes.len() {
                return None;
            }
            let name = &object[start..end];
            pos = end + 1;
            name
        } else {
            let start = pos;
            while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_' || bytes[pos] == b'$') {
                pos += 1;
            }
            &object[start..pos]
        };
        pos = skip_space(bytes, pos);
        if bytes.get(pos) != Some(&b':') {
            pos += 1;
            continue;
        }
        pos += 1;
        pos = skip_space(bytes, pos);
        let value_start = pos;
        let match_key = name == key;
        let mut depth = 0usize;
        let mut quote: Option<u8> = None;
        while pos < bytes.len() {
            let byte = bytes[pos];
            if let Some(q) = quote {
                if byte == b'\\' {
                    pos += 2;
                    continue;
                }
                if byte == q {
                    quote = None;
                }
            } else if matches!(byte, b'\'' | b'"' | b'`') {
                quote = Some(byte);
            } else if byte == b'{' || byte == b'[' || byte == b'(' {
                depth += 1;
            } else if byte == b'}' || byte == b']' || byte == b')' {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if byte == b',' && depth == 0 {
                break;
            }
            pos += 1;
        }
        if match_key {
            let value = object[value_start..pos].trim();
            return Some(value);
        }
    }
    None
}

fn parse_header_pairs(object: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let bytes = object.as_bytes();
    while pos < bytes.len() && out.len() < 16 {
        pos = skip_space(bytes, pos);
        if pos >= bytes.len() {
            break;
        }
        if !matches!(bytes[pos], b'\'' | b'"') {
            pos += 1;
            continue;
        }
        let quote = bytes[pos];
        let start = pos + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end] != quote {
            if bytes[end] == b'\\' {
                end += 1;
            }
            end += 1;
        }
        if end >= bytes.len() {
            break;
        }
        let key = object[start..end].to_string();
        pos = skip_space(bytes, end + 1);
        if bytes.get(pos) != Some(&b':') {
            pos += 1;
            continue;
        }
        pos = skip_space(bytes, pos + 1);
        if !matches!(bytes.get(pos), Some(b'\'') | Some(b'"')) {
            pos += 1;
            continue;
        }
        let q = bytes[pos];
        let vstart = pos + 1;
        let mut vend = vstart;
        while vend < bytes.len() && bytes[vend] != q {
            if bytes[vend] == b'\\' {
                vend += 1;
            }
            vend += 1;
        }
        if vend >= bytes.len() {
            break;
        }
        if let Some(value) = parse_js_string(&object[pos..=vend]) {
            out.push((key, value));
        }
        pos = vend + 1;
    }
    out
}

fn extract_fetch_requests(source: &str) -> Vec<FetchCall> {
    let bytes = source.as_bytes();
    let mut out: Vec<FetchCall> = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() && out.len() < MAX_FETCHES {
        let Some(relative) = source[cursor..].find("fetch") else {
            break;
        };
        let mut pos = cursor + relative + 5;
        if let Some(before) = source[..cursor + relative].chars().last() {
            if before.is_ascii_alphanumeric() || before == '_' || before == '$' || before == '.' {
                cursor += relative + 5;
                continue;
            }
        }
        pos = skip_space(bytes, pos);
        if bytes.get(pos) != Some(&b'(') {
            cursor += relative + 5;
            continue;
        }
        pos = skip_space(bytes, pos + 1);
        if !matches!(bytes.get(pos), Some(b'\'') | Some(b'"') | Some(b'`')) {
            cursor += relative + 5;
            continue;
        }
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
        if invalid || pos >= bytes.len() || pos == start {
            cursor += relative + 5;
            continue;
        }
        let url = source[start..pos].to_string();
        if url.len() > 256
            || url.starts_with("data:")
            || url.starts_with("http://")
            || url.starts_with("javascript:")
        {
            cursor += relative + 5;
            continue;
        }
        let mut method = String::from("GET");
        let mut body: Option<String> = None;
        let mut headers: Vec<(String, String)> = Vec::new();
        let mut next = skip_space(bytes, pos + 1);
        if bytes.get(next) == Some(&b',') {
            next = skip_space(bytes, next + 1);
            if bytes.get(next) == Some(&b'{') {
                if let Some(close) = matching_brace(bytes, next) {
                    let options = &source[next..=close];
                    if let Some(raw) = object_field(options, "method") {
                        if let Some(value) = parse_js_string(raw) {
                            method = value.to_ascii_uppercase();
                        }
                    }
                    if let Some(raw) = object_field(options, "body") {
                        if let Some(value) = parse_js_string(raw) {
                            body = Some(value);
                        }
                    }
                    if let Some(raw) = object_field(options, "headers") {
                        if raw.starts_with('{') {
                            headers = parse_header_pairs(raw);
                        }
                    }
                }
            }
        }
        if method != "GET" && method != "POST" {
            cursor += relative + 5;
            continue;
        }
        if method == "GET" {
            body = None;
        }
        if !out.iter().any(|existing| {
            existing.url == url && existing.method == method && existing.body == body
        }) {
            out.push(FetchCall {
                url,
                method,
                body,
                headers,
            });
        }
        cursor += relative + 5;
    }
    out
}

fn extract_css_urls(css: &str, out: &mut Vec<String>) {
    let lower = css.to_ascii_lowercase();
    let bytes = css.as_bytes();
    let mut cursor = 0usize;
    while cursor + 4 <= lower.len() {
        let Some(relative) = lower[cursor..].find("url(") else {
            break;
        };
        let start = cursor + relative + 4;
        let Some(close_rel) = css[start..].find(')') else {
            break;
        };
        let raw = css[start..start + close_rel].trim();
        let url = raw.trim_matches(['\'', '"']).trim().to_string();
        if !url.is_empty()
            && !url.starts_with("data:")
            && !url.starts_with("http://")
            && !url.starts_with("javascript:")
            && !out.iter().any(|existing| existing == &url)
        {
            out.push(url);
        }
        cursor = start + close_rel + 1;
        let _ = bytes.len();
    }
}

fn inject_html_style(body: &mut String, css: &str) {
    let sanitized = css
        .replace("</style", "<\\/style")
        .replace("</STYLE", "<\\/STYLE");
    let block = format!("<style>{}</style>", sanitized);
    let lower = body.to_ascii_lowercase();
    if let Some(index) = lower.find("</head>") {
        body.insert_str(index, &block);
    } else {
        let mut combined = block;
        combined.push_str(body);
        *body = combined;
    }
}

/// Fetch one HTTPS URL with a caller-owned cookie jar and return rendered
/// text, raw HTML, images, scripts, styles, background images and prefetched
/// fetch resources.
pub fn fetch_with_jar(request: &HttpRequest, jar: &mut CookieJar) -> Result<FetchedPage, String> {
    let initial = RequestSpec::from_http_request(request);
    let (parsed, base) = fetch_spec(&initial, jar, FETCH_BUDGET_MS)?;
    if !(200..300).contains(&parsed.status) {
        return Err(format!(
            "HTTP {} {}{} (not a successful page)",
            parsed.status,
            parsed.reason,
            parsed
                .header("location")
                .map(|value| format!(" -> {}", value))
                .unwrap_or_default()
        ));
    }
    if !parsed.is_textual() {
        return Err(format!(
            "Not text: {} ({} bytes)",
            parsed.media_type(),
            parsed.body.len()
        ));
    }
    let media = parsed.media_type();
    let mut body = parsed.body_text();
    let is_html = media == "text/html" || media == "application/xhtml+xml";
    let (raw, title) = if is_html {
        let title = extract_title(&body).unwrap_or_else(|| base.host.clone());
        (text::html_to_text(&body), title)
    } else {
        (body.clone(), base.host.clone())
    };
    let mut images: Vec<(String, image::Image)> = Vec::new();
    let mut scripts: Vec<js::Script> = Vec::new();
    let mut fetch_resources: Vec<js::FetchedResource> = Vec::new();
    let final_url = base.url.clone();
    if is_html {
        let mut document = html::parse(&body);
        // External stylesheets: fetch, keep as text, inject into the HTML so
        // the layout and JS style engine sees them in document order.
        let mut external_css: Vec<String> = Vec::new();
        let mut links: Vec<String> = Vec::new();
        for (index, node) in document.nodes.iter().enumerate() {
            if !node.is_element || node.tag != "link" {
                continue;
            }
            let rel = document.attr(index, "rel").unwrap_or("").to_ascii_lowercase();
            if !rel.split_whitespace().any(|token| token == "stylesheet") {
                continue;
            }
            let Some(href) = document
                .attr(index, "href")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            if links.len() >= MAX_STYLESHEETS {
                break;
            }
            links.push(href);
        }
        let mut total_css = 0usize;
        for href in links {
            let Some(spec) = resolve_resource_spec(&base, &href) else {
                crate::kprintln!("[web ] stylesheet {} skipped (not HTTPS)", href);
                continue;
            };
            match fetch_spec(&spec, jar, SCRIPT_BUDGET_MS) {
                Ok((response, _)) if (200..300).contains(&response.status) => {
                    if !response.is_textual() {
                        crate::kprintln!(
                            "[web ] stylesheet {} failed: not text ({})",
                            href,
                            response.media_type()
                        );
                    } else if total_css + response.body.len() > MAX_STYLESHEET_BYTES * MAX_STYLESHEETS {
                        crate::kprintln!("[web ] stylesheet {} skipped: total CSS limit", href);
                    } else {
                        let css = response.body_text();
                        total_css += css.len();
                        crate::kprintln!("[web ] stylesheet {} {} B", href, css.len());
                        inject_html_style(&mut body, &css);
                        extract_css_urls(&css, &mut external_css);
                    }
                }
                Ok((response, _)) => crate::kprintln!(
                    "[web ] stylesheet {} failed: HTTP {} {}",
                    href,
                    response.status,
                    response.media_type()
                ),
                Err(error) => crate::kprintln!("[web ] stylesheet {} failed: {}", href, error),
            }
        }
        if total_css > 0 {
            document = html::parse(&body);
        }
        // Scripts.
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
                let Some(script_request) = resolve_resource_spec(&base, &src) else {
                    crate::kprintln!("[web ] script {} skipped (not HTTPS)", src);
                    continue;
                };
                match fetch_spec(&script_request, jar, SCRIPT_BUDGET_MS) {
                    Ok((response, _)) if (200..300).contains(&response.status) => {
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
                    Ok((response, _)) => crate::kprintln!(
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
        // Images and CSS background images.
        let mut image_sources: Vec<String> = document
            .image_sources()
            .into_iter()
            .map(|(src, _alt)| src)
            .collect();
        for url in external_css {
            if !image_sources.iter().any(|existing| existing == &url) {
                image_sources.push(url);
            }
        }
        for (index, node) in document.nodes.iter().enumerate() {
            if !node.is_element {
                continue;
            }
            if node.tag == "style" {
                extract_css_urls(&document.text_content(index), &mut image_sources);
            }
            if let Some(style) = document.attr(index, "style") {
                extract_css_urls(style, &mut image_sources);
            }
        }
        for src in image_sources.into_iter().take(MAX_IMAGES) {
            if images.iter().any(|(key, _)| key == &src) {
                continue;
            }
            let Some(image_request) = resolve_resource_spec(&base, &src) else {
                crate::kprintln!("[web ] image {} skipped (not HTTPS)", src);
                continue;
            };
            match fetch_spec(&image_request, jar, IMAGE_BUDGET_MS) {
                Ok((response, _)) if (200..300).contains(&response.status) => {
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
                Ok((response, _)) => crate::kprintln!(
                    "[web ] image {} failed: HTTP {} {}",
                    src,
                    response.status,
                    response.media_type()
                ),
                Err(error) => crate::kprintln!("[web ] image {} failed: {}", src, error),
            }
        }
        // Prefetch fetch() calls from all scripts (inline and external).
        let mut calls: Vec<FetchCall> = Vec::new();
        for script in &scripts {
            for call in extract_fetch_requests(&script.source) {
                if calls.len() >= MAX_FETCHES {
                    break;
                }
                if !calls.iter().any(|existing| {
                    existing.url == call.url
                        && existing.method == call.method
                        && existing.body == call.body
                }) {
                    calls.push(call);
                }
            }
        }
        for call in calls {
            let Some(mut fetch_request) = resolve_resource_spec(&base, &call.url) else {
                crate::kprintln!("[web ] fetch {} skipped (not HTTPS)", call.url);
                continue;
            };
            fetch_request.method = call.method.clone();
            fetch_request.headers = call.headers.clone();
            fetch_request.body = call.body.as_ref().map(|body| body.as_bytes().to_vec());
            if call.method == "POST"
                && !fetch_request
                    .headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            {
                fetch_request
                    .headers
                    .push(("Content-Type".to_string(), "application/x-www-form-urlencoded".to_string()));
            }
            match fetch_spec(&fetch_request, jar, SCRIPT_BUDGET_MS) {
                Ok((response, final_spec)) => {
                    if response.body.len() <= js::MAX_SCRIPT_BYTES {
                        crate::kprintln!(
                            "[web ] fetch {} {} HTTP {} {} B",
                            call.method,
                            call.url,
                            response.status,
                            response.body.len()
                        );
                        let allow_origin = response
                            .header("access-control-allow-origin")
                            .map(|value| value.to_string());
                        let mut resource = js::FetchedResource {
                            url: final_spec.url,
                            body: response.body_text(),
                            status: response.status,
                            status_text: response.reason.clone(),
                            method: call.method.clone(),
                            request_body: call.body.clone(),
                            allow_origin,
                            content_type: response.media_type(),
                        };
                        if resource.url != fetch_request.url && call.method == "GET" {
                            let mut alias = resource.clone();
                            alias.url = fetch_request.url.clone();
                            fetch_resources.push(alias);
                        }
                        fetch_resources.push(resource);
                    } else {
                        crate::kprintln!(
                            "[web ] fetch {} skipped: {} bytes exceeds limit",
                            call.url,
                            response.body.len()
                        );
                    }
                }
                Err(error) => crate::kprintln!("[web ] fetch {} failed: {}", call.url, error),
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
        final_url,
    })
}

/// Fetch one HTTPS URL with a fresh cookie jar.
pub fn fetch(request: &HttpRequest) -> Result<FetchedPage, String> {
    let mut jar = CookieJar::new();
    fetch_with_jar(request, &mut jar)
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
