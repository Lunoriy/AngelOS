//! Native browser: pages over verified HTTPS and from the file tree.
//!
//! `page` is one page without any device; `service` runs the pages and the
//! network on threads of their own; the window is `apps::browser`.
mod address;
mod compress;
mod cookies;
mod css;
mod css_colors;
pub(crate) mod crypto;
pub(crate) mod dns;
mod face;
mod html;
pub(crate) mod image;
pub(crate) mod http;
mod js;
mod layout;
mod media;
pub(crate) mod netwire;
mod overlay;
pub(crate) mod page;
mod pages;
mod paint;
pub(crate) mod pk;
mod raster;
pub(crate) mod revocation;
pub(crate) mod service;
mod svg;
pub(crate) mod tcp;
mod text;
pub(crate) mod tls;
pub(crate) mod trust_store;
mod web;
pub(crate) mod x509;

use alloc::vec::Vec;

/// Run the in-kernel self-test and return `(checks, failures)`. It exercises the
/// pure parts that the boot path depends on, so a broken build shows up in the
/// serial log even on a machine with no network.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;
    macro_rules! check {
        ($value:expr) => {{
            checks += 1;
            if !$value {
                failures += 1;
            }
        }};
    }

    check!(matches!(
        address::classify("angel os"),
        Some(address::Target::Search { .. })
    ));
    check!(address::search_url("a b") == "https://html.duckduckgo.com/html/?q=a+b");
    check!(matches!(
        address::classify("http://example.com/path?q=1"),
        Some(address::Target::Url { .. })
    ));
    check!(matches!(
        address::classify("https://example.com/"),
        Some(address::Target::SecureUrl { .. })
    ));
    check!(!trust_store::ROOTS.is_empty());
    check!(x509::clock_sane(1_800_000_000) && !x509::clock_sane(0));
    // SHA-256 and SHA-384 of "abc" (FIPS 180-2/4). Every certificate check
    // depends on these digests, so the boot line checks published values.
    let digest = crypto::sha256(b"abc");
    check!(digest[0] == 0xba && digest[31] == 0xad);
    let digest384 = pk::sha384(b"abc");
    check!(
        digest384.len() == 48
            && digest384[0] == 0xcb
            && digest384[1] == 0x00
            && digest384[47] == 0xa7
    );

    let response = http::parse(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nhello");
    check!(response
        .map(|response| response.status == 200 && response.body.len() == 5)
        .unwrap_or(false));
    let chunked = http::parse(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
    );
    check!(chunked
        .map(|response| response.body == b"hello" && !response.truncated)
        .unwrap_or(false));

    check!(text::html_to_text("<p>a<b>b</b> c</p>") == "ab c");
    check!(text::wrap("alpha beta gamma", 5) == alloc::vec!["alpha", "beta", "gamma"]);
    let sheet = css::parse_stylesheet("p { color: #ff0000; }", 0);
    check!(sheet.rules.len() == 1);
    let document = html::parse("<p>hello</p>");
    check!(document.find_tag("p").is_some());
    check!(page::resolve("https://example.com/a/", "b").as_deref() == Some("https://example.com/a/b"));
    check!(page::resolve("https://example.com/", "file:///etc/shadow").is_none());
    check!(dns::build_query("example.com", 7).is_ok());

    (checks, failures)
}

impl tls::Transport for tcp::Connection<netwire::KernelWire> {
    fn send(&mut self, bytes: &[u8]) -> bool {
        tcp::Connection::send(self, bytes)
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        tcp::Connection::receive(self)
    }
}

/// Fill `out` from RDRAND. False means the CPU could not: there is no fallback,
/// because a made-up random value would make the key exchange look encrypted
/// while it is not.
pub(crate) fn entropy(out: &mut [u8]) -> bool {
    let mut filled = 0usize;
    while filled < out.len() {
        let Some(value) = rdrand64() else {
            return false;
        };
        let bytes = value.to_le_bytes();
        let take = (out.len() - filled).min(bytes.len());
        out[filled..filled + take].copy_from_slice(&bytes[..take]);
        filled += take;
    }
    true
}

/// RDRAND sets CF=1 when the value is good. A few retries are what Intel's
/// errata note asks for; after that the caller must refuse the connection.
fn rdrand64() -> Option<u64> {
    for _ in 0..10 {
        let value: u64;
        let ok: u8;
        // SAFETY: RDRAND writes one register and the carry flag; it touches no
        // memory and has no other effect.
        unsafe {
            core::arch::asm!(
                "rdrand {value}",
                "setc {ok}",
                value = out(reg) value,
                ok = out(reg_byte) ok,
                options(nomem, nostack)
            );
        }
        if ok != 0 {
            return Some(value);
        }
    }
    None
}
