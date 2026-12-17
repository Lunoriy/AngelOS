//! Host tests for browser B3 part 2: JavaScript subset, interpreter budgets,
//! DOM bridge, events and re-layout.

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

use js::{Runtime, Script};
use layout::{BoxKind, Layout, LayoutBox};

const FIXTURE_HTML: &str = include_str!("assets/b3_js_fixture.html");
const FIXTURE_JS: &str = include_str!("assets/b3_js_app.js");
const FIXTURE_P3_HTML: &str = include_str!("assets/b3_p3_fixture.html");
const FIXTURE_P3_JS: &str = include_str!("assets/b3_p3_app.js");
const FIXTURE_B4_HTML: &str = include_str!("assets/b4_fixture.html");
const FIXTURE_B4_JS: &str = include_str!("assets/b4_app.js");
const FIXTURE_B4_DATA: &str = include_str!("assets/b4_data.json");

fn runtime(html_text: &str) -> Runtime {
    Runtime::new(html::parse(html_text), "https://example.com/index.html")
}

fn find_element_id(doc: &html::Document, id: &str) -> usize {
    doc.nodes
        .iter()
        .enumerate()
        .find(|(index, node)| node.is_element && doc.attr(*index, "id") == Some(id))
        .map(|(index, _)| index)
        .expect("element id exists")
}

fn find_box<'a, F: Fn(&LayoutBox) -> bool>(b: &'a LayoutBox, predicate: &F) -> Option<&'a LayoutBox> {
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

fn enter(b: &mut local::Browser, s: &str) {
    b.key(12, false);
    for byte in s.bytes() {
        b.key(byte, false);
    }
    b.key(13, false);
}

#[test]
fn classes_new_prototype_objects_arrays_and_strings() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        class Point {
          constructor(x, y) { this.x = x; this.y = y; }
          sum() { return this.x + this.y; }
          move(dx) { this.x += dx; return this; }
        }
        var p = new Point(2, 3);
        var before = p.sum();
        p.move(4);
        var after = p.sum();
        class Counter { constructor(start) { this.n = start || 0; } inc() { this.n++; return this.n; } }
        var c = new Counter(5);
        var count = c.inc() + c.inc();
        function Legacy(v) { this.v = v; }
        Legacy.prototype.double = function() { return this.v * 2; };
        var legacy = new Legacy(7);
        var o = {a: 1, b: 2};
        var keys = Object.keys(o);
        var vals = Object.values(o);
        var entries = Object.entries(o);
        var mapped = [1, 2, 3, 4].map(function(x) { return x * x; });
        var filtered = [1, 2, 3, 4, 5].filter(function(x) { return x % 2 === 0; });
        var joined = [1, 2].concat([3, 4], 5);
        var sp = [1, 2, 3, 4];
        var removed = sp.splice(1, 2, 9, 8);
        var replaced = 'hello world'.replace('world', 'there');
        var methodObj = { base: 10, add(n) { return this.base + n; } };
        console.log(before, after, count, legacy.double(), keys.join(','), vals.join(','),
          entries.length, entries[1][0], mapped.join(','), filtered.join(','), joined.join(','),
          sp.join(','), removed.join(','), replaced, methodObj.add(5));
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = rt.take_logs();
    assert_eq!(
        logs.last().map(String::as_str),
        Some("5 9 13 14 a,b 1,2 2 b 1,4,9,16 2,4 1,2,3,4,5 1,9,8,4 2,3 hello there 15")
    );
}

#[test]
fn switch_try_catch_throw_and_error_isolation() {
    let mut rt = runtime("<body><p id='keep'>keep</p></body>");
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        var sw = '';
        switch (2) {
          case 1: sw = 'one'; break;
          case 2: sw += 'two';
          case 3: sw += 'three'; break;
          default: sw = 'other';
        }
        var fallback = '';
        switch ('none') { case 'a': fallback = 'a'; break; default: fallback = 'default'; }
        var caught = '';
        try { throw new Error('boom'); } catch (e) { caught = e.message; }
        var handled = '';
        try { document.getElementById('missing').textContent = 'x'; } catch (err) { handled = err.message.indexOf('TypeError') >= 0 ? 'handled' : 'wrong'; }
        var noCatch = '';
        try { var ok = 1 + 1; noCatch = 'ok'; } catch (e) { noCatch = 'bad'; }
        console.log(sw, fallback, caught, handled, noCatch);
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(
        rt.take_logs().last().map(String::as_str),
        Some("twothree default boom handled ok")
    );

    let errors = rt.run_scripts(&[Script::inline("throw new Error('unhandled');")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("unhandled"), "{:?}", errors[0]);
    let layout = Layout::build_document(rt.document(), &[], 320);
    assert!(layout.find_text("keep"));
}

#[test]
fn dom_attribute_selectors_classlist_viewport_and_location() {
    let mut rt = runtime(
        "<body><section data-role='main'><p class='item active' data-id='7'>One</p><span class='item'>Two</span></section><div data-eid='b'>B</div></body>",
    );
    rt.set_viewport(320, 480);
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        var main = document.querySelector('section[data-role="main"] .item.active');
        var combo = document.querySelectorAll('section[data-role="main"] .item, [data-eid="b"]');
        var before = main.getAttribute('data-id');
        main.setAttribute('data-id', '9');
        var cl = main.classList;
        cl.add('hot');
        cl.remove('active');
        var had = cl.contains('hot');
        var toggled = cl.toggle('hot');
        var hotCount = document.querySelectorAll('.item.hot').length;
        var span = document.querySelector('[data-role="main"] > span');
        console.log(document.body.tagName, main.tagName, combo.length, before,
          main.getAttribute('data-id'), had, toggled, hotCount, span.textContent,
          window.innerWidth, innerHeight, location.href, cl.length, main.className);
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(
        rt.take_logs().last().map(String::as_str),
        Some("BODY P 3 7 9 true false 0 Two 320 480 https://example.com/index.html 1 item")
    );
}

#[test]
fn lexer_and_parser_basics() {
    let tokens = js::lexer::tokenize("var x = 1 + 2.5; // hi\n'ok' !== \"no\" /* c */ 0x10").expect("lex");
    assert!(tokens.len() > 5);
    assert!(js::lexer::tokenize("'unterminated").is_err());
    assert!(js::lexer::tokenize("/* open").is_err());
    assert!(js::lexer::tokenize("@").is_err());
    let escaped = js::lexer::tokenize("'a\\n\\t\\x41\\u0042\\\\'").expect("escape lex");
    assert!(format!("{:?}", escaped).contains("a\\n\\tAB\\\\"));
    let statements = js::parser::parse("var a = 1, b = 2; let c = a + b * 3; const d = [1, 2];")
        .expect("parse");
    assert_eq!(statements.len(), 3);
    let statements = js::parser::parse(
        "if (x > 2) { x += 1; } else x--; while (x) { break; } for (var i = 0; i < 3; i++) continue;",
    )
    .expect("parse control");
    assert_eq!(statements.len(), 3);
    assert!(js::parser::parse("var = ;").is_err());
    assert!(js::parser::parse("if (1 { }").is_err());
    assert!(js::parser::parse("function (").is_err());
    // Deep nesting is rejected with a clear syntax error instead of overflowing.
    let deep = "[".repeat(200);
    assert!(js::parser::parse(&deep).is_err());
}

#[test]
fn interpreter_values_builtins_and_closures() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        var a = 7; var b = 3;
        var sum = a + b; var div = a / 2; var mod = a % b;
        var added = 'x' + a;
        var cmp = (a > b) && (b !== 2) && !(a === '7');
        var tern = a > 5 ? 'big' : 'small';
        var arr = [1, 2, 3]; arr.push(4); var joined = arr.join('-');
        var obj = {n: 2}; obj.n *= 5;
        var i = 0; var acc = 0;
        while (i < 10) { i++; if (i === 3) continue; if (i === 6) break; acc += i; }
        for (var j = 0; j < 3; j++) { acc += j; }
        function add(x, y) { return x + y; }
        var mul = function(x) { return x * 3; };
        function makeAdder(base) { return function(n) { return base + n; }; }
        var addTen = makeAdder(10);
        var math = Math.max(1, 9, 4) + Math.min(2, 1) + Math.floor(3.7) + Math.ceil(1.2) + Math.round(2.5) + Math.abs(-4) + Math.sqrt(9) + Math.pow(2, 5);
        var str = '  Hello World  '.trim().toLowerCase().slice(0, 7).indexOf('o');
        var parsed = JSON.parse('{"a":[1,true,null]}');
        console.log(sum, div, mod, added, cmp, tern, joined, obj.n, acc, add(2, 3), mul(4), addTen(5), math, str, JSON.stringify(parsed));
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = rt.take_logs();
    assert_eq!(
        logs.last().map(String::as_str),
        Some("10 3.5 1 x7 true big 1-2-3-4 10 15 5 12 15 57 4 {\"a\":[1,true,null]}")
    );
}

#[test]
fn script_order_external_source_and_errors() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[
        Script::inline("var x = 1;"),
        Script::external("https://example.com/app.js", "x += 2; console.log(typeof x, parseInt('12px') + parseFloat('2.5'));"),
        Script::inline("console.log(x);"),
    ]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = rt.take_logs();
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0], "number 14.5");
    assert_eq!(logs[1], "3");

    let mut rt = runtime("<body><p id='keep'>keep</p></body>");
    let errors = rt.run_scripts(&[Script::inline("var broken = ;")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("syntax error"), "{:?}", errors[0]);
    let layout = Layout::build_document(rt.document(), &[], 320);
    assert!(layout.find_text("keep"));
}

#[test]
fn step_limit_and_depth_limit() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline("while (true) {}")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("step limit"), "{:?}", errors[0]);
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline("for (;;) {}")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("step limit"), "{:?}", errors[0]);
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline("function f() { return f(); } f();")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("depth limit"), "{:?}", errors[0]);
}

#[test]
fn dom_bridge_mutates_and_reads() {
    let mut rt = runtime(
        "<html><body><article id='app'><p class='msg'>old</p></article></body></html>",
    );
    let errors = rt.run_scripts(&[Script::inline(
        "var app = document.getElementById('app'); var p = document.querySelector('.msg'); p.textContent = 'hello'; p.style.color = '#ff0000'; p.style.backgroundColor = '#eeeeee'; var b = document.createElement('button'); b.id = 'go'; b.textContent = 'Go'; b.style.background = '#00ff00'; app.appendChild(b); var all = document.querySelectorAll('p, button'); console.log(all.length, all[1].id, p.innerHTML, p.style.color, document.body.textContent.indexOf('hello'));",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = rt.take_logs();
    assert_eq!(logs.last().map(String::as_str), Some("2 go hello #ff0000 0"));
    let b = find_element_id(rt.document(), "go");
    let style = rt.document().attr(b, "style").unwrap();
    assert!(style.contains("background"));
    let app = find_element_id(rt.document(), "app");
    assert!(rt.document().text_content(app).contains("helloGo"));
    assert_eq!(rt.document().attr(b, "id"), Some("go"));
}

#[test]
fn dom_errors_are_reported_not_panics() {
    let mut rt = runtime("<body><div id='box'><span>a</span></div></body>");
    let errors = rt.run_scripts(&[Script::inline(
        "var box = document.getElementById('box'); box.appendChild(box);",
    )]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("appendChild"), "{:?}", errors[0]);
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline("document.getElementById('none').textContent = 'x';")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("TypeError"), "{:?}", errors[0]);
    let mut rt = runtime("<body><p id='only'>ok</p></body>");
    let errors = rt.run_scripts(&[Script::inline(
        "var p = document.getElementById('only'); var b = document.createElement('b'); p.removeChild(b);",
    )]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("removeChild"), "{:?}", errors[0]);
    let errors = rt.run_scripts(&[Script::inline("JSON.parse('{bad}');")]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("JSON.parse"), "{:?}", errors[0]);
}

#[test]
fn events_location_and_timers() {
    let mut rt = runtime(
        "<body><button id='b' onclick=\"count = count + 1; document.getElementById('out').textContent = count;\">+</button><span id='out'>0</span></body>",
    );
    let errors = rt.run_scripts(&[Script::inline(
        "var count = 0; var old = window.location.href; window.location = 'https://evil.test/'; window.location.href = 'https://evil.test/'; setTimeout(function() { document.getElementById('out').setAttribute('data-later', 'yes'); }, 0); console.log(old === window.location.href, location.protocol);",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.take_logs().last().map(String::as_str), Some("true https:"));
    let button = find_element_id(rt.document(), "b");
    let out = find_element_id(rt.document(), "out");
    assert_eq!(rt.click_target(button), Some(button));
    assert_eq!(rt.document().attr(out, "data-later"), Some("yes"));
    let errors = rt.dispatch_click(button);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.document().text_content(out), "1");
    let _ = rt.dispatch_click(button);
    assert_eq!(rt.document().text_content(out), "2");
}

#[test]
fn onclick_property_handler_and_clear_timer() {
    let mut rt = runtime("<body><button id='b'>0</button><div id='out'>0</div></body>");
    let errors = rt.run_scripts(&[Script::inline(
        "var n = 0; var b = document.getElementById('b'); var out = document.getElementById('out'); b.onclick = function() { n++; b.textContent = String(n); out.textContent = b.textContent; }; var order = ''; setTimeout(function() { order += 'a'; }, 0); var id = setTimeout(function() { order += 'b'; }, 0); clearTimeout(id); setTimeout(function(extra) { order += extra; out.setAttribute('data-order', order); }, 0, 'c');",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let button = find_element_id(rt.document(), "b");
    let out = find_element_id(rt.document(), "out");
    assert_eq!(rt.document().attr(out, "data-order"), Some("ac"));
    assert_eq!(rt.click_target(button), Some(button));
    let errors = rt.dispatch_click(button);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.document().text_content(out), "1");
    let errors = rt.dispatch_click(button);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.document().text_content(out), "2");
}

#[test]
fn inner_html_document_write_and_remove() {
    let mut rt = runtime("<body><div id='box'>a</div></body>");
    let errors = rt.run_scripts(&[Script::inline(
        "var box = document.getElementById('box'); box.innerHTML = '<b>bold</b> tail'; var b = box.firstElementChild; box.removeChild(b); document.write('<p id=\"w\">written</p>'); console.log(box.textContent, box.innerHTML, document.getElementById('w').textContent);",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.take_logs().last().map(String::as_str), Some(" tail  tail written"));
}

#[test]
fn dom_style_and_inner_html_rerender_layout() {
    let mut rt = runtime(
        "<html><head><style>p { color: #222222; }</style></head><body><p id='p'>before</p></body></html>",
    );
    let before = Layout::build_document(rt.document(), &[], 320);
    assert!(before.find_text("before"));
    let errors = rt.run_scripts(&[Script::inline(
        "var p = document.getElementById('p'); p.textContent = 'after'; p.style.color = '#cc0000'; p.style.backgroundColor = '#00ff00'; var h = document.createElement('h2'); h.textContent = 'Added'; document.body.appendChild(h);",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let after = Layout::build_document(rt.document(), &[], 320);
    assert!(after.find_text("after"));
    assert!(after.find_text("Added"));
    assert!(!after.find_text("before"));
    let p = find_element_id(rt.document(), "p");
    let block = find_box(&after.root, &|b| b.node == Some(p) && b.style.background.is_some())
        .expect("styled p box");
    assert_eq!(block.style.color, 0xffcc_0000);
    assert_eq!(block.style.background, Some(0xff00_ff00));
    let text_box = find_box(&after.root, &|b| {
        matches!(&b.kind, BoxKind::Text { text, .. } if text == "after")
    })
    .expect("new text box");
    assert_eq!(text_box.style.color, 0xffcc_0000);
}

#[test]
fn local_fixture_page_script_updates_dom() {
    let document = html::parse(FIXTURE_HTML);
    let mut runtime = Runtime::new(document, "https://10.0.2.2:8443/js.html");
    let inline = runtime
        .document()
        .nodes
        .iter()
        .enumerate()
        .find(|(index, node)| {
            node.is_element && node.tag == "script" && runtime.document().attr(*index, "src").is_none()
        })
        .map(|(index, _)| runtime.document().text_content(index))
        .expect("inline script in fixture");
    let errors = runtime.run_scripts(&[
        Script::inline(inline),
        Script::external("b3_js_app.js", FIXTURE_JS),
    ]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = runtime.take_logs();
    assert!(logs.iter().any(|line| line == "inline ready"), "{:?}", logs);
    assert!(logs.iter().any(|line| line == "external script loaded"), "{:?}", logs);
    let before = Layout::build_document(runtime.document(), &[], 640);
    assert!(before.find_text("Count: 0"));
    let button = find_element_id(runtime.document(), "inc");
    assert_eq!(runtime.click_target(button), Some(button));
    let errors = runtime.dispatch_click(button);
    assert!(errors.is_empty(), "{:?}", errors);
    let after = Layout::build_document(runtime.document(), &[], 640);
    assert!(after.find_text("Count: 1"));
    assert!(after.find_text("Updated by timer to 1"));
    let card = find_element_id(runtime.document(), "card");
    assert_eq!(runtime.document().attr(card, "class"), Some("card hot"));
    let block = find_box(&after.root, &|b| b.node == Some(card) && b.style.background.is_some())
        .expect("hot card background");
    assert_eq!(block.style.background, Some(0xffff_e9c7));
    let counter = find_element_id(runtime.document(), "counter");
    let counter_box = find_box(&after.root, &|b| b.node == Some(counter) && b.style.color == 0xffa0_2020)
        .expect("recolored counter");
    assert_eq!(counter_box.style.color, 0xffa0_2020);
}

#[test]
fn local_p3_fixture_uses_class_selectors_and_errors_caught() {
    let document = html::parse(FIXTURE_P3_HTML);
    let mut runtime = Runtime::new(document, "https://10.0.2.2:8443/b3_p3_fixture.html");
    runtime.set_viewport(640, 600);
    let inline = runtime
        .document()
        .nodes
        .iter()
        .enumerate()
        .find(|(index, node)| {
            node.is_element && node.tag == "script" && runtime.document().attr(*index, "src").is_none()
        })
        .map(|(index, _)| runtime.document().text_content(index))
        .expect("inline script in p3 fixture");
    let errors = runtime.run_scripts(&[
        Script::inline(inline),
        Script::external("b3_p3_app.js", FIXTURE_P3_JS),
    ]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = runtime.take_logs();
    assert!(logs.iter().any(|line| line == "b3p3 inline ready"), "{:?}", logs);
    assert!(logs.iter().any(|line| line == "b3p3 external ready"), "{:?}", logs);
    let counter = find_element_id(runtime.document(), "counter");
    let summary = find_element_id(runtime.document(), "summary");
    let status = find_element_id(runtime.document(), "status");
    let card = find_element_id(runtime.document(), "card");
    assert_eq!(runtime.document().text_content(counter), "Count: 0");
    assert_eq!(
        runtime.document().text_content(summary),
        "selector | caught-by-try | 640x600"
    );
    assert_eq!(runtime.document().attr(summary, "data-tags"), Some("tls+js"));
    assert_eq!(
        runtime.document().text_content(status),
        "P-384 TLS OK | /b3_p3_fixture.html"
    );
    assert_eq!(runtime.document().attr(card, "class"), Some("card active"));
    let button = find_element_id(runtime.document(), "inc");
    assert_eq!(runtime.click_target(button), Some(button));
    let errors = runtime.dispatch_click(button);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(runtime.document().text_content(counter), "Count: 1");
    let card_class = runtime.document().attr(card, "class").unwrap_or("");
    assert!(card_class.contains("hot"), "{}", card_class);
    assert!(card_class.contains("clicked"), "{}", card_class);
    assert_eq!(
        runtime.document().text_content(status),
        "P-384 TLS OK | 10.0.2.2:8443 | 1"
    );
}

#[test]
fn browser_click_and_enter_rerender_and_timers() {
    let mut b = local::Browser::new();
    enter(&mut b, "https://example.com/js-test");
    let (index, generation, _request) = b.pending_request().expect("pending request");
    let page = "<html><body><h1 id='title'>Count 0</h1><button id='btn' onclick=\"count += 1; var t = document.getElementById('title'); t.textContent = 'Count ' + count; t.style.color = '#008800';\">Add</button><script>var count = 0;</script></body></html>";
    let scripts = vec![
        Script::inline("var count = 0; console.log('boot');"),
        Script::external(
            "https://example.com/app.js",
            "setTimeout(function() { document.getElementById('title').setAttribute('data-ready', '1'); }, 0);",
        ),
    ];
    b.finish_page_with_scripts(
        index,
        generation,
        String::from("JS Test"),
        b"JS Test\n".to_vec(),
        Some(page.to_string()),
        Vec::new(),
        320,
        scripts,
    );
    let logs = b.take_js_log();
    assert!(logs.iter().any(|line| line == "boot"), "{:?}", logs);
    {
        let tab = b.current();
        assert_eq!(tab.remote_phase, local::RemotePhase::Ready);
        assert!(tab.remote_script_error.is_empty(), "{}", tab.remote_script_error);
        let layout = tab.remote_layout.as_ref().expect("layout");
        assert!(layout.find_text("Count 0"));
    }
    let title = {
        let tab = b.current();
        let runtime = tab.remote_runtime.as_ref().unwrap();
        let title = find_element_id(runtime.document(), "title");
        assert_eq!(runtime.document().attr(title, "data-ready"), Some("1"));
        let layout = tab.remote_layout.as_ref().unwrap();
        let (x, y, w, h) = layout.node_rect(title).expect("title rect");
        let _ = (x, y, w, h);
        title
    };
    let button = {
        let tab = b.current();
        let runtime = tab.remote_runtime.as_ref().unwrap();
        find_element_id(runtime.document(), "btn")
    };
    let (bx, by, bw, bh) = {
        let tab = b.current();
        let layout = tab.remote_layout.as_ref().unwrap();
        layout.node_rect(button).expect("button rect")
    };
    let click_x = bx + bw / 2;
    let click_y = 104 + by + bh / 2;
    assert!(b.click(320, 480, click_x, click_y));
    {
        let tab = b.current();
        assert_eq!(tab.focus_node, Some(button));
        assert!(tab.remote_script_error.is_empty(), "{}", tab.remote_script_error);
        let layout = tab.remote_layout.as_ref().expect("layout");
        assert!(layout.find_text("Count 1"));
        let block = find_box(&layout.root, &|b| b.node == Some(title) && b.style.color == 0xff00_8800)
            .expect("recolored heading");
        assert_eq!(block.style.color, 0xff00_8800);
    }
    assert!(b.key(13, false));
    {
        let tab = b.current();
        let layout = tab.remote_layout.as_ref().expect("layout");
        assert!(layout.find_text("Count 2"));
    }
}

#[test]
fn browser_script_step_limit_is_shown_and_stays_alive() {
    let mut b = local::Browser::new();
    enter(&mut b, "https://example.com/loop");
    let (index, generation, _request) = b.pending_request().expect("pending request");
    let page = "<body><button id='bad' onclick=\"while (true) {}\">Loop</button><p id='safe'>safe</p></body>";
    b.finish_page_with_scripts(
        index,
        generation,
        String::from("Loop"),
        b"Loop\n".to_vec(),
        Some(page.to_string()),
        Vec::new(),
        320,
        Vec::new(),
    );
    let button = {
        let tab = b.current();
        let runtime = tab.remote_runtime.as_ref().unwrap();
        find_element_id(runtime.document(), "bad")
    };
    let (bx, by, bw, bh) = {
        let tab = b.current();
        let layout = tab.remote_layout.as_ref().unwrap();
        layout.node_rect(button).expect("button rect")
    };
    assert!(b.click(320, 480, bx + bw / 2, 104 + by + bh / 2));
    let logs = b.take_js_log();
    assert!(logs.iter().any(|line| line.contains("ERROR:") && line.contains("step limit")), "{:?}", logs);
    let tab = b.current();
    assert!(tab.remote_script_error.contains("step limit"), "{}", tab.remote_script_error);
    let layout = tab.remote_layout.as_ref().expect("layout still alive");
    assert!(layout.find_text("Loop"));
    assert!(layout.find_text("safe"));
}

#[test]
fn local_b4_fixture_uses_classes_templates_fetch_regex_and_input() {
    let document = html::parse(FIXTURE_B4_HTML);
    let mut runtime = Runtime::new(document, "https://10.0.2.2:8443/b4_fixture.html");
    runtime.set_viewport(640, 600);
    runtime.add_fetch_resource(
        "https://10.0.2.2:8443/b4_data.json",
        FIXTURE_B4_DATA,
        200,
    );
    let errors = runtime.run_scripts(&[Script::external("b4_app.js", FIXTURE_B4_JS)]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = runtime.take_logs();
    assert!(logs.iter().any(|line| line == "b4 fetch ready 5"), "{:?}", logs);
    let headline = find_element_id(runtime.document(), "headline");
    let status = find_element_id(runtime.document(), "status");
    let list = find_element_id(runtime.document(), "list");
    let needle = find_element_id(runtime.document(), "needle");
    let card = find_element_id(runtime.document(), "card");
    assert_eq!(runtime.document().text_content(headline), "Fetched: AngelOS B4");
    assert_eq!(runtime.document().text_content(status), "5 items loaded | showing 5");
    let all_text = runtime.document().text_content(list);
    assert!(all_text.contains("1. Template literals"), "{}", all_text);
    assert!(all_text.contains("5. Input events"), "{}", all_text);
    assert_eq!(runtime.document().attr(status, "class"), Some("ok"));

    for ch in b"reg" {
        let errors = runtime.press_key(needle, *ch, false);
        assert!(errors.is_empty(), "{:?}", errors);
    }
    assert_eq!(runtime.document().attr(needle, "value"), Some("reg"));
    assert_eq!(runtime.document().text_content(status), "5 items loaded | showing 1");
    let filtered = runtime.document().text_content(list);
    assert!(filtered.contains("1. Regex filter"), "{}", filtered);
    assert!(!filtered.contains("Template literals"), "{}", filtered);
    let logs = runtime.take_logs();
    assert!(logs.iter().any(|line| line == "b4 input reg"), "{:?}", logs);
    assert!(logs.iter().any(|line| line == "b4 key r"), "{:?}", logs);

    for ch in b"xyz" {
        let errors = runtime.press_key(needle, *ch, false);
        assert!(errors.is_empty(), "{:?}", errors);
    }
    assert_eq!(runtime.document().text_content(status), "5 items loaded | showing 0");
    assert_eq!(runtime.document().attr(status, "class"), Some(""));

    let layout = Layout::build_document(runtime.document(), &[], 640);
    let card_box = find_box(&layout.root, &|b| b.node == Some(card) && b.style.background.is_some())
        .expect("card box");
    assert_eq!(card_box.style.background, Some(0xffff_ffff));
    assert!(card_box.w > 0 && card_box.w < 640, "card width {}", card_box.w);
    let title = find_element_id(runtime.document(), "title");
    let title_box = find_box(&layout.root, &|b| b.node == Some(title) && b.style.font_size == 28)
        .expect("title font size 28");
    assert_eq!(title_box.style.font_size, 28);
}
