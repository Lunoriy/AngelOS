//! FILES VIEW — the pure model behind the Files window.
//!
//! This crate knows nothing about the framebuffer, the disk or the keyboard. It
//! sorts a directory listing, fits a name into a column, decides whether a file
//! is text, wraps it to a panel width and computes the visible slice of a long
//! list. `kernel/src/files_ui.rs` draws it; the host tests exercise it.
//!
//! The window is read-only. Nothing in this crate can write: it takes slices and
//! returns owned strings.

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
}
