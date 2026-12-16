<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner.png">
    <img src="docs/images/banner-light.jpg" alt="AngelOS" width="760">
  </picture>
</p>

<p align="center">An x86-64 operating system written from scratch in Rust.</p>

[![verify](https://github.com/Lunoriy/AngelOS/actions/workflows/verify.yml/badge.svg)](https://github.com/Lunoriy/AngelOS/actions/workflows/verify.yml)
[![nightly](https://github.com/Lunoriy/AngelOS/actions/workflows/nightly.yml/badge.svg)](https://github.com/Lunoriy/AngelOS/actions/workflows/nightly.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](rust-toolchain.toml)

![Ring-3 shell ush running on AngelOS](docs/images/screenshot-ush.png)

![AngelFS commands at the AngelOS shell](docs/images/screenshot-angelfs.png)

![AngelOS kernel self-tests passing at the shell](docs/images/screenshot-tests.png)

![AngelOS boot splash and the login screen after it](docs/media/splash/splash.png) ![Login screen after the AngelOS splash](docs/media/splash/login-after-splash.png)

## What AngelOS is

AngelOS is a small x86-64 operating system written from scratch. No Linux and no libc: the kernel is `no_std` Rust with its own page tables, scheduler, interrupts and drivers.

The system has its own UEFI loader, `angel-boot`, which reads `KERNEL.ELF` from the EFI System Partition and hands a `BootInfo` block to the kernel. The kernel brings up its own filesystem, AngelFS, behind a kernel VFS. Two shells sit on top: the kernel shell `angel` and the ring-3 shell `ush`, which reaches the kernel only through system calls. A compositor lives in `kernel/src/gfx` and a terminal widget in `kernel/src/terminal`. A network stack in `kernel/src/net` drives an Intel e1000 NIC with Ethernet, ARP, IPv4, ICMP, UDP and a DNS client.

![AngelOS architecture wiring diagram](docs/images/architecture-wiring.svg)

Each box is one module or file group. Each arrow is a call or data path in the code.

## Documentation

Start at [the wiki home](docs/wiki/Home.md). The pages cover [build and run](docs/wiki/Build-and-Run.md), [boot](docs/wiki/Boot.md), [kernel](docs/wiki/Kernel.md), [files](docs/wiki/Files.md), [shell](docs/wiki/Shell.md), [users and login](docs/wiki/Users-and-Login.md), [packages](docs/wiki/Packages.md), [drivers](docs/wiki/Drivers.md), [graphics](docs/wiki/Graphics.md), [network](docs/wiki/Network.md), [testing](docs/wiki/Testing.md) and the [FAQ](docs/wiki/FAQ.md).

## Build and boot

You need Rust stable with the `x86_64-unknown-none` and `x86_64-unknown-uefi` targets, `gcc` and `g++`, `python3` with Pillow, and QEMU with OVMF. The [handbook](docs/handbook/) walks through the build, QEMU, a USB stick and the installer.

```bash
make build   # kernel, UEFI loader, installer and ring-3 images
make run     # boot in QEMU with OVMF
make smoke   # headless boot test
```

At the prompt, type `help`.

## Download

The [iso workflow](https://github.com/Lunoriy/AngelOS/actions/workflows/iso.yml)
builds a hybrid UEFI ISO and uploads it as the `angelos-iso` artifact with
`SHA256SUMS`, the serial log and a screenshot. Download
`AngelOS-<version>-x86_64.iso`, write it to a USB stick, and see
[docs/ISO.md](docs/ISO.md). The ISO is unsigned, so Secure Boot must be off.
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

## Screens

These four pictures are frames of one boot in QEMU, taken from the framebuffer
by the `screenshots` workflow. The run types the shell commands over the serial
console, waits for the screen to settle, then dumps it. Each frame is checked
before it is kept: it must not be blank, must not be one colour, and must show
the word that belongs on that screen. `scripts/check-screen.py` reads the glyphs
back from the bitmap font to find that word, so a black or half-drawn frame
fails the job instead of landing here.

![The boot console below the AngelOS! banner](docs/media/screens/boot.png)

The boot console under the banner, three lines into the kernel log. The log
keeps printing below this point and the console scrolls each new line in.

![The Files window on the AngelFS root](docs/media/screens/files.png)

The Files window opens by itself before the shell starts. This run has no
AngelData partition, so the volume is not mounted and the window says so. The
first key the window does not use returns the display to the shell.

![The shell prompt and the sysinfo output](docs/media/screens/shell-sysinfo.png)

`sysinfo` prints the profile and its tick rate, the boot time, the uptime, the
CPU, the usable memory and the interrupt setup.

![The command list at the AngelOS shell](docs/media/screens/shell-help.png)

`help` prints every command the shell accepts. The terminal keeps the rows that
fit and scrolls the rest off the top.

To take the set yourself, run `bash scripts/screenshots.sh` with QEMU, OVMF and
Pillow installed, or start the `screenshots` workflow. That workflow keeps the
four checked pictures in `docs/media/screens`. The settings window and the
editor are not on this branch, so a run skips those screens and says so.

AngelOS is released under the MIT license. See [LICENSE](LICENSE).
