# Windows: focus, Alt+Tab and close

The window layer lives in `kernel/src/gfx/windows.rs`. It sits on the
compositor in `kernel/src/gfx/mod.rs` and is covered by the host test
`tests/windows.rs` (17 cases).

## Focus order

* The window used last is on top and gets the keyboard.
* `Alt+Tab` moves to the next window in the open order and wraps at the last.
* `Shift+Alt+Tab` moves back and wraps at the first.
* With no window open, both combinations do nothing.
* A mouse click focuses the topmost window under the pointer.

The focused title bar is the accent colour `0x00FFC14D`. Inactive title bars are
grey `0xFF4A505A`. The title is drawn with the existing 13x15 font from
`assets/font/angel-13x15.fnt`; no new font is added.

## Close box and keyboard

The close box is a small square at the right of the title bar, drawn from code
as an outline and an X. A left click in it closes only that window: its surface
is removed and the area is repainted from the background and the windows below.
Other windows keep running, and the program that opened the window is not closed
by the window layer. `Alt+F4` closes the focused window from the keyboard.

If pieces of windows overlap, the z-order is rewritten on every focus change and
both changed title bars are invalidated, so the next frame repaints the overlap
once and leaves no stale pixels.

## Events and the live layer

The window layer never polls the keyboard or sleeps. The input driver in
`kernel/src/input.rs` delivers the key chords and pointer clicks to
`kernel/src/gfx/platform.rs`, which calls the window manager and presents the
damaged frame. `gfx::platform::window_open`, `window_close`, `window_focus` and
`window_alt_tab` are the program-facing calls. A test hook on `Alt+1`, `Alt+2`
and `Alt+3` opens three cascaded windows in the boot proof.

`scripts/windows-proof.sh` boots the kernel under OVMF/QEMU and drives the live
layer with the QEMU monitor: it opens three windows, presses `Alt+Tab` twice,
closes the middle window, takes a screendump of each state, and reads the title
bar colours back from the framebuffer into the serial log. Its output goes to
`build/windows-proof/`: four PPM/PNG screendumps, the serial log and one pixel
report per state. At the probe points beside each title bar the log records
`#FFC14D` for the active window and `#4A505A` for inactive windows; the middle
window's probe reads `#101418` (the desktop) after its close.
