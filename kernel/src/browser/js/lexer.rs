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

pub fn tokenize(input: &str) -> Result<Vec<Token>, JsError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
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
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < len && is_ident_part(bytes[i]) {
                i += 1;
            }
            out.push(Token {
                kind: Tok::Ident(input[start..i].to_string()),
                line,
            });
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
                    if i >= len {
                        break;
                    }
                    let esc = bytes[i];
                    match esc {
                        b'n' => {
                            text.push('\n');
                            i += 1;
                        }
                        b'r' => {
                            text.push('\r');
                            i += 1;
                        }
                        b't' => {
                            text.push('\t');
                            i += 1;
                        }
                        b'\\' => {
                            text.push('\\');
                            i += 1;
                        }
                        b'"' => {
                            text.push('"');
                            i += 1;
                        }
                        b'\'' => {
                            text.push('\'');
                            i += 1;
                        }
                        b'0' => {
                            text.push('\0');
                            i += 1;
                        }
                        b'x' => {
                            if i + 2 < len {
                                if let (Some(hi), Some(lo)) =
                                    (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
                                {
                                    if let Some(c) = char::from_u32(hi * 16 + lo) {
                                        text.push(c);
                                        i += 3;
                                        continue;
                                    }
                                }
                            }
                            return Err(JsError::new(format!(
                                "syntax error at line {}: bad \\x escape",
                                line
                            )));
                        }
                        b'u' => {
                            if i + 4 < len {
                                let mut value = 0u32;
                                let mut ok = true;
                                for offset in 1..=4 {
                                    if let Some(digit) = hex_value(bytes[i + offset]) {
                                        value = value * 16 + digit;
                                    } else {
                                        ok = false;
                                        break;
                                    }
                                }
                                if ok {
                                    if let Some(c) = char::from_u32(value) {
                                        text.push(c);
                                    }
                                    i += 5;
                                    continue;
                                }
                            }
                            return Err(JsError::new(format!(
                                "syntax error at line {}: bad \\u escape",
                                line
                            )));
                        }
                        _ => {
                            let c = input[i..].chars().next().unwrap_or('\\');
                            text.push(c);
                            i += c.len_utf8();
                        }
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
            continue;
        }
        const OPS: &[&str] = &[
            "===", "!==", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=",
            "%=", "+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|",
        ];
        let mut matched: Option<&str> = None;
        for op in OPS {
            if input[i..].starts_with(op) {
                matched = Some(op);
                break;
            }
        }
        if let Some(op) = matched {
            out.push(Token {
                kind: Tok::Op(op.to_string()),
                line,
            });
            i += op.len();
            continue;
        }
        if "(){}[];,.:?".contains(b as char) {
            out.push(Token {
                kind: Tok::Punct(b as char),
                line,
            });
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
