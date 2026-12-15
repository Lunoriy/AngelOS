# Files window

The Files window is the first view of the AngelFS volume on screen. It lists one
directory, moves through it with the keyboard or the mouse and shows a text file
in a panel on the right. It can also copy, rename and delete the selected entry.
A delete asks for a yes first; a rename and a copy take a new name in an input
line.

## Where it lives

| Piece | Where | What it does |
| --- | --- | --- |
| Pure model | `libs/files-view/src/lib.rs` | Sorting, name fitting, text detection, wrapping, the scroll window, the action state and the copy/rename tree walk |
| Window | `kernel/src/files_ui.rs` | Layout, drawing, keys, prompts, status, the viewer panel |
| Cells | `kernel/src/splash.rs` (`Surface`) | One character per 13x15 cell on the console grid |
| Listing | `kernel/src/fs_mount.rs` (`list`) | One directory of the mounted volume |
| Reading | `kernel/src/fs_mount.rs` (`read_file`) | File contents as bytes |
| Copy | `libs/files-view/src/lib.rs` (`copy_tree`) | Recursive copy over the raw volume calls |
| Rename | `libs/files-view/src/lib.rs` (`rename_tree`) | Copy, then recursive remove |
| Delete | `kernel/src/fs_mount.rs` (`unlink`, `rmdir`) | One file, or one empty directory |
| Keys | `kernel/src/input.rs`, `kernel/src/keymap.rs` | Serial, PS/2 and USB HID bytes, including F2, F5 and Delete |
| Mouse | `kernel/src/input.rs` (`init_mouse`, `poll_mouse`) | Polled PS/2 auxiliary port |

The window uses the text console grid that `splash.rs` owns, so it draws over
that grid and hands the screen back when it closes (`splash::release_surface`).
The compositor has its own path; this window does not draw into it.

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
| Last | The action prompt, the status line, or the key hint |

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
| Delete | Ask `Delete <name>? y/n`; nothing happens until `y` |
| F2 | Open a rename line with the current name |
| F5 | Open a copy line with `<name>.copy` |
| y, n | Answer the delete question; `n` cancels |
| Enter | In a prompt, accept the name |
| Escape | Cancel a prompt; otherwise close the window |
| Any other key | In the list, close the window; that key goes back to the input queue |

The last row is what keeps the window out of the way of a machine that is driven
over serial: the first command typed at boot closes the window and reaches the
shell unchanged. A prompt consumes only its own keys, so a stray letter cannot
reach the shell while a delete question is open.

While a prompt or a delete question is open, the arrows and Enter do not move
the selection. Escape cancels; the status line says `cancelled` and the volume
is not touched.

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

AngelFS version 2 caps a file at 256 KiB. The viewer still calls
`fs_mount::read_file` for the whole selected file, so a mounted file up to the
limit fits in memory; the VFS mirror itself stores only names, owners, modes and
sizes and reads file content from AngelFS block-wise.

## Writes and confirmation

The viewer is still read-only. The window has three write actions, and every one
is behind an accepted action:

- Delete calls `fs_mount::unlink` for a file and `fs_mount::rmdir` for a
directory. A directory with entries is refused with `directory is not empty`;
the window has no recursive delete.
- Rename copies the entry, then removes the old name. The prompt starts with the
current name and accepts a name in the same directory.
- Copy copies the entry to the new name. The prompt starts with `<name>.copy`
and accepts a name in the same directory. A folder is copied with all of its
entries.
- A name with `/`, a NUL byte, `.`, `..`, or more than 32 bytes is refused before
the volume is called and the status line says `invalid name`.

AngelFS has no copy or rename call. The window does not invent one: `copy_tree`
in `libs/files-view` composes the calls the volume already has (`stat`, `list`,
`read_file`, `create_file`, `write_file`, `mkdir`, `unlink`, `rmdir`). The only
new wrapper in `fs_mount` is `stat`, over the existing `Volume::stat`. The kernel
adapter supplies those raw calls; the tree walk itself is host-tested.

Copy is not atomic: each created file or directory is committed on its own. If a
later step fails, the code removes the partial destination before it reports the
error. A power loss cannot be rolled back. Rename is a copy followed by a
recursive remove. If the remove fails, the new copy stays and the error is
reported; it is not deleted. The status line reports the plain error from the
volume.

The volume must already be mounted. `vfs mount /mnt` mounts it; the window never
mounts, formats or unmounts anything. Without a mounted volume the list is
replaced by one line, `no volume mounted`, and a write reports
`no AngelFS volume is mounted` on the status line.

## Limits

- One directory at a time; no search, no sorting switch, no file metadata beyond
  a name and a size.
- Copy and rename stay in the current directory. There is no move to another
  directory and no destination path in the prompt.
- No recursive delete. An empty directory can be removed; a non-empty one shows
  `directory is not empty`.
- No scrolling inside the viewer, no horizontal scroll, no paging.
- 95 ASCII glyphs; a byte outside the font prints as `?`.
- The window opens once, on the boot path before the shell starts. A shell
  command to open it again is stage 2.
- Mouse input is decoded but has not been run on hardware.

## Tests

`libs/files-view` has 32 host tests. They cover the action state (the delete
question, a cancelled delete, a copy, a rename, a collision, a missing file and
an invalid name) and a tree walk over an in-memory volume (a file copy, a
recursive folder copy, a rename, an existing name, a missing source, a folder
copied into itself, and a delete that refuses a non-empty folder). Run them with
`cargo test -p files-view`. The kernel adapter is not host-tested: no test boots
the kernel, and the window still needs a real boot to confirm the keys, the
drawing and the mouse.

## See also

- [Storage](storage.md) — the block layer, AHCI/NVMe and the AngelFS volume.
- [Graphics](graphics.md) — the framebuffer, the font and the console grid.
- [VFS](vfs.md) — the kernel directory tree above the volume.
- [Documentation index](../README.md)
