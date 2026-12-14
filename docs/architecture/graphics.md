# Graphics

Read from commit `e091c09`. Line numbers refer to that tree.

There is no graphics stack. There is a linear framebuffer, one bitmap font, a
console that draws into it, a boot image, and a window layer that the shell does
not start yet. Every pixel on screen comes from `kernel/src/splash.rs`.

## What exists

| Piece | Implementation | Where |
| --- | --- | --- |
| GOP lookup | `LocateProtocol` for `9042A9DE-23DC-4A38-96FB-7ADED080516A` | `kernel/src/splash.rs:32`, `:270` |
| Mode capture | resolution, stride, pixel format, base, size into `Screen` | `kernel/src/splash.rs:79` |
| Screen handoff | the loader copies geometry into `BootInfo.framebuffer` | `libs/angel-bootinfo/src/lib.rs:54` |
| Framebuffer mapping | mapped read-write in the kernel page tables | `kernel/src/splash.rs:211` |
| Splash image | build-time raw RGBA, `ANGLSRAW` header, 20 bytes | `kernel/src/splash.rs:14` |
| Banner paint | after the handoff, from the mapped framebuffer | `kernel/src/splash.rs:238` |
| Font | `assets/font/angel-13x15.fnt`, magic `ANGLFONT` | `kernel/src/splash.rs:26`, `:549` |
| Console | fixed cell grid below the banner | `kernel/src/splash.rs:670` |
| Input | polled PS/2 and UART | `kernel/src/input.rs:238` |

The pixel formats accepted are RGB (0), BGR (1) and bitmask (2). A 24-bit mode
or a palette mode is not handled; the loader then reports no framebuffer and the
kernel stays on serial (`docs/UEFI_BOOT.md`).

## The font

| Property | Value |
| --- | --- |
| Cell | 13 x 15 pixels |
| First character | 32 (`0x20`) |
| Glyph count | 95 (`0x20`..`0x7E`) |
| Data | one alpha byte per pixel |
| File size | 18 537 bytes = 12 + 95 x 13 x 15 |

`load_font` rejects the file unless the magic, the dimensions and the exact
length agree. Glyphs are greyscale: the alpha byte is the grey level. There is
no colour terminal, no bold and no italic.

## Console geometry

| Value | Rule |
| --- | --- |
| Left margin | 16 px |
| Text top | banner bottom + 12, or 24 px with no banner |
| Columns | `(width - 32) / 13`, at most 160 |
| Rows | `(height - text_top - 8) / 15`, at most 32 |
| Minimum | 20 columns and 2 rows, else the console stays off |

At 1280x800 with the banner, that is 96 columns and 32 rows.

## Control characters and escape sequences

The console is a byte sink: `splash::console_byte` is called from the serial
write path, so the same text appears on COM1 and on the display.

| Byte or sequence | Effect |
| --- | --- |
| `\r` | column 0 |
| `\n` | next row; at the last row, clear the text area and go to row 0 |
| `\b`, `0x7F` | erase the previous cell |
| `\t` | advance to the next multiple of 4 |
| `0x0C` | clear and home |
| `ESC [ 2 J` | clear the text area |
| `ESC [ H` | home |
| `ESC [ K` | clear the row |
| other CSI | consumed and ignored |
| `ESC ] ... BEL` | consumed and ignored |

Scrolling is not a scroll: a wrap at the last row clears the whole text area and
starts at the top. There is no scrollback, no selection and no copy.

## When the screen is painted

| Path | What happens |
| --- | --- |
| UEFI application (`efi_main`) | `splash::init` probes GOP, clears to black, paints the banner, starts the console |
| Split loader path | the loader only records geometry; the kernel restores it and paints after the handoff |
| No GOP | `Screen.valid = 0`, console off, serial only |

The UEFI-application path is a diagnostic entry point. The tested boot path is
the loader plus `KERNEL.ELF` (`docs/UEFI_BOOT.md`).

## Input

| Device | State |
| --- | --- |
| COM1 UART | polled, 115200 8N1 |
| PS/2 keyboard | polled from the shell thread, no IRQ handler |
| Modifiers | Shift, Control, Caps Lock |
| Extended keys | arrows as `ESC [ A`..`ESC [ D`, keypad Enter, keypad `/` |
| Layout | US only; no dead keys, no compose |
| PS/2 mouse | not decoded in this tree; bit 5 of the status register is skipped |
| USB HID | no driver; `manager usb` reports 0 controllers |

## Windows, focus and the desktop layer

`kernel/src/compositor.rs` adds a window layer on top of the framebuffer. It is
the first code in this tree that draws more than a console, and it is not
started by the shell yet: `compositor::run()` is the entry point that switches
the screen from the text console to the window layer.

| Piece | Rule | Where |
| --- | --- | --- |
| Stacking order | a list, back to front. A press inside a window raises it | `kernel/src/wm.rs` |
| Focus | the front window. No second focus field that can disagree with the list | `kernel/src/wm.rs` |
| Focused title bar | accent `0x3A6EA5`; every other title bar `0x242A32` | `kernel/src/compositor.rs` |
| Close box | 16x16, 4 px from the right end of the title bar, inside it | `kernel/src/wm.rs` |
| Dragging | press on a title bar, move, release. The grab offset is kept | `kernel/src/wm.rs` |
| Clamp | the whole frame stays on screen; an oversized axis is pinned to 0 | `kernel/src/wm.rs` |
| Repaint | the damaged rectangle is recomposed, never patched | `kernel/src/compositor.rs` |
| Cursor | drawn last, so it is on top of every window | `kernel/src/compositor.rs` |
| Desktop | frames from `Desktop::set_frame(rgba, w, h)`, scaled | `kernel/src/desktop.rs` |

### Keys

| Key | Effect |
| --- | --- |
| `Tab` | promote the window one step down the stack and focus it |
| `Control+W` | close the focused window |
| any other key | delivered to the focused window only. With no window open the key is dropped |

`Control+W` is the chosen replacement for `Alt+F4`. The driver tracks Shift,
Control and Caps Lock and does not track Alt, so Control+W costs no new modifier
state: it already turns `w` into one `0x17` byte.

### Repainting

A repaint recomposes a rectangle: the desktop pixel first, then every window
back to front, then the pointer. It does not save and restore the pixels behind
a window, so a moved window cannot leave a trail and a closed window cannot
leave a hole. A pointer move adds the old and the new cursor box, a drag adds
the union of the old and the new frame, and a change of the stacking order adds
the bounding box of every window. The damage list holds eight rectangles; when
it is full the cheapest neighbour absorbs the new one.

### The desktop layer

The desktop is the compositor's own layer. `Desktop` holds an optional RGBA8
frame with its own size and the compositor samples it with nearest-neighbour
scaling. One decoded frame per tick is the whole contract.

There is no H.264 decoder in this tree, so the desktop paints a slow procedural
gradient: a dark blue-grey from two triangle waves, integer only, advanced one
step every eight ticks. `Desktop::set_frame` is the seam, and it refuses a
buffer whose length is not `width * height * 4`, so a half-written frame cannot
show as torn pixels.

What an MP4 background still needs: a decoder for the H.264 stream inside the
MP4 container, a decoded buffer that stays alive while the compositor samples
it, and a frame clock that calls `set_frame` once per tick. None exists here.

## What a user interface needs and does not have

| Missing piece | Consequence |
| --- | --- |
| Colour text | one grey scale, one background |
| Font scaling | 13x15 only, no 2x, no anti-aliasing |
| Image drawing after boot | the splash decoder is boot-time only |
| Pointing device | no mouse driver in this tree |
| GPU driver | no mode setting beyond the firmware mode |
| Display hotplug | resolution is captured once |
| VSync or page flip | pixels are written whenever the writer runs |

## Invariants

- The GOP protocol pointer is not touched after `ExitBootServices`; only the
  captured `Screen` is used.
- Console output is written by the boot or shell thread only; interrupt handlers
  do not draw.
- A glyph is only drawn if the whole cell fits inside the visible width and
  height.
- The console never writes into the row stride padding beyond the visible width.

## Limits

- **The window layer is not wired.** `kernel/src/compositor.rs` draws windows,
  focus, drag, close and a desktop layer, but the shell never calls
  `compositor::run()`, so the screen is still one text console.
- **No colour.** Grey levels only, so an ANSI colour sequence has no effect.
- **No scrollback.** A full screen clears.
- **One resolution, captured at boot.**
- **No screenshot in the OS.** `scripts/screenshot.sh` dumps the QEMU
  framebuffer from the host.
- **PS/2 polling costs CPU.** There is no keyboard IRQ.
- **The splash is a build artifact.** Without `build/splash/angelos.rgba` the
  kernel clears to black and says so.
- **No font fallback.** A character outside the 95 ASCII glyphs prints nothing
  on screen even though it reaches the serial log.

## See also

- [Boot](boot.md) — where the framebuffer geometry is captured.
- [Memory](memory.md) — how the framebuffer is mapped.
- [Interrupts](interrupts.md) — why input is polled.
- [Hardware support matrix](../hardware/support-matrix.md) — status of GOP and PS/2.
- [Visual direction](../design/visual-direction.md) — the interface that is not built.
- [Documentation index](../README.md)
- [Build guide](../guides/build.md)
