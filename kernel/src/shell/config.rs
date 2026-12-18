use alloc::borrow::Cow;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MAX_BYTES: usize = 8192;
const MAX_LINES: usize = 128;
const MAX_LINE: usize = 512;
const MAX_VALUE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme { Classic, Compact, Diagnostic, Studio }

impl Theme {
    pub const NAMES: &[&str] = &["studio", "classic", "compact", "diagnostic"];

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "studio" => Self::Studio,
            "classic" => Self::Classic,
            "compact" => Self::Compact,
            "diagnostic" => Self::Diagnostic,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Studio => "studio",
            Self::Classic => "classic",
            Self::Compact => "compact",
            Self::Diagnostic => "diagnostic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerStyle { Rounded, Square }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub theme: Theme,
    pub banner: bool,
    pub greeting: String,
    pub prompt: String,
    pub custom_prompt: bool,
    pub accent: u8,
    pub corners: Option<CornerStyle>,
    pub aliases: Vec<(String, String)>,
    pub functions: Vec<(String, String)>,
    pub env: Vec<(String, String)>,
    pub startup: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self { theme: Theme::Studio, banner: true, greeting: String::new(),
            prompt: String::from("{layout} {user}@{host}:{path}{priv} "),
            custom_prompt: false, accent: 255, corners: None,
            aliases: alloc::vec![(String::from("ll"), String::from("ls -l"))],
            functions: Vec::new(), env: Vec::new(), startup: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError { pub line: usize, pub reason: &'static str }

fn error(line: usize, reason: &'static str) -> ParseError { ParseError { line, reason } }

fn identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn value(source: &str, line: usize) -> Result<String, ParseError> {
    let source = source.trim();
    if !source.starts_with('"') { return Err(error(line, "expected quoted string")); }
    let mut result = String::new();
    let mut escaped = false;
    let mut end = None;
    for (index, character) in source[1..].char_indices() {
        if escaped {
            if character == 'n' {
                result.push('\n');
            } else if character == 't' {
                result.push('\t');
            } else if character != '"' && character != '\\' {
                return Err(error(line, "bad escape"));
            } else {
                result.push(character);
            }
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '"' {
            end = Some(index + 2);
            break;
        } else if character.is_control() {
            return Err(error(line, "control character"));
        } else {
            result.push(character);
        }
        if result.len() > MAX_VALUE { return Err(error(line, "value too long")); }
    }
    let Some(end) = end else { return Err(error(line, "unterminated string")); };
    if !source[end..].trim().is_empty() { return Err(error(line, "trailing input")); }
    Ok(result)
}

pub fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped { escaped = false; continue; }
        if quoted && character == '\\' { escaped = true; continue; }
        if character == '"' { quoted = !quoted; }
        if character == '#' && !quoted { return &line[..index]; }
    }
    line
}

/// Split a command line into words. Double and single quotes group text,
/// `\"` and `\\` escape inside double quotes, and other backslash sequences
/// stay intact for the command that consumes them (for example `write`).
pub fn split_words(line: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(core::mem::take(&mut current));
                    in_word = false;
                }
            }
            '"' => {
                in_word = true;
                loop {
                    let Some(inner) = chars.next() else { return Err("unterminated quote"); };
                    match inner {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('"') => current.push('"'),
                            Some('\\') => current.push('\\'),
                            Some(other) => { current.push('\\'); current.push(other); }
                            None => return Err("unterminated quote"),
                        },
                        other => current.push(other),
                    }
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    let Some(inner) = chars.next() else { return Err("unterminated quote"); };
                    if inner == '\'' { break; }
                    current.push(inner);
                }
            }
            other => {
                in_word = true;
                current.push(other);
            }
        }
    }
    if in_word { words.push(current); }
    Ok(words)
}

fn lookup<'a>(name: &str, vars: &'a [(String, String)]) -> Option<&'a str> {
    vars.iter().find(|entry| entry.0 == name).map(|entry| entry.1.as_str())
}

/// Replace `$NAME` and `${NAME}` from the shell variable list. Unknown names
/// stay as written so ordinary arguments with a dollar sign keep working.
pub fn expand_vars(input: &str, vars: &[(String, String)]) -> String {
    let mut result = String::new();
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\\' && chars.peek() == Some(&'$') {
            chars.next();
            result.push('$');
            continue;
        }
        if character != '$' {
            result.push(character);
            continue;
        }
        let mut name = String::new();
        let braced = matches!(chars.peek(), Some('{'));
        if braced { chars.next(); }
        while let Some(&next) = chars.peek() {
            let valid = if name.is_empty() {
                next.is_ascii_alphabetic() || next == '_'
            } else {
                next.is_ascii_alphanumeric() || next == '_'
            };
            if !valid { break; }
            name.push(next);
            chars.next();
        }
        if braced {
            if chars.peek() == Some(&'}') && !name.is_empty() {
                chars.next();
                match lookup(&name, vars) {
                    Some(text) => result.push_str(text),
                    None => { result.push_str("${"); result.push_str(&name); result.push('}'); }
                }
            } else {
                result.push('$');
                if !name.is_empty() { result.push('{'); result.push_str(&name); }
            }
        } else if name.is_empty() {
            result.push('$');
        } else {
            match lookup(&name, vars) {
                Some(text) => result.push_str(text),
                None => { result.push('$'); result.push_str(&name); }
            }
        }
    }
    result
}

/// Expand a shell function body with `$0`, `$1`..`$9`, `$@` and `$*`.
pub fn expand_function(body: &str, name: &str, args: &[&str]) -> String {
    let mut result = String::new();
    let mut chars = body.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '$' {
            result.push(character);
            continue;
        }
        match chars.peek().copied() {
            Some('0') => { chars.next(); result.push_str(name); }
            Some(digit @ '1'..='9') => {
                chars.next();
                let index = (digit as u8 - b'1') as usize;
                if let Some(arg) = args.get(index) {
                    result.push_str(arg);
                }
            }
            Some('@' | '*') => {
                chars.next();
                result.push_str(&args.join(" "));
            }
            _ => result.push('$'),
        }
    }
    result
}

fn check_prompt(value: &str, line: usize) -> Result<(), ParseError> {
    let bytes = value.as_bytes();
    let mut index = 0;
    let mut layout = 0;
    let mut priv_marker = 0;
    let mut braces = 0;
    let mut substitutions = 0;
    let mut zsh_tokens = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'{' if bytes.get(index + 1) == Some(&b'{') => index += 2,
            b'}' if bytes.get(index + 1) == Some(&b'}') => index += 2,
            b'{' => {
                let Some(end) = bytes[index + 1..].iter().position(|byte| *byte == b'}') else {
                    return Err(error(line, "unclosed placeholder"));
                };
                let name = &value[index + 1..index + 1 + end];
                match name {
                    "layout" => layout += 1,
                    "priv" => priv_marker += 1,
                    "user" | "host" | "path" | "time" | "exit" => {}
                    _ => return Err(error(line, "unknown placeholder")),
                }
                braces += 1;
                substitutions += 1;
                index += end + 2;
            }
            b'}' => return Err(error(line, "unmatched brace")),
            b'%' => {
                let Some(&next) = bytes.get(index + 1) else {
                    return Err(error(line, "trailing %"));
                };
                match next {
                    b'%' => {}
                    b'n' | b'm' | b'd' | b'~' | b'#' | b't' | b'T' => zsh_tokens += 1,
                    _ => return Err(error(line, "unknown % prompt token")),
                }
                substitutions += 1;
                index += 2;
            }
            b'$' => {
                let mut next = index + 1;
                let braced = bytes.get(next) == Some(&b'{');
                if braced { next += 1; }
                let start = next;
                if matches!(bytes.get(next), Some(b'?')) && !braced {
                    substitutions += 1;
                    zsh_tokens += 1;
                    index = next + 1;
                    continue;
                }
                if matches!(bytes.get(next), Some(b'$')) && !braced {
                    index = next + 1;
                    continue;
                }
                while let Some(&byte) = bytes.get(next) {
                    let valid = if next == start {
                        byte.is_ascii_alphabetic() || byte == b'_'
                    } else {
                        byte.is_ascii_alphanumeric() || byte == b'_'
                    };
                    if !valid { break; }
                    next += 1;
                }
                if next == start {
                    return Err(error(line, "bad $ prompt variable"));
                }
                if braced {
                    if bytes.get(next) != Some(&b'}') {
                        return Err(error(line, "unclosed $ variable"));
                    }
                    next += 1;
                }
                substitutions += 1;
                zsh_tokens += 1;
                index = next;
            }
            _ => index += 1,
        }
    }
    if substitutions == 0 || (braces > 0 && zsh_tokens == 0) {
        if layout != 1 || priv_marker != 1 { return Err(error(line, "prompt needs layout and priv once")); }
    }
    Ok(())
}

fn set_pair(list: &mut Vec<(String, String)>, key: &str, value: String,
    limit: usize, line: usize) -> Result<(), ParseError> {
    if let Some(entry) = list.iter_mut().find(|entry| entry.0 == key) {
        entry.1 = value;
    } else {
        if list.len() >= limit { return Err(error(line, "too many entries")); }
        list.push((key.to_string(), value));
    }
    Ok(())
}

pub fn parse(base: &Config, source: &[u8]) -> Result<Config, ParseError> {
    if source.len() > MAX_BYTES { return Err(error(0, "file too large")); }
    let text = core::str::from_utf8(source).map_err(|_| error(0, "invalid UTF-8"))?;
    let mut next = base.clone();
    let mut seen = [false; 7];
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        if line > MAX_LINES { return Err(error(line, "too many lines")); }
        if raw.len() > MAX_LINE { return Err(error(line, "line too long")); }
        let statement = strip_comment(raw).trim();
        if statement.is_empty() { continue; }
        let Some((key, raw_value)) = statement.split_once('=') else {
            return Err(error(line, "expected ="));
        };
        let key = key.trim();
        let raw_value = raw_value.trim();
        if let Some(name) = key.strip_prefix("alias ") {
            next.set_alias(name.trim(), value(raw_value, line)?)
                .map_err(|reason| error(line, reason))?;
            continue;
        }
        if let Some(name) = key.strip_prefix("fn ").or_else(|| key.strip_prefix("function ")) {
            next.set_function(name.trim(), value(raw_value, line)?)
                .map_err(|reason| error(line, reason))?;
            continue;
        }
        if let Some(name) = key.strip_prefix("env ").or_else(|| key.strip_prefix("var ")) {
            let name = name.trim();
            if !identifier(name) { return Err(error(line, "invalid environment name")); }
            set_pair(&mut next.env, name, value(raw_value, line)?, 64, line)?;
            continue;
        }
        let slot = match key {
            "version" => 0, "theme" => 1, "banner" => 2, "greeting" => 3,
            "prompt" => 4, "accent" => 5, "corners" => 6,
            "startup" => {
                if next.startup.len() >= 8 { return Err(error(line, "too many startup lines")); }
                next.startup.push(value(raw_value, line)?);
                continue;
            }
            _ => return Err(error(line, "unknown key")),
        };
        if seen[slot] { return Err(error(line, "duplicate key")); }
        seen[slot] = true;
        match key {
            "version" if raw_value == "1" => {},
            "version" => return Err(error(line, "unsupported version")),
            "theme" => {
                next.theme = Theme::parse(&value(raw_value, line)?)
                    .ok_or_else(|| error(line, "unknown theme"))?;
                next.custom_prompt = false;
            }
            "banner" => next.banner = match raw_value {
                "true" => true, "false" => false, _ => return Err(error(line, "expected true or false")),
            },
            "greeting" => next.greeting = value(raw_value, line)?,
            "prompt" => {
                let prompt = value(raw_value, line)?;
                check_prompt(&prompt, line)?;
                next.prompt = prompt;
                next.custom_prompt = true;
            }
            "accent" => {
                let color = value(raw_value, line)?;
                if color.len() != 7 || !color.starts_with('#') || !color.is_ascii() { return Err(error(line, "expected #RRGGBB")); }
                let red = u8::from_str_radix(&color[1..3], 16).map_err(|_| error(line, "bad color"))?;
                let green = u8::from_str_radix(&color[3..5], 16).map_err(|_| error(line, "bad color"))?;
                let blue = u8::from_str_radix(&color[5..7], 16).map_err(|_| error(line, "bad color"))?;
                if red != green || green != blue { return Err(error(line, "accent must be grayscale")); }
                if red < 176 { return Err(error(line, "accent must be #B0B0B0 or brighter")); }
                next.accent = red;
            }
            "corners" => next.corners = Some(match value(raw_value, line)?.as_str() {
                "rounded" => CornerStyle::Rounded,
                "square" => CornerStyle::Square,
                _ => return Err(error(line, "expected rounded or square")),
            }),
            _ => unreachable!(),
        }
    }
    if seen[4] { next.custom_prompt = true; }
    Ok(next)
}

fn reserved(name: &str) -> bool {
    matches!(name, "exit" | "logout" | "reload" | "source" | "config"
        | "theme" | "alias" | "unalias" | "fly" | "sudo" | "reboot" | "shutdown" | "halt"
        | "poweroff" | "install" | "fault" | "passwd" | "su" | "useradd" | "userdel"
        | "set" | "unset" | "export" | "fn" | "function" | "echo" | "ls" | "cat" | "cd"
        | "run" | "write" | "rm" | "help")
}

impl Config {
    pub fn set_alias(&mut self, name: &str, expansion: String) -> Result<(), &'static str> {
        if !identifier(name) || reserved(name) {
            return Err("invalid or reserved alias name");
        }
        let target = expansion.split_whitespace().next().ok_or("empty alias")?;
        if matches!(target, "fly" | "sudo" | "su" | "passwd") {
            return Err("type authentication commands directly");
        }
        if expansion.len() > MAX_VALUE || expansion.chars().any(char::is_control) {
            return Err("invalid alias expansion");
        }
        set_pair(&mut self.aliases, name, String::from(expansion.trim()), 64, 0)
            .map_err(|error| error.reason)
    }

    pub fn set_function(&mut self, name: &str, body: String) -> Result<(), &'static str> {
        if !identifier(name) || reserved(name) {
            return Err("invalid or reserved function name");
        }
        let body = body.trim();
        if body.is_empty() { return Err("empty function body"); }
        if body.len() > MAX_VALUE || body.chars().any(|character| character.is_control() && character != '\n') {
            return Err("invalid function body");
        }
        set_pair(&mut self.functions, name, String::from(body), 64, 0)
            .map_err(|error| error.reason)
    }

    pub fn set_var(&mut self, name: &str, value: String) -> Result<(), &'static str> {
        if !identifier(name) { return Err("invalid variable name"); }
        if value.len() > MAX_VALUE || value.chars().any(char::is_control) {
            return Err("invalid variable value");
        }
        set_pair(&mut self.env, name, value, 64, 0)
            .map_err(|error| error.reason)
    }

    pub fn unset_var(&mut self, name: &str) -> bool {
        if let Some(index) = self.env.iter().position(|entry| entry.0 == name) {
            self.env.remove(index);
            true
        } else {
            false
        }
    }
}

pub fn expand_alias<'a>(config: &Config, input: &'a str) -> Result<Cow<'a, str>, &'static str> {
    let mut expanded = Cow::Borrowed(input.trim_start());
    for depth in 0..=8 {
        let command = expanded.split_whitespace().next().unwrap_or("");
        let Some((_, replacement)) = config.aliases.iter().find(|entry| entry.0 == command) else {
            return Ok(expanded);
        };
        if depth == 8 { return Err("alias expansion too deep"); }
        let tail = &expanded[command.len()..];
        if replacement.len() + tail.len() > MAX_VALUE { return Err("alias expansion too long"); }
        expanded = Cow::Owned(alloc::format!("{replacement}{tail}"));
    }
    unreachable!()
}
