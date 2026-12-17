//! Lexer for the browser JavaScript subset.

use super::JsError;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Number(f64),
    String(String),
    /// Template literal: literal parts (len = exprs + 1) and raw expression sources.
    Template(Vec<String>, Vec<String>),
    Regex(String, String),
    Punct(char),
    Op(String),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Tok,
    pub line: usize,
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_ident_part(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn hex_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u32),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u32),
        _ => None,
    }
}

fn regex_allowed_after(kind: &Tok) -> bool {
    match kind {
        Tok::Ident(name) => matches!(
            name.as_str(),
            "return"
                | "throw"
                | "case"
                | "typeof"
                | "instanceof"
                | "in"
                | "of"
                | "new"
                | "delete"
                | "void"
                | "await"
                | "else"
                | "do"
                | "yield"
                | "extends"
        ),
        Tok::Op(op) => op != "++" && op != "--",
        Tok::Punct(ch) => matches!(ch, '(' | '[' | '{' | ',' | ';' | ':' | '?'),
        Tok::Number(_) | Tok::String(_) | Tok::Template(_, _) | Tok::Regex(_, _) | Tok::Eof => {
            false
        }
    }
}

/// Read a backslash escape. `i` points at the character after the backslash.
fn read_escape(
    input: &str,
    i: &mut usize,
    bytes: &[u8],
    len: usize,
    line: &mut usize,
) -> Result<char, JsError> {
    if *i >= len {
        return Err(JsError::new(format!(
            "syntax error at line {}: unterminated escape",
            line
        )));
    }
    let esc = bytes[*i];
    match esc {
        b'n' => {
            *i += 1;
            Ok('\n')
        }
        b'r' => {
            *i += 1;
            Ok('\r')
        }
        b't' => {
            *i += 1;
            Ok('\t')
        }
        b'\\' => {
            *i += 1;
            Ok('\\')
        }
        b'"' => {
            *i += 1;
            Ok('"')
        }
        b'\'' => {
            *i += 1;
            Ok('\'')
        }
        b'`' => {
            *i += 1;
            Ok('`')
        }
        b'$' => {
            *i += 1;
            Ok('$')
        }
        b'0' => {
            *i += 1;
            Ok('\0')
        }
        b'\n' => {
            *i += 1;
            *line += 1;
            Ok('\0')
        }
        b'x' => {
            if *i + 2 < len {
                if let (Some(hi), Some(lo)) =
                    (hex_value(bytes[*i + 1]), hex_value(bytes[*i + 2]))
                {
                    *i += 3;
                    if let Some(ch) = char::from_u32(hi * 16 + lo) {
                        return Ok(ch);
                    }
                }
            }
            Err(JsError::new(format!(
                "syntax error at line {}: bad \\x escape",
                line
            )))
        }
        b'u' => {
            if *i + 4 < len {
                let mut value = 0u32;
                let mut ok = true;
                for offset in 1..=4 {
                    if let Some(digit) = hex_value(bytes[*i + offset]) {
                        value = value * 16 + digit;
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    *i += 5;
                    return Ok(char::from_u32(value).unwrap_or('\u{fffd}'));
                }
            }
            Err(JsError::new(format!(
                "syntax error at line {}: bad \\u escape",
                line
            )))
        }
        _ => {
            let ch = input[*i..].chars().next().unwrap_or('\\');
            *i += ch.len_utf8();
            Ok(ch)
        }
    }
}

fn scan_regex(input: &str, start: usize) -> Option<(String, String, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut in_class = false;
    let mut escaped = false;
    while i < len {
        let ch = bytes[i];
        if ch == b'\n' || ch == b'\r' {
            return None;
        }
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if ch == b'\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if ch == b'[' {
            in_class = true;
            i += 1;
            continue;
        }
        if ch == b']' {
            in_class = false;
            i += 1;
            continue;
        }
        if ch == b'/' && !in_class {
            let pattern = input[start..i].to_string();
            i += 1;
            let flags_start = i;
            while i < len && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let flags = input[flags_start..i].to_string();
            return Some((pattern, flags, i));
        }
        i += 1;
    }
    None
}

/// Scan `${ ... }` in a template literal. `i` points just after `${`.
fn scan_template_expr(input: &str, i: &mut usize, line: &mut usize) -> Result<String, JsError> {
    let start_line = *line;
    let bytes = input.as_bytes();
    let len = bytes.len();
    let expr_start = *i;
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    while *i < len {
        let ch = input[*i..].chars().next().unwrap_or('\0');
        if let Some(active) = quote {
            *i += ch.len_utf8();
            if ch == '\\' && *i < len {
                let next = input[*i..].chars().next().unwrap_or('\0');
                *i += next.len_utf8();
                if next == '\n' {
                    *line += 1;
                }
            } else if ch == active {
                quote = None;
            } else if ch == '\n' {
                *line += 1;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                quote = Some(ch);
                *i += ch.len_utf8();
            }
            '/' if *i + 1 < len && bytes[*i + 1] == b'/' => {
                *i += 2;
                while *i < len && bytes[*i] != b'\n' {
                    *i += 1;
                }
            }
            '/' if *i + 1 < len && bytes[*i + 1] == b'*' => {
                *i += 2;
                while *i + 1 < len {
                    if bytes[*i] == b'*' && bytes[*i + 1] == b'/' {
                        *i += 2;
                        break;
                    }
                    if bytes[*i] == b'\n' {
                        *line += 1;
                    }
                    *i += 1;
                }
            }
            '{' => {
                depth += 1;
                *i += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let source = input[expr_start..*i].to_string();
                    *i += 1;
                    return Ok(source);
                }
                *i += 1;
            }
            '\n' => {
                *line += 1;
                *i += 1;
            }
            _ => {
                *i += ch.len_utf8();
            }
        }
    }
    Err(JsError::new(format!(
        "syntax error at line {}: unterminated template expression",
        start_line
    )))
}

pub fn tokenize(input: &str) -> Result<Vec<Token>, JsError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut allow_regex = true;
    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start_line = line;
            i += 2;
            let mut closed = false;
            while i + 1 < len {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(JsError::new(format!(
                    "syntax error at line {}: unterminated comment",
                    start_line
                )));
            }
            continue;
        }
        if b == b'/' && allow_regex {
            let Some((pattern, flags, next)) = scan_regex(input, i + 1) else {
                return Err(JsError::new(format!(
                    "syntax error at line {}: unterminated regex literal",
                    line
                )));
            };
            out.push(Token {
                kind: Tok::Regex(pattern, flags),
                line,
            });
            i = next;
            allow_regex = false;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < len && is_ident_part(bytes[i]) {
                i += 1;
            }
            let kind = Tok::Ident(input[start..i].to_string());
            allow_regex = regex_allowed_after(&kind);
            out.push(Token { kind, line });
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            if b == b'0' && i + 1 < len && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
                i += 2;
                let digits_start = i;
                while i < len && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
                if i == digits_start {
                    return Err(JsError::new(format!(
                        "syntax error at line {}: malformed hex number",
                        line
                    )));
                }
                let value = u64::from_str_radix(&input[digits_start..i], 16)
                    .map(|n| n as f64)
                    .unwrap_or(f64::NAN);
                out.push(Token {
                    kind: Tok::Number(value),
                    line,
                });
                allow_regex = false;
                continue;
            }
            if b == b'.' {
                i += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            } else {
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < len && bytes[i] == b'.' {
                    i += 1;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                let exponent_start = i;
                i += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                let digits_start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i == digits_start {
                    i = exponent_start;
                }
            }
            let slice = &input[start..i];
            let text = if slice.starts_with('.') {
                format!("0{}", slice)
            } else {
                slice.to_string()
            };
            let value = text.parse::<f64>().map_err(|_| {
                JsError::new(format!("syntax error at line {}: malformed number", line))
            })?;
            out.push(Token {
                kind: Tok::Number(value),
                line,
            });
            allow_regex = false;
            continue;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start_line = line;
            i += 1;
            let mut text = String::new();
            let mut closed = false;
            while i < len {
                let ch = input[i..].chars().next().unwrap_or('\0');
                if ch as u32 == quote as u32 {
                    i += 1;
                    closed = true;
                    break;
                }
                if ch == '\n' {
                    break;
                }
                if ch == '\\' {
                    i += 1;
                    let decoded = read_escape(input, &mut i, bytes, len, &mut line)?;
                    if decoded != '\0' {
                        text.push(decoded);
                    }
                    continue;
                }
                text.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(JsError::new(format!(
                    "syntax error at line {}: unterminated string",
                    start_line
                )));
            }
            out.push(Token {
                kind: Tok::String(text),
                line,
            });
            allow_regex = false;
            continue;
        }
        if b == b'`' {
            let start_line = line;
            i += 1;
            let mut parts: Vec<String> = Vec::new();
            let mut exprs: Vec<String> = Vec::new();
            let mut current = String::new();
            let mut closed = false;
            while i < len {
                let ch = input[i..].chars().next().unwrap_or('\0');
                if ch == '`' {
                    i += 1;
                    parts.push(current);
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    i += 1;
                    let decoded = read_escape(input, &mut i, bytes, len, &mut line)?;
                    if decoded != '\0' {
                        current.push(decoded);
                    }
                    continue;
                }
                if ch == '$' && i + 1 < len && bytes[i + 1] == b'{' {
                    parts.push(core::mem::take(&mut current));
                    i += 2;
                    let expr = scan_template_expr(input, &mut i, &mut line)?;
                    exprs.push(expr);
                    continue;
                }
                if ch == '\n' {
                    line += 1;
                }
                current.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(JsError::new(format!(
                    "syntax error at line {}: unterminated template literal",
                    start_line
                )));
            }
            out.push(Token {
                kind: Tok::Template(parts, exprs),
                line,
            });
            allow_regex = false;
            continue;
        }
        const OPS: &[&str] = &[
            "===", "!==", "?.", "??", "=>", "...", "**", "==", "!=", "<=", ">=", "&&", "||",
            "++", "--", "+=", "-=", "*=", "/=", "%=", "+", "-", "*", "/", "%", "=", "<", ">",
            "!", "&", "|",
        ];
        let mut matched: Option<&str> = None;
        for op in OPS {
            if input[i..].starts_with(op) {
                matched = Some(op);
                break;
            }
        }
        if let Some(op) = matched {
            let kind = Tok::Op(op.to_string());
            allow_regex = regex_allowed_after(&kind);
            out.push(Token { kind, line });
            i += op.len();
            continue;
        }
        if "(){}[];,.:?".contains(b as char) {
            let kind = Tok::Punct(b as char);
            allow_regex = regex_allowed_after(&kind);
            out.push(Token { kind, line });
            i += 1;
            continue;
        }
        return Err(JsError::new(format!(
            "syntax error at line {}: unexpected character '{}'",
            line,
            input[i..].chars().next().unwrap_or('?')
        )));
    }
    out.push(Token {
        kind: Tok::Eof,
        line,
    });
    Ok(out)
}
