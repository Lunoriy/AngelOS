# Editor — `edit <file>`

The kernel shell can write a file, but only one line at a time: `write <path>
<text>` replaces the whole file with the words on the command line. That is
enough to test the VFS and not enough to change a configuration file. `edit` is
the smallest tool that closes the gap: a full-screen editor that loads a file
through the VFS, lets a person change it, and writes it back to the same path.

```
angel> edit /etc/motd
```

## What the screen shows

Three parts, top to bottom:

* the file text, as many rows as the console has minus two,
* the status row: file name, `line L:C of N`, `[read only]` when the file cannot
  be written, `*` when the buffer has unsaved changes, and the last message
  (`saved 42 bytes`, `save failed: permission denied`),
* the help row: `^S save   ^Q quit   Tab: 4 spaces   PgUp/PgDn page   Home/End
  line`.

## Keys

| Key | Action |
| --- | --- |
| arrows | move the cursor, also across line ends |
| Home, End | start and end of the current line |
| PageUp, PageDown | one screen of text rows |
| Backspace | delete before the cursor; at the start of a line, join it to the one above |
| Delete | delete under the cursor; at the end of a line, join the next line |
| Enter | split the line at the cursor |
| Tab | insert four spaces |
| Ctrl-S | save through the VFS to the same path |
| Ctrl-Q | quit; with unsaved changes it asks first, and only `y` throws them away |

Vertical movement keeps the column the cursor aimed for: down over a short line
and back up returns to the long one. The window scrolls when the cursor would
leave it, vertically and sideways, so the cursor is always on screen.

## How it is built

The feature is four pieces:

| File | Holds |
| --- | --- |
| `kernel/src/editor/mod.rs` | the buffer and the screen model, no kernel dependency |
| `kernel/src/editor/platform.rs` | the key loop, the paint, the VFS load and save |
| `kernel/src/shell.rs` | the `edit` command and its help entry |
| `kernel/src/terminal/platform.rs` | the three cursor sequences the paint uses |

`editor/mod.rs` keeps the file as lines of bytes and a cursor. A tab stays a tab
byte and is expanded only while drawing, so saving never rewrites a character
the user did not touch. `Editor::key` turns one key into a buffer change and
returns `Outcome::Idle`, `Save` or `Quit`; `Editor::render` fills the screen
rows. Both are ordinary functions over owned data, which is why the host test
drives them directly.

`editor/platform.rs` is the thin machine-dependent part: it reads bytes from
`input`, maps them to `Key`, paints the frame with `serial::emit_raw` (the boot
log ring does not get a full screen per keystroke), and saves through
`vfs::write_file`.

The paint uses three ANSI commands only: `ESC[2J` to clear, `ESC[K` to erase to
the end of a row, and `ESC[r;cH` to place the cursor. The serial terminal applies
them itself. The terminal widget on the framebuffer used to swallow every escape
sequence and apply none, so `terminal/platform.rs` now applies those three; a
colour code is still consumed and ignored, exactly as before.

Arrow keys already reached the shell as `ESC [ A` through `ESC [ D` from both
keyboards, PS/2 and USB HID, because both reduce a key to a set-1 make code.
Home, End, PageUp, PageDown and Delete now do the same: `input.rs` maps them to
the `ESC [ 1 ~`, `4 ~`, `5 ~`, `6 ~` and `3 ~` forms, and the editor accepts both
that form and the `ESC O H` form a serial terminal sends.

## Saving

A save writes the whole buffer through `vfs::write_file` to the path the editor
was opened with. The VFS checks the permission bits, mirrors the file into the
mounted AngelFS volume when one is mounted, and persists the file table to the
store.

Before the first frame the editor asks `vfs::writable`. A file the shell account
cannot write is marked `[read only]` in the status row, editing is refused with
`read only: editing is off`, and Ctrl-S answers `read only: nothing saved`. The
editor does not pretend to save and does not lose work that was never written.

A save that fails keeps the buffer dirty and shows the VFS error. A save that
reaches the VFS but not the disk says `saved in RAM, disk write failed: <error>`,
because the VFS keeps the change and reports the disk failure separately.

## What it cannot do yet

* **ASCII only.** A byte outside printable ASCII is drawn as `?` and saved
  unchanged; the 8x16 font has no other glyphs.
* **No undo, no search, no syntax highlight, no word wrap, no mouse, no
  multiple files.** The buffer is one file and the history is one.
* **Files up to 256 KiB.** That is the VFS and AngelFS file limit
  (`vfs::FILE_CONTENT_MAX`, `angelfs::MAX_FILE_BYTES`); a larger file is not
  loaded, and a save that would grow past the limit is refused by the VFS with
  its error in the status row. The editor still keeps the whole buffer in
  memory.
* **Atomic save only on a mounted AngelFS volume.** A save below a mount point
  goes through `Volume::write_file`, which commits old or new content across a
  crash. Outside a mount the legacy `ANGELFIL` table overwrites fixed slots and
  is not crash-safe; it also caps persistence at 16 files of 4096 bytes.
* **Line ends become LF**, and a file without a final newline gains one when it
  is saved. CRLF files load correctly.
* **No reload.** If another writer changes the file, the editor does not notice.
* **The cursor is the terminal's cursor.** It is placed with `ESC[r;cH`. A
  serial terminal and the terminal widget follow that command; the direct
  framebuffer console that runs when the compositor does not start handles
  `2J`, `H` and `K` only, so there the text is right and the cursor sits at the
  top left instead of on the edit position.
* **One repaint per key.** The whole screen is written again on every keypress.
  That is cheap at 80x24 and it is why partial repaint can wait.

## Tests

`tests/editor.rs` compiles `kernel/src/editor/mod.rs` into a host binary and runs
19 tests: loading and saving the text, a character at the cursor, Enter splitting
a line, Backspace and Delete joining lines, Tab inserting spaces, arrows over a
long line, the column kept on a vertical move, PageUp and PageDown, the view
scrolling with the cursor through a 100-line file, rows never wider than the
grid, sideways scrolling on a long line, the status row naming the file and the
cursor, the read-only status, the help row, a save that writes the buffer, a save
that refuses a read-only file, a failed save that keeps the buffer dirty, and
Ctrl-Q asking before it drops changes. `scripts/test.sh` runs the binary and
requires every declared test to run.

These tests do not boot the kernel. Drawing on the real console, decoding a real
keyboard, the CSI handling in the widget and the on-disk save path are only
proven by `make test` in QEMU, and by a person opening a file on a booted
machine.
