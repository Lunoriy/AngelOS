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
use super::trust_store;
use super::{compress, http, netwire, pk, revocation, tcp, tls};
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

fn build_http_request(spec: &RequestSpec, jar: &CookieJar, now: u64, keep: bool) -> Vec<u8> {
    let authority = if spec.port == 443 {
        spec.host.clone()
    } else {
        format!("{}:{}", spec.host, spec.port)
    };
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Mozilla/5.0 (AngelOS; x86_64) AngelOS-Browser/0.3\r\nAccept-Encoding: gzip, deflate\r\nAccept-Language: en, de;q=0.8\r\nConnection: {}\r\n",
        spec.method, spec.path, authority, if keep { "keep-alive" } else { "close" }
    );
    if !spec.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("accept")) {
        head.push_str("Accept: */*\r\n");
    }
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

/// An open, verified connection that can carry another request.
pub struct Link {
    host: String,
    port: u16,
    connection: tcp::Connection<netwire::KernelWire>,
    client: tls::Client,
    used_ms: u64,
}

impl Drop for Link {
    fn drop(&mut self) { self.connection.close(); }
}

/// Connections kept for the next files of a page.
#[derive(Default)]
pub struct Links { open: Vec<Link> }

/// Servers often close an idle connection after a few seconds.
const LINK_IDLE_MS: u64 = 4_000;
const MAX_LINKS: usize = 4;

/// One request on an open connection. `None` when the connection turned out
/// to be closed before any answer came.
fn exchange(link: &mut Link, spec: &RequestSpec, jar: &mut CookieJar, keep: bool) -> Option<Result<http::Response, String>> {
    let now_unix = crate::clock::trusted_now().map_or(0, |now| now.unix().max(0) as u64);
    jar.prune(now_unix);
    let request = build_http_request(spec, jar, now_unix, keep);
    let max = http::MAX_HEAD + http::MAX_BODY + 1024;
    let done = http::Completion::default();
    let bytes = match link.client.request(&mut link.connection, &request, &|bytes| done.reached(bytes) || bytes.len() >= max, max) {
        Ok(bytes) => bytes,
        Err(tls::TlsError::Io) => return None,
        Err(error) => return Some(Err(String::from(error.text()))),
    };
    link.used_ms = crate::net::now_ms();
    let parsed = match http::parse(&bytes) {
        Ok(parsed) => parsed,
        Err(error) => return Some(Err(format!("Not an HTTP answer ({:?})", error))),
    };
    let cookies: Vec<String> = parsed.headers.iter().filter(|header| header.name.eq_ignore_ascii_case("set-cookie"))
        .map(|header| header.value.clone()).collect();
    jar.store_response(&spec.host, &spec.path, now_unix, cookies.iter().map(|cookie| cookie.as_str()));
    Some(Ok(parsed))
}

/// One HTTPS exchange: an open connection to the host when there is one, else
/// TCP connect, verified TLS 1.3 and revocation checks, then one HTTP/1.1
/// request with cookies.
fn fetch_once(spec: &RequestSpec, jar: &mut CookieJar, budget_ms: u64, links: Option<&mut Links>) -> Result<http::Response, String> {
    let mut none = Links::default();
    let keep = links.is_some();
    let links = links.unwrap_or(&mut none);
    let now = crate::net::now_ms();
    links.open.retain(|link| !link.connection.is_closed() && now.saturating_sub(link.used_ms) < LINK_IDLE_MS);
    if let Some(index) = links.open.iter().position(|link| link.host == spec.host && link.port == spec.port) {
        let mut link = links.open.remove(index);
        link.connection.set_budget(budget_ms);
        if let Some(result) = exchange(&mut link, spec, jar, keep) {
            if let Ok(response) = &result { if reusable(response) { links.open.push(link); } }
            return result;
        }
    }
    let mut link = connect(spec, budget_ms)?;
    let result = exchange(&mut link, spec, jar, keep).unwrap_or_else(|| Err(String::from("The server closed the connection without an answer")));
    if let Ok(response) = &result {
        if keep && reusable(response) {
            if links.open.len() >= MAX_LINKS { links.open.remove(0); }
            links.open.push(link);
        }
    }
    result
}

/// May the connection carry another request after this answer?
fn reusable(response: &http::Response) -> bool {
    !response.truncated && (response.chunked || response.header("content-length").is_some())
        && !response.header("connection").is_some_and(|value| value.to_ascii_lowercase().contains("close"))
}

/// Open and verify a connection to the host of a request.
fn connect(spec: &RequestSpec, budget_ms: u64) -> Result<Link, String> {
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
    static NEXT_PORT: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);
    let step = NEXT_PORT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let local_port = crate::net::DIRECT_PORTS + (crate::net::now_ms() as u16).wrapping_add(step.wrapping_mul(97)) % 15_000;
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

    // One answer about a certificate lasts for the next hour, also when the
    // authority did not answer; a revoked one never gets here.
    static CHECKED: crate::sync::SpinLock<Vec<([u8; 32], i64)>> = crate::sync::SpinLock::new(Vec::new());
    let leaf = client.certificate_sha256().unwrap_or([0; 32]);
    let stapled = client.revocation_outcome() == tls::RevocationOutcome::StapleGood;
    let known = !stapled && CHECKED.lock().iter().any(|(other, at)| *other == leaf && now.unix() - at < 3600);
    if known {
        return Ok(Link { host: spec.host.clone(), port: spec.port, connection, client, used_ms: crate::net::now_ms() });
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
    {
        let mut checked = CHECKED.lock();
        checked.retain(|(other, _)| *other != leaf);
        if checked.len() >= 64 { checked.remove(0); }
        checked.push((leaf, now.unix()));
    }
    Ok(Link { host: spec.host.clone(), port: spec.port, connection, client, used_ms: crate::net::now_ms() })
}

/// Fetch one HTTPS request, follow redirects up to the limit, decompress the
/// final body according to `Content-Encoding`, and return the response and the
/// request that produced it (the final URL after redirects).
pub fn fetch_spec(
    spec: &RequestSpec,
    jar: &mut CookieJar,
    budget_ms: u64,
    mut links: Option<&mut Links>,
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
        let mut response = fetch_once(&current, jar, budget_ms, links.as_deref_mut())?;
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

pub fn resolve_resource_spec(base: &RequestSpec, reference: &str) -> Option<RequestSpec> {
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
