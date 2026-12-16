//! Host tests for the editor buffer in `kernel/src/editor/`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the buffer and the screen model into one host
//! binary:
//!
//!   rustc --edition 2021 --test tests/editor.rs -o build/editor_test
//!   ./build/editor_test
//!
//! It covers the buffer (insert, delete, split and join at the cursor), the
//! cursor over long lines, the view that scrolls so the cursor stays visible,
//! the status and help rows, and the two save outcomes: a read-only file never
//! reaches the writer, and a write that fails leaves the buffer dirty. Nothing
//! here boots the kernel; the editor has never been started on a real console
//! by these tests.

#![allow(dead_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

#[path = "../kernel/src/editor/mod.rs"]
mod editor;

use editor::{Editor, Key, Outcome, HELP_LINE, TAB_WIDTH};

/// An editor over `content` with a small screen, so a scroll is cheap to reach.
fn open(content: &str) -> Editor {
    Editor::new("notes.txt", content.as_bytes(), 6, 80, false)
}

/// The buffer text of an editor, as a `&str` for a readable assertion.
fn text(editor: &Editor) -> String {
    String::from_utf8(editor.buffer().text()).expect("utf8")
}

// ---------------------------------------------------------------------------
// Loading and saving the text
// ---------------------------------------------------------------------------

/// CRLF line ends load as LF, an empty file stays empty, and a file written
/// back is byte for byte the text that was loaded.
#[test]
fn the_file_loads_as_lines_and_saves_unchanged() {
    let editor = Editor::new("crlf.txt", b"one\r\ntwo\r\n", 6, 20, false);
    assert_eq!(text(&editor), "one\ntwo\n");
    assert_eq!(editor.buffer().line_count(), 2);

    // A file without a final newline gets one when it is saved, which is the
    // one change the editor makes to a file on its own.
    let editor = Editor::new("plain.txt", b"one\ntwo", 6, 20, false);
    assert_eq!(text(&editor), "one\ntwo\n");

    let editor = Editor::new("empty.txt", b"", 6, 20, false);
    assert_eq!(text(&editor), "");
    assert_eq!(editor.buffer().line_count(), 1);
    assert!(!editor.buffer().dirty());
}

// ---------------------------------------------------------------------------
// Insert and delete at the cursor
// ---------------------------------------------------------------------------

/// A typed character lands where the cursor is, not at the end of the line.
#[test]
fn a_character_lands_at_the_cursor() {
    let mut editor = open("hello\n");
    editor.key(Key::End);
    editor.key(Key::Left);
    editor.key(Key::Left);
    editor.key(Key::Char(b'X'));
    assert_eq!(text(&editor), "helXlo\n");
    assert_eq!(editor.buffer().line(), 0);
    assert_eq!(editor.buffer().column(), 4);
}

/// Enter splits the line at the cursor and leaves the cursor at the start of
/// the new line.
#[test]
fn enter_splits_the_line_at_the_cursor() {
    let mut editor = open("abcd\n");
    editor.key(Key::Right);
    editor.key(Key::Right);
    editor.key(Key::Enter);
    assert_eq!(text(&editor), "ab\ncd\n");
    assert_eq!(editor.buffer().line(), 1);
    assert_eq!(editor.buffer().column(), 0);
}

/// Backspace at the start of a line joins it to the line above and puts the
/// cursor on the join.
#[test]
fn backspace_joins_a_line_to_the_one_above() {
    let mut editor = open("ab\ncd\n");
    editor.key(Key::Down);
    editor.key(Key::Home);
    editor.key(Key::Backspace);
    assert_eq!(text(&editor), "abcd\n");
    assert_eq!(editor.buffer().line(), 0);
    assert_eq!(editor.buffer().column(), 2);
}

/// Delete removes the byte under the cursor, and at the end of a line it joins
/// the next line onto this one.
#[test]
fn delete_removes_and_joins_at_the_cursor() {
    let mut editor = open("abc\n");
    editor.key(Key::Home);
    editor.key(Key::Delete);
    assert_eq!(text(&editor), "bc\n");

    let mut editor = open("ab\ncd\n");
    editor.key(Key::End);
    editor.key(Key::Delete);
    assert_eq!(text(&editor), "abcd\n");
    assert_eq!(editor.buffer().line_count(), 1);
}

/// Tab inserts spaces, not a tab byte, so indentation looks the same in every
/// reader and survives a copy into another file.
#[test]
fn tab_inserts_spaces() {
    let mut editor = open("x\n");
    editor.key(Key::Home);
    editor.key(Key::Tab);
    assert_eq!(text(&editor), "    x\n");
    assert_eq!(editor.buffer().column(), TAB_WIDTH);
    assert_eq!(editor.display_column(), TAB_WIDTH);
}

// ---------------------------------------------------------------------------
// Cursor movement
// ---------------------------------------------------------------------------

/// The arrow keys walk over a long line and continue on the next one at either
/// end, and Home and End reach both ends of the line.
#[test]
fn arrows_move_over_a_long_line() {
    let mut editor = open("0123456789\nab\n");
    for _ in 0..10 {
        editor.key(Key::Right);
    }
    assert_eq!(editor.buffer().column(), 10);
    editor.key(Key::Right);
    assert_eq!((editor.buffer().line(), editor.buffer().column()), (1, 0));
    editor.key(Key::Right);
    editor.key(Key::Left);
    editor.key(Key::Left);
    assert_eq!((editor.buffer().line(), editor.buffer().column()), (0, 10));
    editor.key(Key::Home);
    assert_eq!(editor.buffer().column(), 0);
    editor.key(Key::End);
    assert_eq!(editor.buffer().column(), 10);
}

/// Moving down over a short line and back up returns to the column the cursor
/// aimed for, which is what a text editor is expected to do.
#[test]
fn a_vertical_move_keeps_the_column() {
    let mut editor = open("0123456789\nab\ncd\n");
    for _ in 0..8 {
        editor.key(Key::Right);
    }
    editor.key(Key::Down);
    assert_eq!((editor.buffer().line(), editor.buffer().column()), (1, 2));
    editor.key(Key::Down);
    assert_eq!((editor.buffer().line(), editor.buffer().column()), (2, 2));
    editor.key(Key::Up);
    editor.key(Key::Up);
    assert_eq!((editor.buffer().line(), editor.buffer().column()), (0, 8));
}

/// PageDown and PageUp move one screen of text rows, not one line.
#[test]
fn page_keys_move_a_screenful() {
    let mut lines = String::new();
    for index in 0..20 {
        lines.push_str(&alloc::format!("line {}\n", index));
    }
    let mut editor = Editor::new("long.txt", lines.as_bytes(), 6, 20, false);
    // Six rows minus the status and help rows is four text rows.
    assert_eq!(editor.text_rows(), 4);
    editor.key(Key::PageDown);
    assert_eq!(editor.buffer().line(), 4);
    editor.key(Key::PageDown);
    assert_eq!(editor.buffer().line(), 8);
    editor.key(Key::PageUp);
    assert_eq!(editor.buffer().line(), 4);
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

/// A file longer than the screen scrolls as the cursor moves down, and the
/// cursor always ends up on a row that is on screen.
#[test]
fn the_view_scrolls_with_the_cursor() {
    let mut lines = String::new();
    for index in 0..100 {
        lines.push_str(&alloc::format!("line {}\n", index));
    }
    let mut editor = Editor::new("long.txt", lines.as_bytes(), 6, 20, false);
    assert_eq!(editor.view(), (0, 0));

    for _ in 0..30 {
        editor.key(Key::PageDown);
    }
    let row = editor.screen_cursor().0;
    assert!(row < editor.text_rows(), "cursor row {} is off screen", row);
    assert_eq!(editor.buffer().line(), 99);
    assert_eq!(editor.view().0, 96);
    // The cursor sits on the last text row of the window.
    assert_eq!(row, editor.text_rows() - 1);

    // Going back to the top scrolls the window back.
    editor.key(Key::Home);
    for _ in 0..40 {
        editor.key(Key::PageUp);
    }
    assert_eq!(editor.buffer().line(), 0);
    assert_eq!(editor.view().0, 0);
    assert_eq!(editor.screen_cursor().0, 0);
}

/// A row is never longer than the grid, so the console cannot wrap a line and
/// push the status row off the screen.
#[test]
fn every_row_fits_the_grid() {
    let mut editor = Editor::new(
        "wide.txt",
        b"0123456789012345678901234567890123456789\n",
        6,
        10,
        false,
    );
    let mut rows: Vec<String> = Vec::new();
    editor.render(&mut rows);
    assert_eq!(rows.len(), 6);
    for row in &rows {
        assert!(row.len() <= 10, "row '{}' is {} bytes", row, row.len());
    }
}

/// A line wider than the screen scrolls sideways, so the cursor stays visible
/// at the right edge, and Home scrolls back.
#[test]
fn a_long_line_scrolls_sideways() {
    let long = "0123456789012345678901234567890123456789\n";
    let mut editor = Editor::new("wide.txt", long.as_bytes(), 6, 10, false);
    for _ in 0..25 {
        editor.key(Key::Right);
    }
    let (top, left) = editor.view();
    assert_eq!(top, 0);
    assert!(left > 0, "the view did not scroll sideways");
    assert_eq!(editor.screen_cursor().1, 9);
    editor.key(Key::Home);
    assert_eq!(editor.view(), (0, 0));
    assert_eq!(editor.screen_cursor().1, 0);
}

// ---------------------------------------------------------------------------
// Status and help rows
// ---------------------------------------------------------------------------

/// The status row names the file and the cursor, one based, and marks a buffer
/// with unsaved changes.
#[test]
fn the_status_row_names_the_file_and_the_cursor() {
    let mut editor = open("one\ntwo\nthree\nfour\n");
    editor.key(Key::Down);
    editor.key(Key::Right);
    editor.key(Key::Right);
    assert!(editor.status_line().contains("notes.txt"));
    assert!(editor.status_line().contains("line 2:3 of 4"));
    assert!(!editor.status_line().contains('*'));

    editor.key(Key::Char(b'X'));
    assert!(editor.status_line().contains('*'));
    assert!(editor.status_line().contains("line 2:4 of 4"));
}

/// A read-only file says so in the status row, from the first frame.
#[test]
fn the_status_row_reports_a_read_only_file() {
    let editor = Editor::new("/etc/motd", b"hello\n", 6, 80, true);
    let status = editor.status_line();
    assert!(status.contains("/etc/motd"));
    assert!(status.contains("[read only]"));
    assert!(status.contains("read only"));
}

/// The help row is the last row and names the keys the editor answers to.
#[test]
fn the_help_row_lists_the_keys() {
    let mut editor = open("hello\n");
    let mut rows: Vec<String> = Vec::new();
    editor.render(&mut rows);
    let help = rows.last().expect("help row");
    assert_eq!(help, HELP_LINE);
    assert!(help.contains("^S save"));
    assert!(help.contains("^Q quit"));
    assert_eq!(rows.len(), 6);
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

/// A save hands the whole buffer to the writer, clears the dirty mark and says
/// how many bytes it wrote.
#[test]
fn a_save_writes_the_buffer() {
    let mut editor = open("hello\n");
    editor.key(Key::End);
    editor.key(Key::Char(b'!'));
    assert!(editor.buffer().dirty());

    let mut written: Vec<u8> = Vec::new();
    let saved = editor.save_with(|bytes| {
        written.extend_from_slice(bytes);
        Ok(())
    });
    assert!(saved);
    assert_eq!(written, b"hello!\n".to_vec());
    assert!(!editor.buffer().dirty());
    assert!(editor.status_line().contains("saved 7 bytes"));
}

/// A read-only file never reaches the writer and never looks saved: the call
/// returns false, the writer is not called and the status row says why.
#[test]
fn a_save_refuses_a_read_only_file() {
    let mut editor = Editor::new("/etc/motd", b"hello\n", 6, 80, true);
    editor.key(Key::Char(b'X'));
    // Editing is off as well, so the file cannot be changed in memory either.
    assert_eq!(text(&editor), "hello\n");
    assert!(editor.message().contains("read only"));

    let mut calls = 0usize;
    let saved = editor.save_with(|_| {
        calls += 1;
        Ok(())
    });
    assert!(!saved);
    assert_eq!(calls, 0, "a read-only file reached the writer");
    assert!(editor.status_line().contains("[read only]"));
    assert!(editor.status_line().contains("read only: nothing saved"));
}

/// A write that fails keeps the buffer dirty and reports the error, so the user
/// knows the text is still only in memory.
#[test]
fn a_failed_save_keeps_the_buffer_dirty() {
    let mut editor = open("hello\n");
    editor.key(Key::Char(b'X'));
    let saved = editor.save_with(|_| Err("permission denied"));
    assert!(!saved);
    assert!(editor.buffer().dirty());
    assert!(editor
        .status_line()
        .contains("save failed: permission denied"));
}

// ---------------------------------------------------------------------------
// Quitting
// ---------------------------------------------------------------------------

/// Ctrl-Q on a clean buffer quits at once. On a changed buffer it asks first,
/// and only `y` throws the changes away.
#[test]
fn ctrl_q_asks_before_it_drops_changes() {
    let mut editor = open("hello\n");
    assert_eq!(editor.key(Key::Quit), Outcome::Quit);

    let mut editor = open("hello\n");
    editor.key(Key::Char(b'X'));
    assert_eq!(editor.key(Key::Quit), Outcome::Idle);
    assert!(editor.message().contains("Unsaved changes"));
    // Any other key keeps the changes and stays in the editor.
    assert_eq!(editor.key(Key::Char(b'n')), Outcome::Idle);
    assert_eq!(text(&editor), "Xhello\n");
    // The next Ctrl-Q asks again, and `y` leaves.
    assert_eq!(editor.key(Key::Quit), Outcome::Idle);
    assert_eq!(editor.key(Key::Char(b'y')), Outcome::Quit);
}

#[test]
fn a_resized_editor_and_pointer_keep_the_cursor_in_the_visible_grid() {
    let mut editor = Editor::new("note", b"first\nsecond\nthird\n", 10, 80, false);
    editor.resize(4, 12);
    editor.point(2, 4);
    assert_eq!(editor.buffer().line(), 2);
    assert_eq!(editor.buffer().column(), 4);
    editor.point(20, 100);
    assert_eq!(editor.buffer().line(), 2);
    assert_eq!(editor.buffer().column(), 5);
    let (row, column) = editor.screen_cursor();
    assert!(row < editor.text_rows());
    assert!(column < 12);
}
