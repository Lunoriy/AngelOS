//! Native browser: local pages plus verified HTTPS over the kernel network stack.
//! Chrome and page input never call the network directly; a submitted HTTPS
//! request is recorded in the tab and fetched by this module.
mod address;
mod chrome;
mod compress;
mod cookies;
mod css;
pub(crate) mod crypto;
pub(crate) mod dns;
mod html;
pub(crate) mod image;
pub(crate) mod http;
mod js;
mod layout;
mod local;
pub(crate) mod netwire;
pub(crate) mod pk;
pub(crate) mod revocation;
pub(crate) mod tcp;
mod text;
pub(crate) mod tls;
pub(crate) mod trust_store;
mod web;
pub(crate) mod worker;
pub(crate) mod x509;

use crate::gfx::platform;
use alloc::string::String;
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
    let page = layout::Layout::build("<p>hello world</p>", &[], 240);
    check!(page.find_text("hello"));
    check!(local::Page::resolve("https://example.com") == local::Page::Remote);
    check!(local::Page::resolve("http://example.com") == local::Page::WebDenied);
    check!(dns::build_query("example.com", 7).is_ok());

    (checks, failures)
}

pub fn run_session() {
    let _ = crate::auth_gate::desktop_surface(|| {
        let Some(c) = platform::compositor() else {
            crate::kprintln!("Browser requires a display");
            return;
        };
        let (w, h) = (c.width(), c.height());
        if w < 320 || h < 240 {
            crate::kprintln!("Browser requires 320x240");
            return;
        }
        if crate::memmap::stats().frame_free.saturating_sub(8192)
            < (w as usize * h as usize).div_ceil(1024)
        {
            crate::kprintln!("Browser memory reserve unavailable");
            return;
        }
        let Some(id) = c.add_surface(w, h) else {
            crate::kprintln!("Browser surface unavailable");
            return;
        };
        c.surface_mut(id).unwrap().z = i32::MAX - 1;
        let mut hidden = [None; crate::gfx::MAX_SURFACES];
        for (slot, surface) in hidden.iter_mut().zip(c.surfaces()) {
            if surface.id != id
                && surface.visible
                && surface.z != crate::wallpaper::boot::DESKTOP_Z
                && surface.z != i32::MAX
            {
                *slot = Some(surface.id);
            }
        }
        for &other in hidden.iter().flatten() {
            c.surface_mut(other).unwrap().visible = false;
        }
        let mut browser = local::Browser::new();
        let mut renderer = worker::Renderer::default();
        let mut pressed = false;
        browser.paint(c.surface_mut(id).unwrap(), crate::keymap::current().label());
        c.reclaim_display();
        let mut dirty = false;
        let mut burst = 0usize;
        let mut sequence = 0;
        let mut expiry = 0;
        loop {
            dirty |= renderer.poll(&mut browser);
            let key = crate::input::read_event(true);
            if dirty && (key.is_none() || burst >= 32) {
                burst = 0;
                let c = platform::compositor().unwrap();
                browser.paint(c.surface_mut(id).unwrap(), crate::keymap::current().label());
                c.frame();
                expiry =
                    crate::gfx::now_cycles().saturating_add(crate::gfx::tsc_hz().saturating_mul(3));
                dirty = false;
            }
            // One blocking HTTPS fetch per pending tab request. The loading
            // state was painted above; the result or refusal is painted before
            // the loop waits for the next key, so serial screenshots see it.
            if let Some((index, generation, request)) = browser.pending_request() {
                crate::kprintln!("[web ] GET {}", request.url);
                match web::fetch_with_jar(&request, browser.cookie_jar_mut()) {
                    Ok(page) => {
                        crate::kprintln!("[web ] HTTPS OK {} | {}", page.final_url, page.summary);
                        browser.finish_page_with_scripts_and_fetches_at(
                            index,
                            generation,
                            page.title,
                            page.text,
                            page.html,
                            page.images,
                            w,
                            page.scripts,
                            page.fetch_resources,
                            page.final_url,
                        );
                        for line in browser.take_js_log() {
                            crate::kprintln!("[js ] {}", line);
                        }
                    }
                    Err(detail) => {
                        crate::kprintln!("[web ] HTTPS REFUSED {} | {}", request.url, detail);
                        let title = if detail.starts_with("TLS:") {
                            "Secure connection failed"
                        } else {
                            "Fetch failed"
                        };
                        browser.finish_request(
                            index,
                            generation,
                            Err((String::from(title), detail)),
                        );
                    }
                }
                let c = platform::compositor().unwrap();
                browser.paint(c.surface_mut(id).unwrap(), crate::keymap::current().label());
                c.frame();
                expiry =
                    crate::gfx::now_cycles().saturating_add(crate::gfx::tsc_hz().saturating_mul(3));
                dirty = false;
            }
            if key.is_none() && !browser.status.is_empty() && crate::gfx::now_cycles() >= expiry {
                browser.status = "";
                dirty = true;
                continue;
            }
            let mouse = crate::input::try_mouse()
                .map(|m| (m.dx, m.dy, m.buttons))
                .or_else(|| crate::input::poll_mouse().map(|m| (m.dx, m.dy, m.buttons)));
            if let Some((dx, dy, buttons)) = mouse {
                platform::move_cursor(dx, dy);
                if buttons & 1 != 0 && !pressed {
                    if let Some((x, y)) = platform::cursor() {
                        if !browser.click(w, h, x, y) {
                            break;
                        }
                        for line in browser.take_js_log() {
                            crate::kprintln!("[js ] {}", line);
                        }
                        dirty = true;
                    }
                }
                pressed = buttons & 1 != 0;
            }
            let Some((key, shift, ctrl, alt)) = key else {
                if !dirty {
                    crate::interrupts::idle();
                }
                continue;
            };
            burst += 1;
            if key == 27 {
                sequence = 1;
                browser.key(27, false);
            } else if sequence == 1 && key == b'[' {
                sequence = 2;
                continue;
            } else if sequence == 2 {
                if key.is_ascii_digit() {
                    sequence = if key == b'1' { 3 } else { 4 };
                    continue;
                }
                match key {
                    b'D' if alt => browser.tab().back(),
                    b'C' if alt => browser.tab().forward(),
                    b'A' | b'B' => {
                        browser.key(if key == b'A' { b'k' } else { b'j' }, false);
                    }
                    _ => {}
                }
                sequence = 0;
            } else if sequence >= 3 {
                if sequence == 3 && key == b'5' {
                    sequence = 5;
                    continue;
                }
                if sequence == 5 && key == b'~' {
                    browser.key(18, false);
                }
                sequence = 0;
            } else {
                sequence = 0;
                if ctrl && key == 8 {
                    browser.navigate(local::Page::History);
                } else if !browser.key(key, shift) {
                    break;
                }
            }
            for line in browser.take_js_log() {
                crate::kprintln!("[js ] {}", line);
            }
            dirty = true;
        }
        if let Some(c) = platform::compositor() {
            c.remove_surface(id);
            for other in hidden.into_iter().flatten() {
                if let Some(surface) = c.surface_mut(other) {
                    surface.visible = true;
                }
            }
            c.invalidate_all();
            c.frame();
        }
    });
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
