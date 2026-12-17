//! Host tests for browser B3 part 1: CSS parsing/cascade, HTML DOM, layout
//! positions and wrapping, PNG/zlib and BMP decoding, and painting.

#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/terminal/font8x16.rs"]
pub mod font8x16;
#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;
mod terminal {
    pub use super::font8x16;
}
#[path = "../kernel/src/browser/css.rs"]
mod css;
#[path = "../kernel/src/browser/html.rs"]
mod html;
#[path = "../kernel/src/browser/image.rs"]
mod image;
#[path = "../kernel/src/browser/layout.rs"]
mod layout;
#[path = "../kernel/src/browser/text.rs"]
mod text;

use css::{Display, ListStyle, Style, TextAlign};
use image::Image;
use layout::{BoxKind, Layout, LayoutBox};

fn find_node(doc: &html::Document, tag: &str, id: Option<&str>) -> usize {
    doc.nodes
        .iter()
        .enumerate()
        .find(|(index, node)| {
            node.is_element
                && node.tag == tag
                && id.map(|wanted| doc.attr(*index, "id") == Some(wanted)).unwrap_or(true)
        })
        .map(|(index, _)| index)
        .expect("node exists")
}

fn find_box<'a, F: Fn(&LayoutBox) -> bool>(
    b: &'a LayoutBox,
    predicate: &F,
) -> Option<&'a LayoutBox> {
    if predicate(b) {
        return Some(b);
    }
    for child in &b.children {
        if let Some(found) = find_box(child, predicate) {
            return Some(found);
        }
    }
    None
}

fn count_boxes<F: Fn(&LayoutBox) -> bool>(b: &LayoutBox, predicate: &F) -> usize {
    let mut count = predicate(b) as usize;
    for child in &b.children {
        count += count_boxes(child, predicate);
    }
    count
}

fn text_box<'a>(layout: &'a Layout, text: &str) -> &'a LayoutBox {
    find_box(&layout.root, &|b| {
        matches!(&b.kind, BoxKind::Text { text: t, .. } if t == text)
    })
    .unwrap_or_else(|| panic!("text box {text:?} not found"))
}

#[test]
fn css_parses_selectors_specificity_cascade_and_inheritance() {
    let html = r#"
        <html><head><style>
            /* comment */
            p { color: #111111; margin: 4px 8px; }
            .note { color: #222222; font-weight: bold; }
            #lead { color: #333333; }
            div p { font-size: 20px; }
            p.note { font-style: italic; }
            .note { color: #555555; }
            .unknown { color: red; bogus-property: 12px; }
            .hidden { display: none; }
            .box { width: 50%; max-width: 300px; line-height: 1.5; border: 2px solid #00ff00; }
            ul { list-style-type: square; }
        </style></head><body>
            <div>
                <p id="lead" class="note">Lead</p>
                <p class="note" style="color: #444444">Inline</p>
                <p>Plain</p>
                <p class="hidden">Hidden</p>
            </div>
            <div class="box">Box</div>
            <ul><li>Item</li></ul>
        </body></html>
    "#;
    let doc = html::parse(html);
    let mut sheets = Vec::new();
    let mut order = 0;
    for css_text in doc.style_texts() {
        let sheet = css::parse_stylesheet(&css_text, order);
        order += sheet.rules.len();
        sheets.push(sheet);
    }
    let styles = css::compute_styles(&doc, &sheets);

    let lead = find_node(&doc, "p", Some("lead"));
    let lead_style = &styles[lead];
    // #lead beats .note and the later .note rule; div p sets font-size.
    assert_eq!(lead_style.color, 0xff33_3333);
    assert!(lead_style.bold);
    assert!(lead_style.italic);
    assert_eq!(lead_style.font_size, 20);
    assert_eq!(lead_style.margin_top, 4);
    assert_eq!(lead_style.margin_right, 8);
    assert_eq!(lead_style.margin_bottom, 4);
    assert_eq!(lead_style.margin_left, 8);

    let inline = doc
        .nodes
        .iter()
        .enumerate()
        .find(|(index, node)| {
            node.is_element
                && node.tag == "p"
                && doc.attr(*index, "class") == Some("note")
                && doc.attr(*index, "id").is_none()
        })
        .map(|(index, _)| index)
        .expect("inline p");
    let inline_style = &styles[inline];
    assert_eq!(inline_style.color, 0xff44_4444);
    assert!(inline_style.bold);
    assert!(inline_style.italic);
    assert_eq!(inline_style.font_size, 20);

    let plain = doc
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.is_element && node.tag == "p")
        .map(|(index, _)| index)
        .find(|index| doc.attr(*index, "id").is_none() && doc.attr(*index, "class").is_none())
        .expect("plain p");
    let plain_style = &styles[plain];
    assert_eq!(plain_style.color, 0xff11_1111);
    assert!(!plain_style.bold);
    assert!(!plain_style.italic);
    assert_eq!(plain_style.font_size, 20);

    let hidden_node = doc
        .nodes
        .iter()
        .enumerate()
        .find(|(index, node)| {
            node.is_element && node.tag == "p" && doc.attr(*index, "class") == Some("hidden")
        })
        .map(|(index, _)| index)
        .expect("hidden p");
    assert_eq!(styles[hidden_node].display, Display::None);

    let box_node = doc
        .nodes
        .iter()
        .enumerate()
        .find(|(index, node)| {
            node.is_element && node.tag == "div" && doc.attr(*index, "class") == Some("box")
        })
        .map(|(index, _)| index)
        .expect("box div");
    let box_style = &styles[box_node];
    assert_eq!(box_style.width, css::Size::Percent(50));
    assert_eq!(box_style.max_width, Some(css::Size::Px(300)));
    assert_eq!(box_style.line_height, css::LineHeight::Percent(150));
    assert_eq!(box_style.border_top, 2);
    assert_eq!(box_style.border_color, 0xff00_ff00);

    let ul = find_node(&doc, "ul", None);
    assert_eq!(styles[ul].list_style, ListStyle::Square);
    let li = find_node(&doc, "li", None);
    assert_eq!(styles[li].list_style, ListStyle::Square);
    assert_eq!(styles[li].display, Display::Block);

    // A child inherits color/font from its parent.
    let nested = html::parse("<div style=\"color:#123456; font-size:20px\"><span>child</span></div>");
    let nested_styles = css::compute_styles(&nested, &[]);
    let span = find_node(&nested, "span", None);
    assert_eq!(nested_styles[span].color, 0xff12_3456);
    assert_eq!(nested_styles[span].font_size, 20);

    // Unknown properties and malformed rules are ignored.
    let sheet = css::parse_stylesheet("p { unknown: 1; color: #abcdef; } @media x { p { color: red; } }", 0);
    assert_eq!(sheet.rules.len(), 1);
    let doc = html::parse("<p>x</p>");
    let styles = css::compute_styles(&doc, &[sheet]);
    assert_eq!(styles[find_node(&doc, "p", None)].color, 0xffab_cdef);
}

#[test]
fn layout_blocks_inline_wrapping_lists_tables_and_images() {
    let html = r#"
        <style>
            body { margin: 0; background-color: #ffffff; }
            h1 { color: #aa0000; margin: 0 0 8px 0; }
            .wrap { width: 80px; }
            .box { width: 120px; max-width: 100px; margin: 4px auto; padding: 2px; border: 1px solid #000000; background-color: #eeeeee; }
            .hide { display: none; }
            .ib { display: inline-block; width: 50px; }
            table { border: 1px solid #333333; }
            td { width: 60px; }
            pre { margin: 0; }
        </style>
        <body>
            <h1>Title</h1>
            <p class="wrap">alpha beta gamma delta</p>
            <div class="box">Box text</div>
            <div class="hide">hidden words</div>
            <ul><li>one</li><li>two</li></ul>
            <ol><li>first</li><li>second</li></ol>
            <table><tr><td>cell a</td><td>cell b</td></tr><tr><td>cell c</td><td>cell d</td></tr></table>
            <pre>line one
line two</pre>
            <hr>
            <p><a href="https://example.com">link</a> <span class="ib">inline block</span> <img src="pic.png" alt="alt text" width="20" height="10"></p>
            <p><img src="missing.png" alt="missing alt"></p>
        </body>
    "#;
    let image = Image {
        width: 2,
        height: 2,
        pixels: vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ff00],
    };
    let images = vec![("pic.png".to_string(), image)];
    let layout = Layout::build(html, &images, 200);

    assert!(layout.find_text("Title"));
    assert!(!layout.find_text("hidden words"));
    assert_eq!(layout.page_background, 0xffff_ffff);

    // Word wrap: "alpha beta" fits in 80px (10 chars * 8px), "gamma" wraps.
    let alpha = text_box(&layout, "alpha");
    let beta = text_box(&layout, "beta");
    let gamma = text_box(&layout, "gamma");
    assert_eq!(alpha.y, beta.y);
    assert!(gamma.y > alpha.y);
    assert!(alpha.x < beta.x);
    assert_eq!(alpha.style.color, 0xff00_0000);

    // Heading style and block flow.
    let title = text_box(&layout, "Title");
    assert_eq!(title.style.color, 0xffaa_0000);
    assert_eq!(title.style.font_size, 32);
    assert_eq!(title.style.text_scale(), 2);
    assert!(title.y < alpha.y);

    // Width/max-width/margin auto/padding/border box geometry.
    let boxed = find_box(&layout.root, &|b| {
        b.style.background == Some(0xffee_eeee) && b.w > 0
    })
    .expect("styled box");
    assert_eq!(boxed.w, 106); // 100 content + 4 padding + 2 border
    assert_eq!(boxed.x, 47); // (200 - 106) / 2
    assert!(boxed.h > 0);
    assert_eq!(boxed.style.border_top, 1);

    // Lists: unordered markers and ordered decimal markers.
    let markers: Vec<&LayoutBox> = {
        fn collect<'a>(b: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
            if matches!(b.kind, BoxKind::ListMarker { .. }) {
                out.push(b);
            }
            for child in &b.children {
                collect(child, out);
            }
        }
        let mut out = Vec::new();
        collect(&layout.root, &mut out);
        out
    };
    let marker_texts: Vec<String> = markers
        .iter()
        .map(|b| match &b.kind {
            BoxKind::ListMarker { text } => text.clone(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(marker_texts, vec!["*", "*", "1.", "2."]);
    let one = text_box(&layout, "one");
    let star = markers[0];
    assert!(star.x < one.x);

    // Table rows and cells.
    let rows: Vec<&LayoutBox> = {
        fn collect<'a>(b: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
            if matches!(b.kind, BoxKind::TableRow) {
                out.push(b);
            }
            for child in &b.children {
                collect(child, out);
            }
        }
        let mut out = Vec::new();
        collect(&layout.root, &mut out);
        out
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].children.len(), 2);
    assert_eq!(rows[0].children[1].x - rows[0].children[0].x, 60);
    assert_eq!(rows[0].children[0].w, 60);
    assert!(rows[1].y > rows[0].y);
    assert!(layout.find_text("cell a"));
    assert!(layout.find_text("cell d"));

    // Preformatted text keeps its line break.
    let line_one = text_box(&layout, "line one");
    let line_two = text_box(&layout, "line two");
    assert!(line_two.y > line_one.y);

    // Link marker and underline.
    let link = text_box(&layout, "link");
    assert!(link.style.underline);
    assert_eq!(link.style.color, 0xff00_00ee);
    assert!(layout.find_text("[link]"));

    // Inline-block box has its specified width.
    let inline_block = find_box(&layout.root, &|b| {
        matches!(&b.kind, BoxKind::Block)
            && b.style.display == Display::InlineBlock
            && b.w == 50
    })
    .expect("inline-block box");
    assert_eq!(inline_block.w, 50);

    // Decoded image box and alt text for a missing image.
    let image_box = find_box(&layout.root, &|b| {
        matches!(&b.kind, BoxKind::Image { src, .. } if src == "pic.png")
    })
    .expect("image box");
    assert_eq!(image_box.w, 20);
    assert_eq!(image_box.h, 10);
    match &image_box.kind {
        BoxKind::Image { image, natural_w, natural_h, .. } => {
            assert!(image.is_some());
            assert_eq!(*natural_w, 2);
            assert_eq!(*natural_h, 2);
        }
        _ => unreachable!(),
    }
    assert!(layout.find_text("missing alt"));
    assert!(find_box(&layout.root, &|b| {
        matches!(&b.kind, BoxKind::Image { src, .. } if src == "missing.png")
    })
    .is_none());
    assert!(count_boxes(&layout.root, &|b| matches!(b.kind, BoxKind::Hr)) == 1);
}

#[test]
fn png_inflate_and_decoders() {
    let stored = include_bytes!("assets/b3_zlib_stored.bin");
    assert_eq!(
        image::inflate_zlib(stored, 100).unwrap(),
        b"hello hello hello"
    );
    let fixed = include_bytes!("assets/b3_zlib_fixed.bin");
    assert_eq!(
        image::inflate_zlib(fixed, 100).unwrap(),
        b"abcabcabcabcabcabc"
    );
    assert!(image::inflate_zlib(fixed, 4).is_err());

    let rgba = image::decode_png(include_bytes!("assets/b3_rgba.png")).unwrap();
    assert_eq!((rgba.width, rgba.height), (2, 2));
    assert_eq!(
        rgba.pixels,
        vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0x80ff_ff00]
    );

    let rgb = image::decode_png(include_bytes!("assets/b3_rgb.png")).unwrap();
    assert_eq!(
        rgb.pixels,
        vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff]
    );

    let gray = image::decode_png(include_bytes!("assets/b3_gray.png")).unwrap();
    assert_eq!(
        gray.pixels,
        vec![0xff00_0000, 0xff55_5555, 0xffaa_aaaa, 0xffff_ffff]
    );

    let palette = image::decode_png(include_bytes!("assets/b3_palette.png")).unwrap();
    assert_eq!(
        palette.pixels,
        vec![0xffff_0000, 0xff00_ff00, 0x8000_00ff, 0xffff_ffff]
    );

    let filtered = image::decode_png(include_bytes!("assets/b3_filters.png")).unwrap();
    assert_eq!((filtered.width, filtered.height), (5, 5));
    assert_eq!(filtered.pixels[0], 0xff00_0000);
    assert_eq!(filtered.pixels[24], 0xffbc_d4c8);

    // Sniffing and error handling.
    assert_eq!(image::decode(include_bytes!("assets/b3_rgba.png")).unwrap().width, 2);
    let mut bad = include_bytes!("assets/b3_rgba.png").to_vec();
    bad[20] ^= 1;
    assert!(matches!(
        image::decode_png(&bad),
        Err(image::ImageError::BadCrc | image::ImageError::Malformed)
    ));
    assert!(image::decode_png(&bad[..20]).is_err());
    assert_eq!(image::decode(b"not an image"), Err(image::ImageError::Unsupported));
}

#[test]
fn bmp_decoder_handles_24bit_palette_and_topdown() {
    let bmp = image::decode_bmp(include_bytes!("assets/b3_bmp24.bmp")).unwrap();
    assert_eq!((bmp.width, bmp.height), (2, 2));
    assert_eq!(
        bmp.pixels,
        vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff]
    );

    let topdown = image::decode_bmp(include_bytes!("assets/b3_bmp24_topdown.bmp")).unwrap();
    assert_eq!(topdown.pixels, bmp.pixels);

    let palette = image::decode_bmp(include_bytes!("assets/b3_bmp8.bmp")).unwrap();
    assert_eq!(
        palette.pixels,
        vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff]
    );

    let truncated = &include_bytes!("assets/b3_bmp24.bmp")[..30];
    assert!(image::decode_bmp(truncated).is_err());
    assert_eq!(image::decode_bmp(b"BM"), Err(image::ImageError::Malformed));
}

#[test]
fn layout_paints_backgrounds_text_images_and_alt() {
    let image = Image {
        width: 2,
        height: 2,
        pixels: vec![0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ff00],
    };
    let images = vec![("pic.png".to_string(), image)];
    let html = r#"
        <body style="margin:0; background-color:#ffffff">
            <div style="width:20px; height:20px; background-color:#0000ff"></div>
            <img src="pic.png" width="4" height="4">
            <p style="margin:0">Hello</p>
            <img src="bad.png" alt="ALT">
        </body>
    "#;
    let layout = Layout::build(html, &images, 200);
    let mut compositor = gfx::Compositor::new(200, 100, 0xff00_0000).unwrap();
    let id = compositor.add_surface(200, 100).unwrap();
    let surface = compositor.surface_mut(id).unwrap();
    layout.paint(surface, 0, 0, 200, 100, 0);

    // Blue block at the top-left.
    assert_eq!(surface.pixel(0, 0), 0xff00_00ff);
    assert_eq!(surface.pixel(19, 19), 0xff00_00ff);
    // Image box starts below the 20px block; nearest-neighbour cover fills it.
    let image_box = find_box(&layout.root, &|b| {
        matches!(&b.kind, BoxKind::Image { src, .. } if src == "pic.png")
    })
    .unwrap();
    assert_eq!(surface.pixel(image_box.x, image_box.y), 0xffff_0000);
    assert_eq!(surface.pixel(image_box.x + 3, image_box.y + 3), 0xffff_ff00);
    // Text and alt text are painted (non-white pixels exist in their boxes).
    let hello = text_box(&layout, "Hello");
    let alt = text_box(&layout, "ALT");
    let has_ink = |b: &LayoutBox| {
        (b.y..b.y + b.h).any(|y| {
            (b.x..b.x + b.w).any(|x| surface.pixel(x, y) != 0xffff_ffff)
        })
    };
    assert!(has_ink(hello));
    assert!(has_ink(alt));

    // Scrolling moves the page up.
    let mut scrolled = gfx::Compositor::new(200, 100, 0xff00_0000).unwrap();
    let sid = scrolled.add_surface(200, 100).unwrap();
    let s2 = scrolled.surface_mut(sid).unwrap();
    layout.paint(s2, 0, 0, 200, 100, 20);
    assert_eq!(s2.pixel(0, 0), 0xffff_ffff);
}
