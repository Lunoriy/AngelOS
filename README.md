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

This repo contains the kernel, UEFI bootloader, installer, AngelFS filesystem, desktop, and user programs.

![AngelOS architecture wiring diagram](docs/images/architecture-wiring.svg)

## Build and run

Install Rust stable via rustup, GCC and G++, Python 3 with Pillow, and QEMU with OVMF.

```sh
make build
make run
```

`make run` opens the serial console. For setup and disk images, see the [build and run guide](docs/wiki/Build-and-Run.md).

## Screenshots

| | |
| --- | --- |
| ![Boot splash](docs/images/latest/boot-splash.png)<br>Boot splash | ![Login screen](docs/images/latest/login.png)<br>Login |
| ![Desktop with wallpaper, top bar, and clock](docs/images/latest/desktop-wallpaper.png)<br>Desktop and clock | ![Open quick settings dropdown](docs/images/latest/quick-settings.png)<br>Quick settings dropdown |
| ![Terminal running sysinfo](docs/images/latest/terminal-sysinfo.png)<br>Terminal | ![Terminal and Files tiled side by side](docs/images/latest/tiling-gap.png)<br>Tiled windows |
| ![Browser displaying a local HTTPS page](docs/images/latest/browser-https-page.png)<br>HTTPS browser | ![Text editor](docs/images/latest/editor.png)<br>Editor |

[Wiki](docs/wiki/Home.md)
