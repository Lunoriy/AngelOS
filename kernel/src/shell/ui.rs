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
}

impl Display for Prompt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let marker = if self.root { '#' } else { '$' };
        let identity = Ink(ACCENT, format_args!("{}@angelos", self.name));
        write!(f, "[{}] {}:", self.layout, identity)?;
        let room = 80usize.saturating_sub(self.layout.len() + self.name.len() + 15);
        let count = self.path.chars().count();
        if count > room {
            write!(f, "...")?;
            for ch in self.path.chars().skip(count - room.saturating_sub(3)) {
                write!(f, "{ch}")?;
            }
        } else {
            write!(f, "{}", self.path)?;
        }
        write!(f, "{} ", Ink(ACCENT, marker))
    }
}
