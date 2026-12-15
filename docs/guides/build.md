# Build

Read from commit `e091c09`. Line numbers refer to that tree.

One `Makefile` at the repository root is the entry point. Every target calls a
script in `scripts/`, and the scripts are the reference: the `Makefile` only
passes through. The tree builds two kinds of Rust artifact and one set of C
images:

| Artifact | Target | Crate |
| --- | --- | --- |
| kernel ELF | `x86_64-unknown-none` | `kernel` (`angelos-kernel`) |
| UEFI loader | `x86_64-unknown-uefi` | `boot/angel-boot` |
| UEFI installer | `x86_64-unknown-uefi` | `boot/angel-installer` |
| user images | host toolchain, freestanding ELF64 | `user/*.c`, `*.cpp`, `*.rs` |

## Prerequisites

The scripts test that a tool exists. They do not test a version, so any recent
version works and no number is recorded in the tree.

| Need | For | Where it is required |
| --- | --- | --- |
| Rust stable with both targets | every Rust artifact | `rust-toolchain.toml:9` |
| `cargo` | every Rust artifact | `scripts/build.sh:25` |
| `python3` | splash converter | `scripts/build.sh:23` |
| Pillow | decoding `docs/images/banner-light.jpg` | `scripts/build-splash.py:81` |
| `gcc` | C images | `scripts/build-user.sh:29` |
| `g++` | `hello_cpp.elf` | `scripts/build-user.sh:42` |
| `rustc` | `hello_rust.elf` | `scripts/build-user.sh:47` |
| `parted`, `mkfs.fat`, `mmd`, `mcopy`, `mdir` | disk images | `scripts/make-image.sh:25` |
| `xorriso` | the ISO | `scripts/build-uefi.sh:85` |
| `qemu-system-x86_64`, OVMF | run and test | `scripts/emulator-env.sh:23` |

`rust-toolchain.toml:9` lists both targets. A fresh clone therefore gets
`x86_64-unknown-none` and `x86_64-unknown-uefi` from rustup on the first
`cargo` call. No manual `rustup target add` is needed.

## Targets

| Target | Runs | Line |
| --- | --- | --- |
| `make build` | `scripts/build.sh` | `Makefile:58` |
| `make check` | `cargo check --workspace` | `Makefile:61` |
| `make run` | `scripts/run.sh` | `Makefile:64` |
| `make smoke` | `scripts/smoke.sh` | `Makefile:67` |
| `make test` | `scripts/test.sh` | `Makefile:70` |
| `make test-installer` | `scripts/test-installer.sh` | `Makefile:73` |
| `make test-persistence` | `scripts/test-persistence.sh` | `Makefile:76` |
| `make test-recovery` | `scripts/test-recovery.sh` | `Makefile:79` |
| `make fmt` | `cargo fmt --all` | `Makefile:82` |
| `make fmt-check` | whole tree, or `FILES="a.rs b.rs"` | `Makefile:87` |
| `make clippy` | builds first, then lints four packages | `Makefile:97` |
| `make image` | `scripts/make-image.sh` | `Makefile:104` |
| `make installer-image` | `scripts/make-installer.sh` | `Makefile:107` |
| `make release` | `scripts/release.sh` | `Makefile:110` |
| `make screenshot` | `scripts/screenshot.sh` | `Makefile:113` |
| `make clean` | removes `target/`, `build/`, `dist/` | `Makefile:119` |

`make` with no target prints this list from `Makefile:31`.

## What `scripts/build.sh` does

The order matters. Two later steps read files that earlier steps write.

1. Check `ANGEL_PROFILE`. Only `release` and `dev` are accepted
   (`scripts/build.sh:13`).
2. Convert the banner into `build/splash/angelos.rgba` and the inverted preview
   (`scripts/build.sh:23`). The kernel embeds the `.rgba` file
   (`kernel/src/splash.rs:22`).
3. Build 27 ring-3 images into `build/user/` (`scripts/build.sh:24`). The
   kernel embeds all of them with `include_bytes!` (`kernel/src/elf.rs:21`).
   The images link at `USER_BASE`, so `scripts/build-user.sh:16` passes
   `-mcmodel=large` to `gcc` and `scripts/build-user.sh:52` passes
   `-C code-model=large` to `rustc`.
4. Build the kernel for `x86_64-unknown-none` and copy the ELF to
   `build/kernel.elf` (`scripts/build.sh:25`).
5. Build the loader for `x86_64-unknown-uefi`
   (`scripts/build.sh:27`). The binary lands in
   `target/x86_64-unknown-uefi/<profile>/angel-boot.efi`.
6. Copy the loader to `build/esp/EFI/BOOT/BOOTX64.EFI` and the kernel to
   `build/esp/EFI/BOOT/KERNEL.ELF` (`scripts/build.sh:38`). This directory is
   the ESP that `scripts/run.sh` hands to QEMU.
7. Build the installer last (`scripts/build.sh:45`). It embeds the two files
   from step 6 at compile time (`boot/angel-installer/src/main.rs:21`), so it
   cannot be built before them.

The kernel linker script is passed through `.cargo/config.toml:6`. The UEFI
target gets `code-model=large` and `/Brepro` (`.cargo/config.toml:13`).

## Generated files

Nothing below is committed. `.gitignore:2` and `.gitignore:5` exclude `target/`
and `build/`.

| Path | Written by | Read by |
| --- | --- | --- |
| `build/splash/angelos.rgba` | `scripts/build-splash.py` | `kernel/src/splash.rs:22` |
| `build/user/*.elf` | `scripts/build-user.sh` | `kernel/src/elf.rs:21` |
| `build/user/bad.elf`, `badmagic.elf`, `badwx.elf` | `scripts/build-user.sh:58` | loader rejection tests |
| `build/kernel.elf` | `scripts/build.sh:26` | image scripts |
| `build/esp/EFI/BOOT/BOOTX64.EFI` | `scripts/build.sh:38` | QEMU, installer |
| `build/esp/EFI/BOOT/KERNEL.ELF` | `scripts/build.sh:41` | loader, installer |
| `build/installer/BOOTX64.EFI` | `scripts/build.sh:52` | `scripts/make-installer.sh` |
| `build/OVMF_VARS.fd` | `scripts/run.sh:29` | QEMU |

## `make check` needs a build first

`cargo check --workspace` on a clean clone fails. The kernel includes generated
files at compile time, and those files do not exist until `scripts/build.sh`
ran. The CI job runs the build before the check for the same reason
(`.github/workflows/verify.yml:77`).

```bash
make build
make check
```

`make clippy` already does this: it calls `scripts/build.sh` first
(`Makefile:99`).

## Environment variables

| Variable | Default | Effect |
| --- | --- | --- |
| `ANGEL_PROFILE` | `release` | `dev` uses `opt-level = 1` (`Cargo.toml:7`); anything else is rejected at `scripts/build.sh:17` |
| `ANGEL_CPUS` | `4` | vCPU count for `make run` (`scripts/run.sh:14`) |
| `ANGEL_MEM` | `512M` | guest RAM (`scripts/run.sh:15`) |
| `ANGEL_CPU` | `max` | QEMU CPU model (`scripts/run.sh:16`) |
| `ANGEL_IMAGE_MB` | `96` | raw image size, minimum 69 (`scripts/make-image.sh:33`) |
| `ANGEL_INSTALLER_MB` | `64` | installer image size, minimum 64 (`scripts/make-installer.sh:26`) |
| `ANGEL_SPLASH_ASSET` | none | override the banner source (`scripts/build-splash.py:41`) |
| `ANGEL_TEST_CPUS` | `2` | vCPU count for `scripts/test.sh` (`scripts/test.sh:66`) |
| `VERSION` | from `kernel/Cargo.toml` | release image name (`scripts/release.sh:20`) |

Two scripts read the version from different places: `scripts/release.sh:20`
reads `kernel/Cargo.toml`, `scripts/build-uefi.sh:51` reads
`kernel/src/main.rs`. They must agree.

## Without root

```bash
python3 scripts/fetch-emulator.py        # unpacks QEMU + OVMF into ~/.angel-tools
. ~/.angel-tools/env.sh                  # ANGEL_QEMU, ANGEL_OVMF_DIR, LD_LIBRARY_PATH
```

The script downloads the Debian `bookworm` packages, extracts them with
`dpkg-deb -x`, and writes `env.sh` (`scripts/fetch-emulator.py:128`). It refuses
to shadow host libraries such as `libc6` (`scripts/fetch-emulator.py:21`).
`scripts/emulator-env.sh:18` adds `lib/x86_64-linux-gnu` next to the OVMF
directory, because the generated `env.sh` exports only `usr/lib`.

## Troubleshooting

| Message | Cause | Fix |
| --- | --- | --- |
| `[build] unknown ANGEL_PROFILE='x' (use dev or release)` | bad profile | use `dev` or `release` |
| `[build] expected binary missing: .../angel-boot.efi` | loader did not build | read the cargo error above the line |
| `[build] expected installer missing: ...` | installer did not build; usually step 6 did not run | fix the step before it |
| `[user] rustc is required for the no_std language image` | no `rustc` on `PATH` | source the toolchain or install it |
| `[splash] ERROR: an asset exists, but Pillow is not installed.` | `docs/images/banner-light.jpg` present, no Pillow | `pip install Pillow` |
| `[image] missing tool: parted` | image tools absent | install `parted dosfstools mtools` |
| `[image] ANGEL_IMAGE_MB must be at least 69 to leave room for AngelData` | size too small | `ANGEL_IMAGE_MB=96` or more |
| `[uefi] missing tool: xorriso` | ISO tools absent | install `xorriso` |
| `[uefi] cannot read VERSION from kernel/src/main.rs` | the `VERSION` constant moved | update `scripts/build-uefi.sh:51` |
| `[env] qemu-system-x86_64 not found.` | no emulator | `python3 scripts/fetch-emulator.py` |
| `[env] OVMF firmware not found (looked in /usr/share/OVMF and friends).` | no firmware | install `ovmf`, or set `ANGEL_OVMF_DIR` |

## Limits

- The scripts check for tools, not versions. A build that works on one host is
  not guaranteed to produce the same bytes on another; only the PE timestamp is
  removed (`.cargo/config.toml:13`).
- `scripts/build-user.sh:51` compiles the Rust image for
  `x86_64-unknown-linux-gnu` and links it with `gcc`. That target must be
  installed even though no libc is linked.
- There is no build step for `tests/ahci_prdt.rs`. That host unit test is
  compiled on demand by `scripts/test-storage.sh:29`, not by `make build`.
- Every build rewrites `build/user/`, `build/splash/` and `build/esp/`. There is
  no incremental path for the C images and no cached firmware copy.
- The splash converter rejects images above its size limits
  (`scripts/build-splash.py:110`); a very large banner stops the build.
- There is no cross-compilation story: the image scripts call `parted`,
  `mkfs.fat`, `mcopy` and `xorriso` from the host.

## See also

- [Boot](boot.md): what to do with the artifacts this page produces.
- [Test](test.md): the scripts the build feeds.
- [Debug](debug.md): serial log and GDB.
- [Release](release.md): the versioned image and its checksum.
- [Architecture: boot](../architecture/boot.md): the loader and `BootInfo`.
- [Userland](../architecture/userland.md): the sources of the ring-3 images.
- [Hardware support matrix](../hardware/support-matrix.md).
