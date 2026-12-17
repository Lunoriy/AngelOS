#![allow(dead_code)]
extern crate alloc;
#[path = "../kernel/src/terminal/font8x16.rs"]
pub mod font8x16;
#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;
mod terminal {
    pub use super::font8x16;
}
#[path = "../kernel/src/browser/address.rs"]
mod address;
#[path = "../kernel/src/browser/chrome.rs"]
mod chrome;
#[path = "../kernel/src/browser/cookies.rs"]
mod cookies;
#[path = "../kernel/src/browser/css.rs"]
mod css;
#[path = "../kernel/src/browser/html.rs"]
mod html;
#[path = "../kernel/src/browser/http.rs"]
mod http;
#[path = "../kernel/src/browser/image.rs"]
mod image;
#[path = "../kernel/src/browser/js/mod.rs"]
mod js;
#[path = "../kernel/src/browser/layout.rs"]
mod layout;
#[path = "../kernel/src/browser/local.rs"]
mod local;
#[path = "../kernel/src/browser/text.rs"]
mod text;
use local::{Browser, Page, RemotePhase};

fn enter(b: &mut Browser, s: &str) {
    b.key(12, false);
    for byte in s.bytes() {
        b.key(byte, false);
    }
    b.key(13, false);
}

#[test]
fn local_pages_still_work_and_https_schedules_a_request() {
    let mut b = Browser::new();
    enter(&mut b, "about:reader");
    assert_eq!(b.current().page(), Page::Reader);
    b.key(6, false);
    for byte in b"ctrl" {
        b.key(*byte, false);
    }
    assert_eq!(b.current().matches().count(), 6);
    b.key(13, true);
    assert_eq!(b.current().row, 5);

    // A verified HTTPS request is pending, not an error. The kernel fetch
    // path takes it and later stores the page or a clear refusal.
    enter(&mut b, "https://example.com/a?b=1");
    assert_eq!(b.current().page(), Page::Remote);
    assert_eq!(b.current().remote_phase, RemotePhase::Pending);
    assert_eq!(b.current().display_url(), "https://example.com/a?b=1");
    assert!(b.current().input().is_empty());
    let (index, generation, request) = b.pending_request().expect("a pending HTTPS request");
    assert_eq!(request.host, "example.com");
    assert_eq!(request.port, 443);
    assert_eq!(request.path, "/a?b=1");
    assert_eq!(request.url, "https://example.com/a?b=1");
    assert!(b.pending_request().is_none(), "request is taken once");
    b.finish_request(
        index,
        generation,
        Ok((String::from("Example"), b"Example Domain\n".to_vec())),
    );
    assert_eq!(b.current().remote_phase, RemotePhase::Ready);
    assert_eq!(b.current().display_title(), "Example");
    assert!(!b.current().is_error());
    // Reload does not duplicate history and re-arms the same request.
    b.key(18, false);
    assert_eq!(b.current().remote_phase, RemotePhase::Pending);
    let (_, _, again) = b.pending_request().expect("reload pending");
    assert_eq!(again.url, "https://example.com/a?b=1");
    // Back returns to the local page.
    b.tab().back();
    assert_eq!(b.current().page(), Page::Reader);
}

#[test]
fn search_uses_https_and_insecure_schemes_are_refused() {
    let mut b = Browser::new();
    enter(&mut b, "a query");
    assert_eq!(b.current().page(), Page::Remote);
    assert_eq!(b.current().remote_phase, RemotePhase::Pending);
    let (_, _, request) = b.pending_request().expect("search request");
    assert_eq!(request.host, "html.duckduckgo.com");
    assert_eq!(request.port, 443);
    assert_eq!(request.path, "/html/?q=a+query");

    for (input, needle) in [
        ("http://localhost", "HTTP"),
        ("file:///root", "file"),
        ("data:text/html,test", "data"),
        ("javascript:alert(1)", "javascript"),
    ] {
        enter(&mut b, input);
        assert!(b.current().is_error(), "{input} must be refused");
        assert!(b.current().input().is_empty());
        let detail = &b.current().remote_error;
        assert!(
            detail.contains(needle) || detail.contains("https://"),
            "{input}: {detail}"
        );
        assert!(b.pending_request().is_none());
    }
    enter(&mut b, "about:reader/..");
    assert_eq!(b.current().page(), Page::Missing);
    assert!(b.current().is_error());
    assert!(b.pending_request().is_none());
}

#[test]
fn certificate_refusal_is_shown_and_never_dropped() {
    let mut b = Browser::new();
    enter(&mut b, "https://wrong.example/");
    let (index, generation, _) = b.pending_request().expect("request");
    b.finish_request(
        index,
        generation,
        Err((
            String::from("Secure connection failed"),
            String::from("TLS: the certificate is for a different host name"),
        )),
    );
    assert_eq!(b.current().remote_phase, RemotePhase::Failed);
    assert!(b.current().is_error());
    assert_eq!(b.current().display_title(), "Secure connection failed");
    assert_eq!(b.current().display_url(), "https://wrong.example/");
    assert!(b.current().remote_error.contains("different host name"));
    assert!(b.pending_request().is_none());
    // A stale result cannot overwrite the page later.
    b.finish_request(
        index,
        generation.wrapping_add(1),
        Ok((String::from("late"), b"late".to_vec())),
    );
    assert_eq!(b.current().remote_phase, RemotePhase::Failed);

    let mut c = gfx::Compositor::new(640, 400, 0xff080808).unwrap();
    let id = c.add_surface(640, 400).unwrap();
    b.paint(c.surface_mut(id).unwrap(), "US");
}

#[test]
fn only_compiled_in_fixtures_can_render() {
    let mut b = Browser::new();
    for input in [
        "http://localhost",
        "file:///root",
        "data:text/html,test",
        "javascript:alert(1)",
    ] {
        enter(&mut b, input);
        assert!(b.current().is_error());
        assert!(b.current().input().is_empty());
        b.key(18, false);
        assert!(b.current().is_error());
    }
    enter(&mut b, "about:reader/..");
    assert_eq!(b.current().page(), Page::Missing);
    assert!(b.current().is_error());
    b.key(18, false);
    assert!(b.current().is_error());
    enter(&mut b, "about:reader");
    assert_eq!(b.current().page(), Page::Reader);
    b.key(6, false);
    for byte in b"ctrl" {
        b.key(*byte, false);
    }
    assert_eq!(b.current().matches().count(), 6);
    b.key(13, true);
    assert_eq!(b.current().row, 5);
}

#[test]
fn history_and_private_session_boundaries() {
    let mut b = Browser::new();
    for i in 0..1100 {
        b.navigate(if i % 2 == 0 {
            Page::Start
        } else {
            Page::Reader
        });
    }
    b.key(18, false);
    b.tab().back();
    assert_eq!(b.current().page(), Page::Start);
    for _ in 0..62 {
        b.tab().back();
    }
    assert!(!b.current().can_back());
    b.navigate(Page::History);
    assert_eq!(b.items().len(), 1000);
    assert!(!b.current().can_forward());
    b.key(b'c', false);
    b.key(27, false);
    assert_eq!(b.items().len(), 1000);
    b.key(b'c', false);
    b.key(13, false);
    assert!(b.items().is_empty());
    b.navigate(Page::Reader);
    b.key(4, false);
    b.key(14, true);
    b.navigate(Page::Reader);
    b.navigate(Page::Bookmarks);
    assert!(b.items().is_empty());
    b.navigate(Page::History);
    assert!(b.items().is_empty());
    b.key(23, false);
    b.key(20, true);
    assert_eq!(b.tabs.len(), 1);
    b.navigate(Page::History);
    assert_eq!(b.items(), &[Page::Reader]);
}

#[test]
fn caps_overflow_and_close_targets() {
    let mut b = Browser::new();
    for _ in 0..20 {
        b.key(20, false);
    }
    assert_eq!(b.tabs.len(), 16);
    b.navigate(Page::Reader);
    assert!(b.click(320, 240, 287, 34));
    assert_eq!(b.tabs.len(), 15);
    b.key(20, true);
    assert_eq!(b.current().page(), Page::Reader);
    for _ in 0..12 {
        b.key(16, false);
    }
    assert_eq!(b.tabs.len(), 24);
    b.key(9, false);
    assert_eq!(b.active, 0);
    b.key(9, true);
    assert_eq!(b.active, 23);
}

#[test]
fn neutral_chrome_and_opaque_page() {
    for (w, h) in [(320, 240), (479, 400), (480, 400), (1024, 768), (1280, 800)] {
        let mut c = gfx::Compositor::new(w, h, 0xff080808).unwrap();
        let id = c.add_surface(w, h).unwrap();
        let s = c.surface_mut(id).unwrap();
        let mut b = Browser::new();
        for p in [Page::Start, Page::Reader, Page::SearchDenied, Page::Menu] {
            b.navigate(p);
            b.paint(s, "US");
            assert_eq!(s.pixel(0, 32), 0xe6101010);
            assert_eq!(s.pixel(0, 62), 0xffffffff);
            assert_eq!(s.pixel(0, 103), 0xe6101010);
            assert_eq!(s.pixel(0, 104) >> 24, 255);
            if p == Page::Reader {
                b.key(6, false);
                b.paint(s, "DE");
                assert_eq!(s.pixel(0, 135), 0xe6101010);
            }
            for &v in &s.pixels {
                assert_eq!(v & 0xffffff, (v & 255) * 0x010101);
            }
            assert!(s.pixels[136 * w as usize..].iter().all(|v| v >> 24 == 255));
        }
    }
}

#[test]
fn stale_display_and_stride() {
    let mut target = vec![0u32; 32 * 20];
    let mut c = gfx::Compositor::new(28, 20, 0xff101010).unwrap();
    c.attach(gfx::Framebuffer {
        base: target.as_mut_ptr() as u64,
        stride: 32,
        format: 1,
        mask: [0, 0, 0],
    });
    c.frame();
    target.fill(0xdeadbeef);
    c.reclaim_display();
    for line in target.chunks_exact(32) {
        assert!(line[..28].iter().all(|v| v & 0xffffff == 0x101010));
        assert_eq!(line[28..], [0xdeadbeef; 4]);
    }
    assert_eq!(c.frame(), 0);
}

#[test]
fn render_output_is_bounded_and_navigation_revokes_it() {
    assert!(local::valid_output(b"First\nSecond"));
    for input in [
        b"".as_slice(),
        b"\x1b[2J",
        b"abc\0def",
        &[b'a'; 73],
        &[b'\n'; 1025],
    ] {
        assert!(!local::valid_output(input));
    }
    let mut b = Browser::new();
    enter(&mut b, "about:article");
    let generation = b.current().generation;
    b.tab().render = local::Render::Loading;
    b.key(27, false);
    assert!(b.current().render == local::Render::Cancelled);
    b.key(18, false);
    assert!(b.current().render == local::Render::Pending);
    assert_ne!(b.current().generation, generation);
}

#[test]
fn remote_html_page_renders_css_and_image_and_scrolls() {
    let mut b = Browser::new();
    enter(&mut b, "https://example.com/");
    let (index, generation, _) = b.pending_request().expect("request");
    let image = image::Image {
        width: 2,
        height: 2,
        pixels: vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ff00],
    };
    let html = r#"<style>
        body { margin: 0; background-color: #ffffff; }
        h1 { color: #aa0000; }
        .box { width: 100px; height: 20px; background-color: #0000ff; }
    </style><body>
        <h1>Hello</h1>
        <div class="box"></div>
        <p>world</p>
        <img src="pic.png" width="4" height="4">
    </body>"#
        .to_string();
    b.finish_page(
        index,
        generation,
        String::from("Test"),
        b"Hello\n".to_vec(),
        Some(html),
        vec![(String::from("pic.png"), image)],
        640,
    );
    assert_eq!(b.current().remote_phase, RemotePhase::Ready);
    let layout = b.current().remote_layout.as_ref().expect("layout");
    assert!(layout.find_text("Hello"));
    assert!(layout.find_text("world"));

    let mut c = gfx::Compositor::new(640, 400, 0xff080808).unwrap();
    let id = c.add_surface(640, 400).unwrap();
    b.paint(c.surface_mut(id).unwrap(), "US");
    let surface = c.surface_mut(id).unwrap();
    let page = &surface.pixels[104 * 640..];
    assert!(page.iter().any(|pixel| *pixel == 0xff00_00ff));
    assert!(page.iter().any(|pixel| *pixel == 0xffff_0000));

    b.key(b'j', false);
    assert!(b.current().scroll > 0);
    b.key(b'k', false);
    assert_eq!(b.current().scroll, 0);
}
