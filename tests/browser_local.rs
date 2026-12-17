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
#[path = "../kernel/src/browser/local.rs"]
mod local;
use local::{Browser, Page};

fn enter(b: &mut Browser, s: &str) {
    b.key(12, false);
    for byte in s.bytes() {
        b.key(byte, false);
    }
    b.key(13, false);
}

#[test]
fn only_compiled_in_fixtures_can_render() {
    let mut b = Browser::new();
    for input in [
        "https://example.com",
        "http://localhost",
        "file:///root",
        "about:reader/..",
        "data:text/html,test",
        "javascript:alert(1)",
        "a query",
    ] {
        enter(&mut b, input);
        assert!(b.current().page().error());
        assert!(b.current().input().is_empty());
        b.key(18, false);
        assert!(b.current().page().error());
    }
    assert_eq!(b.status, "HTTPS search unavailable");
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
