# Building

## Toolchain

The build needs a Rust toolchain, `python3` and a C compiler. QEMU and OVMF are
needed to run and test the result.

| Part | Requirement | Tested version |
| --- | --- | --- |
| Rust | stable; the channel is pinned by `rust-toolchain.toml` | `rustc 1.100.0` |
| Linker | `rust-lld`, shipped with Rust; no system linker is used | 1.100.0 |
| Splash build | Python 3 with Pillow | Python 3.12, Pillow 12.3.0 |
| User images | `gcc`, `g++`, `rustc` | gcc and g++ from the host, rustc 1.100.0 |
| Emulator | `qemu-system-x86_64` and OVMF | QEMU 7.2.22, EDK II from `scripts/fetch-emulator.py` |
| Disk images | `parted`, `dosfstools`, `mtools` | parted 3.6, dosfstools 4.2, mtools 4.0.43 |

The kernel has no external crates. Once the toolchain and the targets are
installed, `cargo build` needs no network.

## Both Rust targets

The tree builds for two targets, and it needs both:

- `x86_64-unknown-none` builds the kernel as a freestanding ELF. It is linked by
  `kernel/kernel.ld` to a fixed address and loaded by the UEFI loader.
- `x86_64-unknown-uefi` builds the PE32+ applications: the loader
  `boot/angel-boot` and the installer `boot/angel-installer`.

```bash
rustup target add x86_64-unknown-none x86_64-unknown-uefi
```

`rust-toolchain.toml` lists `x86_64-unknown-uefi` only, so adding the `none`
target by hand is part of the first build. The flags for both targets are in
`.cargo/config.toml`: `relocation-model=static` and the kernel linker script for
the kernel, `code-model=large` and `/Brepro` for the UEFI binaries.

## Make targets

The `Makefile` in the repository root is the short form. Each target calls the
script named next to it, so the scripts stay the reference.

| Target | What it does |
| --- | --- |
| `make build` | `scripts/build.sh`: splash asset, user images, kernel, loader, installer, ESP |
| `make run` | `scripts/run.sh`: boot the ESP in QEMU with OVMF |
| `make test` | `scripts/test.sh`: headless end-to-end run, 193 assertions |
| `make test-installer` | install on an empty target disk, then boot the target twice |
| `make test-persistence` | files and accounts over four boots |
| `make test-recovery` | superblock recovery over two boots |
| `make image` | `scripts/make-image.sh`: raw GPT/FAT32 image for a USB stick |
| `make installer-image` | `scripts/make-installer.sh`: bootable installer image |
| `make release` | `make image`, then copy the image and its SHA-256 to `dist/` |
| `make fmt`, `make fmt-check`, `make clippy`, `make check` | format and lint |
| `make clean` | remove `target/`, `build/` and `dist/` |

`make` without an argument prints the same list.

Settings come from the environment:

```bash
ANGEL_PROFILE=dev make build          # opt-level 1 instead of release
ANGEL_CPUS=8 ANGEL_MEM=1G make run    # vCPUs and memory for QEMU
ANGEL_CPU=Skylake-Client make run     # QEMU CPU model
ANGEL_IMAGE_MB=128 make image         # image size, minimum 69
```

## The build without make

The same steps by hand:

```bash
scripts/build.sh                      # build/esp/EFI/BOOT/{BOOTX64.EFI,KERNEL.ELF}
scripts/run.sh                        # boot in QEMU/OVMF
scripts/test.sh                       # assertion suite
```

`scripts/build.sh` runs in this order: `scripts/build-splash.py` converts
`docs/images/banner-light.jpg` into `build/splash/`, `scripts/build-user.sh` builds the user
images into `build/user/`, Cargo builds the kernel for `x86_64-unknown-none`
and copies it to `build/kernel.elf`, Cargo builds the loader for
`x86_64-unknown-uefi`, both files are copied into `build/esp/EFI/BOOT/`, and the
installer is built last because it embeds those two files.

`build/user/` holds build output. The kernel includes the images with
`include_bytes!`, which is why the user build must run before the kernel build.

## Artifacts

| Path | Content |
| --- | --- |
| `build/kernel.elf` | kernel, `x86_64-unknown-none` |
| `build/esp/EFI/BOOT/BOOTX64.EFI` | loader |
| `build/esp/EFI/BOOT/KERNEL.ELF` | copy of `build/kernel.elf` |
| `build/installer/BOOTX64.EFI` | installer |
| `build/AngelOS-baremetal.img` | raw GPT/FAT32 image, `make image` |
| `build/AngelOS-installer.img` | bootable installer image, `make installer-image` |
| `dist/AngelOS-0.1.0-x86_64.img` | release image, `make release` |
| `dist/AngelOS-0.1.0-x86_64.img.sha256` | checksum of the release image |

The version comes from `kernel/Cargo.toml`; all four workspace packages are
released at that version. `make print-version` prints it.

## Checksums

The build prints the image size and its SHA-256. `make release` also stores the
hash in the `.sha256` file next to the image, so the check is:

```bash
cd dist && sha256sum -c AngelOS-0.1.0-x86_64.img.sha256
```

The loader and the ESP are reproducible: the same source, toolchain and Pillow
version give a bit-identical `BOOTX64.EFI`, because `/Brepro` removes the PE
timestamp. `docs/BUILD_GUIDE.md` section 7 records a reference loader build of
4,735,312 bytes with SHA-256
`bbd51fa98217e003c878d8c212fc8df4c6fcbe1e137af161dadfb604ee5757b0`, and
`docs/BAREMETAL.md` records an older 100,663,296-byte image with SHA-256
`83058581856aeeedbed87c414d3e24d678ecb4bee2a07f1cbb9eec2ebe5ad9c0`. Those
numbers belong to the commits that produced them. A build from a later commit
prints a different hash; compare two builds of your own tree, not your tree
against these values.

## Emulator without root

If `qemu-system-x86_64` or OVMF cannot be installed system-wide:

```bash
python3 scripts/fetch-emulator.py    # unpacks into ~/.angel-tools and writes env.sh
. ~/.angel-tools/env.sh              # sets ANGEL_QEMU, ANGEL_OVMF_DIR, LD_LIBRARY_PATH
```

`scripts/run.sh` and `scripts/test.sh` load that file when it exists.

## Troubleshooting

- `error: can't find crate for core` or a missing target: run the `rustup target
  add` line again. The `x86_64-unknown-none` target is not in
  `rust-toolchain.toml`.
- `missing tool: mkfs.fat`: install `dosfstools`. The image scripts stop and name
  the missing tool.
- The kernel does not reach the shell: run `make test` instead of `make run`. The
  test asserts on the serial log and shows where the boot stopped.
- A stale `build/`: `make clean`, then `make build`.
