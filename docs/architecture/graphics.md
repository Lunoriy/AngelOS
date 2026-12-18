# Graphics: framebuffer, compositor and desktop

This page describes how AngelOS! puts pixels on the display. The kernel draws the display itself; there is no user-space graphics server yet.

The compositor in `kernel/src/gfx/` starts at boot from `kernel/src/main.rs` through `gfx::platform::init()` when the framebuffer and heap allow it. It is covered by host tests and by QEMU screenshots.

## The framebuffer

Firmware hands over one GOP surface. Only its geometry survives `ExitBootServices`, and it travels across the `BootInfo` handoff as a `Screen`:

| field | meaning |
| --- | --- |
| `base` | physical address of the first visible pixel |
| `width` | visible width in pixels |
| `height` | visible height in pixels |
| `stride` | pixels per scan line, never smaller than `width` |
| `format` | GOP pixel format 0 (R, G, B in memory), 1 (B, G, R) |

`kernel/src/splash.rs` owns the surface for the boot phase: it clears it, paints the banner, draws the ORBITAL animation from `kernel/src/orbital.rs` and mirrors the serial log as text. Everything the compositor draws goes through the back buffer instead.

## The compositor

`gfx::Compositor` allocates a `width * height` 32-bit back buffer of `0x00RRGGBB` pixels from the kernel heap. A 1920x1080 frame costs 8.1 MiB. `Compositor::present` copies the damaged rectangles from the back buffer into the framebuffer, converting to the GOP memory layout on the way. An idle frame is no copy at all.

A surface is a pixel buffer plus `x`, `y`, `width`, `height`, `z`, `opacity`, `clip`, `pixels` (`0xAARRGGBB`, straight alpha) and `visible`. The compositor keeps surfaces in one vector and sorts it by `z` before each frame, so surfaces with the same z-order keep insertion order. A surface writes only inside `bounds ∩ clip ∩ damage`.

Blend model: straight alpha, 8 bits per channel, integer only. A pixel with alpha 255 is a copy, alpha 0 is skipped, and a fully opaque surface skips the opacity multiply. Surfaces can ask for a backdrop blur through `set_blur_radius`: before the surface is blended, the compositor box-blurs the rectangle behind it. The login screen uses this over the wallpaper, and terminal windows use it as a backdrop. The blur radius is capped at 24.

Damage is tracked per surface. The compositor collects the changed rectangles into a frame damage list of at most eight entries, merges overlapping or touching rectangles, and folds a new rectangle into the neighbour that grows the least when the list is full. `Compose::compose` repaints each damaged rectangle from the background up through the sorted surface list, and `present` copies exactly those rectangles. Frame counters and TSC timings are printed by `gfx` and the boot log.

## GPU path and outputs

`kernel/src/gfx/virtio_gpu/` drives virtio-gpu. The baseline 2D protocol in `protocol.rs` handles scanout and framebuffer transfers. The VirGL context in `virgl.rs` and the scene renderer in `draw.rs` compose the desktop from clipped, textured quads. The `gpu` shell command reports PCI display devices and the active scanout.

`kernel/src/gfx/bochs.rs` and `output.rs` support independent native outputs, mode changes and the bochs/VGA fallback in QEMU. Intel, AMD and NVIDIA controllers are listed by PCI ID and keep the firmware display path; there is no native acceleration driver for them.

## Windows and desktop

`kernel/src/gfx/wm/` is the tiling window manager: split trees, window focus, gaps and window corners. `kernel/src/gfx/windows.rs` is the floating window layer with focus order, `Alt+Tab`, `Alt+F4` and a close box. `kernel/src/gfx/desktop.rs` draws the top bar, quick settings, start menu, context menu and notifications. `kernel/src/multitouch.rs` handles multi-touch input.

## The terminal widget

`kernel/src/terminal/` contains the terminal widget: `mod.rs` has the grid, `platform.rs` wires it to the compositor, and `font8x16.rs` is the embedded 8x16 bitmap font for ASCII 32..126. `terminal::platform::init()` is called at boot after the compositor starts.

The grid stores a character and an attribute per cell. It has deferred wrap, line feed, carriage return, backspace, tab, scrolling, a 512-line scrollback ring, a block or bar cursor whose blink damages one cell, an amber accent for cursor and selection, and a small ANSI subset. Default opacity is 224 (88 % visible); transparency is applied from `/etc/settings.conf`. Corners are 12 px, padding is 8 px, tab width is 4 and the bar cursor is 2 px wide.

## Other windows

- The Files window (`kernel/src/files_ui.rs`, model in `libs/files-view`) lists the mounted volume, views files, and copies, renames and deletes with F2, F5 and Delete. Copy and rename have 32 host tests in `libs/files-view`.
- The browser window (`kernel/src/browser`) renders HTML, CSS, images and a JavaScript subset in its own surface, with HTTPS certificate validation, OCSP and CRL checks. It starts when the kernel is built with the `browser-autostart` feature or from the shell. See [Browser](browser.md).
- The settings window (`kernel/src/settings/`) opens with `settings`, Ctrl+S or from the desktop. It is keyboard only. See [Settings](../SETTINGS.md).
- The login screen (`kernel/src/login_screen/`) draws a centred card over a blurred and darkened copy of the boot screen. See [Login](../LOGIN.md).
- The wallpaper layer (`kernel/src/wallpaper/`) reads a 24-bit `WALL.BMP`, paints the gradient or solid backdrop, and plays an H.264 `WALL.MP4` video wallpaper.
- The desktop pet (`kernel/src/gfx/desktop_pet.rs`) is built with the `desktop-pet` feature.

## Fonts and build scripts

| Resource | Where it comes from |
| --- | --- |
| Splash, Files, browser font | `assets/font/angel-13x15.fnt`, 13x15 alpha glyphs |
| Terminal font | `kernel/src/terminal/font8x16.rs`, 8x16 1-bit, ASCII 32..126, generated by `scripts/gen-font-8x16.py` |
| Extended glyphs for German | `kernel/src/terminal/font8x16_ext.rs` |
| Splash banner | `scripts/build-splash.py` at build time |
| Wallpaper | `scripts/gen-wallpaper.py` writes `WALL.BMP`; loaded by `kernel/src/wallpaper/` |
| HTML font data | `scripts/gen-font.py` |

## Verification and limits

`tests/gfx.rs` (31 tests) covers surfaces, z-order, transparency, clipping, damage rectangles, blur, the cursor and pixel layouts. `tests/terminal.rs` (22 tests) covers wrapping, scroll, scrollback, cursor damage, ANSI handling, selection and opacity. `tests/windows.rs`, `tests/wm.rs`, `tests/multitouch.rs`, `tests/settings.rs`, `tests/virtio_gpu.rs`, `tests/orbital.rs` and `tests/wallpaper_video.rs` cover the window layer, input and GPU paths. `scripts/test.sh` boots QEMU and requires the compositor boot line.

- Resolution: the back buffer is refused above 4096x2304 pixels (`MAX_PIXELS`).
- Surfaces: 16 (`MAX_SURFACES`). Damage: 8 rectangles per frame. Max blur radius: 24.
- Pixel formats: GOP formats 0 and 1. Format 2 leaves the compositor switched off and the boot console in charge.
- No hardware acceleration on Intel, AMD or NVIDIA GPUs; those use the firmware framebuffer.
- No display hotplug or EDID handling on physical connectors.
- The settings window is keyboard only.
- No physical machine has run the graphics path; every screen proof is QEMU with OVMF.
