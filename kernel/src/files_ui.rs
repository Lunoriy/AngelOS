//! FILES — the first window that shows the AngelFS volume on screen.
//!
//! The window lists one directory: folders first, then files, each with its
//! size. The path sits in the title row, arrows move the selection, Enter opens
//! a folder or a file, Backspace goes up one level, and a double click does what
//! Enter does. The right panel prints the first 200 lines of a text file,
//! wrapped to the panel width; a file with no printable byte in its first 512
//! bytes is reported as a binary file with its size.
//!
//! The window is read-only. The only volume calls it can reach are
//! [`fs_mount::list`] and [`fs_mount::read_file`]; `format`, `create_file`,
//! `write_file`, `mkdir`, `unlink` and `rmdir` are never mentioned here, so no
//! viewer input can reach a write path. There is no edit mode to leave either:
//! the window has no writable control at all.
//!
//! The screen belongs to the console. A panel therefore draws over the text
//! grid, and hands the display back with [`splash::release_surface`] when it
//! closes. A key the window does not use closes it and goes back to the input
//! queue, so the shell still receives that keystroke.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use files_view::{
    binary_notice, fit_name, is_text, join, parent, sort_entries, step_selection, visible_window,
    wrap_text, Entry, MAX_VIEW_LINES,
};
use crate::{fs_mount, input, splash};

/// Rows 0 and 1 are the title and the rule; the body starts at row 2.
const BODY_TOP: u32 = 2;
/// Below this the window refuses to draw a layout at all.
const MIN_COLS: u32 = 40;
const MIN_ROWS: u32 = 8;
/// The viewer panel takes a third of the width, kept inside these bounds.
const PANEL_MIN: u32 = 16;
const PANEL_MAX: u32 = 40;
/// Columns reserved for the size on the right of the list.
const SIZE_COLUMNS: u32 = 9;
/// Spins allowed while waiting for the rest of an escape sequence.
const SEQUENCE_SPINS: u32 = 200_000;

/// An open file in the viewer panel. The bytes are kept, not the wrapped lines,
/// so a narrower panel re-wraps without reading the disk again.
struct Viewer {
    name: String,
    bytes: Vec<u8>,
    error: &'static str,
}

impl Viewer {
    fn lines(&self, width: u32) -> Vec<String> {
        if !self.error.is_empty() {
            return vec![String::from(self.error)];
        }
        if is_text(&self.bytes) {
            let text = String::from_utf8_lossy(&self.bytes);
            wrap_text(&text, width as usize, MAX_VIEW_LINES)
        } else {
            vec![binary_notice(self.bytes.len())]
        }
    }
}

struct App {
    path: String,
    entries: Vec<Entry>,
    selected: usize,
    viewer: Option<Viewer>,
    /// Set when the list cannot be read. "no volume mounted" is the normal one.
    notice: &'static str,
    /// Mouse position in screen pixels.
    cursor: (u32, u32),
    left_held: bool,
    click_row: Option<u32>,
}

impl App {
    fn new() -> App {
        let mut app = App {
            path: String::from("/"),
            entries: Vec::new(),
            selected: 0,
            viewer: None,
            notice: "",
            cursor: (0, 0),
            left_held: false,
            click_row: None,
        };
        app.refresh();
        app
    }

    /// Re-read the current directory. This is the only place that touches the
    /// volume for a listing.
    fn refresh(&mut self) {
        self.entries.clear();
        self.selected = 0;
        self.click_row = None;
        if !fs_mount::mounted() {
            self.notice = "no volume mounted";
            return;
        }
        match fs_mount::list(&self.path) {
            Ok(list) => {
                self.notice = "";
                for info in list {
                    self.entries
                        .push(Entry::new(&info.name, info.is_dir, info.size as u64));
                }
                sort_entries(&mut self.entries);
            }
            Err(error) => self.notice = error,
        }
    }

    fn select(&mut self, forward: bool) {
        self.selected = step_selection(self.selected, forward, self.entries.len());
        self.click_row = None;
    }

    fn up(&mut self) {
        let next = parent(&self.path);
        if next != self.path {
            self.path = next;
            self.refresh();
        }
    }

    fn open(&mut self) {
        let Some(entry) = self.entries.get(self.selected).cloned() else {
            return;
        };
        if entry.is_dir {
            self.path = join(&self.path, &entry.name);
            self.refresh();
            return;
        }
        let full = join(&self.path, &entry.name);
        match fs_mount::read_file(&full) {
            Ok(bytes) => {
                self.viewer = Some(Viewer {
                    name: entry.name,
                    bytes,
                    error: "",
                })
            }
            Err(error) => {
                self.viewer = Some(Viewer {
                    name: entry.name,
                    bytes: Vec::new(),
                    error,
                })
            }
        }
    }

    fn draw(&self, surface: &splash::Surface) {
        surface.clear();
        let cols = surface.cols();
        let rows = surface.rows();
        if cols < MIN_COLS || rows < MIN_ROWS {
            surface.text(0, 0, "Files: window too small", false);
            return;
        }
        let list_width = list_width(cols);
        let panel_width = panel_width(cols);
        let body_rows = body_rows(rows);

        let title = format!("Files  {}", self.path);
        surface.text(0, 0, &fit_name(&title, cols as usize), false);
        let mut column = 0;
        while column < cols {
            surface.cell(column, 1, b'-', false);
            column += 1;
        }

        if !self.notice.is_empty() {
            surface.text(0, BODY_TOP, self.notice, false);
        } else {
            let (first, count) =
                visible_window(self.selected, self.entries.len(), body_rows as usize);
            for offset in 0..count {
                let index = first + offset;
                let entry = &self.entries[index];
                let row = BODY_TOP + offset as u32;
                let selected = index == self.selected;
                if selected {
                    surface.select_row(row, 0, list_width);
                }
                let name_width = list_width.saturating_sub(SIZE_COLUMNS + 1) as usize;
                let mut label = fit_name(&entry.name, name_width);
                if entry.is_dir {
                    // A folder reads as a folder even when its name is cut.
                    label.push('/');
                }
                surface.text(0, row, &label, selected);
                let size = format!("{}", entry.size);
                let size_width = size.chars().count() as u32;
                let at = list_width.saturating_sub(size_width + 1);
                surface.text(at, row, &size, selected);
            }
        }

        let mut row = BODY_TOP;
        while row + 1 < rows {
            surface.cell(list_width, row, b'|', false);
            row += 1;
        }

        let panel_column = list_width + 2;
        let panel_text = panel_width.saturating_sub(2);
        match &self.viewer {
            Some(viewer) => {
                surface.text(
                    panel_column,
                    BODY_TOP,
                    &fit_name(&viewer.name, panel_text as usize),
                    false,
                );
                let lines = viewer.lines(panel_text);
                for (offset, line) in lines.iter().take(body_rows.saturating_sub(1) as usize).enumerate() {
                    surface.text(panel_column, BODY_TOP + 1 + offset as u32, line, false);
                }
            }
            None => {
                surface.text(panel_column, BODY_TOP, "no file open", false);
            }
        }

        let hint = "arrows move  enter open  backspace up  esc close";
        surface.text(0, rows - 1, &fit_name(hint, cols as usize), false);

        if let Some((column, row)) = surface.hit(self.cursor.0, self.cursor.1) {
            surface.select_row(row, column, column + 1);
        }
    }

    /// Apply one mouse report: move the cursor, select the row under it, and
    /// open the entry when the same row is clicked twice. Returns true when the
    /// window has to be drawn again.
    fn mouse(&mut self, surface: &splash::Surface, mouse: input::Mouse) -> bool {
        let width = surface.screen_width() as i32;
        let height = surface.screen_height() as i32;
        let x = (self.cursor.0 as i32 + mouse.dx).clamp(0, width.max(1) - 1);
        let y = (self.cursor.1 as i32 + mouse.dy).clamp(0, height.max(1) - 1);
        self.cursor = (x as u32, y as u32);

        let pressed = mouse.left();
        let clicked = pressed && !self.left_held;
        self.left_held = pressed;
        if !clicked {
            return true;
        }
        let Some((column, row)) = surface.hit(self.cursor.0, self.cursor.1) else {
            return true;
        };
        let body_end = surface.rows().saturating_sub(1);
        if column >= list_width(surface.cols()) || row < BODY_TOP || row >= body_end {
            return true;
        }
        let (first, count) =
            visible_window(self.selected, self.entries.len(), body_rows(surface.rows()) as usize);
        let offset = (row - BODY_TOP) as usize;
        if offset >= count {
            return true;
        }
        self.selected = first + offset;
        let again = self.click_row == Some(row);
        self.click_row = Some(row);
        if again {
            self.click_row = None;
            self.open();
        }
        true
    }
}

fn panel_width(cols: u32) -> u32 {
    (cols / 3).clamp(PANEL_MIN, PANEL_MAX)
}

fn list_width(cols: u32) -> u32 {
    cols.saturating_sub(panel_width(cols) + 1)
}

fn body_rows(rows: u32) -> u32 {
    rows.saturating_sub(3)
}

/// Wait a short, bounded time for the rest of a key sequence.
fn next_byte() -> Option<u8> {
    for _ in 0..SEQUENCE_SPINS {
        if let Some(byte) = input::try_read() {
            return Some(byte);
        }
        core::hint::spin_loop();
    }
    None
}

/// Open the window and take over the screen until it closes. A machine without
/// a framebuffer keeps its serial console: the call returns at once.
pub fn start() {
    let Some(surface) = splash::surface() else {
        return;
    };
    // A missing mouse is not an error; the window stays keyboard-only.
    input::init_mouse();
    let mut app = App::new();
    app.cursor = (surface.screen_width() / 2, surface.screen_height() / 2);
    app.draw(&surface);

    loop {
        let mut redraw = false;
        while let Some(mouse) = input::poll_mouse() {
            redraw |= app.mouse(&surface, mouse);
        }
        match input::try_read() {
            Some(0x1B) => {
                // Escape alone closes the window; ESC [ A..D are the arrows.
                if next_byte() == Some(b'[') {
                    match next_byte() {
                        Some(b'A') => {
                            app.select(false);
                            redraw = true;
                        }
                        Some(b'B') => {
                            app.select(true);
                            redraw = true;
                        }
                        Some(b'C') => {
                            app.open();
                            redraw = true;
                        }
                        Some(b'D') => {
                            app.up();
                            redraw = true;
                        }
                        _ => {}
                    }
                } else {
                    break;
                }
            }
            Some(b'\r') | Some(b'\n') => {
                app.open();
                redraw = true;
            }
            Some(0x08) | Some(0x7F) => {
                app.up();
                redraw = true;
            }
            Some(byte) => {
                // Not a window key: hand it back and let the shell have it.
                input::unread(byte);
                break;
            }
            None => {}
        }
        if redraw {
            app.draw(&surface);
        } else {
            crate::interrupts::idle();
        }
    }
    splash::release_surface();
}
