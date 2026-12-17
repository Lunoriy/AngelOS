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

![Ring-3 shell and syscall proof on AngelOS](docs/images/latest/ring3-proof.png)

![AngelOS Files app showing the root directory](docs/images/latest/files-open.png)

![AngelOS four-CPU SMP checks passing at the shell](docs/images/latest/smp-4cpu.png)

![AngelOS boot splash and the login screen after it](docs/images/latest/boot-splash.png) ![Login screen after the AngelOS splash](docs/images/latest/login.png)

## What AngelOS is

AngelOS is a small x86-64 operating system written from scratch. No Linux and no libc: the kernel is `no_std` Rust with its own page tables, scheduler, interrupts and drivers.

The system has its own UEFI loader, `angel-boot`, which reads `KERNEL.ELF` from the EFI System Partition and hands a `BootInfo` block to the kernel. The kernel brings up its own filesystem, AngelFS, behind a kernel VFS. Two shells sit on top: the kernel shell `angel` and the ring-3 shell `ush`, which reaches the kernel only through system calls. A compositor lives in `kernel/src/gfx` and a terminal widget in `kernel/src/terminal`. A network stack in `kernel/src/net` drives Intel e1000/e1000e and Realtek r8169 NICs (selected by a PCI ID registry) with Ethernet, ARP, IPv4, ICMP, UDP, DHCP and a DNS client.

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
`AngelOS-<version>-x86_64.iso`, or build it with `bash scripts/make-iso.sh` and
write `dist/AngelOS-<version>-x86_64.iso` to a USB stick with `dd` or an image
writer. The ISO carries a 17 MiB `AngelData` partition with an empty,
preformatted AngelFS volume. Booted from the stick, set the root password on
the first boot, run `angelfs mount /mnt`, and write files under `/mnt`; they
survive a reboot. Booted from a CD, the same ISO works but `AngelData` is
read-only: the shell refuses writes with `read-only media (CD-ROM)`. See
[docs/ISO.md](docs/ISO.md) for the build, the three-run QEMU proof and the
real-hardware limits, and [docs/LOGIN.md](docs/LOGIN.md) for the login gate.
The ISO is unsigned, so Secure Boot must be off.

To install AngelOS onto an internal disk from the ISO shell, type `install` (or see [docs/INSTALL.md](docs/INSTALL.md) for the disk list, typed `ERASE` confirmation, unattended one-liner and limits).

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

These four pictures are real frames of a QEMU UEFI boot at 1280x800, taken on
the capture boot by the `screenshots` workflow. The run builds a fresh disk
image, sets the root password through the first-boot serial prompt in a
provisioning boot, then boots the image without a serial port so the kernel
draws the glass login card. The QEMU monitor sends the keys over PS/2 and dumps
every frame with `screendump`. Each frame is checked before it is kept: it must
not be blank, must not be one colour, and must show the words that belong on
that screen. `scripts/check-screen.py` reads the glyphs back from the bitmap
fonts to find those words, so a black or half-drawn frame fails the job instead
of landing here.

![The glass login card on the AngelOS desktop](docs/images/latest/login.png)

The glass login card over the darkened wallpaper: the AngelOS! title, the
Username and Password fields, and the Unlock block in the centre of the frame.

![The glass desktop and shell prompt after login](docs/images/latest/desktop-wallpaper.png)

After login the card fades into the glass desktop: the topbar with the workspace
numbers and the glass terminal window with the shell prompt.

![The glass terminal window with the sysinfo output](docs/images/latest/terminal-sysinfo.png)

`sysinfo` in the glass terminal window prints the profile and tick rate, the
boot time, the uptime, the CPU and the memory of this boot.

![The terminal and Files windows tiled side by side](docs/images/latest/tiling-gap.png)

On login the tiling window manager opens the terminal and the Files window side
by side. This boot has no AngelFS volume, so the Files window says that no
volume is mounted.

To take the set yourself, run `bash scripts/screenshots.sh` with QEMU, OVMF,
Pillow, parted, dosfstools and mtools installed, or start the `screenshots`
workflow. That workflow keeps the four checked pictures in
`docs/media/screens`.

AngelOS is released under the MIT license. See [LICENSE](LICENSE).
