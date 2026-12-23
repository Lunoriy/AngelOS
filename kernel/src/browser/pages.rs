//! The browser's own pages, in the look of the desktop.

use alloc::format;
use alloc::string::String;

const STYLE: &str = "<style>
*{box-sizing:border-box}
html{background:#101010;color:#f2f2f2;font:15px/1.5 sans-serif}
body{margin:0 auto;max-width:860px;padding:32px 24px}
a{color:inherit;text-decoration:none}
h1{font-size:26px;margin:0 0 20px} h2{font-size:13px;color:#8c8c8c;margin:28px 0 10px;font-weight:600}
form{display:flex;gap:8px;margin:0}
input{flex:1;height:46px;border:1px solid #3a3a3a;border-radius:12px;background:#050505;color:#f2f2f2;font:16px sans-serif;padding:0 16px;outline:none}
input:focus{border-color:#f2f2f2}
button,.button{height:46px;border:0;border-radius:12px;background:#f2f2f2;color:#101010;font:600 15px sans-serif;padding:0 22px}
.button{display:inline-flex;align-items:center;height:38px;font-size:14px;margin-right:8px}
.quiet{background:#2c2c2c;color:#f2f2f2}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(190px,1fr));gap:10px}
.card{display:block;background:#1d1d1d;border:1px solid #2b2b2b;border-radius:12px;padding:14px 16px}
.card:hover{background:#2c2c2c}
.card b,.row b{display:block;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;font-weight:600}
.card span,.row span{display:block;color:#8c8c8c;font-size:13px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.row{display:block;padding:9px 14px;border-radius:10px}
.row:hover{background:#242424}
.hero{text-align:center;padding:70px 0 34px}
.hero h1{font-size:40px;letter-spacing:-1px;margin:0 0 26px}
p{color:#b0b0b0;margin:0 0 14px} code,pre{font-family:monospace}
.box{background:#1a1a1a;border:1px solid #2b2b2b;border-radius:14px;padding:26px 28px;margin-top:60px}
</style>";

pub type Entry = (String, String);

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch { '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"), '&' => out.push_str("&amp;"), '"' => out.push_str("&quot;"), _ => out.push(ch) }
    }
    out
}

fn frame(title: &str, body: &str) -> String {
    format!("<!doctype html><html><head><title>{}</title>{}</head><body>{}</body></html>", escape(title), STYLE, body)
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest).trim_start_matches("www.")
}

fn name<'a>(entry: &'a Entry) -> &'a str { if entry.1.is_empty() { host(&entry.0) } else { &entry.1 } }

fn cards<'a>(entries: impl Iterator<Item = &'a Entry>) -> String {
    let mut out = String::from("<div class=grid>");
    for entry in entries {
        out.push_str(&format!("<a class=card href=\"{}\"><b>{}</b><span>{}</span></a>", escape(&entry.0), escape(name(entry)), escape(host(&entry.0))));
    }
    out.push_str("</div>");
    out
}

pub fn start(bookmarks: &[Entry], history: &[Entry], private: bool) -> String {
    let mut body = String::from("<div class=hero><h1>AngelOS</h1><form action=\"https://html.duckduckgo.com/html/\"><input name=q autofocus placeholder=\"Search the web\"><button>Search</button></form></div>");
    if private { body.push_str("<div class=box style=\"margin:0\"><p style=\"margin:0\">Private tab: pages are not added to the history.</p></div>"); }
    if !bookmarks.is_empty() { body.push_str("<h2>Bookmarks</h2>"); body.push_str(&cards(bookmarks.iter().take(12))); }
    let mut seen: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    let recent: alloc::vec::Vec<&Entry> = history.iter().rev().filter(|entry| { let host = host(&entry.0); if seen.contains(&host) { false } else { seen.push(host); true } }).take(8).collect();
    if !recent.is_empty() && !private { body.push_str("<h2>Recently visited</h2>"); body.push_str(&cards(recent.into_iter())); }
    if bookmarks.is_empty() && history.is_empty() {
        body.push_str("<h2>To begin with</h2>");
        let first: [Entry; 6] = [("https://en.wikipedia.org/wiki/Main_Page", "Wikipedia"), ("https://news.ycombinator.com/", "Hacker News"),
            ("https://www.rust-lang.org/", "Rust"), ("https://lobste.rs/", "Lobsters"), ("https://kernel.org/", "The Linux Kernel Archives"), ("https://example.com/", "Example Domain")]
            .map(|(url, name)| (String::from(url), String::from(name)));
        body.push_str(&cards(first.iter()));
    }
    frame("New tab", &body)
}

fn rows<'a>(entries: impl Iterator<Item = &'a Entry>, none: &str) -> String {
    let mut out = String::new();
    for entry in entries.take(400) {
        out.push_str(&format!("<a class=row href=\"{}\"><b>{}</b><span>{}</span></a>", escape(&entry.0), escape(name(entry)), escape(&entry.0)));
    }
    if out.is_empty() { out = format!("<p>{}</p>", none); }
    out
}

pub fn history(entries: &[Entry]) -> String {
    let clear = if entries.is_empty() { "" } else { "<p><a class=\"button quiet\" href=\"about:clear-history\">Clear history</a></p>" };
    frame("History", &format!("<h1>History</h1>{}{}", clear, rows(entries.iter().rev(), "No pages visited yet.")))
}

pub fn bookmarks(entries: &[Entry]) -> String {
    frame("Bookmarks", &format!("<h1>Bookmarks</h1>{}", rows(entries.iter(), "The star in the address bar adds the page you are on.")))
}

pub fn error(url: &str, detail: &str) -> String {
    let (title, hint) = if detail.starts_with("TLS:") {
        ("The connection is not secure", "The certificate or the encryption of this site could not be verified, so nothing was sent.")
    } else if detail.starts_with("DNS:") {
        ("This site was not found", "Check the address for a typing mistake.")
    } else if detail.starts_with("No network") {
        ("There is no network", "Check the cable or the network settings.")
    } else { ("The page did not load", "The site may be busy, or it may need something this browser does not have.") };
    frame(title, &format!("<div class=box><h1>{}</h1><p>{}</p><p><code>{}</code></p><p>{}</p><a class=button href=\"{}\">Try again</a><a class=\"button quiet\" href=\"about:start\">Start page</a></div>",
        title, hint, escape(url), escape(detail), escape(url)))
}

pub fn saved(name: &str, path: &str) -> String {
    frame("Download", &format!("<div class=box><h1>{}</h1><p>This kind of file cannot be shown here, so it was saved.</p><p><code>{}</code></p><a class=\"button quiet\" href=\"about:start\">Start page</a></div>", escape(name), escape(path)))
}

/// A page around one picture or video.
pub fn media(url: &str, video: bool) -> String {
    let name = url.split(['?', '#']).next().unwrap_or(url).rsplit('/').next().unwrap_or("");
    let element = if video { "<video controls src=\"about:self\"></video>" } else { "<img src=\"about:self\" alt=\"\">" };
    format!("<!doctype html><html><head><title>{}</title><style>html{{background:#0a0a0a}}body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center}}img,video{{max-width:100%;max-height:100vh;object-fit:contain}}</style></head><body>{}</body></html>", escape(name), element)
}

pub fn plain(url: &str, text: &str) -> String {
    let name = url.rsplit('/').next().unwrap_or(url);
    format!("<!doctype html><html><head><title>{}</title><style>@media(prefers-color-scheme:dark){{html{{background:#101010;color:#e6e6e6}}}}pre{{font:13px/1.5 monospace;white-space:pre-wrap;overflow-wrap:anywhere;margin:16px 20px}}</style></head><body><pre>{}</pre></body></html>", escape(name), escape(text))
}
