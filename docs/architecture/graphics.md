# Graphics: framebuffer and compositor

This page describes how AngelOS! puts pixels on the display. The kernel is the
only writer; there is no user-space graphics server yet.

Status of this page: the compositor below is implemented in
`kernel/src/gfx/mod.rs` and covered by host tests in `tests/gfx.rs`. It has not
been run on a booted machine in the environment that wrote this page; see
"Verification" at the end.

## The framebuffer

Firmware hands over one GOP surface. Only its geometry survives
`ExitBootServices`, and it travels across the `BootInfo` handoff as a `Screen`:

| field    | meaning                                              |
| -------- | ---------------------------------------------------- |
| `base`   | physical address of the first visible pixel          |
| `width`  | visible width in pixels                              |
| `height` | visible height in pixels                             |
| `stride` | pixels per scan line, never smaller than `width`     |
| `format` | GOP pixel format 0 (R, G, B in memory), 1 (B, G, R)  |

`kernel/src/splash.rs` still owns the surface for the boot phase: it clears it,
paints the banner and mirrors the serial log as text. Everything the compositor
draws goes through the back buffer instead.

## The back buffer

`gfx::Compositor::new(width, height, background)` allocates `width * height`
32-bit pixels from the kernel heap. Each pixel is `0x00RRGGBB`; the buffer is
opaque, so the alpha byte is not stored. A 1920x1080 frame therefore costs
8.1 MiB of heap, which the slab allocator takes from the buddy allocator as one
large block.

No code writes the GOP buffer directly except `Compositor::present`. Present
copies the damaged rectangles from the back buffer into the framebuffer, one
32-bit volatile store per pixel, converting to the GOP memory layout on the way
(`encode_pixel`). A full-screen frame is one large copy; an idle frame is no
copy at all.

## Surfaces

A surface is a pixel buffer plus the state that decides where and how it takes
part in the frame:

| field     | meaning                                                    |
| --------- | ---------------------------------------------------------- |
| `x`, `y`  | position in screen space, may be partly off-screen          |
| `width`, `height` | size in pixels                                      |
| `z`       | z-order; higher is nearer the viewer                        |
| `opacity` | 0..=255, multiplied into every pixel alpha                  |
| `clip`    | screen-space rectangle the surface may never draw outside   |
| `pixels`  | `0xAARRGGBB` with straight alpha                            |
| `visible` | a hidden surface still exists and keeps its place in the list |

The compositor keeps the surfaces in one vector and sorts it by `z` with a
stable sort before each frame, so surfaces with the same z-order keep the order
they were added in and a frame is reproducible.

A surface writes only inside `bounds ∩ clip ∩ damage`. That intersection is
computed once per damaged rectangle and once per surface; there is no pixel-wise
clip test.

## Blend model

Straight (non-premultiplied) alpha, 8 bits per channel, integer only:

```
out_c = div255(src_c * a + dst_c * (255 - a))
div255(x) = round(x / 255)          for 0 <= x <= 65025
```

`div255` is the usual shift form, `let t = x + 128; (t + (t >> 8)) >> 8`, which
is exact for every product a blend can produce; `tests/gfx.rs` compares it with
the long division for all 65 026 inputs. The back buffer is opaque, so the result
alpha is always 255 and is written as a constant.

Two fast paths carry most of the work:

* a pixel with alpha 255 is a copy and a pixel with alpha 0 is skipped. An
  opaque surface therefore costs one compare per pixel, not a multiply.
* a surface with `opacity == 255` skips the opacity multiply entirely.

Surface opacity folds into the pixel alpha with `mul255(alpha, opacity)` before
the blend, so a half-transparent panel is one pass, not two.

Painting *into* a surface uses a different operator, `blend_over`, because a
surface keeps its own transparency: a `0x803A6EA5` panel stays half-transparent
after it is drawn onto an empty surface. That operator needs one integer
division per channel, and only when a partly transparent pixel meets another
one; the frame path never calls it.

## Damage

Every surface reports what it changed:

* `invalidate(rect)` marks a surface-space rectangle as changed,
* `invalidate_all()` marks the whole surface,
* a move damages the rectangle the surface covered and the one it covers now.

The compositor collects those rectangles into a frame damage list of at most
eight entries. Two rectangles become one when their union costs no more pixels
than keeping them apart, which is true for every overlapping or touching pair;
far apart rectangles stay separate. When the list is full, the new rectangle is
folded into the neighbour that grows the least, so damage is widened but never
lost.

Compose then repaints each damaged rectangle from the background colour up
through the sorted surface list, and present copies exactly those rectangles.
The frame counters report what that costs:

```
[gfx] stat         frames 1 | idle 0 | damage merges 0 | composed 786432 px | presented 0 px | rects 0
[gfx] budget       compose 514 us | present 0 us | last frame 514 us | tsc 2400 MHz
```

A cursor moved by (4, 4) on a 1280x800 screen damages a 16x23 rectangle, 368
pixels, 0.036 % of the frame; the host test asserts exactly that, and that the
compose pass touches no other pixel.

## Frame budget

`Compositor::compose` and `Compositor::present` measure themselves with the TSC
the kernel already calibrates (`bench::calibrate_tsc`, `cpu::info().tsc_hz`), so
the numbers are hardware time, not an estimate. When the TSC frequency is
unknown every reported time is zero rather than invented. `gfx stat` prints the
last frame, the average over all composed frames and the raw counters.

Samples from the host build with a fake 1024x768 framebuffer (optimised build,
not a booted machine), rounded down to whole microseconds:

| frame                     | compose | present |
| ------------------------- | ------- | ------- |
| first frame, full screen  | 514 us  | 1272 us |
| cursor move, 20x27        | 0 us    | 0 us    |

## The terminal widget

`kernel/src/terminal/` is the first real window: a terminal that the compositor
draws, blends and damages like any other surface. The widget core in `mod.rs`
has no kernel dependency and is covered by `tests/terminal.rs`; `platform.rs`
owns the single live instance and is the only part that talks to the kernel.

### The grid

`Terminal::new(columns, rows, scrollback_lines, style)` allocates a grid of two
bytes per cell: one character code and one attribute byte. `ATTR_INVERSE` draws
a cell as a solid block with the glyph cut out of it in the background colour;
`ATTR_ACCENT` draws the glyph in the accent colour. `Terminal::for_surface`
picks the largest grid that fits a surface: `(width - 16) / 8` columns by
`(height - 36) / 16` rows, for the 8 px margin, the 20 px title bar and the 8x16
cell. A 720x400 surface is 88x22 cells.

Input is one function, `Terminal::feed(byte: u8)`, so the keyboard owner keeps
its own scancode translation and the shell keeps its own line editing:

| byte | meaning                                          |
| ---- | ------------------------------------------------ |
| 0x08 | backspace: move one cell left, do not erase       |
| 0x09 | tab to the next stop, every four cells            |
| 0x0A | line feed: next row, scroll at the bottom         |
| 0x0C | clear the screen and home the cursor              |
| 0x0D | carriage return: first column of this row         |
| 0x20..0x7E | printable character, written at the cursor |

Every other byte is ignored: the font has no glyph for it.

The right edge uses a deferred wrap. The character that lands in the last column
stays in that column and the next character moves to the following row first, so
a row of exactly `columns` characters fills the row and scrolls nothing. A line
feed on the last row copies the top row into the scrollback ring, moves every
row up and blanks the last one. `feed` never returns the carriage by itself,
which is why a driver that sends bare LF should send CRLF instead.

### The font

`kernel/src/terminal/font8x16.rs` is generated by `scripts/gen-font-8x16.py` and
checked in: 95 glyphs for ASCII 32..126, 16 bytes each, one bit per pixel, MSB
leftmost, 1 520 bytes of read-only data in the kernel image. The ink is a 6x11
Courier bitmap inside the 8x16 cell, so the cell never lies about its size and
nothing is loaded at run time. `glyph()` returns a blank cell for a code the
table does not hold, so a stray byte cannot read outside it. Rendering a sheet
of all 95 glyphs is what the generator's preview image is for, and
`tests/terminal.rs` asserts that every printable code has ink.

### Transparency and corners

The background is painted with `alpha = Style::opacity`, 224 (88 %) by default,
multiplied into the pixel alpha. The compositor blends that over whatever is
behind the surface, so the widget is see-through at the one opacity it was given
and not by a second mechanism. Glyphs are written with alpha 255 on top of it,
so text stays solid while the panel around it is not.

The corners use the compositor's own `Surface::fill_round_rect`, so the sampled
coverage multiplies into the background alpha exactly as it does for a panel: a
corner pixel is partly transparent rather than skipped or stepped. The widget
keeps no copy of that sampling. `tests/terminal.rs` pins a partial alpha on the
corner pixel and the full widget opacity inside it, so a change on either side
fails the suite.

`paint()` clears the pixels of the rectangle it repaints before it draws, so the
background alpha is applied once per paint and never accumulates: painting the
same area twice produces the same image. That is what makes damage-tracked
repainting safe.

### Cursor, selection and damage

The cursor is a block or a bar, drawn in the accent colour, on top of the glyph
in its cell. A blink is `toggle_cursor()`, which returns one cell rectangle
(8x16 for a block, 2x16 for a bar) and damages exactly that. Nothing else is
repainted, so the blink goes through the compositor's damage path like a cursor
move does.

A selection is one run of cells on one row, filled with the accent colour at
alpha 192 and then covered by the opaque glyphs. `select(None)` clears it.

Every change the widget makes is unioned into `pending`, which is in surface
space: a written cell, the cell the cursor left, the cell it moved to, the whole
grid after a scroll. `take_damage()` hands that rectangle to the caller, who
passes it to `paint()`; `paint()` reports the same rectangle through
`Surface::invalidate`, and the compositor composes and presents only that.

### Memory

Two bytes per cell, grid and scrollback alike. The widget is 96x30 cells with
512 lines of history by default:

| part                        | cells      | bytes   |
| --------------------------- | ---------- | ------- |
| grid, 96x30                 | 2 880      | 5 760   |
| scrollback, 512 lines x 96  | 49 152     | 98 304  |
| font table (read-only)      | -          | 1 520   |
| total heap per widget       | 52 032     | 104 064 |

The ring is allocated once, at construction; a scroll only copies cells and
moves an index. 104 064 bytes is 101.6 KiB. The 2 000 lines the design brief
mentions would cost 384 000 bytes of history alone, which is why the default is
512: `DEFAULT_SCROLLBACK_LINES` is the one constant to change. `Terminal::bytes()`
reports the real figure, and the host test asserts it against this table.

### Window frame and title bar

The window is drawn with the compositor's own fills and none of its own: the
body is `Surface::fill_round_rect`, so the edge is the same integer corner
coverage as a compositor panel, the title bar and the accent divider under it
are `Surface::fill_rect`, and the frame is one hairline per side laid over the
body and stopped at the corner radius. The widget keeps no copy of the coverage
code. `TITLE_HEIGHT` is 20 px and `FRAME` is 1 px, and the grid starts below
both, so `Terminal::for_surface` subtracts the bar before it counts rows.

### Routing, scrolling and the keys

`serial::print_fmt` is the one function the shell prints through. After
`serial::route_to_terminal(true)`, which `shell::run` calls once, that function
feeds the text to the live widget and stops mirroring it to the framebuffer
console, so the window shows the commands and their answers instead of the raw
screen. The UART keeps writing every byte, because the boot test reads the log.
With no widget, or before the shell starts, the console path is unchanged and
the boot log keeps the screen.

The console sends a newline as a single line feed, so `platform::write_str`
sends a carriage return first; `Terminal::feed` keeps meaning LF on its own.

When the cursor leaves the last row the grid scrolls one row and the top row
goes into the scrollback ring. Page Up moves the view one screen back (every row
but the last, which stays for context) and Page Down one screen forward; both
stop at the ends, at the oldest kept line and at the live grid. `Terminal::view`
is the number of rows the view is scrolled back, the cursor is not drawn while
it is not zero, and a new byte of output or a key returns the view to the
bottom. A wrapped line fills as many rows as it needs, each row that leaves the
top is one line in the ring, and no blank line sits between its parts.

The keys reach that view through the shell's escape handler, so a serial
terminal's `ESC [ 5 ~` and `ESC [ 6 ~` work, and `input.rs` sends the same
sequence for the PS/2 Page Up and Page Down keys.

The shell side of the wiring lives in `patches/0001-shell-terminal.patch` and
`patches/0003-shell-output.patch`, applied in that order with `git am`, because
`kernel/src/shell.rs` is 114 KiB and does not go through the file API.

## Limits

* Resolution: the back buffer is refused above 4096x2304 pixels
  (`MAX_PIXELS`). It is 4 bytes per pixel, so 1920x1080 costs 8.1 MiB.
* Surfaces: 16 (`MAX_SURFACES`). A surface past that is refused, never dropped
  silently.
* Damage: 8 rectangles per frame.
* Pixel formats: x86-64 GOP formats 0 and 1. A bitmask mode (format 2) leaves
  the compositor switched off and the boot console keeps the screen.
* The cursor is one 12x19 surface with a fixed bitmap.
* There is no synchronisation with the display refresh; present is a busy copy.

## Not there yet

The following are planned, not implemented:

* blur, behind and around a surface;
* a pointer driver: `input.rs` handles the PS/2 keyboard only, so the cursor is
  moved by the `gfx move <dx> <dy>` test hook until a mouse driver exists;
* a window manager, window decorations and per-window input routing: the widget
  draws its own frame and title bar, and there is no focus model yet, so Page Up
  and Page Down go to the only window there is;
* occlusion culling: every visible surface is recomposed inside a damaged
  rectangle, even when a nearer opaque surface covers it.

## The shell command (planned)

`gfx::shell` holds the whole command: `boot_line`, `stat` and a `run` that
understands `info`, `stat`, `demo`, `move <dx> <dy>`, `pixel <x> <y>` and
`selftest`. It writes to a `core::fmt::Write` sink, so the shell keeps its own
output path. Nothing is registered in `kernel/src/shell.rs` yet; that file
belongs to another change. Wiring it is three lines in that file:

```rust
// 1. the import list at the top of kernel/src/shell.rs
use crate::{acpi, ahci, apic, bench, bluetooth, bootinfo, cpu, gfx, gpt, ...};

// 2. the command table, so `help` lists it
CommandHelp { name: "gfx", argument: Some("[info|stat|demo|move <dx> <dy>|pixel <x> <y>|selftest]"),
              description: "compositor: back buffer, surfaces, damage tracking, frame budget" },

// 3. the dispatch arm in the command match
"gfx" => {
    let mut sink = gfx::shell::Console;
    let _ = gfx::shell::run(args, &mut sink);
}
```

Until that exists, the counters are only reachable through the boot line and
through `gfx::shell::stat` from kernel code.

## Verification

`tests/gfx.rs` compiles this module into a host binary and covers blending
against known values, the `div255` identity, damage union and merge, clipping
against the surface bounds, z-order sorting, rounded-corner coverage, the cursor
damage counter and the GOP pixel layouts. The same `self_test` function is what
`gfx selftest` runs in the kernel, so the two cannot drift apart.

`scripts/test.sh` runs that host test before the emulator, then the terminal
host test (`tests/terminal.rs`, 28 cases), then boots QEMU and requires the
compositor boot line (`[ gfx ] compositor  back buffer ...`,
`damage tracking on`), so a compositor that cannot start is a test failure and
not a quiet log line.

The pixel readback (`gfx pixel 40 40` must print `#25415F`, the middle of the
half-transparent rounded panel over the desktop background) is planned with the
shell command: until `gfx` is registered, the emulator has no way to ask for
that pixel.
