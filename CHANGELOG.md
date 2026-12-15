# Changelog

All notable changes to AngelOS! are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Every change adds one line under `Unreleased`. A release moves those lines into
a new `## [<version>] - <date>` section.

## [Unreleased]

### Added

- A hybrid UEFI ISO: the `iso` workflow (`scripts/make-iso.sh`,
  `scripts/iso-boot-proof.sh`) packs the ESP files from `scripts/make-image.sh`
  into a 16 MiB FAT16 boot image inside `AngelOS-<version>-x86_64.iso`, boots
  it in QEMU + OVMF from a CD-ROM and
  as a USB stick with no disk, and uploads the ISO, checksums, serial logs,
  screenshot and proof as the `angelos-iso` artifact. `docs/ISO.md` covers the
  build, writing on Linux, macOS and Windows, checksums, and the missing
  signature and physical-hardware test.
- The Files window can copy, rename and delete. Delete asks `y/n` first, F2 and
  F5 open a name line, and one status line reports done or the error. Copy and
  rename are a host-tested tree walk over the calls AngelFS already has; the
  window itself still needs a real boot.
- A terminal widget for the compositor, in `kernel/src/terminal/`: an embedded
  8x16 bitmap font for ASCII 32..126, a text grid of character and attribute
  cells with a deferred wrap at the right edge, line feed, carriage return,
  backspace, tab and a scroll at the last row, a 512-line scrollback ring, an
  88 % see-through background that the compositor's alpha path blends under
  fully opaque text, 12 px corners clipped with the compositor's integer
  coverage, a block or bar cursor whose blink damages one cell, an amber accent
  for the cursor and the selection, and `push_key` as the call site for the
  keyboard. Creating the widget at boot is still planned. Host tests are in
  `tests/terminal.rs`, 22 cases.
- Power off and restart through the firmware's own tables: `power::shutdown()`
  writes `SLP_TYP` for S5 into the FADT's PM1a/PM1b control blocks (or the reset
  register on a hardware-reduced platform) and `power::reboot()` uses the ACPI
  reset register before the keyboard controller, each with a bounded wait and a
  documented triple-fault fallback. The RSDP is re-verified (both checksums) and
  the FADT decoded by a checked parser in `kernel/src/power.rs`; `tests/power.rs`
  proves the decoders, the SLP_TYP bits and the bounded wait on the host.
- A compositor over the GOP framebuffer: a back buffer with the screen
  geometry, surfaces with z-order, opacity and a clip rectangle, straight-alpha
  blending in integer math with an opaque copy path, damage tracking that
  presents only changed rectangles, a cursor surface with a test hook, and a
  frame budget counter measured with the TSC. The module is declared in
  `kernel/src/main.rs` and nothing starts it there yet, so the boot console is
  still the only output. The `gfx` command that prints the counters is ready in
  `gfx::shell` but not registered. Blur is not part of this and stays planned.
- xHCI bring-up and one USB HID boot keyboard: `kernel/src/xhci.rs` resets the
  controller, runs its command and event rings, addresses a device on a root
  port, selects the HID boot interface and keeps one interrupt IN endpoint
  armed; key bytes go through `keymap.rs`, the table the PS/2 path uses, and a
  USB keyboard only outranks PS/2 after it has delivered a key
  (`docs/architecture/usb.md`).

- A wall clock: `kernel/src/rtc.rs` reads the CMOS RTC once at boot, keeps
  time from the timer ticks, formats UTC and carries a settable local offset
  (`docs/architecture/time.md`).
- CI gates as GitHub Actions: `verify` (pinned toolchain, `cargo check
  --workspace`, `scripts/build.sh`, boot smoke test, serial log as an artifact),
  `docs` (relative links and a changelog section for the current version),
  `auto-merge` (squash merge only when the owner's pull request is green),
  `release` (draft release on a `v*` tag with a `SHA256SUMS` file) and
  `nightly` (full `scripts/test.sh` run with an artifact and a job summary).
- `scripts/check-docs.py`: checks every relative link in `README.md` and
  `docs/**`, and fails when the changelog has no section for the version in
  `Cargo.toml`.
- The README front page, the community files, the UEFI and hardware notes and
  the project audit are merged into `main`.
- A base network stack: `kernel/src/net/` brings the e1000 up and moves Ethernet,
  ARP, IPv4 and ICMP packets into an in-memory ring, with a config layer,
  `docs/NETWORK.md` and `scripts/test-net.sh`.
- AngelFS on disk: the `libs/angelfs` crate formats, allocates and checks an
  image, `kernel/src/fs_mount.rs` mounts it through the VFS, `angelfs test` runs
  the self-test inside the kernel and `scripts/test-angelfs.sh` runs the host
  suite and a real boot.
- A persistent boot log: `kernel/src/log.rs` buffers every console line in a
  static 4 KiB ring and appends it to `/var/log/boot.log` on the AngelFS volume,
  with one marker line per boot and the oldest half dropped at the size cap.
  `tests/boot_log.rs` and `scripts/test-bootlog.sh` cover the ring, the marker,
  the cap and the single-report write fault on the host.
- `scripts/test-storage.sh`: the descriptor plan as a host unit test plus a real
  boot that reads, writes and reads back through AHCI.
- Name resolution: `kernel/src/net/udp.rs` frames datagrams,
  `kernel/src/net/dns.rs` resolves a name over port 53 with a deadline and one
  retry, and the `libs/angeldns` crate carries the query builder, the response
  parser and a 32-entry TTL cache with host tests.
- A kernel installer for one chosen AHCI disk: a host-tested disk picker, GPT
  and FAT32 plan, a typed confirmation and a bounded copy of the running boot
  loader and kernel with a CRC-32 readback; the hardware path is unverified.

### Changed

- `reboot`, `shutdown`, `halt` and `poweroff` in the kernel shell need the word
  `now` after the command name, so a stray line cannot reset or halt the
  machine.
- `manager usb` reports the xHCI controller state and the HID boot keyboard
  instead of claiming that no USB driver exists.
- The boot tests wait for the shell prompt with a timeout instead of sleeping
  a fixed time, so a slow emulator no longer turns a good boot red.
- `scripts/test-storage.sh` boots the raw GPT/FAT image with an NVMe namespace
  instead of a vvfat ESP, so its block self-test runs all sixteen checks rather
  than the nine the device set left it.

### Fixed

- `scripts/check-docs.py` accepts wiki-style links without a file extension, so
  the pages under `docs/wiki/` resolve.
- The documentation now matches the tree: the README separates what was seen in
  a boo