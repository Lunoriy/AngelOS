use core::fmt::{self, Display};
use crate::terminal::palette::*;

// Only the local widget has cell attributes. UART and the boot log get text.
pub struct Ink<T>(pub u8, pub T);

impl<T: Display> Display for Ink<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(target_os = "none", target_os = "uefi"))]
        let prior = crate::terminal::platform::terminal()
            .map(|term| core::mem::replace(&mut term.ink, self.0));
        let result = self.1.fmt(f);
        #[cfg(any(target_os = "none", target_os = "uefi"))]
        if let Some(old) = prior {
            if let Some(term) = crate::terminal::platform::terminal() {
                term.ink = old;
            }
        }
        result
    }
}

pub fn status(ok: bool) -> Ink<&'static str> {
    if ok { Ink(OK, "PASS") } else { Ink(ERROR, "FAIL") }
}

pub struct Prompt<'a> {
    pub name: &'a str,
    pub path: &'a str,
    pub root: bool,
    pub layout: &'a str,
    pub ush: bool,
}

impl Display for Prompt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let marker = if self.root { '#' } else { '$' };
        let identity = Ink(ACCENT, format_args!("{}@angelos", self.name));
        let prefix = if self.ush { "ush " } else { "" };
        write!(f, "{prefix}[{}] {}:", self.layout, identity)?;
        let room = 80usize.saturating_sub(self.layout.len() + self.name.len() + prefix.len() + 15);
        // Keep both the terminal line and the ring-3 argument within bounds.
        let mut path = self.path;
        if path.len() > room {
            let mut start = path.len() - room.saturating_sub(3);
            while !path.is_char_boundary(start) {
                start += 1;
            }
            path = &path[start..];
            write!(f, "...")?;
        }
        write!(f, "{path}")?;
        write!(f, "{} ", Ink(ACCENT, marker))
    }
}

pub struct Banner<'a>(pub &'a str, pub &'a str);

impl Display for Banner<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const FONT: &[u8] = include_bytes!("../../../assets/font/angel-13x15.fnt");
        // Crop the empty margins and combine two alpha rows per text row.
        for y in (3..15).step_by(2) {
            let mut row = [b' '; 77];
            for (i, &ch) in b"AngelOS".iter().enumerate() {
                let start = 12 + usize::from(ch - b' ') * 13 * 15 + y * 13;
                for x in 0..10 {
                    let alpha = FONT[start + x] as usize + FONT[start + x + 13] as usize;
                    row[11 * i + x] = b" .+#"[alpha / 135];
                }
            }
            let line = core::str::from_utf8(&row).map_err(|_| fmt::Error)?;
            writeln!(f, "{}", Ink(ACCENT, line.trim_end()))?;
        }
        let build = if cfg!(debug_assertions) { "debug" } else { "release" };
        writeln!(f, "AngelOS {}  |  x86-64  |  {}  |  {}", self.0, build, self.1)?;
        writeln!(f, "{}", Ink(DIM, "Type help for commands or banner off to hide the welcome."))
    }
}
