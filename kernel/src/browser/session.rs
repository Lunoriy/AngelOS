//! ANGEL BROWSER SESSION — the state machine behind the window.
//!
//! Two modes, and one byte in at a time, because that is what `input::try_read`
//! hands out:
//!
//! - **Address mode**: printable ASCII edits the bar, backspace deletes, Enter
//!   submits, Escape clears the line.
//! - **Page mode**: `j` and `k` scroll one line, Space scrolls a page, `g` and
//!   `G` jump to the top and the bottom, Enter or `/` goes back to the address
//!   bar, and `q` or Escape leaves the browser.
//!
//! A submitted line becomes an [`Action::Fetch`]; the network work happens
//! outside this module, so the state machine is testable with no device.

use super::address::{self, AddressBar, BarOutcome, Target};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Address,
    Page,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// Nothing to do: the byte edited a line or a scroll position.
    None,
    /// Resolve and fetch this target.
    Fetch(Target),
    /// Leave the browser.
    Quit,
}

pub struct Session {
    bar: AddressBar,
    mode: Mode,
    title: String,
    status: String,
    lines: Vec<String>,
    top: usize,
    rows: usize,
    columns: usize,
}

impl Session {
    pub fn new(columns: usize, rows: usize) -> Self {
        Session {
            bar: AddressBar::new(),
            mode: Mode::Address,
            title: String::from("Angel Browser"),
            status: String::from("type a URL or a phrase, then press Enter"),
            lines: Vec::new(),
            top: 0,
            rows: rows.max(1),
            columns: columns.max(1),
        }
    }

    pub fn bar(&self) -> &str {
        self.bar.text()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn top(&self) -> usize {
        self.top
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Adopt a new window size. The wrapped lines are re-made from the text the
    /// session kept, so a resize does not mangle the page.
    pub fn resize(&mut self, columns: usize, rows: usize, text: &str) {
        self.columns = columns.max(1);
        self.rows = rows.max(1);
        if !text.is_empty() {
            self.lines = super::text::wrap(text, self.columns);
            self.clamp();
        }
    }

    pub fn set_status(&mut self, status: &str) {
        self.status = status.to_string();
    }

    /// Show one page: title, status line and body text wrapped to the window.
    pub fn show(&mut self, title: &str, status: &str, text: &str) {
        self.title = title.to_string();
        self.status = status.to_string();
        self.lines = super::text::wrap(text, self.columns);
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.top = 0;
        self.mode = Mode::Page;
    }

    /// Show a message in place of a page. Errors land here, which is why the
    /// window never shows a blank screen after a failure.
    pub fn message(&mut self, status: &str, text: &str) {
        self.status = status.to_string();
        self.lines = super::text::wrap(text, self.columns);
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.top = 0;
        self.mode = Mode::Page;
    }

    /// The slice of lines a screenful shows.
    pub fn visible(&self) -> &[String] {
        let start = self.top.min(self.lines.len());
        let end = (start + self.rows).min(self.lines.len());
        &self.lines[start..end]
    }

    pub fn scroll(&mut self, delta: i32) {
        let target = self.top as i64 + delta as i64;
        self.top = target.max(0) as usize;
        self.clamp();
    }

    pub fn scroll_to_end(&mut self) {
        self.top = self.lines.len().saturating_sub(self.rows);
    }

    fn clamp(&mut self) {
        let limit = self.lines.len().saturating_sub(self.rows);
        if self.top > limit {
            self.top = limit;
        }
    }

    /// True when the whole page fits and scrolling would do nothing.
    pub fn at_end(&self) -> bool {
        self.top + self.rows >= self.lines.len()
    }

    /// Feed one byte. The caller repaints after every call, so scroll and edit
    /// need no separate notification.
    pub fn key(&mut self, byte: u8) -> Action {
        match self.mode {
            Mode::Address => {
                let outcome = self.bar.feed(byte);
                match outcome {
                    BarOutcome::Submit => {
                        let line = self.bar.text().to_string();
                        match address::classify(&line) {
                            Some(target) => Action::Fetch(target),
                            None => {
                                self.set_status("nothing to fetch: the address bar is empty");
                                Action::None
                            }
                        }
                    }
                    BarOutcome::Cleared => {
                        self.set_status("address cleared");
                        Action::None
                    }
                    BarOutcome::Edited => Action::None,
                }
            }
            Mode::Page => match byte {
                b'q' | 0x1B => Action::Quit,
                b'\r' | b'/' => {
                    self.bar.clear();
                    self.mode = Mode::Address;
                    self.set_status("address bar");
                    Action::None
                }
                b'j' => {
                    self.scroll(1);
                    Action::None
                }
                b'k' => {
                    self.scroll(-1);
                    Action::None
                }
                b' ' => {
                    let rows = self.rows as i32;
                    self.scroll(rows);
                    Action::None
                }
                b'g' => {
                    self.top = 0;
                    Action::None
                }
                b'G' => {
                    self.scroll_to_end();
                    Action::None
                }
                _ => Action::None,
            },
        }
    }
}
