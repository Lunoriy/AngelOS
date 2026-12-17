//! Host tests for browser B4 part 1: modern JavaScript syntax, regex,
//! Promise/fetch/async-await, DOM events and form input.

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

fn element_children(doc: &html::Document, node: usize) -> Vec<usize> {
    doc.nodes[node]
        .children
        .iter()
        .copied()
        .filter(|child| doc.nodes[*child].is_element)
        .collect()
}

fn enter(b: &mut local::Browser, s: &str) {
    b.key(12, false);
    for byte in s.bytes() {
        b.key(byte, false);
    }
    b.key(13, false);
}

#[test]
fn modern_syntax_templates_arrows_spread_forof_and_finally() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        const name = "Angel";
        const tmpl = `Hello ${name}! ${1 + 2}`;
        const obj = { a: 1, b: 2 };
        const arr = [1, 2, 3];
        const more = [0, ...arr, 4];
        function sum(first = 10, ...rest) {
          let total = first;
          for (const n of rest) { total += n; }
          return total;
        }
        const arrow = (x, y = 2) => x * y;
        const sq = x => x * x;
        const missing = null;
        const opt = missing?.value ?? 'fallback';
        const present = { v: 5 };
        const opt2 = present?.v ?? 0;
        let finallyLog = '';
        function tryFinally() {
          try { return 'ok'; } finally { finallyLog += 'fin'; }
        }
        const tf = tryFinally();
        let block = 'outer';
        { let block = 'inner'; }
        const spreadCall = sum(...[1, 2, 3]);
        const spreadDefault = sum();
        const restCall = sum(5, ...arr);
        const forOf = [];
        for (let x of arr) { forOf.push(x * 2); }
        let nested = '';
        for (const ch of 'ab') { nested += ch + '-'; }
        console.log(tmpl, more.join('-'), arrow(5), sq(4), opt, opt2, tf, finallyLog, block,
                    spreadCall, spreadDefault, restCall, forOf.join(','), nested,
                    typeof obj, obj?.missing ?? 'none');
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(
        rt.take_logs().last().map(String::as_str),
        Some("Hello Angel! 3 0-1-2-3-4 10 16 fallback 5 ok fin outer 6 10 11 2,4,6 a-b- object none")
    );
}

#[test]
fn classes_extends_super_static_fields_instanceof() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        class Animal {
          static kind = 'animal';
          static total = 0;
          static describe() { return 'kind:' + this.kind; }
          constructor(name) { this.name = name; Animal.total++; }
          speak() { return `${this.name} makes a sound`; }
        }
        class Dog extends Animal {
          static kind = 'dog';
          constructor(name, breed) { super(name); this.breed = breed; }
          speak() { return `${super.speak()} (${this.breed})`; }
          arrowSpeak() { return (() => `${this.name} barks`)(); }
        }
        const dog = new Dog('Rex', 'lab');
        const base = new Animal('Cat');
        console.log(
          dog.speak(),
          dog.arrowSpeak(),
          dog.name,
          dog instanceof Dog,
          dog instanceof Animal,
          base instanceof Dog,
          base instanceof Animal,
          dog instanceof Object,
          Animal.kind,
          Dog.kind,
          Animal.describe(),
          Dog.describe(),
          Animal.total,
          dog.constructor === Dog
        );
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(
        rt.take_logs().last().map(String::as_str),
        Some("Rex makes a sound (lab) Rex barks Rex true true false true true animal dog kind:animal kind:dog 2 true")
    );
}

#[test]
fn regex_engine_and_string_methods() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        const rx = /(\w+)-(\d+)/;
        const text = 'item-42';
        const test1 = rx.test(text);
        const m = text.match(rx);
        const rep = 'a1 b2 c3'.replace(/\d/g, '#');
        const rep2 = '2026-12-17'.replace(/(\d+)-(\d+)-(\d+)/, '$3/$2/$1');
        const anchors = /^https?:\/\//.test('https://x');
        const alt = /cat|dog/.test('hotdog');
        const cls = /[a-c]+/.test('xxabc');
        const neg = /[^0-9]+/.test('123abc');
        const dot = /a.c/.test('abc');
        const quant = /ab*c/.test('ac') && /ab+c/.test('abbc') && /colou?r/.test('color');
        const casei = /WORLD/i.test('hello world');
        const search = 'hello world'.search(/world/);
        const split = 'a,b;c'.split(/[,;]/).join('|');
        const m3 = 'x1y22z333'.match(/\d+/g).join(',');
        const empty = 'abc'.match(/z/);
        const dollar = 'price 5'.replace(/(\d)/, '$$$1');
        const re2 = new RegExp('a+', 'i');
        const constructed = re2.test('BAAA');
        console.log(test1, m[0], m[1], m[2], rep, rep2, anchors, alt, cls, neg, dot,
                    quant, casei, search, split, m3, empty, dollar, constructed, re2.source, re2.flags);
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(
        rt.take_logs().last().map(String::as_str),
        Some("true item-42 item 42 a# b# c# 17/12/2026 true true true true true true true 6 a|b|c 1,22,333 null price $5 true a+ i")
    );
}

#[test]
fn promise_async_await_fetch_and_dom_update() {
    let mut rt = runtime("<body><ul id='list'></ul><p id='summary'>waiting</p></body>");
    rt.add_fetch_resource(
        "https://example.com/api/data.json",
        r#"{"title":"Angel","items":[1,2,3]}"#,
        200,
    );
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        const log = [];
        fetch('/api/data.json')
          .then(res => {
            if (!res.ok || res.status !== 200) { throw new Error('bad status'); }
            return res.json();
          })
          .then(data => {
            log.push(`loaded ${data.title} ${data.items.length}`);
            const ul = document.getElementById('list');
            data.items.forEach(n => {
              const li = document.createElement('li');
              li.textContent = `Item ${n}`;
              ul.appendChild(li);
            });
            document.getElementById('summary').textContent = `Loaded ${data.items.length} items`;
          })
          .catch(err => log.push('err ' + err.message));

        new Promise((resolve, reject) => { resolve('first'); })
          .then(v => { log.push(v); return v + '-next'; })
          .then(v => log.push(v));

        new Promise((resolve, reject) => { reject('bad'); })
          .then(v => log.push('never'))
          .catch(e => log.push('caught ' + e));

        async function loadCount() {
          const res = await fetch('data:application/json,{"count":7}');
          const data = await res.json();
          log.push('await ' + data.count);
          return data.count * 2;
        }
        loadCount().then(v => log.push('double ' + v));

        async function failAwait() {
          try {
            await Promise.reject('nope');
          } catch (e) {
            log.push('aw ' + e.message);
          }
        }
        failAwait();

        Promise.all([
          Promise.resolve(1),
          2,
          fetch('data:application/json,{"x":3}').then(r => r.json()).then(d => d.x),
        ]).then(vals => log.push('all ' + vals.join(',')));
        console.log(log.length);
        window.__log = log;
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let logs = rt.take_logs();
    assert!(logs.iter().all(|line| !line.starts_with("ERROR:")), "{:?}", logs);
    let script_errors = rt.run_scripts(&[Script::inline(
        "console.log(window.__log.join('|'));",
    )]);
    assert!(script_errors.is_empty(), "{:?}", script_errors);
    let logs = rt.take_logs();
    let joined = logs.last().cloned().unwrap_or_default();
    for expected in [
        "loaded Angel 3",
        "first",
        "first-next",
        "caught bad",
        "await 7",
        "double 14",
        "aw nope",
        "all 1,2,3",
    ] {
        assert!(joined.contains(expected), "missing '{}' in {}", expected, joined);
    }
    let list = find_element_id(rt.document(), "list");
    assert_eq!(element_children(rt.document(), list).len(), 3);
    assert!(rt.document().text_content(list).contains("Item 3"));
    let summary = find_element_id(rt.document(), "summary");
    assert_eq!(rt.document().text_content(summary), "Loaded 3 items");
}

#[test]
fn dom_events_forms_lists_and_inner_html() {
    let html_text = r#"
        <body>
          <form id="f">
            <input id="name" value="">
            <button id="go" type="submit">Add</button>
          </form>
          <ul id="list"></ul>
          <p id="out"></p>
          <div id="box"></div>
        </body>
    "#;
    let mut rt = runtime(html_text);
    let errors = rt.run_scripts(&[Script::inline(
        r#"
        const form = document.getElementById('f');
        const input = document.getElementById('name');
        const list = document.getElementById('list');
        const out = document.getElementById('out');
        const box = document.getElementById('box');
        let keys = '';
        input.addEventListener('keydown', e => { keys += e.key; out.setAttribute('data-keys', keys); });
        input.addEventListener('input', e => { out.textContent = `typing:${input.value}`; });
        form.addEventListener('change', e => { out.setAttribute('data-change', e.target.id); });
        form.addEventListener('submit', e => {
          e.preventDefault();
          const li = document.createElement('li');
          li.textContent = input.value.trim();
          li.className = 'item';
          li.style.color = 'red';
          list.appendChild(li);
          input.value = '';
          out.textContent = `count:${list.children.length}`;
        });
        let clicks = 0;
        list.addEventListener('click', e => {
          if (e.target.tagName === 'LI') {
            clicks++;
            out.setAttribute('data-clicks', String(clicks));
          }
        });
        box.innerHTML = '<span class="inner">hello</span><b>world</b>';
        const found = document.querySelectorAll('.item, .inner');
        out.setAttribute('data-found', String(found.length));
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let input = find_element_id(rt.document(), "name");
    let form = find_element_id(rt.document(), "f");
    let list = find_element_id(rt.document(), "list");
    let out = find_element_id(rt.document(), "out");
    let box_node = find_element_id(rt.document(), "box");

    for ch in b"apple" {
        let errors = rt.press_key(input, *ch, false);
        assert!(errors.is_empty(), "{:?}", errors);
    }
    assert_eq!(rt.document().attr(out, "data-keys"), Some("apple"));
    assert_eq!(rt.document().text_content(out), "typing:apple");

    let errors = rt.press_key(input, 13, false);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(element_children(rt.document(), list).len(), 1);
    let item = element_children(rt.document(), list)[0];
    assert_eq!(rt.document().text_content(item), "apple");
    assert_eq!(rt.document().attr(item, "class"), Some("item"));
    assert!(rt.document().attr(item, "style").unwrap_or("").contains("red"));
    assert_eq!(rt.document().text_content(out), "count:1");
    assert_eq!(rt.document().attr(out, "data-change"), Some("name"));

    let errors = rt.dispatch_click(item);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.document().attr(out, "data-clicks"), Some("1"));

    let errors = rt.press_key(input, b'b', false);
    assert!(errors.is_empty(), "{:?}", errors);
    let errors = rt.press_key(input, 8, false);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.document().attr(input, "value"), Some(""));
    assert_eq!(rt.document().text_content(out), "typing:");

    let errors = rt.run_scripts(&[Script::inline(
        r#"
        const list = document.getElementById('list');
        const out = document.getElementById('out');
        const item = list.children[0];
        list.removeChild(item);
        out.textContent = 'after:' + list.children.length;
        const box = document.getElementById('box');
        box.querySelector('span').style.backgroundColor = '#00ff00';
        out.setAttribute('data-box', box.querySelector('.inner').textContent);
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(element_children(rt.document(), list).len(), 0);
    assert_eq!(rt.document().text_content(out), "after:0");
    assert_eq!(rt.document().attr(out, "data-box"), Some("hello"));
    let span = element_children(rt.document(), box_node)[0];
    assert!(rt.document().attr(span, "style").unwrap_or("").contains("background-color"));
    let _ = form;

    let errors = rt.run_scripts(&[Script::inline(
        r#"
        const input = document.getElementById('name');
        const out = document.getElementById('out');
        let count = 0;
        input.onkeydown = e => { if (e.key === 'Enter') { count++; } };
        input.oninput = e => { out.setAttribute('data-inline', input.value); };
        "#,
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    let errors = rt.press_key(input, b'z', false);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.document().attr(out, "data-inline"), Some("z"));
    let errors = rt.press_key(input, 13, false);
    assert!(errors.is_empty(), "{:?}", errors);
    let errors = rt.run_scripts(&[Script::inline("console.log(count);")]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.take_logs().last().map(String::as_str), Some("1"));
}

#[test]
fn local_browser_key_input_updates_dom_and_layout() {
    let mut b = local::Browser::new();
    enter(&mut b, "https://example.com/form");
    let (index, generation, _request) = b.pending_request().expect("pending request");
    let page = "<body><h1>Form</h1><input id='name'><p id='echo'>empty</p></body>";
    let script = r#"
        const input = document.getElementById('name');
        const echo = document.getElementById('echo');
        input.addEventListener('keydown', e => echo.setAttribute('data-last-key', e.key));
        input.addEventListener('input', e => { echo.textContent = 'Value: ' + input.value; });
        input.addEventListener('change', e => { echo.setAttribute('data-change', 'yes'); });
        console.log('form-ready');
    "#;
    b.finish_page_with_scripts(
        index,
        generation,
        String::from("Form"),
        b"Form\n".to_vec(),
        Some(page.to_string()),
        Vec::new(),
        320,
        vec![Script::inline(script)],
    );
    let logs = b.take_js_log();
    assert!(logs.iter().any(|line| line == "form-ready"), "{:?}", logs);
    {
        let tab = b.current();
        assert_eq!(tab.remote_phase, local::RemotePhase::Ready);
        assert!(tab.remote_script_error.is_empty(), "{}", tab.remote_script_error);
    }
    let input = {
        let tab = b.current();
        let runtime = tab.remote_runtime.as_ref().unwrap();
        find_element_id(runtime.document(), "name")
    };
    b.page_click_node(input);
    assert_eq!(b.current().focus_node, Some(input));
    assert!(b.key(b'h', false));
    assert!(b.key(b'i', false));
    {
        let tab = b.current();
        assert!(tab.remote_script_error.is_empty(), "{}", tab.remote_script_error);
        let runtime = tab.remote_runtime.as_ref().unwrap();
        let echo = find_element_id(runtime.document(), "echo");
        assert_eq!(runtime.document().attr(input, "value"), Some("hi"));
        assert_eq!(runtime.document().text_content(echo), "Value: hi");
        assert_eq!(runtime.document().attr(echo, "data-last-key"), Some("i"));
        let layout = tab.remote_layout.as_ref().expect("layout");
        assert!(layout.find_text("Value: hi"), "layout should show edited text");
    }
    assert!(b.key(8, false));
    {
        let tab = b.current();
        let runtime = tab.remote_runtime.as_ref().unwrap();
        let echo = find_element_id(runtime.document(), "echo");
        assert_eq!(runtime.document().attr(input, "value"), Some("h"));
        assert_eq!(runtime.document().text_content(echo), "Value: h");
    }
    assert!(b.key(13, false));
    {
        let tab = b.current();
        let runtime = tab.remote_runtime.as_ref().unwrap();
        let echo = find_element_id(runtime.document(), "echo");
        assert_eq!(runtime.document().attr(echo, "data-change"), Some("yes"));
    }
}

#[test]
fn regex_errors_and_new_syntax_stay_bounded() {
    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        "try { var r = new RegExp('(', ''); } catch (e) { console.log('regex-error'); }",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.take_logs().last().map(String::as_str), Some("regex-error"));

    let errors = rt.run_scripts(&[Script::inline("var x = /unterminated;")]);
    assert!(!errors.is_empty());
    assert!(errors[0].message.contains("syntax error"), "{:?}", errors);

    let deep = format!("var x = {};", "[".repeat(300) + &"]".repeat(300));
    assert!(js::parser::parse(&deep).is_err());

    let mut rt = runtime("<body></body>");
    let errors = rt.run_scripts(&[Script::inline(
        "class Loop { run(n) { if (n <= 0) return 0; return this.run(n - 1); } } console.log(new Loop().run(6));",
    )]);
    assert!(errors.is_empty(), "{:?}", errors);
    assert_eq!(rt.take_logs().last().map(String::as_str), Some("0"));
    let errors = rt.run_scripts(&[Script::inline(
        "class Loop { run(n) { return this.run(n + 1); } } new Loop().run(0);",
    )]);
    assert!(!errors.is_empty());
    assert!(errors[0].message.contains("depth limit"), "{:?}", errors);
}
