//! ANGEL BROWSER, STAGE 1 — window, address bar, HTTP and plain text.
//!
//! What this is: one window painted on the GOP framebuffer, one address bar fed
//! by the keyboard driver, one `GET` over a minimal TCP client, and the answer
//! shown as plain text with a scroll position.
//!
//! What this is not: there is no CSS, no layout engine, no images, no
//! JavaScript and no certificate chain. `https` runs over the TLS 1.3 client in
//! `tls.rs`, which accepts only a leaf certificate pinned in that file. Those
//! gaps are named here because a browser that hides them lies about itself.
//!
//! Two things changed under this stage's feet, and both are written down in
//! `docs/architecture/browser.md`:
//!
//! - The compositor is not on `main`. `feat/compositor` owns surfaces and damage
//!   rectangles; this module paints one window straight into the framebuffer in
//!   the meantime, and paints the whole window on every change rather than a
//!   damaged part of it.
//! - There is no TCP in `kernel/src/net/`. `feat/net-tcp` has it; this module
//!   carries a small client of its own until that branch lands.
//!
//! The font is the splash font, `assets/font/angel-13x15.fnt`. The address bar
//! state machine, the HTTP parser, the HTML stripper, the wrapper, the DNS
//! message format and the TCP client are all host-tested by `tests/browser.rs`.

mod address;
pub(crate) mod crypto;
pub(crate) mod dns;
pub(crate) mod http;
pub(crate) mod netwire;
mod render;
mod session;
pub(crate) mod tcp;
mod text;
pub(crate) mod tls;

use crate::splash::{self, Screen};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ptr;
use render::{Layout, Rect};
use session::{Action, Mode, Session};
use tcp::Wire;

/// Shown when the browser opens with nothing loaded.
const WELCOME: &str = "\
Angel Browser, stage 1.

Type a URL or a phrase in the address bar and press Enter.

  http://example.com/
  https://example.com/
  angelos

A phrase becomes a DuckDuckGo search. The answer is shown as plain text.

This stage has no CSS, no layout, no images and no JavaScript. Plain HTTP is
fetched as it is. HTTPS runs over a TLS 1.3 client in this kernel and accepts
only a server whose certificate is pinned there. The pin list is short and
incomplete on purpose: a host that is not pinned is refused, never trusted.

On a page: j and k scroll, Space pages down, g and G jump to the ends,
Enter or / returns to the address bar, q leaves the browser.";

/// Budget for one page transfer, including the handshake.
const FETCH_BUDGET_MS: u64 = 6_000;
/// Budget for the ARP exchange with the resolved peer.
const ARP_BUDGET_MS: u64 = 1_500;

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
    check!(address::search_url("a b") == "http://html.duckduckgo.com/html/?q=a+b");
    check!(matches!(
        address::classify("http://example.com/path?q=1"),
        Some(address::Target::Url { .. })
    ));
    check!(matches!(
        address::classify("https://example.com/"),
        Some(address::Target::SecureUrl { .. })
    ));
    check!(!tls::PINS.is_empty() && tls::PINS[0].host == "example.com");
    // SHA-256 of "abc" (FIPS 180-2). Every pin depends on this digest, so the
    // boot line checks one published value.
    let digest = crypto::sha256(b"abc");
    check!(digest[0] == 0xba && digest[31] == 0xad);

    let response = http::parse(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nhello");
    check!(response.map(|response| response.status == 200 && response.body.len() == 5).unwrap_or(false));
    let chunked = http::parse(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
    );
    check!(chunked.map(|response| response.body == b"hello" && !response.truncated).unwrap_or(false));

    check!(text::html_to_text("<p>a<b>b</b> c</p>") == "ab c");
    check!(text::wrap("alpha beta gamma", 5) == alloc::vec!["alpha", "beta", "gamma"]);
    check!(render::glyph('A').is_some());
    check!(dns::build_query("example.com", 7).is_ok());

    (checks, failures)
}

/// Open the browser and block until the user leaves it.
///
/// The session owns the console while it runs: the boot log is already printed,
/// the shell has not started yet, and nothing else writes to the framebuffer.
pub fn run_session() {
    let screen = splash::info();
    if !screen.valid {
        crate::kprintln!("[web ] window     no framebuffer: the browser needs a GOP surface");
        return;
    }
    let Some(mut layout) = render::layout(screen.width, screen.height) else {
        crate::kprintln!(
            "[web ] window     screen {}x{} is too small for a window",
            screen.width,
            screen.height
        );
        return;
    };
    let mut session = Session::new(layout.columns, layout.rows);
    session.show("Angel Browser", "stage 1", WELCOME);
    session.key(0x08); // land in address mode with the welcome page showing
    paint(&screen, &layout, &session);
    crate::kprintln!(
        "[web ] window     {}x{} at {},{} | {} columns x {} rows | font {}x{}",
        layout.window.width,
        layout.window.height,
        layout.window.x,
        layout.window.y,
        layout.columns,
        layout.rows,
        layout.cell_width,
        layout.cell_height
    );

    loop {
        let Some(byte) = crate::input::try_read() else {
            crate::interrupts::idle();
            continue;
        };
        match session.key(byte) {
            Action::Quit => {
                crate::kprintln!("[web ] session    closed by the user");
                return;
            }
            Action::Fetch(target) => {
                session.set_status("fetching ...");
                paint(&screen, &layout, &session);
                fetch(&target, &mut session);
                // The new page may be wrapped for a different width only if the
                // screen changed, which it cannot while the session runs.
                layout = render::layout(screen.width, screen.height).unwrap_or(layout);
            }
            Action::None => {}
        }
        paint(&screen, &layout, &session);
    }
}

/// Resolve the target, fetch it, and put the result in the session.
///
/// Every failure ends in `session.message` with a line that names the stage that
/// failed. There is no path here that leaves a blank window or a hang: each
/// network step has a budget, and each error has its own sentence.
fn fetch(target: &address::Target, session: &mut Session) {
    let (host, port, path, url, secure) = match resolve_request(target) {
        Ok(request) => request,
        Err(line) => {
            session.message("not fetched", &line);
            return;
        }
    };
    if !crate::net::ready() {
        session.message(
            "no network",
            "The network stack is not up: no supported NIC was brought up at boot.\n\n\
             Nothing was sent. The address bar, the parser and the renderer still work,\n\
             and the fetch path is the part that cannot run.",
        );
        return;
    }
    let peer = match netwire::resolve(&host) {
        Ok(ip) => ip,
        Err(error) => {
            let line = alloc::format!("DNS: '{}' failed: {}", host, error.as_str());
            session.message("name not resolved", &line);
            return;
        }
    };
    let Some(mac) = crate::net::resolve(peer, ARP_BUDGET_MS) else {
        session.message(
            "no answer on the link",
            &alloc::format!(
                "{} did not answer ARP within {} ms.\n\nThe route is there but the peer is silent; no HTTP request was sent.",
                crate::net::ip_text(peer),
                ARP_BUDGET_MS
            ),
        );
        return;
    };
    let mut wire = netwire::KernelWire::new(peer, mac);
    let local_port = 49152u16.wrapping_add((wire.now_ms() & 0x3FFF) as u16);
    let budget = FETCH_BUDGET_MS;
    let bytes = if secure {
        match https_get(wire, peer, port, local_port, &host, &path, budget) {
            Ok((bytes, _pin)) => bytes,
            Err(error) => {
                session.message("fetch failed", &secure_error_text(error, &url, budget));
                return;
            }
        }
    } else {
        let request = request_text(&host, &path);
        match tcp::get(
            &mut wire,
            peer,
            port,
            local_port,
            request.as_bytes(),
            budget,
            &http::is_complete,
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                session.message("fetch failed", &tcp_error_text(error, &url, budget));
                return;
            }
        }
    };
    match http::parse(&bytes) {
        Err(error) => {
            session.message(
                "not an HTTP answer",
                &alloc::format!(
                    "The connection to {} closed after {} bytes, and those bytes are not an HTTP response ({}).\n\nFirst line: {:?}",
                    host,
                    bytes.len(),
                    parse_error_text(error),
                    first_line(&bytes)
                ),
            );
        }
        Ok(response) => {
            if let Some(location) = redirect_target(&response) {
                session.show(
                    &url,
                    &response.summary(),
                    &alloc::format!(
                        "The server answered {} {} and pointed at:\n\n  {}\n\nThis window does not follow redirects. Type that address in the bar and press\nEnter to open it; an https address runs over TLS when its host is pinned.\n\nStatus line: {} {}\nBody bytes: {}\n\n{}",
                        response.status,
                        response.reason,
                        location,
                        response.status,
                        response.reason,
                        response.body.len(),
                        text::html_to_text(&response.body_text())
                    ),
                );
                return;
            }
            let summary = response.summary();
            if response.status != 200 {
                let body = if response.is_textual() {
                    text::html_to_text(&response.body_text())
                } else {
                    String::from("(body is not text, so it is not shown)")
                };
                session.show(&url, &summary, &body);
                return;
            }
            if !response.is_textual() {
                session.message(
                    "not text",
                    &alloc::format!(
                        "{} answered 200 with Content-Type {}.\n\nStage 1 shows text only: no images, no CSS, no scripts.\nThe body holds {} bytes and was not displayed.",
                        url,
                        response.media_type(),
                        response.body.len()
                    ),
                );
                return;
            }
            let media = response.media_type();
            let page = if media == "text/html" || media == "application/xhtml+xml" {
                text::html_to_text(&response.body_text())
            } else {
                response.body_text()
            };
            session.show(&url, &summary, &page);
        }
    }
}

/// Turn a target into `(host, port, path, display URL, secure)`.
fn resolve_request(
    target: &address::Target,
) -> Result<(String, u16, String, String, bool), String> {
    match target {
        address::Target::Url { host, port, path } => {
            let url = if *port == 80 {
                alloc::format!("http://{}{}", host, path)
            } else {
                alloc::format!("http://{}:{}{}", host, port, path)
            };
            Ok((host.clone(), *port, path.clone(), url, false))
        }
        address::Target::SecureUrl { host, port, path } => {
            let url = if *port == 443 {
                alloc::format!("https://{}{}", host, path)
            } else {
                alloc::format!("https://{}:{}{}", host, port, path)
            };
            Ok((host.clone(), *port, path.clone(), url, true))
        }
        address::Target::Search { query } => {
            let path = String::from("/html/?q=") + &address::encode_query(query);
            Ok((
                String::from("html.duckduckgo.com"),
                80,
                path,
                address::search_url(query),
                false,
            ))
        }
        address::Target::Unsupported { scheme } => Err(alloc::format!(
            "The URL starts with '{}'.\n\nThis window fetches http:// and https:// only.\nUse one of those, or type a phrase to search.",
            scheme
        )),
    }
}

/// One HTTPS page: TCP, then the TLS 1.3 client, then the same `GET`.
///
/// The TLS client owns the handshake and the record layer. This function only
/// opens the connection, hands it over and keeps the certificate fingerprint for
/// the status row.
fn https_get(
    wire: netwire::KernelWire,
    peer: [u8; 4],
    port: u16,
    local_port: u16,
    host: &str,
    path: &str,
    budget_ms: u64,
) -> Result<(Vec<u8>, Option<[u8; 32]>), SecureError> {
    let mut connection =
        tcp::Connection::open(wire, peer, port, local_port, budget_ms).map_err(SecureError::Tcp)?;
    let mut random = [0u8; 32];
    let mut private = [0u8; 32];
    if !entropy(&mut random) || !entropy(&mut private) {
        return Err(SecureError::Entropy);
    }
    let mut client = tls::Client::new(host, random, private);
    client
        .connect(&mut connection, tls::PINS)
        .map_err(SecureError::Tls)?;
    let pin = client.certificate_sha256();
    let response = client
        .get(&mut connection, path, &http::is_complete, tcp::MAX_RESPONSE)
        .map_err(SecureError::Tls)?;
    connection.close();
    Ok((response, pin))
}

/// Why an HTTPS page did not arrive. The TCP failures read like the plain-HTTP
/// ones; the TLS failures get their own sentence per error.
enum SecureError {
    Tcp(tcp::TcpError),
    Tls(tls::TlsError),
    /// RDRAND produced nothing, so the handshake has no honest randomness and is
    /// not attempted.
    Entropy,
}

fn secure_error_text(error: SecureError, url: &str, budget_ms: u64) -> String {
    match error {
        SecureError::Tcp(error) => tcp_error_text(error, url, budget_ms),
        SecureError::Tls(error) => alloc::format!(
            "The TLS connection to {} did not complete: {}.\n\n             This browser trusts only the certificates pinned in `kernel/src/browser/tls.rs`,\n             and it checks nothing else. Nothing was displayed.",
            url,
            error.text()
        ),
        SecureError::Entropy => alloc::format!(
            "The CPU refused to produce random bytes for {}, so no handshake was started.\n\n             Without a real random value the key exchange would be decoration, not security.",
            url
        ),
    }
}

impl tls::Transport for tcp::Connection<netwire::KernelWire> {
    fn send(&mut self, bytes: &[u8]) -> bool {
        tcp::Connection::send(self, bytes)
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        tcp::Connection::receive(self)
    }

    fn reset_deadline(&mut self, timeout_ms: u64) {
        tcp::Connection::set_budget(self, timeout_ms);
    }

    fn is_closed(&self) -> bool {
        tcp::Connection::is_closed(self)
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

/// A redirect to `https` from a plain-HTTP page. It is shown, not followed: the
/// window has no history and no redirect rule, and following one silently would
/// hide what actually happened.
fn redirect_target(response: &http::Response) -> Option<String> {
    if !(300..=399).contains(&response.status) {
        return None;
    }
    let location = response.header("location")?;
    if location.to_ascii_lowercase().starts_with("https://") {
        return Some(location.to_string());
    }
    None
}

fn tcp_error_text(error: tcp::TcpError, url: &str, budget_ms: u64) -> String {
    match error {
        tcp::TcpError::SendFailed => alloc::format!(
            "The NIC refused the first frame to {}.\n\nThe link is not passing frames; nothing was received.",
            url
        ),
        tcp::TcpError::Reset => alloc::format!(
            "{} closed the connection with RST.\n\nThe port is reachable and nothing is listening for plain HTTP on it.",
            url
        ),
        tcp::TcpError::ConnectTimeout => alloc::format!(
            "No SYN-ACK for {} within {} ms.\n\nThe peer did not answer the handshake; nothing was requested.",
            url, budget_ms
        ),
        tcp::TcpError::Timeout => alloc::format!(
            "{} opened but sent nothing back within {} ms.",
            url, budget_ms
        ),
        tcp::TcpError::TooLarge => alloc::format!(
            "{} sent more than {} KiB. Stage 1 keeps one text page, not a download.",
            url,
            tcp::MAX_RESPONSE / 1024
        ),
    }
}

fn parse_error_text(error: http::ParseError) -> &'static str {
    match error {
        http::ParseError::Incomplete => "the header block never ended",
        http::ParseError::BadStatusLine => "the status line is malformed",
        http::ParseError::BadHeader => "a header line is malformed",
        http::ParseError::BadChunk => "a chunk size is not hexadecimal",
        http::ParseError::HeadTooLarge => "the header block is larger than the limit",
    }
}

fn first_line(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == b'\r' || *byte == b'\n')
        .unwrap_or(bytes.len().min(80));
    String::from_utf8_lossy(&bytes[..end.min(80)]).into_owned()
}

// ---------------------------------------------------------------------------
// Framebuffer painter.
//
// The compositor branch owns damage rectangles. Until it lands, one window is
// painted in full: fill the window, then the title row, the address row, the
// status row and the visible lines. Every write goes through `write_pixel`,
// which is volatile because the surface is device memory.
// ---------------------------------------------------------------------------

fn paint(screen: &Screen, layout: &Layout, session: &Session) {
    fill(screen, layout.window, render::WINDOW_FILL);
    frame(screen, layout.window, render::WINDOW_BORDER);
    fill(screen, layout.title, render::TITLE_FILL);

    let title = render::fit_head(session.title(), layout.columns);
    draw_text(
        screen,
        layout.title.x,
        layout.title.y,
        &title,
        render::TITLE_TEXT,
        layout.columns,
    );

    fill(screen, layout.address, render::ADDRESS_FILL);
    let bar = render::fit_tail(session.bar(), layout.columns.saturating_sub(1));
    let bar_width = draw_text(
        screen,
        layout.address.x + 4,
        layout.address.y + 4,
        &bar,
        render::ADDRESS_TEXT,
        layout.columns,
    );
    if session.mode() == Mode::Address {
        let cursor_x = layout.address.x + 4 + bar_width;
        let cursor = Rect {
            x: cursor_x,
            y: layout.address.y + 4 + layout.cell_height.saturating_sub(3),
            width: layout.cell_width,
            height: 2,
        };
        fill(screen, cursor, render::CURSOR);
    }

    let status = render::fit_head(session.status(), layout.columns);
    let status_color = if session.status().contains("fail")
        || session.status().contains("not ")
        || session.status().contains("no ")
    {
        render::ERROR_TEXT
    } else {
        render::STATUS_TEXT
    };
    draw_text(
        screen,
        layout.status.x,
        layout.status.y,
        &status,
        status_color,
        layout.columns,
    );

    let mut row = 0u32;
    for line in session.visible() {
        let y = layout.content.y + row * layout.cell_height;
        draw_text(
            screen,
            layout.content.x,
            y,
            line,
            render::BODY_TEXT,
            layout.columns,
        );
        row += 1;
    }
    if session.lines().len() > layout.rows {
        let indicator = alloc::format!(
            "{}/{}",
            session.top() + 1,
            session.lines().len().saturating_sub(layout.rows) + 1
        );
        let width = render::text_width(&indicator);
        if width + 4 < layout.window.width {
            draw_text(
                screen,
                layout.window.right().saturating_sub(width + 6),
                layout.window.bottom().saturating_sub(layout.cell_height + 2),
                &indicator,
                render::STATUS_TEXT,
                layout.columns,
            );
        }
    }
}

fn fill(screen: &Screen, rect: Rect, color: u32) {
    let pixel = encode(screen, color);
    let mut y = rect.y;
    while y < rect.bottom().min(screen.height) {
        let mut x = rect.x;
        while x < rect.right().min(screen.width) {
            write_pixel(screen, x, y, pixel);
            x += 1;
        }
        y += 1;
    }
}

fn frame(screen: &Screen, rect: Rect, color: u32) {
    let pixel = encode(screen, color);
    let mut x = rect.x;
    while x < rect.right().min(screen.width) {
        write_pixel(screen, x, rect.y, pixel);
        write_pixel(screen, x, rect.bottom().saturating_sub(1), pixel);
        x += 1;
    }
    let mut y = rect.y;
    while y < rect.bottom().min(screen.height) {
        write_pixel(screen, rect.x, y, pixel);
        write_pixel(screen, rect.right().saturating_sub(1), y, pixel);
        y += 1;
    }
}

/// Draw one line and return the width it used, so the caller can place a cursor.
fn draw_text(
    screen: &Screen,
    x: u32,
    y: u32,
    text: &str,
    color: u32,
    columns: usize,
) -> u32 {
    let (cell_width, cell_height) = render::glyph_size();
    if cell_width == 0 || cell_height == 0 {
        return 0;
    }
    let foreground = encode(screen, color);
    let background = encode(screen, render::WINDOW_FILL);
    let mut drawn = 0u32;
    for character in text.chars().take(columns) {
        let origin_x = x + drawn * cell_width;
        if origin_x + cell_width > screen.width {
            break;
        }
        if let Some(glyph) = render::glyph(character) {
            let mut row = 0u32;
            while row < cell_height {
                let origin_y = y + row;
                if origin_y >= screen.height {
                    break;
                }
                let mut column = 0u32;
                while column < cell_width {
                    let alpha = glyph[(row * cell_width + column) as usize];
                    if alpha != 0 {
                        let pixel = blend(background, foreground, alpha);
                        write_pixel(screen, origin_x + column, origin_y, pixel);
                    }
                    column += 1;
                }
                row += 1;
            }
        }
        drawn += 1;
    }
    drawn * cell_width
}

/// Blend two already-encoded pixels. The channels are encoded the same way, so a
/// 16-bit split per channel is enough for the 8-bit-per-channel formats.
fn blend(background: u32, foreground: u32, alpha: u8) -> u32 {
    if alpha == 0xFF {
        return foreground;
    }
    if alpha == 0 {
        return background;
    }
    let alpha = alpha as u32;
    let mut out = 0u32;
    let mut shift = 0u32;
    while shift < 24 {
        let bg = (background >> shift) & 0xFF;
        let fg = (foreground >> shift) & 0xFF;
        let mixed = (bg * (255 - alpha) + fg * alpha + 127) / 255;
        out |= (mixed & 0xFF) << shift;
        shift += 8;
    }
    out
}

fn encode(screen: &Screen, color: u32) -> u32 {
    let red = ((color >> 16) & 0xFF) as u8;
    let green = ((color >> 8) & 0xFF) as u8;
    let blue = (color & 0xFF) as u8;
    match screen.format {
        // Memory order R, G, B, reserved.
        0 => red as u32 | (green as u32) << 8 | (blue as u32) << 16,
        // Memory order B, G, R, reserved.
        1 => blue as u32 | (green as u32) << 8 | (red as u32) << 16,
        // Bitmask format, applied channel by channel.
        2 => {
            mask_channel(screen.mask[0], red)
                | mask_channel(screen.mask[1], green)
                | mask_channel(screen.mask[2], blue)
        }
        _ => 0,
    }
}

fn mask_channel(mask: u32, value: u8) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let max = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
    let scaled = ((value as u64 * max as u64 + 127) / 255) as u32;
    (scaled << shift) & mask
}

fn write_pixel(screen: &Screen, x: u32, y: u32, pixel: u32) {
    if x >= screen.stride || y >= screen.height {
        return;
    }
    let offset = (y as u64 * screen.stride as u64 + x as u64) * 4;
    let address = screen.base + offset;
    if address < screen.base {
        return;
    }
    // SAFETY: `splash::restore` accepted this surface and `paging` mapped it; the
    // offset is bounded by stride * height, which the same check verified.
    unsafe {
        ptr::write_volatile(address as *mut u32, pixel);
    }
}

/// The `GET` request this stage sends, for the documentation and the tests.
pub fn request_text(host: &str, path: &str) -> String {
    alloc::format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AngelOS-Browser/0.1\r\nAccept: text/html,text/plain\r\nConnection: close\r\n\r\n",
        path, host
    )
}

/// Lines the window shows at once for a given screen height.
pub fn visible_rows(screen_height: u32) -> usize {
    render::layout(1280, screen_height)
        .map(|layout| layout.rows)
        .unwrap_or(0)
}
