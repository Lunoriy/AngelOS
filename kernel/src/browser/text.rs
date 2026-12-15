//! ANGEL BROWSER TEXT — HTML to plain text, and plain text to fixed lines.
//!
//! Stage 1 has no layout engine, so "rendering" is exactly this: drop the tags,
//! keep the words, put a line break where a block element was, decode the
//! entities that actually appear in a page, and wrap at the content width. A
//! strip that keeps every tag would print the page's source instead of its text,
//! and a strip that ignores block elements would turn a page into one long line.
//!
//! Content of `script` and `style` is dropped entirely: showing JavaScript as
//! text is worse than showing nothing.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Character entities that appear often enough to matter in stage 1.
fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201C}',
        "rdquo" => '\u{201D}',
        "copy" => '\u{00A9}',
        "reg" => '\u{00AE}',
        "trade" => '\u{2122}',
        "middot" => '\u{00B7}',
        "bull" => '\u{2022}',
        "laquo" => '\u{00AB}',
        "raquo" => '\u{00BB}',
        "deg" => '\u{00B0}',
        "euro" => '\u{20AC}',
        "pound" => '\u{00A3}',
        "times" => '\u{00D7}',
        "divide" => '\u{00F7}',
        "shy" => '\u{00AD}',
        "zwnj" => '\u{200C}',
        "zwj" => '\u{200D}',
        _ => return None,
    })
}

/// Decode one entity at the start of `text` (which must begin with `&`).
/// Returns the character and how many bytes were consumed.
pub fn decode_entity(text: &str) -> Option<(char, usize)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'&') {
        return None;
    }
    let end = bytes.iter().take(12).position(|byte| *byte == b';')?;
    if end < 2 {
        return None;
    }
    let body = &text[1..end];
    let decoded = if let Some(number) = body.strip_prefix('#') {
        let value = if let Some(hex) = number.strip_prefix('x').or_else(|| number.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            number.parse::<u32>().ok()?
        };
        char::from_u32(value)?
    } else {
        named_entity(&body.to_ascii_lowercase())?
    };
    Some((decoded, end + 1))
}

/// Decode every entity in a plain string. Unknown entities stay as written.
pub fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < text.len() {
        if text.as_bytes()[index] == b'&' {
            if let Some((decoded, advance)) = decode_entity(&text[index..]) {
                out.push(decoded);
                index += advance;
                continue;
            }
        }
        let length = utf8_length(text.as_bytes()[index]);
        let end = (index + length).min(text.len());
        out.push_str(&text[index..end]);
        index = end;
    }
    out
}

fn utf8_length(byte: u8) -> usize {
    match byte {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "main"
            | "table"
            | "tr"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "pre"
            | "form"
            | "figure"
            | "figcaption"
            | "title"
            | "li"
    )
}

fn newline(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Turn one HTML document into readable text. Never fails: malformed markup ends
/// the tag scan, it does not abort the page.
pub fn html_to_text(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() / 2);
    let mut index = 0usize;
    let mut space_pending = false;
    let mut skip: Option<&str> = None;

    while index < bytes.len() {
        if let Some(element) = skip {
            let needle = alloc::format!("</{}", element);
            let rest = html[index..].to_ascii_lowercase();
            match rest.find(&needle) {
                Some(found) => index += found,
                None => break,
            }
            skip = None;
            continue;
        }
        if bytes[index] == b'<' {
            if html[index..].starts_with("<!--") {
                match html[index..].find("-->") {
                    Some(found) => index += found + 3,
                    None => break,
                }
                continue;
            }
            let Some(close) = html[index..].find('>') else {
                break;
            };
            let raw = &html[index + 1..index + close];
            index += close + 1;
            let closing = raw.starts_with('/');
            let name = raw
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if name == "script" || name == "style" {
                if !closing {
                    skip = Some(if name == "script" { "script" } else { "style" });
                }
                continue;
            }
            if name == "br" {
                newline(&mut out);
                space_pending = false;
                continue;
            }
            if is_block(&name) {
                newline(&mut out);
                space_pending = false;
                if name == "li" && !closing {
                    out.push_str("- ");
                }
            }
            continue;
        }
        let byte = bytes[index];
        if byte == b' ' || byte == b'\t' || byte == b'\n' || byte == b'\r' || byte == 0x0C {
            space_pending = true;
            index += 1;
            continue;
        }
        if byte == b'&' {
            if let Some((decoded, advance)) = decode_entity(&html[index..]) {
                if space_pending && !out.is_empty() && !out.ends_with('\n') {
                    out.push(' ');
                }
                space_pending = false;
                out.push(decoded);
                index += advance;
                continue;
            }
        }
        if space_pending && !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
            out.push(' ');
        }
        space_pending = false;
        let end = (index + utf8_length(byte)).min(bytes.len());
        out.push_str(&html[index..end]);
        index = end;
    }
    normalize(&out)
}

/// Trim every line, collapse runs of blank lines and drop leading and trailing
/// blanks, so the first line of the window is always content.
fn normalize(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if lines.last().map(|last| last.is_empty()).unwrap_or(true) {
                continue;
            }
            lines.push("");
        } else {
            lines.push(trimmed);
        }
    }
    while lines.last().map(|line| line.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n")
}

/// Wrap text at `width` characters. Words longer than the line are split, so a
/// long URL cannot push the rest of the page off the window.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let mut current = String::new();
        for word in raw.split(' ') {
            if word.is_empty() {
                continue;
            }
            let mut word = word;
            while char_count(word) > width {
                if !current.is_empty() {
                    lines.push(core::mem::take(&mut current));
                }
                let (head, tail) = split_chars(word, width);
                lines.push(head);
                word = tail;
            }
            if word.is_empty() {
                continue;
            }
            if current.is_empty() {
                current.push_str(word);
            } else if char_count(&current) + 1 + char_count(word) <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(core::mem::take(&mut current));
                current.push_str(word);
            }
        }
        if current.is_empty() {
            lines.push(String::new());
        } else {
            lines.push(current);
        }
    }
    lines
}

pub fn char_count(text: &str) -> usize {
    text.chars().count()
}

fn split_chars(text: &str, at: usize) -> (String, &str) {
    let mut index = 0usize;
    for (count, (offset, _)) in text.char_indices().enumerate() {
        if count == at {
            index = offset;
            break;
        }
        index = offset + text[offset..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    (text[..index].to_string(), &text[index..])
}
