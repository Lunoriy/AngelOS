# Visual direction

**Historical brief:** desktop, terminal and browser visual targets are superseded by
[Desktop glass and tiling specification](desktop-glass-spec.md). The media-player
proposal remains separate. Current implementation facts must be checked against code.

Read from commit `e091c09`.

**Status: not built.** This page is a design brief. A compositor core and a
terminal widget exist as code (`kernel/src/gfx`, `kernel/src/terminal`) with host
tests, but nothing starts them at boot. There is no window manager, no font
scaling and no pointing device ([graphics](../architecture/graphics.md)). What
is on screen is still one black framebuffer with a 13x15 bitmap font and grey
text.

The brief is written as specifications, not as wishes: every number here is a
decision that code can implement directly.

## Where the design starts

| Fact | Value | Source |
| --- | --- | --- |
| Current console background | black, `0x000000` | `kernel/src/splash.rs:573` |
| Current text | one grey scale, alpha as intensity | `kernel/src/splash.rs:596` |
| Current cell | 13 x 15 px | `assets/font/angel-13x15.fnt` |
| Current margin | 16 px | `kernel/src/splash.rs:29` |
| Current divider | 1 px at grey 40 (`#282828`) | `kernel/src/splash.rs:573` |
| Current grid at 1280x800 | 96 columns, 32 rows | `kernel/src/splash.rs:670` |

Two decisions follow from that list. The font stays: 13x15 is legible on both a
1280x800 panel and a 1920x1080 panel without anti-aliasing. The palette stays
grey: no hue makes colour a signal for state, and state is what the interface
has least of.

## One surface, one rule

The interface is quiet. That means:

- no gradients, no shadows, no blur, no rounded corners;
- one accent-free palette; hierarchy comes from value, not colour;
- no animation except a cursor blink at 1 Hz;
- one typeface, one size per role, no scaling between 1x and 2x;
- every element sits on an 8 px grid.

## Palette

| Token | Value | Use |
| --- | --- | --- |
| `ink` | `#E6E6E6` | primary text, focus ring |
| `ink-dim` | `#9A9A9A` | labels, metadata, window titles |
| `ink-faint` | `#5A5A5A` | disabled, placeholders |
| `rule` | `#2A2A2A` | 1 px borders, separators, window outlines |
| `surface` | `#000000` | base background |
| `surface-raised` | `#0E0E0E` | window body over the wallpaper |
| `selection` | `#303030` | selected text, active row |
| `alert` | `#E6E6E6` on `#3A1515` | the only contrast fill, for a destructive action |

No other colours. A status that needs colour gets a word instead.

## Type

| Role | Cell | Line height | Use |
| --- | --- | --- | --- |
| text | 13x15 at 1x | 19 px | everything by default |
| strong | same cell, `ink` on `selection` | 19 px | selected row, focus |
| heading | 26x30 at 2x | 34 px | window titles, section heads |
| label | 13x15, `ink-dim` | 16 px | field labels, units |

Rules: one size step, 1x or 2x, never 1.5x. No bold. No italic. Text is left
aligned; right alignment only for numbers in a table column. Tab stops every 4
cells, matching the current console (`kernel/src/splash.rs:795`).

## Spacing

| Token | px |
| --- | --- |
| `s1` | 8 |
| `s2` | 16 |
| `s3` | 24 |
| `s4` | 32 |

Window padding is `s2`. The gap between a label and its field is `s1`. The gap
between sections is `s3`. Nothing is spaced with a value outside this scale.

## Windows

| Property | Value |
| --- | --- |
| Title bar | 24 px high, `ink-dim` title, 8 px inset |
| Border | 1 px `rule`, no shadow |
| Body | `surface-raised`, 16 px padding |
| Controls | 16x16 px hit area, drawn as a 1 px glyph, no chrome |
| Minimum size | 320 x 240 px |
| Focus | 1 px `ink` ring on the outer edge, no glow |
| Placement | top-left cascade in 16 px steps, never overlap the pointer |

Windows are rectangular, always. There is no maximise animation, no snap and no
alt-tab preview: a task strip of 24 px at the bottom lists open windows as text.

## Terminal

The terminal is the first surface, because it is the only one that already has a
program behind it.

| Property | Value |
| --- | --- |
| Body | `surface` at 88% over the wallpaper |
| Border | 1 px `rule` |
| Padding | 16 px |
| Grid | 13x15 cells, 19 px line height |
| Default size | 96x32 cells, the current console geometry |
| Title | `terminal - <user>@angelos`, `ink-dim` |
| Scrollback | 2 000 lines, scrolled with the wheel and PgUp |
| Cursor | 1 cell, `ink`, blinking at 1 Hz, block not underline |
| Selection | `selection` fill, `ink` text |

Transparency is a single alpha over the wallpaper. No blur, no tint, no
per-window alpha control: one value, so a window cannot become unreadable by
accident.

The terminal widget in `kernel/src/terminal/` ships these numbers as code: a
dark slate background at 88 % (`DEFAULT_OPACITY = 224`), 12 px corners
(`DEFAULT_RADIUS`), text `#E6E6E6` (`DEFAULT_TEXT`) and one accent, warm amber
`#FFC14D` (`DEFAULT_ACCENT`), used for the cursor and the selection and nothing
else. They are the fields of `Style::DEFAULT` in `kernel/src/terminal/mod.rs`, one
constant per value, so the whole look of the terminal changes in one place. The
one deviation from the table above is the cell: the widget draws 8x16, because
the embedded table is one bit per pixel and 8 px divides the panel width evenly;
13x15 stays the target for the boot console.

## Browser

A small browser, text-first, one window.

| Property | Value |
| --- | --- |
| Toolbar | 32 px high, one row |
| Controls | back, reload, address: three 16x16 glyph buttons |
| Address field | fills the remaining width, 1 px `rule` underline |
| Tabs | none in the first version |
| Page margin | 16 px, text column at most 96 cells |
| Images | off by default; a placeholder row says an image was skipped |
| Status | one 16 px line at the bottom: loading, done, failed, with the reason |
| History | back and forward only, 32 entries, no bookmarks |

No extensions, no downloads manager, no developer tools in the first version.
The browser is a document reader that happens to speak HTTP.

## Media player

| Property | Value |
| --- | --- |
| Size | 480 x 120 px fixed, resizable only wider |
| Transport | 32 px row: play/pause, stop, previous, next |
| Progress | 2 px track `rule`, played part `ink`, no knob |
| Time | `13:04 / 48:12` in text, right aligned |
| Title | one line, ellipsis in the middle for long names |
| Playlist | one list, 8 rows, no album art, no visualiser |
| Volume | one 64 px slider, no mute icon |

No equaliser, no spectrum, no cover art. The player shows what is playing and
gets out of the way.

## What has to exist first

| Need | Why | Missing today |
| --- | --- | --- |
| Compositor | alpha over a wallpaper, overlapping windows | the core is in `kernel/src/gfx`, nothing starts it at boot |
| Window manager | placement, focus, the task strip | nothing |
| Input events | mouse, keys routed to the focused window | polled PS/2 only, no mouse |
| 2x font rendering | 26x30 headings | one fixed cell size |
| Text measurement | ellipsis, column alignment | a fixed 13 px cell |
| A clock | cursor blink, progress timing | the tick counter exists, no wall clock |
| Pixel blit with alpha | transparency | the splash path has alpha, the console does not |

Until those exist, this page is a target and nothing more. The compositor covers
the first row, the terminal covers part of the last, and the other five are
missing.

## What this direction rejects

- A dark theme and a light theme. One palette; a light variant is a second
  design, not a setting.
- Colour as status. Words carry status.
- Any animation longer than 0 ms that is not a cursor blink.
- Icons for their own sake. A control is a 1 px glyph or a word.
- A dock, a launcher grid or a desktop with files on it. The terminal, the
  browser and the player are opened by name.

## Limits

- Not implemented. Not one pixel of this page exists outside the console font,
  the palette values and the 8 px scale.
- The palette is specified for a 32-bit direct-colour framebuffer. A 24 bpp or
  palette mode cannot show it, and those modes are not handled at all.
- Transparency assumes the compositor owns the framebuffer. Today the kernel
  writes pixels directly and nothing composites.
- No accessibility work is specified yet: no scaling, no high-contrast variant,
  no screen reader. That is a gap, not a decision.
- Every number here is a proposal by the documentation, not a measurement.

## See also

- [Architecture: graphics](../architecture/graphics.md) — what exists on screen.
- [Architecture: interrupts](../architecture/interrupts.md) — why input is polled.
- [Guides: build](../guides/build.md) — the font and splash assets.
- [Hardware support matrix](../hardware/support-matrix.md)
- [Documentation index](../README.md)
