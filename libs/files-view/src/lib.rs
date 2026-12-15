//! FILES VIEW — the pure model behind the Files window.
//!
//! This crate knows nothing about the framebuffer, the disk or the keyboard. It
//! sorts a directory listing, fits a name into a column, decides whether a file
//! is text, wraps it to a panel width and computes the visible slice of a long
//! list. `kernel/src/files_ui.rs` draws it; the host tests exercise it.
//!
//! The window can also copy, rename and delete. This crate holds those rules and
//! the tree walk that copies a folder; the kernel supplies the raw volume calls.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

/// First bytes inspected when deciding between text and binary.
pub const PROBE_BYTES: usize = 512;
/// Lines the viewer shows before it stops reading.
pub const MAX_VIEW_LINES: usize = 200;
/// Marker that replaces the tail of a name that does not fit.
pub const ELLIPSIS: &str = "...";

/// One row of the list. `size` is the byte count AngelFS reports; a directory
/// keeps its own size and is drawn with a trailing slash instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

impl Entry {
    pub fn new(name: &str, is_dir: bool, size: u64) -> Entry {
        Entry {
            name: name.to_string(),
            is_dir,
            size,
        }
    }
}

/// Compare two names without allocating. ASCII case is folded so `README` and
/// `readme` land next to each other; a tie falls back to length and then to the
/// bytes, which keeps the order stable on any input.
fn cmp_name(left: &str, right: &str) -> Ordering {
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    let shared = left_bytes.len().min(right_bytes.len());
    let mut index = 0;
    while index < shared {
        let a = left_bytes[index].to_ascii_lowercase();
        let b = right_bytes[index].to_ascii_lowercase();
        if a != b {
            return a.cmp(&b);
        }
        index += 1;
    }
    left_bytes
        .len()
        .cmp(&right_bytes.len())
        .then_with(|| left_bytes.cmp(right_bytes))
}

/// Folders first, then files, each group by name.
pub fn sort_entries(entries: &mut Vec<Entry>) {
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| cmp_name(&left.name, &right.name))
    });
}

/// Cut a name to `width` columns. A cut name keeps `width - 3` characters and
/// ends with three dots, so the result never exceeds `width`. A name with no
/// room for the dots is cut hard.
pub fn fit_name(name: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if name.chars().count() <= width {
        return name.to_string();
    }
    if width <= ELLIPSIS.len() {
        return name.chars().take(width).collect();
    }
    let mut out: String = name.chars().take(width - ELLIPSIS.len()).collect();
    out.push_str(ELLIPSIS);
    out
}

/// A file is text when at least one byte of its first 512 bytes is printable.
/// Tab, newline and carriage return count as text; everything else does not.
/// An empty file has no printable byte and is therefore binary.
pub fn is_text(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(PROBE_BYTES)];
    probe
        .iter()
        .any(|byte| matches!(*byte, b'\t' | b'\n' | b'\r') || (0x20..=0x7E).contains(byte))
}

/// The line the viewer shows instead of a file it cannot print.
pub fn binary_notice(size: usize) -> String {
    format!("binary file, {} bytes", size)
}

/// Split text into display lines. A line longer than `width` is broken at
/// `width` columns, carriage returns are dropped, and the result stops after
/// `max_lines` lines.
pub fn wrap_text(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if width == 0 || max_lines == 0 {
        return lines;
    }
    for raw in text.split('\n') {
        if lines.len() >= max_lines {
            break;
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut used = 0usize;
        for character in line.chars() {
            if used == width {
                lines.push(core::mem::take(&mut current));
                used = 0;
                if lines.len() >= max_lines {
                    return lines;
                }
            }
            current.push(character);
            used += 1;
        }
        lines.push(current);
    }
    lines
}

/// The visible slice of a list. Selection moves first, this follows: the window
/// ends at the selection and holds `rows` entries when the list is long enough.
pub fn visible_window(selected: usize, total: usize, rows: usize) -> (usize, usize) {
    if total == 0 || rows == 0 {
        return (0, 0);
    }
    let selected = selected.min(total - 1);
    let first = if selected + 1 > rows {
        selected + 1 - rows
    } else {
        0
    };
    (first, rows.min(total - first))
}

/// One directory level up. The root is its own parent, so going up from `/`
/// returns `/` and never underflows.
pub fn parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return String::from("/");
    }
    match trimmed.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(index) => trimmed[..index].to_string(),
    }
}

/// Join a directory and an entry name. The root does not double its slash.
pub fn join(directory: &str, name: &str) -> String {
    let base = directory.trim_end_matches('/');
    if base.is_empty() {
        format!("/{}", name)
    } else {
        format!("{}/{}", base, name)
    }
}

/// Move the selection by one row. It stops at the ends instead of wrapping.
pub fn step_selection(selected: usize, forward: bool, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    let last = total - 1;
    let current = selected.min(last);
    if forward {
        (current + 1).min(last)
    } else {
        current.saturating_sub(1)
    }
}

/// A write command the window has accepted. Paths are absolute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Delete {
        name: String,
        path: String,
        is_dir: bool,
    },
    Rename {
        name: String,
        from: String,
        to: String,
    },
    Copy {
        name: String,
        from: String,
        to: String,
    },
}

/// What a copy has to carry over to the new entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub is_dir: bool,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
}

impl Node {
    pub fn file(size: u64) -> Node {
        Node {
            is_dir: false,
            size,
            uid: 0,
            gid: 0,
            mode: 0o644,
        }
    }

    pub fn dir() -> Node {
        Node {
            is_dir: true,
            size: 0,
            uid: 0,
            gid: 0,
            mode: 0o755,
        }
    }
}

/// The volume operations the window needs. The kernel implements the raw calls
/// over `fs_mount`; the host tests use an in-memory tree. Copy, rename and
/// delete have default bodies, so an implementation only supplies the calls the
/// volume already has.
pub trait FileSystem {
    fn stat(&mut self, _path: &str) -> Result<Node, String> {
        Err(String::from("stat is not implemented"))
    }

    fn list(&mut self, _path: &str) -> Result<Vec<Entry>, String> {
        Err(String::from("list is not implemented"))
    }

    fn read(&mut self, _path: &str) -> Result<Vec<u8>, String> {
        Err(String::from("read is not implemented"))
    }

    fn create_file(&mut self, _path: &str, _node: &Node, _data: &[u8]) -> Result<(), String> {
        Err(String::from("create_file is not implemented"))
    }

    fn mkdir(&mut self, _path: &str, _node: &Node) -> Result<(), String> {
        Err(String::from("mkdir is not implemented"))
    }

    fn remove(&mut self, _path: &str, _is_dir: bool) -> Result<(), String> {
        Err(String::from("remove is not implemented"))
    }

    fn delete(&mut self, path: &str, is_dir: bool) -> Result<(), String> {
        self.remove(path, is_dir)
    }

    fn copy(&mut self, from: &str, to: &str) -> Result<(), String> {
        copy_tree(self, from, to)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        rename_tree(self, from, to)
    }
}

/// What the window is waiting for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    ConfirmDelete {
        name: String,
        path: String,
        is_dir: bool,
    },
    Rename {
        name: String,
        from: String,
        input: String,
    },
    Copy {
        name: String,
        from: String,
        input: String,
    },
}

/// The action line and the status line of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actions {
    pub action: Action,
    pub status: String,
}

impl Actions {
    pub fn new() -> Actions {
        Actions {
            action: Action::None,
            status: String::new(),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.action == Action::None
    }

    fn begin(&mut self) {
        self.status.clear();
    }

    pub fn delete(&mut self, name: &str, path: &str, is_dir: bool) {
        self.begin();
        self.action = Action::ConfirmDelete {
            name: name.to_string(),
            path: path.to_string(),
            is_dir,
        };
    }

    pub fn rename(&mut self, name: &str, path: &str) {
        self.begin();
        self.action = Action::Rename {
            name: name.to_string(),
            from: path.to_string(),
            input: name.to_string(),
        };
    }

    pub fn copy(&mut self, name: &str, path: &str) {
        self.begin();
        self.action = Action::Copy {
            name: name.to_string(),
            from: path.to_string(),
            input: format!("{}.copy", name),
        };
    }

    /// Drop the pending action. Returns true when there was one.
    pub fn cancel(&mut self) -> bool {
        let pending = !self.is_idle();
        self.action = Action::None;
        if pending {
            self.status = String::from("cancelled");
        }
        pending
    }

    pub fn push(&mut self, byte: u8) {
        if !(0x20..=0x7E).contains(&byte) {
            return;
        }
        match &mut self.action {
            Action::Rename { input, .. } | Action::Copy { input, .. } => {
                if input.len() < MAX_NAME_BYTES {
                    input.push(byte as char);
                }
            }
            _ => {}
        }
    }

    pub fn backspace(&mut self) {
        match &mut self.action {
            Action::Rename { input, .. } | Action::Copy { input, .. } => {
                input.pop();
            }
            _ => {}
        }
    }

    /// Answer the delete question. `false` cancels and touches nothing.
    pub fn confirm_delete(&mut self, yes: bool) -> Option<Command> {
        let Action::ConfirmDelete {
            name,
            path,
            is_dir,
        } = &self.action
        else {
            return None;
        };
        if !yes {
            self.cancel();
            return None;
        }
        let command = Command::Delete {
            name: name.clone(),
            path: path.clone(),
            is_dir: *is_dir,
        };
        self.action = Action::None;
        Some(command)
    }

    /// Accept the name in a rename or copy prompt.
    pub fn submit(&mut self) -> Option<Command> {
        let command = match &self.action {
            Action::Rename { name, from, input } => {
                if input == name {
                    self.status = String::from("name unchanged");
                    self.action = Action::None;
                    return None;
                }
                if !valid_name(input) {
                    self.status = String::from("invalid name");
                    return None;
                }
                Command::Rename {
                    name: name.clone(),
                    from: from.clone(),
                    to: join(&parent(from), input),
                }
            }
            Action::Copy { name, from, input } => {
                if !valid_name(input) {
                    self.status = String::from("invalid name");
                    return None;
                }
                Command::Copy {
                    name: name.clone(),
                    from: from.clone(),
                    to: join(&parent(from), input),
                }
            }
            _ => return None,
        };
        self.action = Action::None;
        Some(command)
    }

    /// Run one accepted command and turn its result into the status line.
    pub fn execute<F: FileSystem>(&mut self, fs: &mut F, command: &Command) -> bool {
        match run(fs, command) {
            Ok(message) => {
                self.status = message;
                true
            }
            Err(error) => {
                self.status = error;
                false
            }
        }
    }
}

impl Default for Actions {
    fn default() -> Self {
        Actions::new()
    }
}

/// The longest name AngelFS and the VFS accept.
pub const MAX_NAME_BYTES: usize = 32;

/// A name that stays inside the current directory.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.bytes().any(|byte| byte == b'/' || byte == 0)
}

/// The last component of an absolute path.
pub fn leaf(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// Run one command against a volume and return the status line.
pub fn run<F: FileSystem>(fs: &mut F, command: &Command) -> Result<String, String> {
    match command {
        Command::Delete {
            name,
            path,
            is_dir,
        } => {
            fs.delete(path, *is_dir)?;
            Ok(format!("deleted {}", name))
        }
        Command::Rename { name, from, to } => {
            fs.rename(from, to)?;
            Ok(format!("renamed {} to {}", name, leaf(to)))
        }
        Command::Copy { name, from, to } => {
            fs.copy(from, to)?;
            Ok(format!("copied {} to {}", name, leaf(to)))
        }
    }
}

/// True when `to` sits below the directory `from`.
fn under_path(from: &str, to: &str) -> bool {
    let parent = from.trim_end_matches('/');
    if parent.is_empty() {
        return false;
    }
    let child = to.trim_end_matches('/');
    child.starts_with(parent) && child.as_bytes().get(parent.len()) == Some(&b'/')
}

/// Copy one file or one whole folder. A folder is created first, then each
/// child is copied. A failure removes the partial destination before it is
/// reported, so the source and the destination stay usable.
pub fn copy_tree<F: FileSystem + ?Sized>(fs: &mut F, from: &str, to: &str) -> Result<(), String> {
    let node = fs.stat(from)?;
    if under_path(from, to) {
        return Err(String::from("cannot copy a folder into itself"));
    }
    if fs.stat(to).is_ok() {
        return Err(String::from("destination already exists"));
    }
    copy_node(fs, from, to, &node)
}

fn copy_node<F: FileSystem + ?Sized>(
    fs: &mut F,
    from: &str,
    to: &str,
    node: &Node,
) -> Result<(), String> {
    if node.is_dir {
        fs.mkdir(to, node)?;
        let entries = match fs.list(from) {
            Ok(entries) => entries,
            Err(error) => {
                let _ = remove_tree(fs, to);
                return Err(error);
            }
        };
        for entry in entries {
            let child_from = join(from, &entry.name);
            let child_to = join(to, &entry.name);
            let child_node = match fs.stat(&child_from) {
                Ok(node) => node,
                Err(error) => {
                    let _ = remove_tree(fs, to);
                    return Err(error);
                }
            };
            if let Err(error) = copy_node(fs, &child_from, &child_to, &child_node) {
                let _ = remove_tree(fs, to);
                return Err(error);
            }
        }
        Ok(())
    } else {
        let data = match fs.read(from) {
            Ok(data) => data,
            Err(error) => {
                let _ = remove_tree(fs, to);
                return Err(error);
            }
        };
        fs.create_file(to, node, &data)
    }
}

/// Rename is a copy followed by a recursive remove. It is not atomic. If the
/// remove fails, the new copy stays and the error is reported; the old name may
/// be partly gone, so the window never deletes the copy on this path.
pub fn rename_tree<F: FileSystem + ?Sized>(fs: &mut F, from: &str, to: &str) -> Result<(), String> {
    copy_tree(fs, from, to)?;
    remove_tree(fs, from)
}

/// Remove a file, or a folder after every child is gone. A folder that still
/// has entries is refused by the volume.
fn remove_tree<F: FileSystem + ?Sized>(fs: &mut F, path: &str) -> Result<(), String> {
    let node = fs.stat(path)?;
    if node.is_dir {
        for entry in fs.list(path)? {
            remove_tree(fs, &join(path, &entry.name))?;
        }
        fs.remove(path, true)
    } else {
        fs.remove(path, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn folders_sort_before_files_then_by_name() {
        let mut entries = vec![
            Entry::new("zeta.txt", false, 10),
            Entry::new("beta", true, 0),
            Entry::new("Alpha.txt", false, 4),
            Entry::new("alpha", true, 0),
            Entry::new("README", false, 99),
        ];
        sort_entries(&mut entries);
        assert_eq!(names(&entries), vec!["alpha", "beta", "Alpha.txt", "README", "zeta.txt"]);
    }

    #[test]
    fn a_name_that_fits_is_untouched() {
        assert_eq!(fit_name("boot.log", 20), "boot.log");
        assert_eq!(fit_name("boot.log", 8), "boot.log");
    }

    #[test]
    fn a_long_name_ends_with_three_dots_and_never_overflows() {
        let fitted = fit_name("a-very-long-file-name-with-detail.txt", 12);
        assert_eq!(fitted, "a-very-lo...");
        assert_eq!(fitted.chars().count(), 12);
    }

    #[test]
    fn a_column_narrower_than_the_dots_is_cut_hard() {
        assert_eq!(fit_name("abcdef", 2), "ab");
        assert_eq!(fit_name("abcdef", 0), "");
    }

    #[test]
    fn printable_bytes_mean_text() {
        assert!(is_text(b"hello\nworld"));
        assert!(is_text(b"\n"));
        assert!(is_text(&[0, 0, b'a']));
    }

    #[test]
    fn no_printable_byte_means_binary() {
        assert!(!is_text(&[0u8, 1, 2, 3, 0xFF]));
        assert!(!is_text(b""));
        assert!(!is_text(&[0x80, 0x81, 0x90]));
    }

    #[test]
    fn only_the_first_512_bytes_are_inspected() {
        let mut bytes = vec![0u8; PROBE_BYTES];
        bytes.extend_from_slice(b"printable");
        assert!(!is_text(&bytes));
    }

    #[test]
    fn binary_notice_counts_all_bytes() {
        assert_eq!(binary_notice(1234), "binary file, 1234 bytes");
        assert_eq!(binary_notice(0), "binary file, 0 bytes");
    }

    #[test]
    fn long_lines_wrap_at_the_panel_width() {
        let lines = wrap_text("abcdefgh\nij", 4, 200);
        assert_eq!(lines, vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn carriage_returns_are_dropped_and_empty_lines_kept() {
        let lines = wrap_text("one\r\n\r\ntwo\r\n", 40, 200);
        assert_eq!(lines, vec!["one", "", "two", ""]);
    }

    #[test]
    fn the_viewer_stops_after_200_lines() {
        let mut text = String::new();
        for _ in 0..500 {
            text.push_str("line\n");
        }
        let lines = wrap_text(&text, 40, MAX_VIEW_LINES);
        assert_eq!(lines.len(), MAX_VIEW_LINES);
        assert_eq!(lines[0], "line");
        assert_eq!(lines[MAX_VIEW_LINES - 1], "line");
    }

    #[test]
    fn the_scroll_window_follows_a_long_list() {
        assert_eq!(visible_window(0, 100, 10), (0, 10));
        assert_eq!(visible_window(9, 100, 10), (0, 10));
        assert_eq!(visible_window(10, 100, 10), (1, 10));
        assert_eq!(visible_window(99, 100, 10), (90, 10));
        assert_eq!(visible_window(3, 7, 10), (0, 7));
        assert_eq!(visible_window(0, 0, 10), (0, 0));
        assert_eq!(visible_window(5, 10, 0), (0, 0));
        assert_eq!(visible_window(500, 10, 4), (6, 4));
    }

    #[test]
    fn going_up_from_the_root_stays_at_the_root() {
        assert_eq!(parent("/"), "/");
        assert_eq!(parent(""), "/");
        assert_eq!(parent("/logs"), "/");
        assert_eq!(parent("/logs/boot"), "/logs");
        assert_eq!(parent("/logs/boot/"), "/logs");
    }

    #[test]
    fn paths_join_without_a_double_slash() {
        assert_eq!(join("/", "logs"), "/logs");
        assert_eq!(join("/logs", "boot.txt"), "/logs/boot.txt");
        assert_eq!(join("/logs/", "boot.txt"), "/logs/boot.txt");
    }

    #[test]
    fn the_selection_stops_at_both_ends() {
        assert_eq!(step_selection(0, true, 3), 1);
        assert_eq!(step_selection(2, true, 3), 2);
        assert_eq!(step_selection(0, false, 3), 0);
        assert_eq!(step_selection(1, false, 3), 0);
        assert_eq!(step_selection(7, true, 0), 0);
    }

    #[derive(Default)]
    struct FakeFs {
        calls: Vec<String>,
        error: Option<String>,
    }

    impl FileSystem for FakeFs {
        fn delete(&mut self, path: &str, is_dir: bool) -> Result<(), String> {
            self.calls.push(format!("delete {} {}", path, is_dir));
            match &self.error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        }

        fn copy(&mut self, from: &str, to: &str) -> Result<(), String> {
            self.calls.push(format!("copy {} {}", from, to));
            match &self.error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        }

        fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
            self.calls.push(format!("rename {} {}", from, to));
            match &self.error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        }
    }

    #[test]
    fn rename_prompt_starts_with_the_current_name() {
        let mut actions = Actions::new();
        actions.rename("note.txt", "/note.txt");
        assert_eq!(
            actions.action,
            Action::Rename {
                name: String::from("note.txt"),
                from: String::from("/note.txt"),
                input: String::from("note.txt"),
            }
        );
    }

    #[test]
    fn copy_prompt_suggests_a_free_name() {
        let mut actions = Actions::new();
        actions.copy("note.txt", "/note.txt");
        assert_eq!(
            actions.action,
            Action::Copy {
                name: String::from("note.txt"),
                from: String::from("/note.txt"),
                input: String::from("note.txt.copy"),
            }
        );
    }

    #[test]
    fn delete_waits_for_a_yes() {
        let mut actions = Actions::new();
        actions.delete("note.txt", "/note.txt", false);
        assert!(matches!(
            actions.action,
            Action::ConfirmDelete { .. }
        ));
    }

    #[test]
    fn a_cancelled_delete_does_nothing() {
        let mut actions = Actions::new();
        let fs = FakeFs::default();
        actions.delete("note.txt", "/note.txt", false);
        assert!(actions.confirm_delete(false).is_none());
        assert!(actions.is_idle());
        assert_eq!(actions.status, "cancelled");
        assert!(fs.calls.is_empty());
    }

    #[test]
    fn delete_runs_and_reports_done() {
        let mut actions = Actions::new();
        let mut fs = FakeFs::default();
        actions.delete("note.txt", "/note.txt", false);
        let command = actions.confirm_delete(true).unwrap();
        assert!(actions.execute(&mut fs, &command));
        assert_eq!(actions.status, "deleted note.txt");
        assert_eq!(fs.calls, vec!["delete /note.txt false"]);
    }

    #[test]
    fn copy_runs_and_reports_done() {
        let mut actions = Actions::new();
        let mut fs = FakeFs::default();
        actions.copy("note.txt", "/logs/note.txt");
        let command = actions.submit().unwrap();
        assert!(actions.execute(&mut fs, &command));
        assert_eq!(actions.status, "copied note.txt to note.txt.copy");
        assert_eq!(
            fs.calls,
            vec!["copy /logs/note.txt /logs/note.txt.copy"]
        );
    }

    #[test]
    fn rename_runs_and_reports_done() {
        let mut actions = Actions::new();
        let mut fs = FakeFs::default();
        actions.rename("old.txt", "/old.txt");
        if let Action::Rename { input, .. } = &mut actions.action {
            *input = String::from("new.txt");
        }
        let command = actions.submit().unwrap();
        assert!(actions.execute(&mut fs, &command));
        assert_eq!(actions.status, "renamed old.txt to new.txt");
        assert_eq!(fs.calls, vec!["rename /old.txt /new.txt"]);
    }

    #[test]
    fn a_name_collision_is_reported_in_plain_words() {
        let mut actions = Actions::new();
        let mut fs = FakeFs {
            error: Some(String::from("name already exists")),
            ..FakeFs::default()
        };
        actions.copy("note.txt", "/note.txt");
        let command = actions.submit().unwrap();
        assert!(!actions.execute(&mut fs, &command));
        assert_eq!(actions.status, "name already exists");
    }

    #[test]
    fn a_missing_file_is_reported_in_plain_words() {
        let mut actions = Actions::new();
        let mut fs = FakeFs {
            error: Some(String::from("no such file or directory")),
            ..FakeFs::default()
        };
        actions.rename("gone.txt", "/gone.txt");
        if let Action::Rename { input, .. } = &mut actions.action {
            *input = String::from("still-gone.txt");
        }
        let command = actions.submit().unwrap();
        assert!(!actions.execute(&mut fs, &command));
        assert_eq!(actions.status, "no such file or directory");
    }

    #[test]
    fn an_invalid_name_never_reaches_the_volume() {
        let mut actions = Actions::new();
        let fs = FakeFs::default();
        actions.rename("note.txt", "/note.txt");
        if let Action::Rename { input, .. } = &mut actions.action {
            *input = String::from("../escape");
        }
        assert!(actions.submit().is_none());
        assert_eq!(actions.status, "invalid name");
        assert!(matches!(actions.action, Action::Rename { .. }));
        assert!(fs.calls.is_empty());
    }

    #[derive(Clone)]
    struct MemNode {
        path: String,
        node: Node,
        data: Vec<u8>,
    }

    /// A small in-memory volume with the same rules the kernel adapter uses:
    /// names are unique, a folder is created before its children, and only an
    /// empty folder can be removed.
    struct MemoryFs {
        nodes: Vec<MemNode>,
    }

    impl MemoryFs {
        fn new() -> MemoryFs {
            MemoryFs {
                nodes: vec![MemNode {
                    path: String::from("/"),
                    node: Node::dir(),
                    data: Vec::new(),
                }],
            }
        }

        fn dir(&mut self, path: &str) {
            self.nodes.push(MemNode {
                path: path.to_string(),
                node: Node::dir(),
                data: Vec::new(),
            });
        }

        fn file(&mut self, path: &str, data: &[u8]) {
            self.nodes.push(MemNode {
                path: path.to_string(),
                node: Node::file(data.len() as u64),
                data: data.to_vec(),
            });
        }

        fn find(&self, path: &str) -> Option<&MemNode> {
            self.nodes.iter().find(|node| node.path == path)
        }

        fn children(&self, path: &str) -> Vec<&MemNode> {
            self.nodes
                .iter()
                .filter(|node| node.path != path && parent(&node.path) == path)
                .collect()
        }
    }

    impl FileSystem for MemoryFs {
        fn stat(&mut self, path: &str) -> Result<Node, String> {
            self.find(path)
                .map(|node| node.node.clone())
                .ok_or_else(|| String::from("no such file or directory"))
        }

        fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
            let node = self
                .find(path)
                .ok_or_else(|| String::from("no such file or directory"))?;
            if !node.node.is_dir {
                return Err(String::from("not a directory"));
            }
            let mut entries: Vec<Entry> = self
                .children(path)
                .iter()
                .map(|node| Entry::new(leaf(&node.path), node.node.is_dir, node.node.size))
                .collect();
            sort_entries(&mut entries);
            Ok(entries)
        }

        fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.find(path)
                .filter(|node| !node.node.is_dir)
                .map(|node| node.data.clone())
                .ok_or_else(|| String::from("no such file or directory"))
        }

        fn create_file(&mut self, path: &str, node: &Node, data: &[u8]) -> Result<(), String> {
            if self.find(path).is_some() {
                return Err(String::from("destination already exists"));
            }
            if self
                .find(&parent(path))
                .map(|parent| !parent.node.is_dir)
                .unwrap_or(true)
            {
                return Err(String::from("no such file or directory"));
            }
            self.nodes.push(MemNode {
                path: path.to_string(),
                node: Node {
                    is_dir: false,
                    size: data.len() as u64,
                    uid: node.uid,
                    gid: node.gid,
                    mode: node.mode,
                },
                data: data.to_vec(),
            });
            Ok(())
        }

        fn mkdir(&mut self, path: &str, node: &Node) -> Result<(), String> {
            if self.find(path).is_some() {
                return Err(String::from("destination already exists"));
            }
            if self
                .find(&parent(path))
                .map(|parent| !parent.node.is_dir)
                .unwrap_or(true)
            {
                return Err(String::from("no such file or directory"));
            }
            self.nodes.push(MemNode {
                path: path.to_string(),
                node: Node {
                    is_dir: true,
                    size: 0,
                    uid: node.uid,
                    gid: node.gid,
                    mode: node.mode,
                },
                data: Vec::new(),
            });
            Ok(())
        }

        fn remove(&mut self, path: &str, is_dir: bool) -> Result<(), String> {
            let index = self
                .nodes
                .iter()
                .position(|node| node.path == path)
                .ok_or_else(|| String::from("no such file or directory"))?;
            if self.nodes[index].node.is_dir != is_dir {
                return Err(String::from("wrong entry type"));
            }
            if is_dir && !self.children(path).is_empty() {
                return Err(String::from("directory is not empty"));
            }
            self.nodes.remove(index);
            Ok(())
        }
    }

    #[test]
    fn the_tree_copy_keeps_the_source_and_copies_the_bytes() {
        let mut fs = MemoryFs::new();
        fs.file("/note.txt", b"hello");
        fs.copy("/note.txt", "/note.copy").unwrap();
        assert_eq!(fs.read("/note.txt").unwrap(), b"hello");
        assert_eq!(fs.read("/note.copy").unwrap(), b"hello");
    }

    #[test]
    fn the_tree_copy_walks_a_folder() {
        let mut fs = MemoryFs::new();
        fs.dir("/logs");
        fs.file("/logs/boot.txt", b"boot");
        fs.dir("/logs/old");
        fs.file("/logs/old/note.txt", b"note");
        fs.copy("/logs", "/backup").unwrap();
        assert_eq!(fs.read("/backup/boot.txt").unwrap(), b"boot");
        assert_eq!(fs.read("/backup/old/note.txt").unwrap(), b"note");
    }

    #[test]
    fn the_tree_rename_removes_the_old_name() {
        let mut fs = MemoryFs::new();
        fs.file("/old.txt", b"data");
        fs.rename("/old.txt", "/new.txt").unwrap();
        assert!(fs.stat("/old.txt").is_err());
        assert_eq!(fs.read("/new.txt").unwrap(), b"data");
    }

    #[test]
    fn the_tree_copy_refuses_an_existing_name() {
        let mut fs = MemoryFs::new();
        fs.file("/a.txt", b"a");
        fs.file("/b.txt", b"b");
        assert_eq!(
            fs.copy("/a.txt", "/b.txt").unwrap_err(),
            "destination already exists"
        );
    }

    #[test]
    fn the_tree_copy_reports_a_missing_source() {
        let mut fs = MemoryFs::new();
        assert_eq!(
            fs.copy("/gone.txt", "/new.txt").unwrap_err(),
            "no such file or directory"
        );
    }

    #[test]
    fn the_tree_copy_does_not_put_a_folder_inside_itself() {
        let mut fs = MemoryFs::new();
        fs.dir("/logs");
        assert_eq!(
            fs.copy("/logs", "/logs/inner").unwrap_err(),
            "cannot copy a folder into itself"
        );
    }

    #[test]
    fn the_tree_delete_removes_a_file_and_refuses_a_full_folder() {
        let mut fs = MemoryFs::new();
        fs.file("/note.txt", b"x");
        fs.delete("/note.txt", false).unwrap();
        assert!(fs.stat("/note.txt").is_err());
        fs.dir("/logs");
        fs.file("/logs/a.txt", b"a");
        assert_eq!(
            fs.delete("/logs", true).unwrap_err(),
            "directory is not empty"
        );
    }
}
