# 02 Build

This page goes from a clone to a bootable disk image, in the order the scripts
expect. Every command exists in the repository. The failure messages are copied
from the scripts.

I did not re-run the build while writing this page, so sizes and timings are
approximate.

## Get the tree

The repository is private. The clone needs an account with access.

```bash
$ git clone https://github.com/Lunoriy/AngelOS.git
$ cd AngelOS
```

## Tools

| Tool | Used for | Version |
| --- | --- | --- |
| Rust, channel `stable` | kernel, loader, installer | pinned in `rust-toolchain.toml` |
| `x86_64-unknown-none`, `x86_64-unknown-uefi` | the two Rust targets | installed by rustup from the same file |
| `python3` and Pillow | splash conversion, test drivers | not pinned |
| `gcc`, `g++` | the C and C++ user images | not pinned |
| `rustc` (host) | `hello_rust.elf`, `tests/ahci_prdt.rs` | not pinned |
| `parted`, `dosfstools`, `mtools` | the GPT/FAT image | not pinned |
| `xorriso` | the ISO only | not pinned |
| `qemu-system-x86_64`, OVMF | run and test | not pinned |

No tool version is checked. A tool that exists passes; a missing tool stops the
script with its name in the message. Without root,
`python3 scripts/fetch-emulator.py` installs QEMU and OVMF into `~/.angel-tools`,
and `scripts/emulator-env.sh` reads that directory on its own.

## Step 1: build the tree

```bash
$ make build
```

`make build` calls `scripts/build.sh`, in this order:

1. Check `ANGEL_PROFILE` (`release` or `dev`).
2. Convert the banner into `build/splash/angelos.rgba`.
3. Build the 27 ring-3 images into `build/user/`.
4. Build the kernel and copy it to `build/kernel.elf`.
5. Build the loader for `x86_64-unknown-uefi`.
6. Copy the loader and the kernel into `build/esp/EFI/BOOT/`.
7. Build the installer, which embeds the two files from step 6.

The installer comes last because it embeds the loader and the kernel at compile
time.

| Product | What it is |
| --- | --- |
| `build/kernel.elf` | the kernel, linked at `0x0400_0000` |
| `build/esp/EFI/BOOT/BOOTX64.EFI` | the UEFI loader |
| `build/esp/EFI/BOOT/KERNEL.ELF` | the kernel as the loader reads it |
| `build/installer/BOOTX64.EFI` | the installer |
| `build/user/*.elf` | the ring-3 images the kernel embeds |
| `build/splash/angelos.rgba` | the splash the kernel embeds |

`build/` and `target/` are in `.gitignore`, so none of this is committed.

## Step 2: type-check the workspace

```bash
$ make check
```

This is `cargo check --workspace`. It proves that every crate type-checks. It
does not link and produces no kernel. It fails on a clean clone, because the
kernel includes generated files that step 1 has not written yet.

## Step 3: write the disk image

```bash
$ make image
```

`scripts/make-image.sh` builds first, then writes
`build/AngelOS-baremetal.img` with `parted`, `mkfs.fat` and `mtools`, and prints
its size and SHA-256. The default is 96 MiB; `ANGEL_IMAGE_MB=128 make image`
changes it.

This proves that a GPT with a FAT32 ESP and an `AngelData` partition can be
written and that both payload files land in `\EFI\BOOT\`. It does not prove
that the image boots.

## Step 4: boot it under QEMU

```bash
$ make smoke
$ bash scripts/test.sh
```

`make smoke` runs `scripts/smoke.sh`: a short boot with scripted input and a
check that the shell answers.

`scripts/test.sh` is the full pass. It builds, writes the image, creates an
8 MiB NVMe image with a known pattern, starts the Bluetooth test double on
COM2, boots with two vCPUs, types a scripted command list and asserts on the
serial log. At the end it reads the NVMe image on the host and checks the
pattern the guest wrote.

## Step 5: check the storage path

```bash
$ bash scripts/test-storage.sh
```

The script compiles `tests/ahci_prdt.rs` with the host `rustc` and runs it,
then boots the kernel with an AHCI disk and an NVMe namespace and types
`block test`. It expects these two lines:

```text
[ahci] transfer    8 sectors | prdtl 1 | prdbc 4096 | readback ok | refused 0 | plan rejects 0
[block] self-test  16 checks, 0 failures: PASS
```

## What each check proves

| Check | Proves | Does not prove |
| --- | --- | --- |
| `make check` | the crates type-check | linking, booting, runtime behaviour |
| `tests/ahci_prdt.rs` | the PRDT plan arithmetic | that a real controller accepts it |
| `scripts/test.sh` | the boot chain works in QEMU and the shell answers | anything about hardware |
| `scripts/test-storage.sh` | sector read, write and readback | 4K disks, error recovery, hotplug |

## What a failure looks like

| Message | Cause | What to do |
| --- | --- | --- |
| `[build] unknown ANGEL_PROFILE='x' (use dev or release)` | a bad profile | use `dev` or `release` |
| `[splash] ERROR: an asset exists, but Pillow is not installed.` | no Pillow | install it for the `python3` you run |
| `[user] rustc is required for the no_std language image` | no host `rustc` | source the toolchain |
| `can't find crate for 'core'` | a Rust target is missing | let rustup install both targets |
| `error: couldn't read .../build/user/<name>.elf` | `include_bytes!` found no image | read the `gcc` error above it |
| `[build] expected binary missing: .../angel-boot.efi` | the loader did not build | read the cargo error above it |
| `[image] missing tool: parted` | image tools absent | install `parted dosfstools mtools` |
| `[image] ANGEL_IMAGE_MB must be at least 69 to leave room for AngelData` | image too small | use 96 or more |

## Limits

- No tool version is pinned, so two hosts can produce different bytes.
- There is no cross-compilation; the image scripts call host tools.
- `tests/ahci_prdt.rs` is built only by `scripts/test-storage.sh`.

## See also

- [Run in QEMU](03-run-in-qemu.md): what to do with these artifacts.
- [Install on hardware](04-install-on-hardware.md): writing the image to a stick.
- [Build guide](../guides/build.md): the same steps with file references.
