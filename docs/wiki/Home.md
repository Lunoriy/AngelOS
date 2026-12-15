# AngelOS

AngelOS is a small operating system for x86-64 UEFI machines, written from scratch in Rust, with its own loader, kernel, drivers, filesystem and two shells and no Linux or libc underneath. The pages below describe the tree as it stands: packages, the keyboard layout switch, the settings window, USB storage with hot-plug and the in-kernel TCP stack exist only on unmerged branches, and nothing has been run on physical hardware — every recorded boot used QEMU with OVMF. Where a page and the code disagree, the code is right.

| Page | What it covers |
| --- | --- |
| [Build and Run](Build-and-Run.md) | Toolchain, `make` targets, QEMU with OVMF, the scripts in `scripts/` |
| [Boot](Boot.md) | Firmware to `angel-boot` to kernel, BootInfo v2, GOP framebuffer, serial log |
| [Kernel](Kernel.md) | Scheduler, processes, syscalls, interrupts, how a ring-3 image starts |
| [Files](Files.md) | AngelFS, the AngelData partition, the VFS, limits, the Files window |
| [Shell](Shell.md) | Commands by job, the login gate, the keyboard layout switch |
| [Users and Login](Users-and-Login.md) | Accounts, PBKDF2, lockout, `su`/`sudo`, `useradd`/`userdel`/`passwd` |
| [Packages](Packages.md) | Package format, index, sha256 and minisign checks, `pkg update` |
| [Drivers](Drivers.md) | USB xHCI, storage sticks, keyboards, mice, hot-plug, PS/2, QEMU-only status |
| [Graphics](Graphics.md) | Framebuffer, compositor, terminal widget, settings window, fonts |
| [Network](Network.md) | e1000 stack, UDP, DNS, DHCP, TCP and HTTPS fetching |
| [Testing](Testing.md) | Host tests, workflow gates, boot proofs, what still needs real hardware |
| [FAQ](FAQ.md) | Ten short answers for a newcomer |
