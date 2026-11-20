# PROJECT_STATUS

The central, detailed project status is **[STATUS.md](STATUS.md)**. This file is
the stable `PROJECT_STATUS.md` entry point requested by the project directive.

## Current state

| Milestone | State |
| --- | --- |
| M0 | complete for QEMU/OVMF; a GPT/UEFI raw image is built and boots via a block device in OVMF. Physical hardware is unverified. |
| M1 | implemented; loader/kernel split is active and QEMU/OVMF-tested. Heap redzones/live-block view PASS; 60-s timer drift PASS. A physical-hardware boot-time baseline is still open. |
| M2 | SMP, scheduler, preemption, IPIs and SMP allocators verified on QEMU/OVMF with 2 and 4 vCPUs. **Accepted for this target.** |
| M3 | Ring 3, private address spaces, syscalls, ELF64 loader, C/C++/Rust/Python-subset runtimes, 30 user images and security tests verified on QEMU/OVMF. **Accepted for this target**, with documented limits (kernel-thread work stealing is implemented; user-thread migration, threads per process, ASLR, hardware; per-CPU TSS/GDT/RSP0/IST and SMEP/SMAP are implemented). |
| M4 | partial; persistent directory, **file** and account store on `AngelData`, a synchronous AHCI/NVMe 512-byte block layer with typed errors, an 8×4 KiB DMA pool, a 16-sector write-through cache, AHCI/NVMe write/flush, backup-superblock recovery, GPT parser and the UEFI installer are QEMU/OVMF-tested. Files use a fixed `ANGELFIL` table (16 × 4096 Byte); no process-wide file descriptors, no mount/unmount, no AngelFS and no transactional crash consistency. |
| M5 | partial (M5.1); user-space `init` at PID 1 supervises a real test service through failure, restart and clean exit; `ps` uses syscall 14; blocking `SYS_SLEEP` keeps the shell responsive. The kernel shell has `write`/`cat`/`rm` for the M4 file slice, but no user-space file coreutils, pipes/redirection, scripting or persistent root filesystem; full M5 is blocked by M4. |
| M7 | partial precursor: GOP banner, framebuffer boot/shell console, bitmap font and PS/2 polling input. No compositor, USB HID, modesetting or GPU driver. |

## Boot banner

GOP framebuffer probing, black clear, build-time inversion of `Banner.jpg` and
the live framebuffer boot console run in the UEFI application before
`ExitBootServices`. After the CR3 switch the kernel maps the GOP surface
uncached before writing another character. The renderer/font/banner self-test
passes 21/21; screenshots were checked at 1280x800, including the boot log above
the shell prompt. `scripts/make-image.sh` produces a 96 MiB GPT/FAT32 image that
boots through a block device in OVMF.

No physical-hardware verification exists. All numbers and PASS results are
QEMU/OVMF. See [BOOT_SPLASH.md](BOOT_SPLASH.md) and
[BAREMETAL.md](BAREMETAL.md).

See:

- [STATUS.md](STATUS.md) — full matrix, evidence, limits
- [TEST_REPORT_M3.md](TEST_REPORT_M3.md) — commands and exact logs
- [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)
- [PROCESS_ARCHITECTURE.md](PROCESS_ARCHITECTURE.md) · [SYSCALL_ABI.md](SYSCALL_ABI.md) · [ELF_LOADER.md](ELF_LOADER.md) · [USER_RUNTIME.md](USER_RUNTIME.md)
- [BOOT_SPLASH.md](BOOT_SPLASH.md) — GOP splash, official asset still required
