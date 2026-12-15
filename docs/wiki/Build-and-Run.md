# Build and run

You need Rust stable, with the targets pinned in `rust-toolchain.toml` (`x86_64-unknown-none` and `x86_64-unknown-uefi`). The host also needs `gcc` and `g++`, `python3` with Pillow, and QEMU with OVMF. Disk images need `parted`, `dosfstools` and `mtools`; the ISO path needs `xorriso`; the boot video script needs `ffmpeg`. The tree is Linux-friendly and has no external Rust crates.

If QEMU or OVMF is missing, run `python3 scripts/fetch-emulator.py`. It fetches a local QEMU and OVMF without root, and `scripts/emulator-env.sh` exports the paths the other scripts use.

## Build

```bash
make build   # kernel, UEFI loader, installer, ring-3 images and ESP
make check   # cargo check --workspace (after make build has made the generated assets)
```

`make build` runs `scripts/build.sh` and writes into `build/`. The order matters because later steps embed earlier output:

1. `scripts/build-splash.py` turns the banner image into the splash pixels.
2. `scripts/build-user.sh` builds the 27 ring-3 ELF images into `build/user/`.
3. The kernel is built as `build/kernel.elf`. It embeds the ring-3 images.
4. The UEFI loader `angel-boot` becomes `build/esp/EFI/BOOT/BOOTX64.EFI`, and the kernel is copied next to it as `build/esp/EFI/BOOT/KERNEL.ELF`.
5. `scripts/gen-wallpaper.py` writes `WALL.BMP` into the ESP.
6. The installer is built and embeds the loader and kernel, so the installer image can rewrite a disk without the ESP.

The version comes from `kernel/Cargo.toml`; it is `0.1.0`. `ANGEL_PROFILE` selects `dev` or `release`. `ANGEL_BUILD_DATE` is set by the build script and shows up on the About page of the settings branch.

## Run in QEMU

```bash
make run     # scripts/run.sh
```

`scripts/run.sh` builds first, quietly, then starts QEMU with `q35`, 512 MiB of RAM, `-cpu max`, 4 vCPUs, no display, COM1 on stdio, `-no-reboot`, OVMF as a read-only pflash code image and a writable vars copy in `build/OVMF_VARS.fd`. The ESP is attached as a writable FAT directory (`fat:rw:build/esp`), not as a raw disk image. Exit with Ctrl+A X in the QEMU monitor window, or with `shutdown now` at the shell when power-off works.

Environment variables change the defaults:

| Variable | Default | Meaning |
| --- | --- | --- |
| `ANGEL_CPUS` | `4` | vCPUs for `scripts/run.sh` |
| `ANGEL_MEM` | `512M` | RAM size |
| `ANGEL_CPU` | `max` | QEMU CPU model |
| `ANGEL_TEST_CPUS` | `2` | vCPUs for `scripts/test.sh` |
| `ANGEL_PROFILE` | `dev` | `dev` or `release` kernel profile |
| `ANGEL_IMAGE_MB` | `96` | Raw disk image size; minimum 69 |
| `ANGEL_INSTALLER_MB` | `64` | Installer disk size |

The directory ESP has no `AngelData` partition, so a `make run` boot has no persistent disk tables behind it. For persistence and the login flow with a real store, boot a disk image.

## Images and release targets

| Target | What it does |
| --- | --- |
| `make image` | `scripts/make-image.sh` builds a raw GPT disk image `build/AngelOS-baremetal.img` with an ESP and an `AngelData` partition |
| `make installer-image` | `scripts/make-installer.sh` builds a bootable installer image |
| `bash scripts/build-uefi.sh` | Builds the UEFI artifacts and the ISO |
| `make release` | Builds `dist/AngelOS-<version>-x86_64.img` and its SHA-256 checksum |
| `make smoke` | Fast headless boot check, about 30 seconds |
| `make test` | Full end-to-end boot suite |
| `make test-installer`, `make test-persistence`, `make test-recovery` | Longer boot suites for install, persistence and superblock recovery |
| `make screenshot` | Regenerates screenshots from a live QEMU run |
| `make fmt`, `fmt-check`, `clippy` | Rust formatting and lint checks |
| `make clean` | Removes `target/`, `build/` and `dist/` |

`make check` needs the generated user images and splash files, so run `make build` first. `make clippy` runs the build itself for the same reason.

## What the scripts do

| Script | Job |
| --- | --- |
| `build.sh` | Main build: splash, user images, kernel, loader, ESP, wallpaper, installer |
| `build-user.sh` | Builds the freestanding ring-3 images |
| `build-splash.py` | Converts the banner into the splash pixel buffer |
| `gen-font.py`, `gen-font-8x16.py` | Generate the framebuffer/HTML font data and the terminal 8x16 font |
| `gen-wallpaper.py` | Generates the 24-bit `WALL.BMP` wallpaper |
| `make-image.sh` | Builds the GPT disk image with ESP and `AngelData` |
| `make-installer.sh` | Builds the installer image |
| `build-uefi.sh` | Collects the UEFI artifacts and builds the ISO |
| `release.sh` | Builds the release image and checksum |
| `run.sh` | Interactive QEMU + OVMF boot from the directory ESP |
| `debug.sh` | QEMU with a GDB stub |
| `emulator-env.sh`, `fetch-emulator.py` | Find or download QEMU and OVMF; export their paths |
| `smoke.sh`, `test.sh`, `testlib.sh` | Fast smoke check, full boot suite and the shared wait helpers |
| `test-installer.sh`, `test-persistence.sh`, `test-recovery.sh`, `test-storage.sh`, `test-fault.sh`, `test-net.sh`, `test-angelfs.sh`, `test-bootlog.sh`, `test-testlib.sh` | Focused boot and host suites |
| `login-input.sh` | Shared login helpers and the test password for the boot scripts |
| `screenshot.sh`, `boot-video.sh` | Capture screenshots or record the boot video from QEMU |
| `installer-boot-proof.sh` | Four-phase installer proof: refusals, install, boot, power-off |
| `bt-hci-emulator.py` | Bluetooth HCI test double on COM2 |
| `check-docs.py` | Checks relative links in `README.md` and `docs/**/*.md`, and the changelog version section |
| `dispatch-verify.sh`, `integrate-merge.sh`, `main-rs-merge.py`, `prep-editor.py`, `architecture-diagram.py` | Repository maintenance and helper scripts |

The exact test coverage is on the [Testing](Testing.md) page. No script here boots a physical machine; all of them use QEMU with OVMF.

## Limits

- x86-64 UEFI only. There is no BIOS or CSM path, and Secure Boot must stay off because nothing is signed.
- QEMU OVMF is the only firmware tested.
- `make run` uses a FAT directory for the ESP, so it does not exercise GPT, AHCI or the AngelData store.
- Disk image tools (`parted`, `dosfstools`, `mtools`) are required for `make image` and the image test scripts. Without them, build and smoke still work.
