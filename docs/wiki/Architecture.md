# Architecture

The system is one boot chain with no reuse of an existing kernel. This page
follows that chain and names the file that owns each step.

```
UEFI firmware
  -> boot/angel-boot            PE32+, loads the kernel ELF, passes BootInfo
  -> kernel/src/main.rs         freestanding kernel at 0x0400_0000
  -> arch, memory, scheduler    kernel/src/{arch,paging,heap,sched}.rs
  -> VFS and stores             kernel/src/{vfs,store,block}.rs
  -> syscalls                   kernel/src/syscall.rs
  -> user runtime               user/runtime.c
  -> ush                        user/ush.c
```

## 1. Boot

Firmware finds `/EFI/BOOT/BOOTX64.EFI` on the ESP, either through a boot entry or
through the removable fallback path. `boot/angel-boot/src/main.rs` is the whole
loader: `efi_main` opens GOP, paints the splash, reads `\EFI\BOOT\KERNEL.ELF`
through `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL`, allocates the fixed load address with
`AllocateAddress`, builds `BootInfo` v2, calls `ExitBootServices` and jumps to the
kernel entry with the `BootInfo` pointer in `RDI`.

The shared `BootInfo` layout is `libs/angel-bootinfo/src/lib.rs`. After
`ExitBootServices` the kernel calls no firmware service; the loader and the
kernel share no code beyond that structure.

## 2. Kernel entry and early arch

`kernel/src/main.rs` is the entry. It validates `BootInfo`
(`kernel/src/bootinfo.rs`), re-parses the memory map and sets up:

- `kernel/src/memmap.rs` - physical memory from the firmware map.
- `kernel/src/paging.rs` - own 4-level page tables, NX and W^X, `CR0.WP`.
- `kernel/src/heap.rs` - slab allocator behind `GlobalAlloc`.
- `kernel/src/arch.rs`, `kernel/src/cpu.rs` - GDT, TSS, IST, CPUID, MSRs.
- `kernel/src/interrupts.rs`, `kernel/src/irq.rs` - IDT, exception frames, device
  IRQ vectors.
- `kernel/src/acpi.rs`, `kernel/src/apic.rs` - RSDP, MADT, MCFG, FADT, HPET,
  LAPIC and IOAPIC.
- `kernel/src/pci.rs`, `kernel/src/dma.rs` - PCIe ECAM, BARs, DMA pool.

Then `kernel/src/smp.rs` brings up the application processors with
`kernel/src/ap_tramp.S`, and `kernel/src/sched.rs` starts the scheduler.

## 3. Scheduler and memory

Each CPU has a run queue and its own per-CPU data. Threads are kernel threads and
user threads; the context switch, the timer interrupt and the IPIs are in
`kernel/src/sched.rs` with the low-level pieces in `kernel/src/arch.rs`. The
LAPIC timer is the clock source, and `kernel/src/irq.rs` routes device
interrupts to CPUs.

Memory is split into a buddy frame allocator for physical pages and a slab heap
for kernel objects. User address spaces live in `kernel/src/process.rs`: every
process gets a private PML4, a mapped text/data region and a stack with a guard
page. `paging::user_range_ok` validates every user pointer that a syscall touches,
against the process page table and not against the active kernel view.

## 4. VFS and its stores

`kernel/src/vfs.rs` is the path, node and permission layer: lookup, create,
unlink, read, write, `stat`. It sits above the storage code and owns the
permission check. Nodes carry an explicit directory-or-file field.

Below it, `kernel/src/store.rs` keeps the legacy fixed tables on the `AngelData`
partition: `ANGELDIR` (up to 64 directory records), `ANGELFIL` (up to 16 files of
4096 bytes) and `ANGELUSR` (up to 8 accounts). Each table has a primary and a
backup superblock with CRC32. The VFS itself accepts 1024 nodes, 620 files and
256 KiB per file; persistent files of that size live on a mounted AngelFS
version 2 volume (`libs/angelfs`), where a snapshot has 620 inodes, 32 chained
directory blocks, 8 direct plus one indirect block pointer per file and a
256 KiB file limit. The legacy tables remain the fallback for paths outside a
mount and report a warning when a file exceeds their smaller slots.

`kernel/src/block.rs` is a synchronous 512-byte sector layer with typed errors, a
DMA pool and a small write-through cache. It drives `kernel/src/ahci.rs` and
`kernel/src/nvme.rs`. `kernel/src/gpt.rs` parses the partition table read-only.

## 5. AngelFS

AngelFS version 2 is implemented in `libs/angelfs` and mounted through
`kernel/src/fs_mount.rs`. It uses two superblock slots, two checksummed
snapshots of 54 metadata blocks, 620 inodes, 32 chained directory blocks, direct
and indirect file blocks (64 blocks, 256 KiB per file) and copy-on-write
commits with a free-space bitmap. Version 1 images still mount with their old
geometry. See [AngelFS](AngelFS) and `docs/ANGELFS.md` for the exact layout.

## 6. Syscalls

User mode enters through `syscall` and leaves through `sysretq`.
`kernel/src/syscall.rs` holds the dispatcher and the frame save, and
`docs/SYSCALL_ABI.md` is the contract. ABI version 1 has fifteen calls, numbers 0
to 14:

| Number | Call |
| --- | --- |
| 0, 1 | `write`, `read` |
| 2, 3 | `exit`, `getpid` |
| 4, 5 | `yield`, `sleep` |
| 6, 7 | `mmap`, `munmap` |
| 8, 9, 10 | `spawn`, `wait`, `close` |
| 11 | `spawn_args` |
| 12, 13 | `getuid`, `getgid` |
| 14 | `proc_list` |

Number in `RAX`, arguments in `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`, result in
`RAX`, `-1` on error. Read and write are limited to file descriptors 0 to 2 and
to 1 MiB per call. `read` does not block; callers poll.

## 7. User runtime and images

User programs are freestanding ELF64 `ET_EXEC` images built by
`scripts/build-user.sh` into `build/user/` and included in the kernel with
`include_bytes!`. `user/runtime.c` holds `_start`, the syscall wrappers and the
small output helpers; `user/runtime.h` declares them; `user/user.ld` links text to
`0x4000_0000` with RX, RW and NX sections.

`kernel/src/elf.rs` validates and maps an image: program headers, segment
permissions, no writable executable segment. `kernel/src/user.rs` starts the
process in ring 3. The image set covers C11, C++17 without libstdc++, `no_std`
Rust and a native Python subset interpreter; see `docs/LANGUAGES.md`.

## 8. Shells

`kernel/src/shell.rs` is the interactive console, names `angel` and shows the
prompt `angelos:<user>>`. It owns the command table, the VFS commands, the
account commands, the diagnostics and the self-tests. It also polls the PS/2
keyboard through `kernel/src/input.rs` and mirrors output through
`kernel/src/serial.rs` and `kernel/src/splash.rs`.

`user/ush.c` is a ring-3 shell with four commands, started from the kernel shell
with `user run ush`. See [ush shell](ush-Shell).

## Crate and directory layout

| Path | Content |
| --- | --- |
| `boot/angel-boot` | UEFI loader |
| `boot/angel-installer` | UEFI installer |
| `kernel` | kernel crate, `kernel.ld` linker script |
| `libs/angel-bootinfo` | `BootInfo` shared by loader and kernel |
| `user` | freestanding user programs and runtime |
| `scripts` | build, run, test, image and emulator bootstrap scripts |
| `docs`, `docs/adr` | design documents and decision records |
| `assets` | banner and bitmap font |
