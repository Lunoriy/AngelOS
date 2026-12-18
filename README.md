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

AngelOS is a small x86-64 operating system written in Rust. This repository contains its kernel, UEFI bootloader, installer, AngelFS filesystem, compositor and desktop, browser, package manager, and user programs.

![AngelOS architecture wiring diagram](docs/images/architecture-wiring.svg)

## Build and run

Install Rust stable and the host tools listed in the [build and run guide](docs/wiki/Build-and-Run.md).

```sh
make build
make run
```

`make run` builds the system and boots it in QEMU with OVMF.

## Screenshots

| | |
| --- | --- |
| ![Boot splash: banner right, live boot log left](docs/images/latest/boot-splash.png)<br>Boot splash | ![UEFI boot menu: banner right, boot log left](docs/images/latest/boot-menu.png)<br>Boot menu |
| ![Glass login card](docs/images/latest/login.png)<br>Login | ![Glass login card over blurred wallpaper](docs/images/latest/login-blur.png)<br>Login with blurred wallpaper |
| ![Desktop with centred clock in the top bar](docs/images/latest/desktop.png)<br>Desktop | ![Floating glass terminal with sysinfo](docs/images/latest/terminal.png)<br>Glass terminal |
| ![Terminal and Files tiled side by side](docs/images/latest/tiling.png)<br>Tiling | ![Shell prompt with version output](docs/images/latest/shell.png)<br>Shell |

![Quick settings dropdown on the right with the top bar clock centred](docs/images/latest/dropdown.png)

Captured in QEMU/OVMF at 1920x1080 with [scripts/capture-latest-screenshots.py](scripts/capture-latest-screenshots.py).

[Wiki](docs/wiki/Home.md)
