# Testing

Tests fall into three groups: host tests compiled with `rustc --test` (or `cargo test` for the local libraries), QEMU boot suites that type into the serial console and grep the serial log, and GitHub Actions workflows that run those checks. None of them touches a physical machine. Everything booted runs in QEMU with OVMF.

## Host tests

`tests/` holds standalone Rust test files. They include the relevant `no_std` source files and run on the development host, so they test parsers, state machines, pure models and decoders, not hardware transfers.

| File | Tests | Covers |
| --- | --- | --- |
| `tests/browser.rs` | 54 | TCP header, HTTP parse, HTML stripping, wrapping, browser model |
| `tests/tls13.rs` | 11 | TLS 1.3 key schedule, records, pin verification; vectors shared with `tests/tls13_vectors.rs` |
| `tests/gfx.rs` | 31 | Compositor surfaces, z-order, alpha, damage, blur, cursor, format checks |
| `tests/terminal.rs` | 22 | Terminal grid, wrapping, scrollback, cursor damage, ANSI, selection, opacity |
| `tests/crypto.rs` | 16 | SHA-256, HMAC-SHA-256 and PBKDF2 against NIST, RFC 4231 and RFC 7914 vectors |
| `tests/login.rs` | 13 | Login prompt rules, wrong/empty/unknown user, lockout, no-echo screen, stored hash |
| `tests/editor.rs` | 19 | Editor buffer, keys and save path |
| `tests/xhci_hid.rs` | 14 | HID keyboard report decoding and queue behaviour |
| `tests/xhci_mouse.rs` | 13 | HID mouse report decoding, sign handling and queue |
| `tests/ahci_prdt.rs` | 10 | AHCI PRDT descriptor planning arithmetic |
| `tests/net_drivers.rs` | 18 | NIC PCI ID selection, MAC parsing, e1000/e1000e and r8169 register/descriptor setup on a fake register bus, checksum/frame wrappers |
| `tests/boot_log.rs` | 11 | Boot log ring, marker, size cap and write fault |
| `tests/installer.rs` | 12 | Installer disk picker, GPT/FAT plan and confirmation model |
| `tests/power.rs` | 27 | ACPI FADT decoding, `SLP_TYP` bits, bounded waits |
| `tests/rtc.rs` | 9 | CMOS RTC decoding and time conversion |

`scripts/test.sh` builds and runs the browser, TLS, gfx, terminal, crypto, login and editor host tests. `scripts/test-storage.sh` runs `tests/ahci_prdt.rs` and `tests/installer.rs` before its QEMU boot. `scripts/test-bootlog.sh` runs `tests/boot_log.rs`. The xHCI tests are compiled and run by hand as described in [the USB page](../architecture/usb.md); no script or Makefile target runs `tests/power.rs` or `tests/rtc.rs`, though they compile with the same direct `rustc --edition 2021 --test ...` pattern.

Library tests run with Cargo: `cargo test -p angelfs` covers format, crash points, malformed images and the self-test model, and `scripts/test-angelfs.sh` runs that plus a QEMU `angelfs test`. `libs/files-view` has 32 tests for the Files window model and copy/rename/delete walk. `libs/angeldns` has resolver and query/response tests, and `libs/angeldhcp` has unit tests in `src/tests.rs`.

## Boot suites

Every boot suite starts QEMU from a script, drives the guest over serial, and checks the serial log. Most scripts build first; `scripts/test-persistence.sh` and the other image suites expect `build/AngelOS-baremetal.img` from `make image` or `make test`.

| Script | What it proves |
| --- | --- |
| `scripts/smoke.sh` | One headless boot from the directory ESP: firmware handoff, kernel banner, VFS/heap self-tests, ring-3 `ush` starts and prints `Hello AngelOS! from Ring 3`. Fastest gate, about 30 seconds, no image tools. |
| `scripts/test.sh` | The full run. Builds the raw GPT image, creates an 8 MiB NVMe image, starts the Bluetooth HCI test double on COM2, boots q35 with 2 vCPUs by default, types a long command schedule (boot paths, memory, heap, framebuffer, ACPI, APIC, IRQ routing, PCI/AHCI/GPT, NVMe read/write, SMP/scheduler, ring 3, init, accounts, VFS, login, editor, network probe, web self-test), ends with the intentional `fault` exception, and checks the serial log plus a host readback of NVMe LBA 1. |
| `scripts/test-storage.sh` | Host `ahci_prdt` and installer tests, then one boot with the raw GPT image and an NVMe namespace that types `block info` and `block test` and checks the PRDT line. |
| `scripts/test-fault.sh` | Boots with 1536 MiB and 4 vCPUs and throws a fatal fault: expects RAM above 1 GiB mapped, per-CPU IST stacks, the full `[fault]` report and no kernel panic line. |
| `scripts/test-net.sh` | Runs the `tests/net_drivers.rs` host tests, then three boots with no shell input: `-netdev user` plus `-device e1000`, `-netdev user` plus `-device e1000e` (adapter, link, MAC, parser self-test and DHCP lease), and `-nic none` (missing adapter, no DHCP start, no probe). |
| `scripts/test-net-drivers.sh` | Boots e1000 and e1000e separately, logs in over serial, waits for the DHCP lease, runs `ip` and `ping 10.0.2.2`, and asserts 3/3 echo replies from QEMU's slirp stack. |
| `scripts/test-persistence.sh` | Multiple boots on one writable image: create a directory, a file and a password-protected account, find them after reboot, delete them, and require them gone. |
| `scripts/test-recovery.sh` | Zeroes the primary store superblock on the host, boots and requires the tree from the backup plus a healed primary. |
| `scripts/test-installer.sh` | Installs onto a blank disk, boots the target alone, boots it again and finds the created directory and account. |
| `scripts/test-angelfs.sh` | `cargo test -p angelfs` plus a QEMU boot that runs `angelfs test`, `angelfs format`, mounts the volume and writes a file, then runs fsck; skips the boot when QEMU or image tools are missing. |
| `scripts/test-bootlog.sh` | Host `tests/boot_log.rs` only: ring, marker, size cap and write fault. No QEMU. |
| `scripts/installer-boot-proof.sh` | Four phases: refuse to boot the disk, refuse install without the typed `ERASE`, install, boot the installed system, then check S5 power-off. |
| `scripts/test-testlib.sh` | Checks the wait helpers in `scripts/testlib.sh` themselves. |

`scripts/testlib.sh` is the newer helper: `wait_for`, `wait_for_prompt`, `wait_for_login`, `first_boot_login` and `login_root` poll the serial log with timeouts instead of sleeping. `scripts/test-storage.sh` sources it, and `scripts/test-testlib.sh` checks the helpers; `scripts/test.sh` still contains its older fixed sleeps in the input schedule, so a slow host can type a command before the prompt is ready. Screenshots come from `scripts/screenshot.sh`; the boot video comes from `scripts/boot-video.sh`, which polls QEMU's `screendump` every 100 ms and feeds ffmpeg. Neither is a correctness test by itself, though the video script fails when the boot does not reach the prompt.

The boot suites share `scripts/login-input.sh` and a test password value, `angelos`. That value is created by the first-boot setup in the test; no default root password ships on the image. A green smoke run is the minimal proof that the loader handed off and ring 3 ran. It does not touch storage, SMP, accounts or the installer.

## Workflow gates

| Workflow | Trigger | What it runs |
| --- | --- | --- |
| `.github/workflows/verify.yml` | Push, pull request, manual | Installs pinned Rust targets and build deps, runs `scripts/build.sh`, `cargo check --workspace` and `scripts/smoke.sh`; uploads serial logs on failure. Skips the boot step and passes when the runner has no QEMU binary. |
| `.github/workflows/docs.yml` | Push, pull request | `python3 scripts/check-docs.py`, the relative-link and changelog-version gate |
| `.github/workflows/nightly.yml` | Schedule `17 3 * * *` and manual | Build, check, smoke, full `scripts/test.sh`, persistence, recovery and installer suites; uploads artifacts |
| `.github/workflows/release.yml` | Tag `v*` | Builds the raw disk image, writes `SHA256SUMS`, creates a draft release with notes from the changelog; never publishes automatically |
| `.github/workflows/boot-video.yml` | Manual and schedule `23 2 * * *` | Builds and records the QEMU boot video with `scripts/boot-video.sh`; uploads the MP4 and facts only after a good boot |
| `.github/workflows/installer-boot.yml` | Manual and push | Runs `scripts/installer-boot-proof.sh` |
| Owner maintenance workflows | Manual or integration runs | `auto-merge.yml`, `pr-squash.yml`, `integrate.yml`, `integrate-prep.yml`, `apply-patch.yml`, `sync-gate.yml`; these are for the owner's branch/squash flow, not for testing a contributor's feature |

The docs gate is the one required for documentation edits. Run it locally with `python3 scripts/check-docs.py`. It checks every relative link in `README.md` and `docs/**/*.md` (adding `.md` to an extensionless wiki link) and requires a `CHANGELOG.md` section matching the version in `kernel/Cargo.toml` (`0.1.0`). The archive index is [Testing architecture](../architecture/testing.md) and the user guide is [Test](../guides/test.md); note that those pages are written against an older commit and some counts and test lists have moved.

## Feature-branch tests

The unmerged branches bring their own host tests and do not change the fact that nothing booted them in QEMU with hardware in the loop:

- `feat/pkg-net`: `tests/packages.rs`, `tests/pkg_net.rs`, `scripts/test-packages.sh`; host fake-volume tests and recorded index/transfer cases. No prepared image boot.
- `feat/keymap`: `tests/keymap.rs` (both layouts, AltGr, toggle, persistence, UTF-8). No physical keyboard run.
- `feat/settings`: `tests/settings.rs`, `tests/settings/pages.rs`, `tests/settings/values.rs`; `scripts/test.sh` counts tests declared across all three files. No screen run.
- `feat/hotplug`: `tests/usb_storage.rs` and `tests/usb_hotplug.rs` (12 hot-plug cases); host tests only, no controller run.

## What is proven, what still needs a real machine

Proven in QEMU/OVMF: the UEFI loader hands off to the kernel; the kernel boots under OVMF with firmware GOP framebuffer; ring 3 runs the embedded images; AHCI, NVMe, GPT, e1000 (QEMU slirp), PS/2 input, the store and AngelFS pass their self-tests and scripted commands; SMP bring-up, APIC routing and timer ticks work under QEMU; the installer can write and boot a target disk in the proof script; login, persistence and recovery pass their multiple-boot tests. Host tests prove parsers and models, not driver transfers.

Still needs a real machine: the first physical x86-64 UEFI boot at all; real UEFI firmware variations (including a machine without OVMF's forgiving setup); a physical AHCI or NVMe disk and real GPT layout; a physical Intel e1000/e1000e or Realtek r8169 NIC (only QEMU e1000/e1000e and a host fake register bus have run; slirp supplies the lease and ping replies; I219 PHY setup and r8169 are untested); PS/2 keyboard and mouse on real hardware; any xHCI controller with a real keyboard, mouse or stick (host tests only, and storage/hot-plug are branch-only); SMP on real APs; ACPI S5 power-off and reset on a real board; timing and performance outside TCG; and Secure Boot, which is absent and not planned in this tree. The [support matrix](../hardware/support-matrix.md) marks every positive row as QEMU-only for this reason.

## Limits

- No test runs on physical hardware, and none runs on a machine without COM1 for the scripted suites.
- Assertions read the serial log, so a self-test that prints `PASS` without checking anything would still pass. The suites do not measure coverage and have no fuzzing.
- `scripts/test.sh` has fixed sleeps and no way to run a single group; it always types the whole schedule.
- `scripts/smoke.sh` uses the directory ESP, so GPT, AHCI and AngelFS only appear in the slower image suites.
- `tests/power.rs`, `tests/rtc.rs` and the xHCI host tests are not wired into a workflow target; they need a manual `rustc --test` or cargo command.
- Workflows skip boot when QEMU is missing from the runner; the nightly job is the one that runs the full set.
