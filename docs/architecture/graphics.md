# Graphics

Read from commit `e091c09`. Line numbers refer to that tree.

There is no graphics stack. There is a linear framebuffer, one bitmap font, a
console that draws into it, and a boot image. Every pixel on screen comes from
`kernel/src/splash.rs`.

## What exists

| Piece | Implementation | Where |
| --- | --- | --- |
| GOP lookup | `LocateProtocol` for `9042A9DE-23DC-4A38-96FB-7ADED080516A` | `kernel/src/splash.rs:32`, `kernel/src/splash.rs:270` |
| Mode capture | resolution, stride, pixel format, base, size into `Screen` | `kernel/src/splash.rs:79` |
| Screen handoff | the loader copies geometry into `BootInfo.framebuffer` | `libs/angel-bootinfo/src/lib.rs:54` |
| Framebuffer mapping | mapped read-write in the kernel page tables | `kernel/src/splash.rs:211` |
| Splash image | build-time raw RGBA, `ANGLSRAW` header, 20 bytes | `kernel/src/splash.rs:14`, `kernel/src/splash.rs:22` |
| Banner paint | after the handoff, from the mapped framebuffer | `kernel/src/splash.rs:238` |
| Font | `assets/font/angel-13x15.fnt`, magic `ANGLFONT` | `kernel/src/splash.rs:26`, `kernel/src/splash.rs:549` |
| Console | fixed cell grid below the banner | `kernel/src/splash.rs:670` |
| Input | polled PS/2 and UART | `kernel/src/input.rs:238` |

The pixel formats accepted are RGB (0), BGR (1) and bitmask (2)
(`libs/angel-bootinfo/src/lib.rs:47`). A 24-bit-per-pixel mode or a palette mode
is not handled; the loader then reports no framebuffer and the kernel stays on
serial (`docs/UEFI_BOOT.md`, "What is not proven").

## The font

| Property | Value | Where |
| --- | --- | --- |
| Cell | 13 x 15 pixels | `assets/font/angel-13x15.fnt` header bytes 8-9 |
| First character | 32 (`0x20`) | header byte 10 |
| Glyph count | 95 (`0x20`..`0x7E`) | header byte 11 |
| Data | one alpha byte per pixel | `kernel/src/splash.rs:605` |
| File size | 18 537 bytes = 12 + 95 x 13 x 15 | `kernel/src/splash.rs:560` |

`load_font` rejects the file unless the magic, the dimensions and the exact
length agree (`kernel/src/splash.rs:549`). A glyph outside `0x20`..`0x7E` is
drawn as nothing (`kernel/src/splash.rs:605`).

Glyphs are greyscale: the alpha byte is used directly as a grey level from 0 to
255 (`kernel/src/splash.rs:596`). There is no colour terminal, no bold and no
italic. The only non-text pixel the console draws is a 1-pixel divider at grey
40 above the text area (`kernel/src/splash.rs:573`).

## Console geometry

| Value | Rule | Where |
| --- | --- | --- |
| Left margin | 16 px | `kernel/src/splash.rs:29` |
| Text top | banner bottom + 12, or 24 px with no banner | `kernel/src/splash.rs:670` |
| Columns | `(width - 32) / 13`, at most 160 | `kernel/src/splash.rs:670` |
| Rows | `(height - text_top - 8) / 15`, at most 32 | `kernel/src/splash.rs:670` |
| Minimum | 20 columns and 2 rows, else the console stays off | `kernel/src/splash.rs:670` |

At 1280x800 with the banner, that is 96 columns and 32 rows.

## Control characters and escape sequences

The console is a byte sink: `splash::console_byte` is called from the serial
write path, so the same text appears on COM1 and on the display
(`kernel/src/splash.rs:717`).

| Byte or sequence | Effect | Where |
| --- | --- | --- |
| `\r` | column 0 | `kernel/src/splash.rs:773` |
| `\n` | next row; at the last row, clear the text area and go to row 0 | `kernel/src/splash.rs:775` |
| `\b`, `0x7F` | erase the previous cell | `kernel/src/splash.rs:785` |
| `\t` | advance to the next multiple of 4 | `kernel/src/splash.rs:795` |
| `0x0C` | clear and home | `kernel/src/splash.rs:790` |
| `ESC [ 2 J` | clear the text area | `kernel/src/splash.rs:747` |
| `ESC [ H` | home | `kernel/src/splash.rs:752` |
| `ESC [ K` | clear the row | `kernel/src/splash.rs:756` |
| other CSI | consumed and ignored | `kernel/src/splash.rs:762` |
| `ESC ] ... BEL` | consumed and ignored | `kernel/src/splash.rs:766` |

Scrolling is not a scroll: a wrap at the last row clears the whole text area and
starts at the top (`kernel/src/splash.rs:775`). There is no scrollback, no
selection and no copy.

## When the screen is painted

| Path | What happens | Where |
| --- | --- | --- |
| UEFI application (`efi_main`) | `splash::init` probes GOP, clears to black, paints the banner, starts the console | `kernel/src/main.rs:174`, `kernel/src/splash.rs:146` |
| Split loader path | the loader only records geometry; the kernel restores it and paints after the handoff | `kernel/src/main.rs:290`, `kernel/src/splash.rs:238` |
| No GOP | `Screen.valid = 0`, console off, serial only | `kernel/src/splash.rs:146` |

The UEFI-application path is a diagnostic entry point. The tested boot path is
the loader plus `KERNEL.ELF` (`docs/UEFI_BOOT.md`).

## Input

| Device | State | Where |
| --- | --- | --- |
| COM1 UART | polled, 115200 8N1 | `kernel/src/serial.rs`, `kernel/src/input.rs:238` |
| PS/2 keyboard | polled from the shell thread, no IRQ handler | `kernel/src/input.rs:1` |
| Modifiers | Shift, Control, Caps Lock | `kernel/src/input.rs:173` |
| Extended keys | arrows as `ESC [ A`..`ESC [ D`, keypad Enter, keypad `/` | `kernel/src/input.rs:190` |
| Layout | US only; no dead keys, no compose | `kernel/src/input.rs:49` |
| PS/2 mouse | not decoded; bit 5 of the status register is skipped | `kernel/src/input.rs:37` |
| USB HID | no driver; `manager usb` reports 0 controllers | `kernel/src/shell.rs:1829` |

## What a user interface needs and does not have

| Missing piece | Consequence |
| --- | --- |
| Window manager or compositor | one full-screen text console, no overlapping surfaces |
| Double buffer or dirty rectangles | every glyph is written straight to the framebuffer |
| Cursor drawing | the console tracks a cell position but draws no cursor |
| Colour text | one grey scale, one background |
| Font scaling | 13x15 only, no 2x, no anti-aliasing |
| Image drawing after boot | the splash decoder is boot-time only, no runtime image path |
| Pointing device | no mouse, no tablet, no touch |
| GPU driver | no mode setting beyond the mode the firmware already picked |
| Display hotplug | resolution is captured once |
| VSync or page flip | pixels are written whenever the writer runs |

## Invariants

- The GOP protocol pointer is not touched after `ExitBootServices`; only the
  captured `Screen` is used (`kernel/src/splash.rs:211`).
- Console output is written by the boot or shell thread only; interrupt handlers
  do not draw (`kernel/src/splash.rs:717`, comment at `:719`).
- A glyph is only drawn if the whole cell fits inside the visible width and
  height (`kernel/src/splash.rs:605`).
- The console never writes into the row stride padding beyond the visible width
  in `clear_console_cell`, and clears full `stride` rows when it clears a row
  (`kernel/src/splash.rs:635`, `kernel/src/splash.rs:653`).

## Limits

- **No compositor, no windows.** This is a text console, not a display server.
- **No colour.** Grey levels only, so an ANSI colour sequence is consumed and has
  no effect.
- **No scrollback.** A full screen clears.
- **One resolution, captured at boot.** Changing mode requires a reboot.
- **No screenshot in the OS.** `scripts/screenshot.sh` dumps the QEMU
  framebuffer from the host.
- **PS/2 polling costs CPU.** The shell thread polls between key presses; there
  is no keyboard IRQ.
- **The splash is a build artifact.** Without `build/splash/angelos.rgba` the
  kernel clears to black and says so (`kernel/src/splash.rs:22`).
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
