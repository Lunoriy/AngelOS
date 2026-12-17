# Boot menu

The UEFI loader `boot/angel-boot` shows a small boot menu on the GOP
framebuffer before it hands over to the kernel. The screen is split like the
boot splash: the live loader log runs down the left third on black, and the
large anti-aliased `AngelOS!` banner, the boot entries and the countdown sit in
the right two thirds. Text uses the shipped `angel-display`, `angel-ui` and
`angel-mono` atlases, and every pixel is monochrome. The renderer is
`boot/angel-boot/src/menu.rs`; the firmware glue (timing, keyboard, file
protocol) is in `boot/angel-boot/src/main.rs`.

## Entries

| Key | Entry | Effect |
| --- | --- | --- |
| `1` | `AngelOS` | Normal start. Hand the GOP framebuffer to the kernel. |
| `2` | `AngelOS, no splash` | Start with the splash switched off for this run. |
| `3` | `Serial console` | Start with the framebuffer unused: the loader hands `Screen::EMPTY` to the kernel, so everything runs on COM1. |

The fourth line on the screen lists the controls: arrow keys and Enter, or the
number keys `1` to `3`.

- Up and Down move the highlight; Enter starts the highlighted entry.
- `1`, `2` or `3` selects and starts the matching entry at once.
- Any other key press stops the countdown display. It does not select an entry.

## Countdown

The menu starts with a five second countdown (`5 s` down to `1 s`, with five
progress segments).

- If nobody presses a key, the highlighted entry starts. A fresh or unreadable
  configuration highlights entry 1, so the normal start runs.
- Any key press stops the visible countdown immediately.
- The whole menu phase has one absolute five second deadline, counted as 500
  ticks of 10 ms through `BootServices.Stall`. A key press stops the visible
  countdown but cannot extend the wait past that deadline; if Enter is not
  pressed, the highlighted entry starts when the deadline is reached. There is
  no unbounded busy loop and no wait longer than the countdown.

The keyboard is read only through the firmware's
`EFI_SIMPLE_TEXT_INPUT_PROTOCOL.ReadKeyStroke` on the system table's `ConIn`
handle. The loader has no USB driver.

## Remembered choice

The loader remembers an explicitly chosen entry in a small text file in its own
directory on the EFI system partition:

```
\EFI\BOOT\ANGELBOOT.CFG
```

The directory is taken from the Loaded Image device path (the directory of
`BOOTX64.EFI`); `\EFI\BOOT\ANGELBOOT.CFG` is the fallback. The file contains one
line:

```
mode=normal
mode=no-splash
mode=serial
```

The file is read and written through `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL` and
`EFI_FILE_PROTOCOL` (open, read/write, flush, close). The stored entry is the
preselected entry on the next start: with no key press, it starts when the
countdown expires. Entry 1 is the default when the file is missing, invalid or
unreadable.

The file is written when the user confirms an entry (Enter or a number key) or
when the countdown ends on a different entry than the stored preset. A plain
timeout with no key press does not write the file.

Failure rules:

- A missing, empty, damaged or unreadable file is ignored; the menu uses entry
  1 and logs `no saved choice`.
- If the write fails (read-only media, write-protected file, full ESP), the
  loader logs `save failed (<status>); menu continues, next start uses the
  default` and still starts the selected entry. The failed write never stops a
  start and leaves the previous state unchanged.
- No code path panics on a failed open, read, write, flush, delete or close.

## Escape hatches

Holding a key at power-on is never required.

- If the GOP is absent, the active mode has no direct framebuffer, the surface
  is smaller than 480x320, or its geometry is invalid, the menu is skipped and
  the loader hands over the normal entry with **no delay**.
- If the built-in font fails its header or length check, the menu is skipped in
  the same way. The font file is compiled into the loader; a missing file is a
  build error, not a runtime failure. A malformed image is handled without
  indexing past the data.
- Serial console mode hands over an invalid framebuffer (`valid = false`,
  `Screen::EMPTY`), which the kernel already treats as "serial only".
- The loader uses fixed stack buffers for the menu and the 64-byte config read;
  no allocation is needed for the menu.

## Proof under QEMU + OVMF

The proof driver is `boot/angel-boot/tests/menu_qemu.py`. It builds a fresh
64 MiB FAT32 ESP disk image for each case, boots OVMF, records the serial log
with timestamps, takes QEMU `screendump` images and drives the login prompts to
reach the shell. Run it with:

```
scripts/fetch-emulator.py
. scripts/emulator-env.sh
bash scripts/build.sh
python3 boot/angel-boot/tests/menu_qemu.py
```

The script needs `mkfs.fat`, `mmd`, `mcopy` and `mtype` from dosfstools and
mtools, in addition to QEMU/OVMF. Output goes to `docs/media/boot-menu/`.

| Run | Input | Result |
| --- | --- | --- |
| 1 | no key | Countdown expires after the normal entry is highlighted; loader logs `choice normal ... countdown expired \| 5000 ms`, reaches the shell prompt. No config file is created. |
| 2 | `3` during the countdown | Loader logs `choice serial-console ... confirmed`, `framebuffer unused for serial console mode`, hands `framebuffer none` to the kernel; the shell starts over the serial console. |
| 3a | Down, Enter | Selects `AngelOS, no splash`; loader logs `saved no-splash to ANGELBOOT.CFG`; the image contains `mode=no-splash\n`. |
| 3b | no key, same image | Loader reads the file, logs `preset no-splash (remembered in ANGELBOOT.CFG)` and `choice no-splash ... remembered preset \| 5000 ms`; no key is pressed and the shell is reached. |
| 4 | `2` on a read-only image | Loader logs `save failed (0x8000000000000008); menu continues`, the image is unchanged, no config file exists, and the normal boot path still reaches the shell. |

Measured timestamps from QEMU launch to hand-over for the final run (host clock,
OVMF starts the loader about 3.3 to 3.5 s after launch):

| Run | Menu shown from power-on | `[loader] jump` from power-on | Jump after menu shown | Loader countdown value |
| --- | --- | --- | --- | --- |
| 1 (no key) | 3.409 s | 8.642 s | 5.233 s | 5000 ms |
| 3b (remembered, no key) | 3.313 s | 8.553 s | 5.239 s | 5000 ms |

The extra time in `jump after menu shown` above 5.000 s is the loader reading
`KERNEL.ELF` and building `BootInfo` after the countdown.

### Screenshots and logs

- [Run 1 menu](images/latest/boot-menu.png), [run 1 serial log](media/boot-menu/run1.log)
- [Run 2 serial log](media/boot-menu/run2.log) (the menu screen is identical to run 1)
- [Run 3a serial log](media/boot-menu/run3a.log) (the menu is the same normal screen; Down then Enter selects no splash)
- [Run 3b menu (remembered no splash)](media/boot-menu/run3b-remembered-menu.png), [run 3b log](media/boot-menu/run3b.log)
- [Run 4 serial log](media/boot-menu/run4.log) (the menu screen is identical to run 1)
- [Summary JSON](media/boot-menu/proof-summary.json)

## What still needs a real machine

- The menu was only drawn on OVMF's GOP surface (1280x800, 32-bit RGB/BGR).
  Other GOP formats, bitmask modes and real panel modes need a machine check.
- `ReadKeyStroke` was exercised with QEMU's PS/2 keyboard through OVMF. A real
  firmware's PS/2 or USB keyboard path, scan codes and key repeat timing need
  hardware testing.
- The config was written to a FAT32 ESP image through OVMF's file protocol and
  to a read-only virtio disk for the failure case. Real USB sticks, write
  protection switches and full/defective FAT volumes need hardware testing.
- `BootServices.Stall` timing was measured in OVMF. Real firmware timer
  accuracy for the 10 ms ticks and the five second bound needs checking.
- The no-splash selection is logged and saved by the loader; the splash paint
  itself lives in the loader/kernel splash integration and needs its visual
  check on hardware.
