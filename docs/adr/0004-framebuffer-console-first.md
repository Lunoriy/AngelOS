# ADR-0004: Framebuffer console before any compositor

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

The machine has a framebuffer from the moment the firmware hands over, and the
kernel has a serial port. A shell is needed early, on hardware that may have no
serial console at all. A compositor, a window manager and a font renderer are
weeks of work and would block the shell.

## Decision

Write a fixed-cell text console straight into the linear framebuffer, and treat
everything graphical as later work.

- One bitmap font, 13x15, 95 glyphs, alpha-as-grey (`assets/font/angel-13x15.fnt`).
- A fixed grid with a 16 px margin, at most 160 columns and 32 rows
  (`kernel/src/splash.rs:670`).
- A small set of control characters and three CSI sequences
  (`kernel/src/splash.rs:747`).
- A boot banner painted from a build-time raw RGBA asset
  (`kernel/src/splash.rs:22`).
- Serial output is mirrored into the console, so one code path serves both
  (`kernel/src/splash.rs:717`).

There is no double buffer, no dirty-rectangle tracking and no GPU driver. Pixels
are written when the writer runs.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| VGA text mode | unavailable after `ExitBootServices` on a GOP-only firmware, and limited to 80x25 |
| A compositor first | needs an event loop, surfaces, alpha blending and a pointer before a shell exists |
| A vector font | needs a rasteriser and a glyph cache; the bitmap font is one 18 KiB file |
| Serial only | a laptop with no COM1 would show nothing |
| A terminal emulator in ring 3 | the syscall ABI has no file or tty calls yet |

## Consequences

- The display is a terminal. No windows, no colour, no images after boot, no
  cursor (`docs/architecture/graphics.md`).
- A full screen clears instead of scrolling, because there is no scrollback
  buffer.
- The console draws with the CPU. On a 1280x800 surface a full clear is a million
  pixel writes; it is fast enough for a shell and not fast enough for a UI.
- Text that is not ASCII prints nothing on screen even though it reaches the
  serial log.
- The design brief for a real interface is written down and unimplemented
  (`docs/design/visual-direction.md`).

## Limits

- This record does not decide the compositor design. It only says the console
  came first.
- The font is 13x15 with no fallback and no scaling. A different panel size
  changes the grid, not the glyphs.

## See also

- [Architecture: graphics](../architecture/graphics.md)
- [Design: visual direction](../design/visual-direction.md)
- [Architecture: boot](../architecture/boot.md)
- [Decision index](README.md)
