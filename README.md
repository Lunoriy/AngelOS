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
| ![ORBITAL boot animation](docs/images/latest/boot-orbital.png)<br>Boot animation | ![Login card over a blurred wallpaper](docs/images/latest/login.png)<br>Login with blurred wallpaper |
| ![Desktop with video wallpaper](docs/images/latest/video-wallpaper.png)<br>Video wallpaper | ![Desktop over VirGL at 1920x1080](docs/images/latest/gpu-virgl-1920x1080.png)<br>VirGL desktop at 1920x1080 |
| ![Shell with zsh-style prompt](docs/images/latest/shell-zsh.png)<br>Shell with zsh-style prompt | ![Quick settings dropdown open](docs/images/latest/quick-settings.png)<br>Quick settings |
| ![Terminal and Files windows tiled side by side](docs/images/latest/tiling-gap.png)<br>Tiling | ![Browser showing a local HTTPS page](docs/images/latest/browser-https-page.png)<br>HTTPS browser |
| ![Text editor](docs/images/latest/editor.png)<br>Editor | ![Mai on the desktop](docs/images/latest/mai-desktop.png)<br>Mai on the desktop |

[Wiki](docs/wiki/Home.md)
