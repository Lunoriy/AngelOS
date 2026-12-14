# AngelOS handbook

This handbook is for a person who has never seen this project and wants it
running: on a machine with a terminal, in the emulator, or on a USB stick.

It is not the architecture description. That is `docs/architecture/`. This
handbook is the way in, in the order you need it.

| Page | What it answers |
| --- | --- |
| [01 Requirements](01-requirements.md) | what the machine needs, and what is proven |
| [02 Build](02-build.md) | from `git clone` to a bootable disk image |
| [03 Run in QEMU](03-run-in-qemu.md) | the command lines, the flags, the boot output |
| [04 Install on hardware](04-install-on-hardware.md) | writing a stick, firmware settings, a black screen |
| [05 Troubleshooting](05-troubleshooting.md) | the failures the code reports, and what to check |
| [06 Command reference](06-command-reference.md) | every shell command, with an example |

Read them in that order. A reader who only wants to see the kernel boot can go
from [02](02-build.md) to [03](03-run-in-qemu.md) and stop there.

Everything here was written from the scripts and the guides in this repository.
Where a step has not been run by the project, the page says so instead of
promising a result.

## See also

- [Documentation index](../README.md): the architecture chapters and the ADRs.
- [Support matrix](../hardware/support-matrix.md): device classes.
- [Repository README](../../README.md): the project overview.
