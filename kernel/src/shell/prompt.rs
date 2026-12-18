use core::fmt::{self, Display, Write};

use super::config::Theme;
use super::ui::Ink;
use crate::terminal::palette::{ACCENT, DIM};

pub fn hostname() -> alloc::string::String {
    #[cfg(any(target_os = "none", target_os = "uefi"))]
    {
        let mut buffer = [0u8; 64];
        if let Ok(len) = crate::vfs::read_at(
            "/etc/hostname", 0, &mut buffer,
            crate::users::shell_uid(), crate::users::shell_gid(),
        ) {
            if let Ok(text) = core::str::from_utf8(&buffer[..len]) {
                let text = text.trim();
                if !text.is_empty() && text.len() <= 63
                    && text.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit() || byte == b'-')
                {
                    return alloc::string::String::from(text);
                }
            }
        }
    }
    alloc::string::String::from("angelos")
}

pub struct Prompt<'a> {
    pub theme: Theme,
    pub template: Option<&'a str>,
    pub layout: &'a str,
    pub user: &'a str,
    pub path: &'a str,
    pub home: &'a str,
    pub root: bool,
    pub columns: usize,
    pub time: &'a str,
    pub exit: Option<i64>,
    pub git: Option<(&'a str, Option<bool>)>,
    pub env: &'a [(alloc::string::String, alloc::string::String)],
}

struct Printable<'a>(&'a str);

impl Display for Printable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for character in self.0.chars() {
            f.write_char(if (' '..='~').contains(&character) { character } else { '?' })?;
        }
        Ok(())
    }
}

fn tail(text: &str, bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

struct ShortPath<'a>(&'a str, &'a str, usize);

impl Display for ShortPath<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(path, home, limit) = *self;
        let relative = path.strip_prefix(home)
            .filter(|rest| !home.is_empty() && (rest.is_empty() || rest.starts_with('/')));
        let (prefix, path) = relative.map_or(("", path), |rest| ("~", rest));
        if prefix.len() + path.len() <= limit {
            return write!(f, "{prefix}{}", Printable(path));
        }
        if limit <= 3 {
            return f.write_str(&"..."[..limit]);
        }
        let suffix = tail(path, limit - 3);
        let suffix = suffix.find('/').map_or(suffix, |index| &suffix[index..]);
        write!(f, "...{}", Printable(suffix))
    }
}

struct Width(usize);

impl Write for Width {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

impl Prompt<'_> {
    fn limit(&self) -> usize {
        let columns = self.columns.clamp(8, 80);
        columns - 16.min(columns / 4)
    }

    pub fn metadata(&self, f: &mut impl Write) -> fmt::Result {
        if self.theme != Theme::Studio || self.valid_template().is_some() {
            return Ok(());
        }
        let limit = self.columns.clamp(8, 80);
        let code = self.exit_label();
        let mut width = Width(0);
        write!(width, "{code}")?;
        if width.0 > limit {
            return Ok(());
        }
        if let Some((branch, dirty)) = self.git {
            let state = match dirty { Some(true) => "*", Some(false) => "clean", None => "?" };
            let room = limit.saturating_sub(width.0 + state.len() + 12);
            if room >= 4 {
                write!(f, "{}  ", Ink(DIM, format_args!(
                    "git:{} {state}", ShortPath(branch, "", room)
                )))?;
            }
        }
        writeln!(f, "{code}")
    }

    fn exit_label(&self) -> Ink<impl Display + '_> {
        let ink = if self.exit.is_some_and(|code| code != 0) { ACCENT } else { DIM };
        Ink(ink, ExitLabel(self.exit))
    }

    fn valid_template(&self) -> Option<&str> {
        let template = self.template?;
        let mut width = Width(0);
        self.render_template(template, &mut width, false).ok()?;
        (width.0 <= self.limit()).then_some(template)
    }

    fn render_template(&self, mut template: &str, out: &mut impl Write, ink: bool) -> fmt::Result {
        let marker = if self.root { "#" } else { "$" };
        fn emit(out: &mut impl Write, ink: bool, role: u8, text: &str) -> fmt::Result {
            if ink {
                write!(out, "{}", Ink(role, Printable(text)))
            } else {
                write!(out, "{}", Printable(text))
            }
        }
        let needs_space = !template.ends_with(' ');
        let host = hostname();
        while !template.is_empty() {
            let Some(at) = template.find(['{', '}', '%', '$']) else {
                write!(out, "{}", Printable(template))?;
                break;
            };
            write!(out, "{}", Printable(&template[..at]))?;
            template = &template[at..];
            if template.starts_with("{{") || template.starts_with("}}") {
                out.write_str(&template[..1])?;
                template = &template[2..];
                continue;
            }
            if let Some(rest) = template.strip_prefix('%') {
                let mut chars = rest.chars();
                let Some(token) = chars.next() else { return Err(fmt::Error); };
                let after = chars.as_str();
                let limit = self.limit();
                match token {
                    '%' => out.write_char('%')?,
                    'n' => emit(out, ink, ACCENT, self.user)?,
                    'm' => emit(out, ink, ACCENT, host.as_str())?,
                    'd' => {
                        let short = ShortPath(self.path, self.home, limit / 2);
                        if ink { write!(out, "{}", Ink(DIM, short))?; } else { write!(out, "{short}")?; }
                    }
                    '~' => {
                        let short = ShortPath(self.path, self.home, limit);
                        if ink { write!(out, "{}", Ink(DIM, short))?; } else { write!(out, "{short}")?; }
                    }
                    '#' => emit(out, ink, ACCENT, marker)?,
                    't' | 'T' => emit(out, ink, DIM, self.time)?,
                    _ => return Err(fmt::Error),
                }
                template = after;
                continue;
            }
            if let Some(rest) = template.strip_prefix('$') {
                if let Some(after) = rest.strip_prefix('$') {
                    out.write_char('$')?;
                    template = after;
                    continue;
                }
                let (name, after) = if let Some(braced) = rest.strip_prefix('{') {
                    let Some(end) = braced.find('}') else { return Err(fmt::Error); };
                    (&braced[..end], &braced[end + 1..])
                } else if let Some(first) = rest.strip_prefix('?') {
                    ("?", first)
                } else {
                    let end = rest.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
                    if end == 0 { return Err(fmt::Error); }
                    (&rest[..end], &rest[end..])
                };
                let limit = self.limit();
                match name {
                    "USER" => emit(out, ink, ACCENT, self.user)?,
                    "HOST" => emit(out, ink, ACCENT, host.as_str())?,
                    "HOME" => {
                        let short = ShortPath(self.home, self.home, limit);
                        if ink { write!(out, "{}", Ink(DIM, short))?; } else { write!(out, "{short}")?; }
                    }
                    "PWD" => {
                        let short = ShortPath(self.path, self.home, limit / 2);
                        if ink { write!(out, "{}", Ink(DIM, short))?; } else { write!(out, "{short}")?; }
                    }
                    "TIME" => emit(out, ink, DIM, self.time)?,
                    "?" => match self.exit {
                        Some(code) => write!(out, "{code}")?,
                        None => out.write_char('?')?,
                    },
                    other => match self.env.iter().find(|entry| entry.0 == other) {
                        Some(entry) => write!(out, "{}", Printable(entry.1.as_str()))?,
                        None => {}
                    },
                }
                template = after;
                continue;
            }
            let end = template.find('}').ok_or(fmt::Error)?;
            if end == 0 { return Err(fmt::Error); }
            match &template[1..end] {
                "layout" => write!(out, "[{}]", Printable(self.layout))?,
                "priv" => emit(out, ink, ACCENT, marker)?,
                "user" => emit(out, ink, ACCENT, self.user)?,
                "host" => emit(out, ink, ACCENT, host.as_str())?,
                "time" => emit(out, ink, DIM, self.time)?,
                "path" => {
                    let path = ShortPath(self.path, self.home, self.limit() / 2);
                    if ink { write!(out, "{}", Ink(DIM, path))?; }
                    else { write!(out, "{path}")?; }
                }
                "exit" => match self.exit {
                    Some(code) => write!(out, "{code}")?,
                    None => out.write_char('?')?,
                },
                _ => return Err(fmt::Error),
            }
            template = &template[end + 1..];
        }
        if needs_space { out.write_char(' ')?; }
        Ok(())
    }
}

struct ExitLabel(Option<i64>);

impl Display for ExitLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(0) => f.write_str("[0]"),
            Some(code) => write!(f, "[!{code}]"),
            None => f.write_str("[?]"),
        }
    }
}

impl Display for Prompt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(template) = self.valid_template() {
            return self.render_template(template, f, true);
        }
        let limit = self.limit();
        let marker = if self.root { '#' } else { '$' };
        let mut remaining = limit.saturating_sub(self.layout.len() + 5);
        write!(f, "[{}] ", Printable(self.layout))?;
        if self.theme == Theme::Diagnostic && remaining >= 49 {
            let label = self.exit_label();
            let mut width = Width(0);
            write!(width, "{} {label} ", Printable(self.time))?;
            write!(f, "{} {label} ", Ink(DIM, Printable(self.time)))?;
            remaining = remaining.saturating_sub(width.0);
        }
        let host = hostname();
        if self.theme != Theme::Compact && remaining >= self.user.len() + host.len() + 3 {
            write!(f, "{}:", Ink(ACCENT, format_args!("{}@{}", Printable(self.user), Printable(&host))))?;
            remaining -= self.user.len() + host.len() + 1;
        }
        write!(f, "{}{} ", Ink(DIM, ShortPath(self.path, self.home, remaining)), Ink(ACCENT, marker))
    }
}
