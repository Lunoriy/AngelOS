<p align="center">
  <img src="docs/images/logo.png" alt="AngelOS logo" width="120">
</p>

<h1 align="center">AngelOS</h1>

<p align="center">An x86-64 operating system written from scratch in Rust.</p>

[![verify](https://github.com/Lunoriy/AngelOS/actions/workflows/verify.yml/badge.svg)](https://github.com/Lunoriy/AngelOS/actions/workflows/verify.yml)
[![nightly](https://github.com/Lunoriy/AngelOS/actions/workflows/nightly.yml/badge.svg)](https://github.com/Lunoriy/AngelOS/actions/workflows/nightly.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](rust-toolchain.toml)

![Ring-3 shell ush running on AngelOS](docs/images/screenshot-ush.png)

![AngelFS commands at the AngelOS shell](docs/images/screenshot-angelfs.png)

![AngelOS kernel self-tests passing at the shell](docs/images/screenshot-tests.png)

## What AngelOS is

AngelOS is a small x86-64 operating system written from scratch. No Linux and no libc: the kernel is `no_std` Rust with its own page tables, scheduler, interrupts and drivers.

The system has its own UEFI loader, `angel-boot`, which reads `KERNEL.ELF` from the EFI System Partition and hands a `BootInfo` block to the kernel. The kernel brings up its own filesystem, AngelFS, behind a kernel VFS. Two shells sit on top: the kernel shell `angel` and the ring-3 shell `ush`, which reaches the kernel only through system calls. A compositor lives in `kernel/src/gfx` and a terminal widget in `kernel/src/terminal`. A network stack in `kernel/src/net` drives an Intel e1000 NIC with Ethernet, ARP, IPv4, ICMP, UDP and a DNS client.

![AngelOS architecture wiring diagram](docs/images/architecture-wiring.svg)

Each box is one module or file group. Each arrow is a call or data path in the code.

## Build and boot

You need Rust stable with the `x86_64-unknown-none` and `x86_64-unknown-uefi` targets, `gcc` and `g++`, `python3` with Pillow, and QEMU with OVMF. The [handbook](docs/handbook/) walks through the build, QEMU, a USB stick and the installer.

```bash
make build   # kernel, UEFI loader, installer and ring-3 images
make run     # boot in QEMU with OVMF
make smoke   # headless boot test
```

At the prompt, type `help`.

## ISO image and USB stick

Build the hybrid ISO with `bash scripts/make-iso.sh` and write
`dist/AngelOS-<version>-x86_64.iso` to a USB stick with `dd` or an image writer.
The ISO carries a 17 MiB `AngelData` partition with an empty, preformatted
AngelFS volume. Booted from the stick, set the root password on the first boot,
run `angelfs mount /mnt`, and write files under `/mnt`; they survive a reboot.
Booted from a CD, the same ISO works but `AngelData` is read-only: the shell
refuses writes with `read-only media (CD-ROM)`. See [docs/ISO.md](docs/ISO.md)
for the build, the three-run QEMU proof and the real-hardware limits, and
[docs/LOGIN.md](docs/LOGIN.md) for the login gate.

## Boot video

The `boot video` workflow records a real boot in QEMU and uploads the clip as
the `boot-video` artifact. It runs on demand and every night. The job fails
when the boot does not reach the shell prompt, so a clip without a real boot
cannot exist.

The MP4 is not committed. To make your own, run `bash scripts/boot-video.sh`
with QEMU, OVMF, ffmpeg and Pillow installed; the clip lands in
`build/boot-video/`. The reference clip and its facts are in
[docs/media/boot.txt](docs/media/boot.txt).

AngelOS is released under the MIT license. See [LICENSE](LICENSE).
