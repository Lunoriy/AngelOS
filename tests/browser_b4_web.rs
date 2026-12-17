//! Host tests for browser B4 part 2: HTTP framing, decompression, cookies,
//! JPEG/GIF decoders, stylesheet/layout additions and browser history.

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
#[path = "../kernel/src/browser/compress.rs"]
mod compress;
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
use js::Script;

fn runtime(html_text: &str) -> js::Runtime {
    js::Runtime::new(html::parse(html_text), "https://example.com/")
}

fn find_element_id(doc: &html::Document, id: &str) -> usize {
    doc.nodes.iter().enumerate().find(|(i,n)| n.is_element && doc.attr(*i,"id")==Some(id)).map(|(i,_)|i).unwrap()
}

fn element_children(doc: &html::Document, node: usize) -> Vec<usize> {
    doc.nodes[node].children.iter().copied().filter(|&i|doc.nodes[i].is_element).collect()
}

#[test]
fn gzip_deflate_and_content_encoding() {
    let raw = b"Hello gzip world! ".repeat(8);
    let gz = include_bytes!("assets/b4_gzip.bin");
    assert_eq!(compress::decode_gzip(gz, 4096).unwrap(), raw);
    let zl = include_bytes!("assets/b4_zlib.bin");
    assert_eq!(compress::decode_deflate(zl, 4096).unwrap(), raw);
    let rd = include_bytes!("assets/b4_rawdeflate.bin");
    assert_eq!(compress::decode_deflate(rd, 4096).unwrap(), raw);
    assert_eq!(
        compress::decode_content_encoding(gz, "gzip", 4096).unwrap(),
        raw
    );
    assert_eq!(
        compress::decode_content_encoding(zl, " deflate ", 4096).unwrap(),
        raw
    );
    assert_eq!(
        compress::decode_content_encoding(b"plain", "identity", 4096).unwrap(),
        b"plain"
    );
    assert_eq!(
        compress::decode_content_encoding(gz, "br", 4096),
        Err(compress::DecodeError::Unsupported)
    );
    assert!(compress::decode_gzip(gz, 3).is_err());
    let mut bad = gz.to_vec();
    *bad.last_mut().unwrap() ^= 1;
    assert!(compress::decode_gzip(&bad, 4096).is_err());
    assert!(compress::decode_deflate(b"not compressed", 64).is_err());
}

#[test]
fn http_chunked_framing_extensions_trailers_and_headers() {
    let chunked = http::parse(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/html\r\n\r\n5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nX-Trailer: yes\r\n\r\n",
    )
    .unwrap();
    assert_eq!(chunked.status, 200);
    assert!(chunked.chunked);
    assert!(!chunked.truncated);
    assert_eq!(chunked.body, b"hello world");
    assert_eq!(chunked.media_type(), "text/html");

    // Conflicting Content-Length and Transfer-Encoding are refused.
    assert_eq!(
        http::parse(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"),
        Err(http::ParseError::BadHeader)
    );
    assert!(http::is_complete(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"
    ));
    // Partial chunk stream parses but is incomplete.
    let partial = http::parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel").unwrap();
    assert!(partial.truncated);
    assert_eq!(partial.body, b"");
    // Bad chunk size is an error.
    assert_eq!(
        http::parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"),
        Err(http::ParseError::BadChunk)
    );
    assert_eq!(
        http::parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n"),
        Err(http::ParseError::BadHeader)
    );
    assert_eq!(
        http::parse(b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n"),
        Err(http::ParseError::BadHeader)
    );
    assert_eq!(
        http::parse(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\n\r\n1234")
            .unwrap()
            .header("content-encoding"),
        Some("gzip")
    );
}

#[test]
fn redirect_resolution_status_and_limits() {
    for status in [301u16, 302, 303, 307, 308] {
        assert!(http::is_redirect(status));
    }
    for status in [200u16, 300, 304, 305, 306, 309, 404] {
        assert!(!http::is_redirect(status));
    }
    assert_eq!(
        http::resolve_redirect_url("https://example.com/a/b.html", "/c/d?q=1#frag").as_deref(),
        Some("https://example.com/c/d?q=1")
    );
    assert_eq!(
        http::resolve_redirect_url("https://example.com/a/b.html", "next.html").as_deref(),
        Some("https://example.com/a/next.html")
    );
    assert_eq!(
        http::resolve_redirect_url("https://example.com/a/b.html", "../up.html").as_deref(),
        Some("https://example.com/up.html")
    );
    assert_eq!(
        http::resolve_redirect_url("https://example.com:8443/a/b", "//other.test/x").as_deref(),
        Some("https://other.test/x")
    );
    assert_eq!(
        http::resolve_redirect_url("https://example.com/a/b?x=1", "?y=2").as_deref(),
        Some("https://example.com/a/b?y=2")
    );
    assert_eq!(
        http::resolve_redirect_url("https://example.com/a", "https://other.test/z").as_deref(),
        Some("https://other.test/z")
    );
    assert_eq!(http::resolve_redirect_url("https://example.com/", ""), None);
    assert_eq!(http::MAX_REDIRECTS, 5);
}

#[test]
fn cookie_parse_site_path_expiry_and_deletion() {
    let mut jar = cookies::CookieJar::new();
    let now = 1_800_000_000u64;
    jar.store_from_header(
        "news.example.com",
        "/section/story.html",
        now,
        "sid=abc123; Path=/; Domain=.example.com; Secure; Max-Age=3600",
    );
    jar.store_from_header(
        "news.example.com",
        "/section/story.html",
        now,
        "theme=dark; Path=/section",
    );
    jar.store_from_header(
        "other.test",
        "/",
        now,
        "sid=other; Path=/",
    );
    assert_eq!(jar.len(), 3);
    assert_eq!(
        jar.header("news.example.com", "/section/story.html", now + 10)
            .as_deref(),
        Some("theme=dark; sid=abc123")
    );
    assert_eq!(
        jar.header("news.example.com", "/other/page", now + 10)
            .as_deref(),
        Some("sid=abc123")
    );
    assert_eq!(
        jar.header("www.example.com", "/section", now + 10)
            .as_deref(),
        Some("sid=abc123")
    );
    assert_eq!(
        jar.header("badexample.com", "/section", now + 10),
        None
    );
    assert_eq!(
        jar.header("news.example.com", "/section", now + 3601)
            .as_deref(),
        Some("theme=dark")
    );
    // Expires header and replacement.
    let when = cookies::parse_http_date("Wed, 21 Oct 2037 07:28:00 GMT").unwrap();
    assert_eq!(when, 2_139_722_880);
    jar.store_from_header(
        "news.example.com",
        "/",
        now,
        "old=1; Expires=Wed, 21 Oct 2037 07:28:00 GMT; Path=/",
    );
    assert!(jar
        .header("news.example.com", "/", now)
        .unwrap()
        .contains("old=1"));
    jar.store_from_header(
        "news.example.com",
        "/",
        now,
        "old=1; Path=/; Max-Age=0",
    );
    assert!(!jar.header("news.example.com", "/", now).unwrap().contains("old=1"));
    // Domain attribute that does not match the request host is ignored.
    jar.store_from_header("news.example.com", "/", now, "bad=1; Domain=evil.test");
    assert_eq!(jar.header("evil.test", "/", now), None);
    // Invalid Set-Cookie lines are ignored.
    assert_eq!(jar.store_from_header("x.test", "/", now, "noequals"), None);
    assert_eq!(jar.store_from_header("x.test", "/", now, "=value"), None);
    // Prune drops expired cookies.
    jar.prune(now + 10_000);
    assert_eq!(jar.len(), 2);
}

#[test]
fn jpeg_baseline_grayscale_and_subsampling() {
    for (name, bytes) in [
        ("assets/b4_jpeg_420.jpg", &include_bytes!("assets/b4_jpeg_420.jpg")[..]),
        ("assets/b4_jpeg_444.jpg", &include_bytes!("assets/b4_jpeg_444.jpg")[..]),
        ("assets/b4_jpeg_422.jpg", &include_bytes!("assets/b4_jpeg_422.jpg")[..]),
    ] {
        let image = image::decode(bytes).unwrap_or_else(|e| panic!("{}: {:?}", name, e));
        assert_eq!((image.width, image.height), (16, 16), "{}", name);
        let pixel = |x: usize, y: usize| {
            let p = image.pixels[y * 16 + x];
            ((p >> 16) & 255, (p >> 8) & 255, p & 255)
        };
        let (r, g, b) = pixel(2, 2);
        assert!(r > 180 && g < 80 && b < 80, "{} red {:?}", name, (r, g, b));
        let (r, g, b) = pixel(12, 2);
        assert!(g > 150 && r < 90 && b < 90, "{} green {:?}", name, (r, g, b));
        let (r, g, b) = pixel(2, 12);
        assert!(b > 180 && r < 90 && g < 90, "{} blue {:?}", name, (r, g, b));
        let (r, g, b) = pixel(12, 12);
        assert!(r > 190 && g > 160 && b < 100, "{} yellow {:?}", name, (r, g, b));
    }
    let gray = image::decode_jpeg(include_bytes!("assets/b4_jpeg_gray.jpg")).unwrap();
    assert_eq!((gray.width, gray.height), (8, 8));
    let left = gray.pixels[0];
    let right = gray.pixels[7];
    assert!(left & 255 > 220, "{:x}", left);
    assert!(((right & 255) as i32 - 64).abs() < 24, "{:x}", right);
    assert_eq!(left >> 16 & 255, left & 255);
    let progressive = image::decode_jpeg(include_bytes!("assets/b4_jpeg_progressive.jpg"));
    assert_eq!(progressive, Err(image::ImageError::Unsupported));
    assert!(image::decode_jpeg(&[0xff, 0xd8]).is_err());
}

#[test]
fn gif_first_frame_colors_and_transparency() {
    let gif = image::decode(include_bytes!("assets/b4_gif.gif")).unwrap();
    assert_eq!((gif.width, gif.height), (4, 4));
    assert_eq!(gif.pixels[0] >> 16 & 255, 255);
    assert_eq!(gif.pixels[1] >> 16 & 255, 255);
    assert_eq!(gif.pixels[2] >> 8 & 255, 200);
    assert_eq!(gif.pixels[8] & 255, 255);
    assert_eq!(gif.pixels[15] >> 16 & 255, 255);
    assert_eq!(gif.pixels[15] >> 8 & 255, 255);
    assert!(image::decode_gif(b"GIF89a").is_err());
    let mut bad = include_bytes!("assets/b4_gif.gif").to_vec();
    bad.truncate(30);
    assert!(image::decode_gif(&bad).is_err());
}

#[test]
fn js_fetch_options_post_body_and_cors() {
    let doc = html::parse("<body></body>");
    let mut rt = js::Runtime::new(doc, "https://example.com/page.html");
    let mut submit = js::FetchedResource::get("https://example.com/api/submit", "{\"ok\":true}", 201);
    submit.method = String::from("POST");
    submit.request_body = Some(String::from("name=Angel"));
    submit.status_text = String::from("Created");
    rt.add_fetched_resource(submit);
    let mut cors = js::FetchedResource::get("https://api.other.test/data", "cross", 200);
    cors.allow_origin = Some(String::from("https://example.com"));
    rt.add_fetched_resource(cors);
    let secret = js::FetchedResource::get("https://api.other.test/secret", "nope", 200);
    rt.add_fetched_resource(secret);
    let errors = rt.run_scripts(&[js::Script::inline(
        r#"
        const log = [];
        async function run() {
          const res = await fetch('/api/submit', {
            method: 'post',
            headers: {'Content-Type': 'application/json'},
            body: 'name=Angel',
          });
          log.push(res.status + ' ' + res.ok + ' ' + res.statusText + ' ' + (await res.text()));
          const c = await fetch('https://api.other.test/data').then(r => r.text()).catch(e => 'err');
          log.push('cors ' + c);
          try { await fetch('https://api.other.test/secret'); log.push('secret leaked'); }
          catch (e) { log.push('blocked'); }
          try { await fetch('https://api.other.test/post', {method: 'POST', body: 'x=1'}); log.push('post leaked'); }
          catch (e) { log.push('post blocked'); }
          console.log(log.join('|'));
        }
        run();
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(
        rt.take_logs().last().map(String::as_str),
        Some("201 true Created {\"ok\":true}|cors cross|blocked|post blocked")
    );
}

fn find_text_box<'a>(b: &'a layout::LayoutBox, needle: &str) -> Option<&'a layout::LayoutBox> {
    if let layout::BoxKind::Text { text, .. } = &b.kind {
        if text.contains(needle) {
            return Some(b);
        }
    }
    for child in &b.children {
        if let Some(found) = find_text_box(child, needle) {
            return Some(found);
        }
    }
    None
}

#[test]
fn css_layout_float_clear_overflow_background_and_wrap() {
    let css = r#"
      @media (max-width: 1px) { p { color: #ff0000; } }
      .hero { background-image: url("bg.jpg"); overflow: hidden; height: 32px; width: 64px; }
      .float { float: left; width: 80px; height: 40px; background: #eeeeee; }
      .after { clear: both; }
      .big { font-size: 1.5rem; font-weight: bold; color: #112233; }
      .hide { display: none; }
    "#;
    let sheet = css::parse_stylesheet(css, 0);
    let document = html::parse(
        "<style>.hero{background-image:url(bg.jpg);overflow:hidden;height:32px;width:64px}.float{float:left;width:80px;height:40px}.after{clear:both}.big{font-size:1.5rem;font-weight:bold}.hide{display:none}</style><body><div class='hero'>H</div><div class='float'>Float</div><p class='after big'>A paragraph of words that must wrap over several lines inside a narrow window width without overflowing the side.</p><div class='hide'>Hidden</div></body>",
    );
    let sheets = alloc::vec![sheet];
    let styles = css::compute_styles(&document, &sheets);
    let class_node = |name: &str| {
        document
            .nodes
            .iter()
            .enumerate()
            .find(|(i, n)| n.is_element && document.attr(*i, "class").map(|c| c.contains(name)).unwrap_or(false))
            .map(|(i, _)| i)
            .unwrap()
    };
    let hero = styles[class_node("hero")].clone();
    assert_eq!(hero.background_image.as_deref(), Some("bg.jpg"));
    assert!(hero.overflow_hidden);
    assert_eq!(styles[class_node("float")].float, css::Float::Left);
    assert_eq!(styles[class_node("after")].clear, css::Clear::Both);
    assert_eq!(styles[class_node("hide")].display, css::Display::None);
    assert_eq!(styles[class_node("big")].font_size, 24);
    assert!(styles[class_node("big")].bold);

    let jpeg = image::decode(include_bytes!("assets/b4_jpeg_420.jpg")).unwrap();
    let images = alloc::vec![(String::from("bg.jpg"), jpeg)];
    let layout = layout::Layout::build_document(&document, &images, 180);
    assert!(!layout.find_text("Hidden"));
    let lines = layout.text_lines();
    let paragraph_lines = lines
        .iter()
        .filter(|line| line.contains("paragraph") || line.contains("several") || line.contains("window"))
        .count();
    assert!(lines.len() >= 3, "{:?}", lines);
    assert!(paragraph_lines >= 1);
    let para = find_text_box(&layout.root, "paragraph").expect("paragraph text box");
    assert!(para.x > 8, "paragraph wraps beside the float at x={}", para.x);
    let float_box = find_text_box(&layout.root, "Float").expect("float text");
    assert!(float_box.x < para.x);
    assert!(layout.height > 24);
    assert_eq!(layout.images.len(), 1);
}

#[test]
fn history_remote_back_forward_final_url_and_links() {
    let mut b = local::Browser::new();
    b.key(12, false);
    for byte in b"https://example.com/one" {
        b.key(*byte, false);
    }
    b.key(13, false);
    let (index, generation, request) = b.pending_request().expect("first request");
    assert_eq!(request.path, "/one");
    let html = String::from("<html><head><title>Two</title></head><body><a href='/next'>Next page</a><p>Hello</p></body></html>");
    b.finish_page_with_scripts_and_fetches_at(
        index,
        generation,
        String::from("Two"),
        b"Two\n".to_vec(),
        Some(html),
        Vec::new(),
        480,
        Vec::new(),
        Vec::new(),
        String::from("https://example.com/two"),
    );
    assert_eq!(b.current().remote_phase, local::RemotePhase::Ready);
    assert_eq!(b.current().display_url(), "https://example.com/two");
    assert_eq!(b.current().display_title(), "Two");
    // Clicking a link schedules the resolved HTTPS URL.
    let anchor = {
        let runtime = b.current().remote_runtime.as_ref().unwrap();
        runtime
            .document()
            .nodes
            .iter()
            .enumerate()
            .find(|(i, n)| n.is_element && n.tag == "a" && runtime.document().attr(*i, "href") == Some("/next"))
            .map(|(i, _)| i)
            .unwrap()
    };
    b.page_click_node(anchor);
    assert_eq!(b.current().remote_phase, local::RemotePhase::Pending);
    let (idx2, gen2, req2) = b.pending_request().expect("link request");
    assert_eq!(req2.url, "https://example.com/next");
    b.finish_request(idx2, gen2, Ok((String::from("Next"), b"Next\n".to_vec())));
    // Back restores the redirected URL and forward restores the link page.
    b.tab().back();
    assert_eq!(b.current().remote_phase, local::RemotePhase::Pending);
    let (_, _, back_req) = b.pending_request().expect("back request");
    assert_eq!(back_req.url, "https://example.com/two");
    b.tab().back();
    assert_eq!(b.current().page(), local::Page::Start);
    b.tab().forward();
    assert_eq!(b.current().page(), local::Page::Remote);
    let (idx3, gen3, fwd_req) = b.pending_request().expect("forward request");
    assert_eq!(fwd_req.url, "https://example.com/two");
    b.finish_request(idx3, gen3, Ok((String::from("Two"), b"Two\n".to_vec())));
    b.tab().forward();
    assert_eq!(b.current().remote_phase, local::RemotePhase::Pending);
    let (_, _, fwd2) = b.pending_request().expect("forward second");
    assert_eq!(fwd2.url, "https://example.com/next");
}
#[test]
fn dom_adjacent_fragment_events_storage_json_and_timer_fixture() {
    let mut rt = runtime("<body><div id='host'><b id='anchor'>A</b></div><a id='link' href='/next'>go</a></body>");
    let errors = rt.run_scripts(&[Script::inline(r#"
      const host=document.getElementById('host');
      host.firstElementChild.insertAdjacentHTML('afterend','<i class="made">B</i>');
      const frag=document.createDocumentFragment(); const c=document.createElement('u'); c.textContent='C'; frag.appendChild(c); host.appendChild(frag);
      const link=document.getElementById('link'); link.addEventListener('click', e=>e.preventDefault());
      localStorage.setItem('x','y'); host.dataset.ready='yes';
      const data=JSON.parse(JSON.stringify({v:[1,2,3].map(x=>x*2).join(',')}));
      setTimeout(()=>{host.setAttribute('data-done',data.v+localStorage.getItem('x'));},10);
    "#)]);
    assert!(errors.is_empty(), "{:?}", errors);
    let host=find_element_id(rt.document(),"host");
    assert_eq!(element_children(rt.document(),host).len(),3);
    assert_eq!(rt.document().text_content(host),"ABC");
    let link=find_element_id(rt.document(),"link");
    rt.dispatch_click(link);
    assert!(rt.event_prevented());
    rt.advance_time(10);
    assert_eq!(rt.document().attr(host,"data-done"),Some("2,4,6y"));
    assert_eq!(rt.document().attr(host,"data-ready"),Some("yes"));
}

#[test]
fn flex_and_grid_place_children_in_columns() {
    let doc=html::parse("<style>.row{display:flex;gap:8px}.grid{display:grid;grid-template-columns:1fr 1fr;gap:4px}.card{height:20px}</style><body><div class='row'><div class='card'>A</div><div class='card'>B</div></div><div class='grid'><div class='card'>C</div><div class='card'>D</div></div></body>");
    let layout=layout::Layout::build_document(&doc,&[],400);
    let nodes:Vec<usize>=doc.nodes.iter().enumerate().filter(|(_,n)|n.is_element&&n.attrs.iter().any(|(k,v)|k=="class"&&v=="card")).map(|(i,_)|i).collect();
    let a=layout.node_rect(nodes[0]).unwrap(); let b=layout.node_rect(nodes[1]).unwrap();
    assert!(b.0>a.0, "flex children should share a row: {a:?} {b:?}");
    let c=layout.node_rect(nodes[2]).unwrap(); let d=layout.node_rect(nodes[3]).unwrap();
    assert!(d.0>c.0, "grid columns should be side by side: {c:?} {d:?}");
}

#[test]
fn event_propagation_accessors_and_timer_intervals() {
    let mut rt=runtime("<body><div id='p'><button id='b'>go</button></div></body>");
    let errors=rt.run_scripts(&[Script::inline(r#"
      let trace=''; const p=document.getElementById('p'), b=document.getElementById('b');
      p.addEventListener('click',()=>{trace+='p';p.setAttribute('data-bubble',trace)});
      b.addEventListener('click',e=>{trace+='b';e.stopPropagation();},{once:true});
      const o={get value(){return this._value||0},set value(v){this._value=v}}; o.value=9;
      Object.defineProperty(o,'double',{get(){return this.value*2}});
      setInterval(()=>{trace+=String(o.double);b.setAttribute('data-ticked',trace);},5);
      window.onload=()=>{trace+='L'};
      b.setAttribute('data-result',String(o.value)+':'+o.double);
    "#)]);
    assert!(errors.is_empty(),"{:?}",errors);
    let b=find_element_id(rt.document(),"b");
    assert_eq!(rt.document().attr(b,"data-result"),Some("9:18"));
    rt.dispatch_click(b); rt.dispatch_click(b);
    assert_eq!(rt.document().attr(find_element_id(rt.document(),"p"),"data-bubble"),Some("Lbp"));
    rt.advance_time(5);
    assert_eq!(rt.document().attr(b,"data-ticked"),Some("Lbp18"));
}
