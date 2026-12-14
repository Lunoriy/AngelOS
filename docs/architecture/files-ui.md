# Files window

The Files window is the first view of the AngelFS volume on screen. It lists one
directory, moves through it with the keyboard or the mouse and shows a text file
in a panel on the right. It reads. It cannot write, rename or delete anything.

## Where it lives

| Piece | Where | What it does |
| --- | --- | --- |
| Pure model | `libs/files-view/src/lib.rs` | Sorting, name fitting, text detection, wrapping, the scroll window |
| Window | `kernel/src/files_ui.rs` | Layout, drawing, keys, mouse, the viewer panel |
| Cells | `kernel/src/splash.rs` (`Surface`) | One character per 13x15 cell on the console grid |
| Listing | `kernel/src/fs_mount.rs` (`list`) | One directory of the mounted volume |
| Reading | `kernel/src/fs_mount.rs` (`read_file`) | File contents as bytes |
| Mouse | `kernel/src/input.rs` (`init_mouse`, `poll_mouse`) | Polled PS/2 auxiliary port |

`main` has no window manager and no compositor. The display is the text console
that `splash.rs` owns, so the window draws over that grid and hands the screen
back when it closes (`splash::release_surface`). There is no second surface to
compose against.

## The screen

```
Files  /logs
---------------------------------------| boot.txt
logs/                                 8 | line one of boot.txt
boot.txt                             17 | line two
readme                               42 |
```

| Row | Content |
| --- | --- |
| 0 | `Files` and the current path, cut to the width |
| 1 | A rule |
| 2 to rows-2 | The list on the left, the viewer on the right |
| Last | The key hint |

The panel takes a third of the width, between 16 and 40 columns. The list keeps
the rest minus one divider column. A folder is drawn with a trailing slash; a
file is drawn with its byte count right-aligned. Names that do not fit are cut
to `width - 3` characters and end in three dots, so a row never overflows.

The list follows the selection: once the selection passes the last visible row,
the window starts one entry lower. A directory with more entries than rows
scrolls; the selection never leaves the screen.

## Keys

| Key | Action |
| --- | --- |
| Up, Down | Move the selection; it stops at both ends |
| Enter, Right | Open: a folder is entered, a file goes to the viewer |
| Backspace, Left | One level up; at the root it stays at the root |
| Escape | Close the window and return to the shell |
| Any other key | Close the window; that key goes back to the input queue |

The last row is what keeps the window out of the way of a machine that is driven
over serial: the first command typed at boot closes the window and reaches the
shell unchanged.

## Mouse

A left click selects the entry under the pointer. Two clicks on the same row
open it. A double click is the second click on that row before any other event;
there is no wall clock in this path, so the pair is what counts, not a delay.

The pointer is a filled cell. It starts at the centre of the screen.

`kernel/src/input.rs` brings the auxiliary PS/2 port up with `0xA8`, `0xF6` and
`0xF4` and polls three-byte packets; no interrupt is installed. If the
controller is missing or does not acknowledge, the window stays keyboard-only.
No mouse driver existed before this window, and the packets are decoded here for
the first time, so treat pointer input as untested until it has run on a machine
with a real or emulated mouse.

## The viewer

The panel shows the first 200 lines of the selected file, wrapped at the panel
width; a longer line is broken, not scrolled. `\r` is dropped. A file with no
printable byte in its first 512 bytes is shown as `binary file, <n> bytes`
instead, where `n` is the whole file size. Tab, newline and carriage return
count as text. An empty file has no printable byte and is therefore reported as
binary.

AngelFS caps a file at 4096 bytes, so a whole file fits in memory.

## Why it is read-only

The window can reach exactly two volume calls: `fs_mount::list` for the
directory and `fs_mount::read_file` for the panel. Neither takes a mutable path
argument beyond the volume lock the kernel already owns, and neither writes a
block.

`fs_mount` does expose `format`, `create_file`, `write_file`, `mkdir`, `unlink`
and `rmdir`, but `files_ui.rs` does not name a single one of them. A reviewer can
check that with a grep for `write`, `create`, `unlink`, `rmdir` and `format` in
that file: the only hits are this reasoning. There is also no mode, command or
key that would turn the window into an editor, so there is no future path where
a keystroke reaches a write call by accident.

The volume must already be mounted. `vfs mount /mnt` mounts it; the window never
mounts, formats or unmounts anything. Without a mounted volume the list is
replaced by one line, `no volume mounted`, and the window still moves, closes and
hands the screen back.

## Limits

- One directory at a time; no search, no sorting switch, no file metadata beyond
  a name and a size.
- No scrolling inside the viewer, no horizontal scroll, no paging.
- 95 ASCII glyphs; a byte outside the font prints as `?`.
- The window opens once, on the boot path before the shell starts. A shell
  command to open it again is stage 2.
- Mouse input is decoded but has not been run on hardware.

## See also

- [Storage](storage.md) — the block layer, AHCI/NVMe and the AngelFS volume.
- [Graphics](graphics.md) — the framebuffer, the font and the console grid.
- [VFS](vfs.md) — the kernel directory tree above the volume.
- [Documentation index](../README.md)
