# AngelOS

AngelOS is a small operating system for x86-64 UEFI machines, written from scratch in Rust, with its own loader, kernel, drivers, filesystem, two shells and no Linux or libc underneath. The tree has a native compositor with a tiling window manager and a VirGL desktop path, a browser with HTTPS, CSS and a JavaScript subset, a package manager, a settings window, US and German keyboard layouts, USB mass storage with hot-plug, an HDA audio driver and a partial Linux ABI layer. Nothing has been run on physical hardware — every recorded boot used QEMU with OVMF. Where a page and the code disagree, the code is right.

| Page | What it covers |
| --- | --- |
| [Build and Run](Build-and-Run.md) | Toolchain, `make` targets, QEMU with OVMF, the scripts in `scripts/` |
| [Boot](Boot.md) | Firmware to `angel-boot` to kernel, BootInfo v2, GOP framebuffer, serial log |
| [Architecture](Architecture.md) | The component chain, syscalls, userland and crate layout |
| [Kernel](Kernel.md) | Scheduler, processes, syscalls, interrupts, how a ring-3 image starts |
| [Files](Files.md) | AngelFS v2, the AngelData partition, the VFS, limits, the Files window |
| [Shell](Shell.md) | Commands by job, the login gate, prompt themes and the keyboard layout switch |
| [Users and Login](Users-and-Login.md) | Accounts, PBKDF2, lockout, `su`/`sudo`, `useradd`/`userdel`/`passwd` |
| [Packages](Packages.md) | Package format, index, sha256 and minisign checks, `pkg update` |
| [Drivers](Drivers.md) | USB xHCI, storage sticks, keyboards, mice, hot-plug, PS/2, HDA audio |
| [Graphics](Graphics.md) | Framebuffer, compositor, VirGL, tiling, terminal, login, browser, fonts |
| [Network](Network.md) | e1000/e1000e/r8169 stack, UDP, DNS, DHCP, TCP and HTTPS fetching |
| [Testing](Testing.md) | Host tests, workflow gates, boot proofs, what still needs real hardware |
| [FAQ](FAQ.md) | Short answers for a newcomer |
