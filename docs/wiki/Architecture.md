# Architecture

The system is one boot chain with no reuse of an existing kernel. This page follows that chain and names the path that owns each step.

```
UEFI firmware
  -> boot/angel-boot            PE32+, loads the kernel ELF, passes BootInfo
  -> kernel/src/main.rs         freestanding kernel at 0x0400_0000
  -> arch, memory, scheduler    kernel/src/{arch,paging,heap,sched}.rs
  -> block, GPT, AngelFS        kernel/src/{block,gpt,fs_mount,store}.rs, libs/angelfs
  -> VFS and accounts           kernel/src/{vfs,users,login}.rs
  -> syscalls                   kernel/src/syscall.rs, syscall/dispatch.rs
  -> user runtime and apps      user/runtime.c, user/ush.c, user/init.c
  -> desktop and services       kernel/src/{gfx,settings,browser,net,pkg}/
```

## 1. Boot

Firmware finds `/EFI/BOOT/BOOTX64.EFI` on the ESP, either through a boot entry or through the removable fallback path. `boot/angel-boot/src/main.rs` is the whole loader: `efi_main` opens GOP, paints the splash, reads `\EFI\BOOT\KERNEL.ELF` through `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL`, allocates the fixed load address with `AllocateAddress`, builds `BootInfo` v2, calls `ExitBootServices` and jumps to the kernel entry with the `BootInfo` pointer in `RDI`.

The shared `BootInfo` layout is `libs/angel-bootinfo/src/lib.rs`. After `ExitBootServices` the kernel calls no firmware service; the loader and the kernel share no code beyond that structure.

## 2. Kernel entry and early arch

`kernel/src/main.rs` is the entry. It validates `BootInfo` (`kernel/src/bootinfo.rs`), re-parses the memory map and sets up:

- `kernel/src/memmap.rs` - physical memory from the firmware map.
- `kernel/src/paging.rs` - own 4-level page tables, NX and W^X, `CR0.WP`.
- `kernel/src/heap.rs` - slab allocator behind `GlobalAlloc`.
- `kernel/src/arch.rs`, `kernel/src/cpu.rs` - GDT, TSS, IST, CPUID, MSRs.
- `kernel/src/interrupts.rs`, `kernel/src/irq.rs` - IDT, exception frames, device IRQ vectors.
- `kernel/src/acpi.rs`, `kernel/src/apic.rs` - RSDP, MADT, MCFG, FADT, HPET, LAPIC and IOAPIC.
- `kernel/src/pci.rs`, `kernel/src/dma.rs` - PCIe ECAM, BARs, DMA pool.

Then `kernel/src/smp.rs` brings up the application processors with `kernel/src/ap_tramp.S`, and `kernel/src/sched.rs` starts the scheduler. Graphics, audio, USB, network and the shell have their own bring-up steps in `main.rs`.

## 3. Scheduler and memory

Each CPU has a run queue and its own per-CPU data. Threads are kernel threads and user threads; the context switch, the timer interrupt and the IPIs are in `kernel/src/sched.rs` with the low-level pieces in `kernel/src/arch.rs`. The LAPIC timer is the clock source, and `kernel/src/irq.rs` routes device interrupts to CPUs.

Memory is split into a buddy frame allocator for physical pages and a slab heap for kernel objects. User address spaces live in `kernel/src/process.rs`: every process gets a private PML4, a mapped text/data region and a stack with a guard page. `paging::user_range_ok` validates every user pointer that a syscall touches against the process page table and not against the active kernel view.

## 4. VFS and its stores

`kernel/src/vfs.rs` is the path, node and permission layer: lookup, create, unlink, read, write, `stat`. It sits above the storage code and owns the permission check. The VFS accepts 1024 nodes, 620 files and 256 KiB per file.

`kernel/src/store.rs` keeps the legacy fixed tables on the `AngelData` partition: `ANGELDIR` (up to 64 directory records), `ANGELFIL` (up to 16 files of 4096 bytes) and `ANGELUSR` (up to 8 accounts). Each table has a primary and a backup superblock with CRC32. It remains the fallback for paths outside an AngelFS mount.

`kernel/src/block.rs` is a synchronous 512-byte sector layer with typed errors, a DMA pool and a small write-through cache. It drives `kernel/src/ahci.rs` and `kernel/src/nvme.rs`. `kernel/src/gpt.rs` parses the partition table read-only.

## 5. AngelFS

AngelFS version 2 is implemented in `libs/angelfs` and mounted through `kernel/src/fs_mount.rs`. It uses two superblock slots, two checksummed snapshots of 54 metadata blocks, 620 inodes, 32 chained directory blocks, direct and indirect file blocks (64 blocks, 256 KiB per file) and copy-on-write commits with a free-space bitmap. Version 1 images still mount with their old geometry. See [AngelFS](AngelFS.md) and `docs/ANGELFS.md` for the exact layout.

## 6. Syscalls

User mode enters through `syscall` and leaves through `sysretq`. `kernel/src/syscall.rs` and `kernel/src/syscall/dispatch.rs` hold the dispatcher and the frame save. The native ABI has calls for console and file I/O, process control, memory, pipes, signals, IPC, threads, video frames and permissions (numbers 0-31, 34, 35, 90, 92 and 95). A separate Linux ABI layer in `kernel/src/linux_syscall.rs` implements a subset of Linux x86-64 calls for `linux-run`. See [Ring 3](../RING3.md) and [System calls](../architecture/syscalls.md).

Number in `RAX`, arguments in `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`, result in `RAX`. Every user pointer is checked against the process address space before a copy.

## 7. User runtime and images

User programs are freestanding ELF64 `ET_EXEC` images built by `scripts/build-user.sh` into `build/user/`. `user/runtime.c` holds `_start`, the syscall wrappers and the small output helpers; `user/user.ld` links text to `0x80_0000_0000` with RX, RW and NX sections. Images can be embedded, loaded from the boot volume (8.3 names) or opened from the VFS.

`kernel/src/elf.rs` validates and maps an image: program headers, segment permissions, no writable executable segment. `kernel/src/user.rs` starts the process in ring 3. The image set covers C11, C++17 without libstdc++, `no_std` Rust, a small Python subset and `ush`; `user/init.c` is the service supervisor.

## 8. Shells and desktop

`kernel/src/shell/` is the interactive console, started after `login::run` or the graphical login card. It owns the command table, the VFS commands, the account commands, diagnostics and self-tests. `user/ush.c` is a ring-3 shell started from the kernel shell with `run ush`.

`kernel/src/gfx/` holds the compositor, tiling window manager, floating windows, top bar, desktop, VirGL/virtio-gpu path and login screen. `kernel/src/settings/` draws the settings window, `kernel/src/browser/` the native browser, `kernel/src/pkg*` the package manager, and `kernel/src/net/` the network stack.

## Crate and directory layout

| Path | Content |
| --- | --- |
| `boot/angel-boot` | UEFI loader |
| `boot/angel-installer` | UEFI installer |
| `kernel` | kernel crate, `kernel.ld` linker script |
| `libs/angel-bootinfo` | `BootInfo` shared by loader and kernel |
| `libs/angelfs` | AngelFS format and checker |
| `libs/angeldns`, `libs/angeldhcp` | DNS and DHCP codecs and state machines |
| `libs/files-view` | Files window model |
| `user` | freestanding user programs and runtime |
| `scripts` | build, run, test, image and emulator scripts |
| `docs`, `docs/adr` | design documents and decision records |
| `assets` | banner, font, orbital mask and certificates |
