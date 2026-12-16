//! FILES — the window that shows and changes the AngelFS volume.
//!
//! The window lists one directory: folders first, then files, each with its
//! size. The path sits in the title row, arrows move the selection, Enter opens
//! a folder or a file, Backspace goes up one level, and a double click does what
//! Enter does. The right panel prints the first 200 lines of a text file,
//! wrapped to the panel width; a file with no printable byte in its first 512
//! bytes is reported as a binary file with its size.
//!
//! Delete, F2 and F5 start a delete, a rename and a copy. A delete asks
//! `Delete <name>? y/n` and does nothing until `y`. A rename and a copy open an
//! input line with the current name or `<name>.copy`; Enter accepts, Escape
//! cancels. Every result, including an error, becomes one status line at the
//! bottom of the window.
//!
//! The viewer stays read-only. The raw write calls are `fs_mount::create_file`,
//! `write_file`, `mkdir`, `unlink` and `rmdir`; the copy and rename walk lives
//! in `files-view` and is host-tested there. Every write is reachable only
//! through an accepted action. The screen belongs to the console; the window
//! hands it back with [`splash::release_surface`] when it closes.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use files_view::{
    binary_notice, fit_name, is_text, join, leaf, parent, sort_entries, step_selection,
    visible_window, wrap_text, Action, Actions, Command, Entry, FileSystem, Node, MAX_VIEW_LINES,
};
use crate::{auth_gate, fs_mount, input, splash};
use crate::gfx::{self, Rect};
use crate::terminal::font8x16;

trait Canvas {
    fn cols(&self) -> u32;
    fn rows(&self) -> u32;
    fn screen_width(&self) -> u32;
    fn screen_height(&self) -> u32;
    fn clear(&mut self);
    fn cell(&mut self, column: u32, row: u32, byte: u8, selected: bool);
    fn hit(&self, x: u32, y: u32) -> Option<(u32, u32)>;
    fn text(&mut self, column: u32, row: u32, text: &str, selected: bool) -> u32 {
        let mut at = column;
        for byte in text.bytes() {
            self.cell(at, row, if byte.is_ascii() { byte } else { b'?' }, selected);
            at += 1;
        }
        at
    }
    fn select_row(&mut self, row: u32, from: u32, to: u32) {
        for column in from..to.min(self.cols()) { self.cell(column, row, b' ', true); }
    }
}

impl Canvas for splash::Surface {
    fn cols(&self) -> u32 { splash::Surface::cols(self) }
    fn rows(&self) -> u32 { splash::Surface::rows(self) }
    fn screen_width(&self) -> u32 { splash::Surface::screen_width(self) }
    fn screen_height(&self) -> u32 { splash::Surface::screen_height(self) }
    fn clear(&mut self) { splash::Surface::clear(self) }
    fn cell(&mut self, column: u32, row: u32, byte: u8, selected: bool) {
        splash::Surface::cell(self, column, row, byte, selected)
    }
    fn hit(&self, x: u32, y: u32) -> Option<(u32, u32)> { splash::Surface::hit(self, x, y) }
}

struct TileCanvas<'a> { surface: &'a mut gfx::Surface, rect: Rect, tint: u32, radius: i32 }

impl Canvas for TileCanvas<'_> {
    fn cols(&self) -> u32 { ((self.rect.width - 16).max(0) / 8) as u32 }
    fn rows(&self) -> u32 { ((self.rect.height - 16).max(0) / 16) as u32 }
    fn screen_width(&self) -> u32 { self.rect.right().max(0) as u32 }
    fn screen_height(&self) -> u32 { self.rect.bottom().max(0) as u32 }
    fn clear(&mut self) {
        self.surface.pixels.fill(0);
        self.surface.set_blur_radius(gfx::tokens::BLUR_RADIUS);
        let area = Rect::new(0, 0, self.rect.width, self.rect.height);
        if self.surface.shadow {
            self.surface.fill_round_rect(area, self.radius,
                self.tint);
        } else {
            self.surface.fill_rect(area, self.tint);
        }
    }
    fn cell(&mut self, column: u32, row: u32, byte: u8, selected: bool) {
        if column >= self.cols() || row >= self.rows() { return; }
        let x = 8 + column as i32 * 8;
        let y = 8 + row as i32 * 16;
        if selected { self.surface.fill_rect(Rect::new(x, y, 8, 16), gfx::tokens::SELECTION); }
        let glyph = font8x16::glyph(byte);
        for (dy, bits) in glyph.iter().enumerate() {
            for dx in 0..8 {
                if bits & (0x80 >> dx) != 0 {
                    self.surface.put(x + dx, y + dy as i32, gfx::tokens::PRIMARY);
                }
            }
        }
    }
    fn hit(&self, x: u32, y: u32) -> Option<(u32, u32)> {
        let x = x as i32 - self.rect.x - 8;
        let y = y as i32 - self.rect.y - 8;
        if x < 0 || y < 0 { return None; }
        let column = (x / 8) as u32;
        let row = (y / 16) as u32;
        if column < self.cols() && row < self.rows() { Some((column, row)) } else { None }
    }
}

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

/// The kernel implementation of the volume operations. It supplies the raw
/// calls `fs_mount` already has; `files-view` supplies the copy and rename walk.
struct VolumeFs;

impl FileSystem for VolumeFs {
    fn stat(&mut self, path: &str) -> Result<Node, String> {
        fs_mount::stat(path)
            .map(|info| Node {
                is_dir: info.is_dir,
                size: info.size as u64,
                uid: info.uid,
                gid: info.gid,
                mode: info.mode,
            })
            .map_err(String::from)
    }

    fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
        fs_mount::list(path)
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|info| Entry::new(&info.name, info.is_dir, info.size as u64))
                    .collect()
            })
            .map_err(String::from)
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
        fs_mount::read_file(path).map_err(String::from)
    }

    fn create_file(&mut self, path: &str, node: &Node, data: &[u8]) -> Result<(), String> {
        fs_mount::create_file(path, node.uid, node.gid, node.mode).map_err(String::from)?;
        if let Err(error) = fs_mount::write_file(path, data) {
            let _ = fs_mount::unlink(path);
            return Err(String::from(error));
        }
        Ok(())
    }

    fn mkdir(&mut self, path: &str, node: &Node) -> Result<(), String> {
        fs_mount::mkdir(path, node.uid, node.gid, node.mode).map_err(String::from)
    }

    fn remove(&mut self, path: &str, is_dir: bool) -> Result<(), String> {
        let result = if is_dir {
            fs_mount::rmdir(path)
        } else {
            fs_mount::unlink(path)
        };
        result.map_err(String::from)
    }
}

/// One key the window understands. Serial and PS/2 keys both arrive as bytes;
/// the escape sequences are decoded here.
enum Key {
    Up,
    Down,
    Left,
    Right,
    Delete,
    Function(u8),
    Escape,
    Other,
}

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
    /// The pending delete, rename or copy and the last status line.
    actions: Actions,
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
            actions: Actions::new(),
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
        self.refresh_selecting(None, 0);
    }

    /// Re-read the directory and put the selection on `select`, or on the
    /// nearest row at `fallback` when that name is gone.
    fn refresh_selecting(&mut self, select: Option<&str>, fallback: usize) {
        self.entries.clear();
        self.click_row = None;
        if !fs_mount::mounted() {
            self.notice = "no volume mounted";
            self.selected = 0;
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
            Err(error) => {
                self.notice = error;
                self.selected = 0;
                return;
            }
        }
        let mut selected = match select {
            Some(name) => self
                .entries
                .iter()
                .position(|entry| entry.name == name)
                .unwrap_or(fallback),
            None => fallback,
        };
        if self.entries.is_empty() {
            selected = 0;
        } else {
            selected = selected.min(self.entries.len() - 1);
        }
        self.selected = selected;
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

    fn selected_entry(&self) -> Option<Entry> {
        self.entries.get(self.selected).cloned()
    }

    fn start_delete(&mut self) {
        if let Some(entry) = self.selected_entry() {
            let path = join(&self.path, &entry.name);
            self.actions.delete(&entry.name, &path, entry.is_dir);
        }
    }

    fn start_rename(&mut self) {
        if let Some(entry) = self.selected_entry() {
            let path = join(&self.path, &entry.name);
            self.actions.rename(&entry.name, &path);
        }
    }

    fn start_copy(&mut self) {
        if let Some(entry) = self.selected_entry() {
            let path = join(&self.path, &entry.name);
            self.actions.copy(&entry.name, &path);
        }
    }

    /// Run one accepted command, then re-read the directory. A rename or copy
    /// selects its new name; a delete keeps the row position.
    fn perform(&mut self, command: Command) {
        let select = match &command {
            Command::Delete { .. } => None,
            Command::Rename { to, .. } | Command::Copy { to, .. } => {
                Some(String::from(leaf(to)))
            }
        };
        let old = self.selected;
        let changed = self.actions.execute(&mut VolumeFs, &command);
        if changed {
            self.viewer = None;
        }
        self.refresh_selecting(select.as_deref(), old);
    }

    fn draw(&self, surface: &mut impl Canvas) {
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
                for (offset, line) in lines
                    .iter()
                    .take(body_rows.saturating_sub(1) as usize)
                    .enumerate()
                {
                    surface.text(panel_column, BODY_TOP + 1 + offset as u32, line, false);
                }
            }
            None => {
                surface.text(panel_column, BODY_TOP, "no file open", false);
            }
        }

        let line = self.bottom_line();
        surface.text(0, rows - 1, &fit_name(&line, cols as usize), false);

        if let Some((column, row)) = surface.hit(self.cursor.0, self.cursor.1) {
            surface.select_row(row, column, column + 1);
        }
    }

    /// The last row is the action prompt, the status, or the key hint.
    fn bottom_line(&self) -> String {
        match &self.actions.action {
            Action::ConfirmDelete { name, .. } => format!("Delete {}? y/n", name),
            Action::Rename { input, .. } => format!("Rename to: {}_", input),
            Action::Copy { input, .. } => format!("Copy to: {}_", input),
            Action::None if !self.actions.status.is_empty() => self.actions.status.clone(),
            Action::None => String::from(
                "arrows move  enter open  del delete  F2 rename  F5 copy  esc close",
            ),
        }
    }

    /// Apply one mouse report: move the cursor, select the row under it, and
    /// open the entry when the same row is clicked twice. Returns true when the
    /// window has to be drawn again.
    fn mouse(&mut self, surface: &impl Canvas, mouse: input::Mouse) -> bool {
        if !self.actions.is_idle() {
            return false;
        }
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

/// Decode one escape sequence. A terminal sends arrows as `ESC [ A..D`, Delete
/// as `ESC [ 3 ~`, F2 as `ESC [ 1 2 ~` and F5 as `ESC [ 1 5 ~`. The PS/2 path
/// produces the same bytes. A lone Escape closes or cancels.
fn read_escape() -> Key {
    match next_byte() {
        Some(b'[') => match next_byte() {
            Some(b'A') => Key::Up,
            Some(b'B') => Key::Down,
            Some(b'C') => Key::Right,
            Some(b'D') => Key::Left,
            Some(b'3') => {
                if next_byte() == Some(b'~') {
                    Key::Delete
                } else {
                    Key::Other
                }
            }
            Some(b'1') => match next_byte() {
                Some(b'2') => {
                    if next_byte() == Some(b'~') {
                        Key::Function(2)
                    } else {
                        Key::Other
                    }
                }
                Some(b'5') => {
                    if next_byte() == Some(b'~') {
                        Key::Function(5)
                    } else {
                        Key::Other
                    }
                }
                _ => Key::Other,
            },
            _ => Key::Other,
        },
        Some(b'O') => match next_byte() {
            Some(b'P') => Key::Function(1),
            Some(b'Q') => Key::Function(2),
            Some(b'R') => Key::Function(3),
            Some(b'S') => Key::Function(4),
            _ => Key::Other,
        },
        Some(_) => Key::Escape,
        None => Key::Escape,
    }
}

pub struct Session { app: App }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SessionAction { None, Redraw, Close }

impl Session {
    pub fn new() -> Self { Self { app: App::new() } }

    pub fn paint(&self, surface: &mut gfx::Surface, rect: Rect) {
        self.paint_with_alpha(surface, rect, (gfx::tokens::GLASS_TINT >> 24) as u8);
    }

    pub fn paint_with_alpha(&self, surface: &mut gfx::Surface, rect: Rect, alpha: u8) {
        self.paint_with_style(surface, rect, alpha, gfx::tokens::FLOAT_RADIUS);
    }

    pub fn paint_with_style(&self, surface: &mut gfx::Surface, rect: Rect, alpha: u8,
        radius: i32) {
        let tint = ((alpha as u32) << 24) | (gfx::tokens::GLASS_TINT & 0x00ff_ffff);
        let mut canvas = TileCanvas { surface, rect, tint, radius };
        self.app.draw(&mut canvas);
    }

    pub fn click(&mut self, surface: &mut gfx::Surface, rect: Rect, x: i32, y: i32) -> bool {
        self.app.cursor = (x.max(0) as u32, y.max(0) as u32);
        let canvas = TileCanvas { surface, rect, tint: gfx::tokens::GLASS_TINT,
            radius: gfx::tokens::FLOAT_RADIUS };
        let clicked = self.app.mouse(&canvas, input::Mouse { dx: 0, dy: 0, buttons: 1 });
        self.app.mouse(&canvas, input::Mouse { dx: 0, dy: 0, buttons: 0 });
        clicked
    }

    pub fn key(&mut self, byte: u8) -> SessionAction {
        match byte {
            0x1B => match read_escape() {
                Key::Up if self.app.actions.is_idle() => self.app.select(false),
                Key::Down if self.app.actions.is_idle() => self.app.select(true),
                Key::Right if self.app.actions.is_idle() => self.app.open(),
                Key::Left if self.app.actions.is_idle() => self.app.up(),
                Key::Delete if self.app.actions.is_idle() => self.app.start_delete(),
                Key::Function(2) if self.app.actions.is_idle() => self.app.start_rename(),
                Key::Function(5) if self.app.actions.is_idle() => self.app.start_copy(),
                Key::Escape if self.app.actions.is_idle() => return SessionAction::Close,
                Key::Escape => { self.app.actions.cancel(); },
                _ => return SessionAction::None,
            },
            b'\r' | b'\n' => {
                if self.app.actions.is_idle() { self.app.open(); }
                else if let Some(command) = self.app.actions.submit() { self.app.perform(command); }
            }
            0x08 | 0x7F => {
                if self.app.actions.is_idle() { self.app.up(); }
                else { self.app.actions.backspace(); }
            }
            b'y' | b'Y' if matches!(self.app.actions.action, Action::ConfirmDelete { .. }) => {
                if let Some(command) = self.app.actions.confirm_delete(true) { self.app.perform(command); }
            }
            b'n' | b'N' if matches!(self.app.actions.action, Action::ConfirmDelete { .. }) => {
                self.app.actions.confirm_delete(false);
            }
            byte if !self.app.actions.is_idle() => self.app.actions.push(byte),
            _ => return SessionAction::None,
        }
        SessionAction::Redraw
    }
}

/// Open the window and take over the screen until it closes. A machine without
/// a framebuffer keeps its serial console: the call returns at once. Before a
/// successful login the gate refuses both the user files and the surface.
pub fn start() {
    if auth_gate::authorize(auth_gate::Scope::UserFiles).is_err() {
        return;
    }
    let Ok(Some(mut surface)) = auth_gate::desktop_surface(splash::surface) else {
        return;
    };
    // A missing mouse is not an error; the window stays keyboard-only.
    input::init_mouse();
    let mut app = App::new();
    app.cursor = (surface.screen_width() / 2, surface.screen_height() / 2);
    app.draw(&mut surface);

    loop {
        let mut redraw = false;
        while let Some(mouse) = input::poll_mouse() {
            redraw |= app.mouse(&surface, mouse);
        }
        match input::try_read() {
            Some(0x1B) => match read_escape() {
                Key::Up => {
                    if app.actions.is_idle() {
                        app.select(false);
                        redraw = true;
                    }
                }
                Key::Down => {
                    if app.actions.is_idle() {
                        app.select(true);
                        redraw = true;
                    }
                }
                Key::Right => {
                    if app.actions.is_idle() {
                        app.open();
                        redraw = true;
                    }
                }
                Key::Left => {
                    if app.actions.is_idle() {
                        app.up();
                        redraw = true;
                    }
                }
                Key::Delete => {
                    if app.actions.is_idle() {
                        app.start_delete();
                        redraw = true;
                    }
                }
                Key::Function(2) => {
                    if app.actions.is_idle() {
                        app.start_rename();
                        redraw = true;
                    }
                }
                Key::Function(5) => {
                    if app.actions.is_idle() {
                        app.start_copy();
                        redraw = true;
                    }
                }
                Key::Escape => {
                    if app.actions.is_idle() {
                        break;
                    }
                    app.actions.cancel();
                    redraw = true;
                }
                Key::Function(_) | Key::Other => {}
            },
            Some(b'\r') | Some(b'\n') => {
                if app.actions.is_idle() {
                    app.open();
                    redraw = true;
                } else if let Some(command) = app.actions.submit() {
                    app.perform(command);
                    redraw = true;
                }
            }
            Some(0x08) | Some(0x7F) => {
                if app.actions.is_idle() {
                    app.up();
                    redraw = true;
                } else {
                    app.actions.backspace();
                    redraw = true;
                }
            }
            Some(b'y') | Some(b'Y')
                if matches!(app.actions.action, Action::ConfirmDelete { .. }) =>
            {
                if let Some(command) = app.actions.confirm_delete(true) {
                    app.perform(command);
                }
                redraw = true;
            }
            Some(b'n') | Some(b'N')
                if matches!(app.actions.action, Action::ConfirmDelete { .. }) =>
            {
                app.actions.confirm_delete(false);
                redraw = true;
            }
            Some(byte) if !app.actions.is_idle() => {
                app.actions.push(byte);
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
            app.draw(&mut surface);
        } else {
            crate::interrupts::idle();
        }
    }
    splash::release_surface();
}
