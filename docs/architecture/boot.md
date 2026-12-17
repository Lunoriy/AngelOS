# Boot

Read from commit `e091c09`. Line numbers refer to that tree.

AngelOS boots as two binaries. `boot/angel-boot` is a UEFI application that
reads the kernel from disk, copies it to a fixed address and releases the
firmware. The kernel is a freestanding ELF for `x86_64-unknown-none`. The only
thing they share is `libs/angel-bootinfo`, a 168-byte `repr(C)` structure. No
BIOS call, no VGA text mode and no E820 are used anywhere on this path.

## Artifacts

| Artifact | Target | Built by | Role |
| --- | --- | --- | --- |
| `build/esp/EFI/BOOT/BOOTX64.EFI` | `x86_64-unknown-uefi` | `scripts/build.sh:38` | firmware entry, PE/COFF |
| `build/esp/EFI/BOOT/KERNEL.ELF` | `x86_64-unknown-none` | `scripts/build.sh:41` | kernel, linked at `0x0400_0000` |
| `build/kernel.elf` | `x86_64-unknown-none` | `scripts/build.sh:26` | copy of the kernel before it is renamed |

The loader does not embed the kernel. It opens the file through
`EFI_SIMPLE_FILE_SYSTEM_PROTOCOL` on the same volume it was started from
(`boot/angel-boot/src/main.rs:363`).

## Loader control flow

`efi_main` (`boot/angel-boot/src/main.rs:595`) runs these steps in order.

| # | Step | Code |
| --- | --- | --- |
| 1 | Program COM1 with port I/O, 115200 8N1 | `boot/angel-boot/src/main.rs:596` |
| 2 | Check the system table signature and the boot-services signature | `boot/angel-boot/src/main.rs:605` |
| 3 | Read the current GOP mode into a `Screen` | `boot/angel-boot/src/main.rs:615` |
| 4 | Find the ACPI RSDP in the configuration table | `boot/angel-boot/src/main.rs:623` |
| 5 | Read `\EFI\BOOT\KERNEL.ELF`, validate it, copy it to `0x0400_0000` | `boot/angel-boot/src/main.rs:626` |
| 6 | Copy the firmware memory map into a static buffer | `boot/angel-boot/src/main.rs:640` |
| 7 | Count regions and conventional bytes | `boot/angel-boot/src/main.rs:486` |
| 8 | Build `BootInfo`, seal the checksum, copy it to a static | `boot/angel-boot/src/main.rs:649` |
| 9 | Call `ExitBootServices` with the map key | `boot/angel-boot/src/main.rs:681` |
| 10 | `mov rdi, BootInfo` then `jmp entry` | `boot/angel-boot/src/main.rs:694` |

Every failure path prints one `[loader] fatal ...` line and returns 1
(`boot/angel-boot/src/main.rs:605`). After step 9 the loader writes only to COM1
with `outb` (`boot/angel-boot/src/main.rs:226`), which needs no firmware.

The loader never calls `SetMode`. It takes whatever mode the firmware selected
(`boot/angel-boot/src/main.rs:444`) and rejects the mode when the base, the size
or the mode info is null, when width or height is zero, when the stride is
smaller than the width, or when the pixel format is above 2
(`boot/angel-boot/src/main.rs:454`).

## Reading and validating the kernel

| Check | Reject condition | Code |
| --- | --- | --- |
| File size | 0 bytes, or more than 64 MiB | `boot/angel-boot/src/main.rs:409` |
| Pool allocation | `AllocatePool` fails | `boot/angel-boot/src/main.rs:415` |
| One read | status not success, or short read | `boot/angel-boot/src/main.rs:422` |
| ELF magic | first four bytes are not `\x7fELF` | `boot/angel-boot/src/main.rs:520` |
| ELF class | not 64-bit little-endian | `boot/angel-boot/src/main.rs:523` |
| ELF type | not `ET_EXEC`, or not `EM_X86_64` (62) | `boot/angel-boot/src/main.rs:528` |
| Program headers | `phentsize < 56`, `phnum == 0`, table past the buffer | `boot/angel-boot/src/main.rs:535` |
| Segment sizes | `p_memsz == 0`, or `p_filesz > p_memsz` | `boot/angel-boot/src/main.rs:551` |
| Segment data | `p_offset + p_filesz` past the file | `boot/angel-boot/src/main.rs:554` |
| Segment address | `p_paddr` below `0x0400_0000` | `boot/angel-boot/src/main.rs:557` |
| Link address | lowest `p_paddr` is not exactly `0x0400_0000` | `boot/angel-boot/src/main.rs:563` |
| Page count | `ceil((max - min) / 4096)` | `boot/angel-boot/src/main.rs:566` |
| Allocation | `AllocatePages(AllocateAddress)` at `0x0400_0000` | `boot/angel-boot/src/main.rs:567` |
| Copy | each `PT_LOAD`, then zero `p_memsz - p_filesz` | `boot/angel-boot/src/main.rs:580` |

Only `PT_LOAD` segments are copied. Other segment types are skipped
(`boot/angel-boot/src/main.rs:544`). The ELF is not relocated: a kernel linked
at another address is rejected, not moved.

## Handoff structure

`BootInfo` is `repr(C)`, version 3, 168 bytes on x86-64
(`libs/angel-bootinfo/src/lib.rs:54`). Offsets are bytes from the start.

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 0 | 8 | `magic` | `0x414E_4745_4C42_4F4F`, "ANGELBOO" (`libs/angel-bootinfo/src/lib.rs:10`) |
| 8 | 4 | `version` | 3 (`libs/angel-bootinfo/src/lib.rs:11`) |
| 12 | 4 | `size` | `size_of::<BootInfo>()`, 168 |
| 16 | 56 | `framebuffer` | `Screen`, see below |
| 72 | 8 | `rsdp` | physical RSDP address, 0 when the firmware table has none |
| 80 | 8 | `memory_map_addr` | physical address of the loader's memory-map copy |
| 88 | 8 | `memory_map_bytes` | bytes in that copy |
| 96 | 8 | `memory_map_key` | map key of the last `GetMemoryMap` |
| 104 | 8 | `descriptor_size` | one UEFI descriptor, 48 or 40 depending on firmware |
| 112 | 4 | `regions` | descriptors with a non-zero page count |
| 116 | 4 | `descriptors` | all descriptors in the copy |
| 120 | 8 | `usable_bytes` | sum of `EfiConventionalMemory` bytes |
| 128 | 8 | `kernel_base` | `0x0400_0000` |
| 136 | 8 | `kernel_size` | bytes from the lowest to the highest segment |
| 144 | 8 | `kernel_entry` | ELF `e_entry` |
| 152 | 4 | `boot_medium` | 0 unknown, 1 disk, 2 CD-ROM, 3 USB |
| 160 | 8 | `checksum` | see below |

`Screen`, 56 bytes at offset 16:

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 16 | 1 | `valid` | geometry usable, then 7 bytes of padding |
| 24 | 8 | `base` | physical framebuffer base |
| 32 | 4 | `width` | pixels per line |
| 36 | 4 | `height` | lines |
| 40 | 4 | `stride` | pixels per line in memory, `>= width` |
| 44 | 4 | `format` | 0 RGB, 1 BGR, 2 bitmask (`libs/angel-bootinfo/src/lib.rs:40`) |
| 48 | 12 | `mask` | red, green, blue masks, filled only when `format = 2` |
| 64 | 8 | `bytes` | size of the mapped surface |

The checksum is a XOR fold of the scalar fields, rotated left by 17 and XORed
with `0xA5A5_5A5A_0123_4567` (`libs/angel-bootinfo/src/lib.rs:94`). It does not
cover `framebuffer.valid` or the three masks
(`libs/angel-bootinfo/src/lib.rs:95`). `seal` writes zero first, then the value
(`libs/angel-bootinfo/src/lib.rs:119`).

The layout is append-only. Both binaries reject a `size` that is not the one
they were compiled with (`kernel/src/bootinfo.rs:41`,
`kernel/src/bootinfo.rs:134`).

## Kernel entry

`_start` is the entry the linker script names (`kernel/kernel.ld:2`).

| Step | Action | Code |
| --- | --- | --- |
| 1 | Save the TSC as the boot timestamp | `kernel/src/main.rs:128` |
| 2 | Program COM1 and print the banner | `kernel/src/main.rs:129` |
| 3 | Install CPUID-derived state: SMEP, SMAP, TSC bits | `kernel/src/main.rs:134` |
| 4 | Reset the GS base for the boot CPU | `kernel/src/main.rs:135` |
| 5 | Copy and adopt `BootInfo`; halt on failure | `kernel/src/main.rs:136` |
| 6 | Print the two ownership lines | `kernel/src/main.rs:140` |
| 7 | Enter `kernel_main` | `kernel/src/main.rs:142` |

Step 3 runs before the handoff is read on purpose: the comment at
`kernel/src/main.rs:131` states that SMEP, SMAP and the TSC feature bits must be
installed before `paging::init` runs. No debug-log line is printed here any more:
`mod dlog` is not in the module list that starts at `kernel/src/main.rs:37`, so
the macros in `kernel/src/dlog.rs` have no caller.

## Kernel validation

`adopt` copies the structure with `read_unaligned` only after four checks
(`kernel/src/bootinfo.rs:27`). Every rejection sets a static error string.

| Check | Error string | Code |
| --- | --- | --- |
| Non-null pointer | `null BootInfo pointer` | `kernel/src/bootinfo.rs:29` |
| Magic | `bad magic` | `kernel/src/bootinfo.rs:33` |
| Version | `unsupported version` | `kernel/src/bootinfo.rs:37` |
| Size | `bad structure size` | `kernel/src/bootinfo.rs:41` |
| Checksum | `checksum mismatch` | `kernel/src/bootinfo.rs:45` |
| Kernel entry inside the kernel range | `kernel entry outside kernel range` | `kernel/src/bootinfo.rs:142` |
| Framebuffer geometry | `framebuffer range invalid` | `kernel/src/bootinfo.rs:149` |
| RSDP 16-byte alignment | `RSDP is not 16-byte aligned` | `kernel/src/bootinfo.rs:153` |
| Memory-map metadata | `memory-map metadata incomplete` | `kernel/src/bootinfo.rs:157` |
| Kernel base needs a size | `kernel range incomplete` | `kernel/src/bootinfo.rs:163` |

`validate` repeats the magic, version, size and checksum checks
(`kernel/src/bootinfo.rs:120`) because the copy in kernel storage is what the
rest of the kernel reads. `framebuffer_valid` returns true when `valid` is false:
no framebuffer is a legal state (`libs/angel-bootinfo/src/lib.rs:124`).

## Kernel bring-up order

`kernel_main` (`kernel/src/main.rs:271`) follows one fixed order. Each step
prints one line.

| Step | Call | Code |
| --- | --- | --- |
| Validate `BootInfo` | `bootinfo::validate` | `kernel/src/main.rs:272` |
| Re-parse the memory map | `memmap::adopt_from_bootinfo` | `kernel/src/main.rs:277` |
| Adopt framebuffer geometry | `splash::restore` | `kernel/src/main.rs:290` |
| Adopt the ACPI root | `bootinfo::adopt_acpi_root` | `kernel/src/main.rs:294` |
| Build the frame bitmap | `memmap::init_frames` | `kernel/src/main.rs:303` |
| Own page tables and CR3 | `paging::init` | `kernel/src/main.rs:317` |
| Map the GOP surface | `splash::map_framebuffer` | `kernel/src/main.rs:323` |
| Paint the splash and console | `splash::paint_after_handoff` | `kernel/src/main.rs:325` |
| Heap | `heap::init` | `kernel/src/main.rs:354` |
| ACPI tables | `acpi::init` | `kernel/src/main.rs:368` |
| PCIe | `pci::init` | `kernel/src/main.rs:402` |
| AHCI | `ahci::init` | `kernel/src/main.rs:421` |
| NVMe | `nvme::init` | `kernel/src/main.rs:472` |
| GPT | `gpt::init` | `kernel/src/main.rs:497` |
| GDT, TSS, syscall MSRs | `arch::install`, `syscall::install` | `kernel/src/main.rs:535` |
| IDT and the bootstrap tick | `interrupts::init`, `irq::init` | `kernel/src/main.rs:550` |
| TSC calibration | `bench::calibrate_tsc` | `kernel/src/main.rs:563` |
| LAPIC timer and IOAPIC | `apic::init` | `kernel/src/main.rs:568` |
| Application processors | `smp::init` | `kernel/src/main.rs:595` |
| Address-space self-test | `paging::high_memory_test` | `kernel/src/main.rs:620` |
| AngelFS store | `store::init` | `kernel/src/main.rs:659` |
| VFS | `vfs::init` | `kernel/src/main.rs:660` |
| Accounts | `users::init` | `kernel/src/main.rs:683` |
| Ring-3 `init` | `user::spawn_as` | `kernel/src/main.rs:689` |
| Scheduler | `sched::start_shell` | `kernel/src/main.rs:698` |

Storage, ACPI and PCIe failures print a line and continue. Failures before the
heap print `[fatal]` and halt with `interrupts::halt`
(`kernel/src/main.rs:143`). A machine with no disk still reaches the shell.

## Invariants

1. The kernel load address is fixed. `kernel/kernel.ld:6` places the image at
   `0x0400_0000`, the loader demands the same value (`boot/angel-boot/src/main.rs:26`)
   and allocates exactly there with `AllocateAddress`
   (`boot/angel-boot/src/main.rs:567`). There is no relocation path.
2. The loader frees the firmware exactly once. `ExitBootServices` is called with
   the key from the same map (`boot/angel-boot/src/main.rs:681`); no allocation
   happens between `GetMemoryMap` and that call.
3. After the handoff the kernel calls no firmware service. The console, the
   memory map, the RSDP and the framebuffer come from `BootInfo`
   (`kernel/src/bootinfo.rs:177`).
4. `BootInfo` is copied, not referenced. The kernel keeps its own static
   (`kernel/src/bootinfo.rs:48`), so loader memory may be reused after
   `adopt`.
5. The memory-map buffer must stay readable until `memmap::adopt_from_bootinfo`
   (`kernel/src/main.rs:277`). It is a 128 KiB static in the loader image
   (`boot/angel-boot/src/main.rs:51`), and the kernel re-parses it before the
   frame allocator exists (`kernel/src/main.rs:303`), so no frame can be handed
   out from those pages first.
6. The loader passes geometry, not a GOP pointer. The kernel maps the surface
   itself after it loads its own CR3 (`kernel/src/splash.rs:211`), and paints the
   banner only then (`kernel/src/splash.rs:238`).
7. Pixels are 32 bits. Every framebuffer write uses `offset * 4` and a `u32`
   store (`kernel/src/splash.rs:514`). The loader accepts pixel formats 0, 1 and
   2 (`boot/angel-boot/src/main.rs:461`); a 24-bit mode is accepted there and
   drawn incorrectly by the console.
8. Bad input stops the boot. The loader returns 1, the kernel prints the
   `BootInfo` error and halts. Nothing falls back to a "best effort" map.

## Where older descriptions differ

- `README.md:93` and `docs/wiki/Architecture.md:21` say the loader paints the
  splash. It does not: the loader only records GOP geometry
  (`boot/angel-boot/src/main.rs:444`), and the kernel paints after the handoff
  (`kernel/src/splash.rs:238`).
- `kernel/src/kimage.rs:5` says the loader copies the kernel to `0x0100_0000`.
  The value is `0x0400_0000` (`kernel/kernel.ld:6`, `boot/angel-boot/src/main.rs:26`).
- `docs/UEFI_BOOT.md:50` says the first segment must start at the link base. The
  code checks that the lowest `p_paddr` of all `PT_LOAD` segments equals it
  (`boot/angel-boot/src/main.rs:563`).

## Limits

- No physical hardware. Every observed run used QEMU with OVMF. Real firmware
  differs in GOP modes, map layout and timing.
- One `ExitBootServices` attempt. If firmware needs another map, the loader
  stops. There is no retry loop.
- The kernel file is capped at 64 MiB (`boot/angel-boot/src/main.rs:409`) and
  the memory map at 128 KiB (`boot/angel-boot/src/main.rs:50`). A map larger
  than the buffer fails the boot.
- The checksum is an XOR fold around a rotate, not a hash. It catches a truncated
  or stale block, not a hostile one (`libs/angel-bootinfo/src/lib.rs:94`).
- No NVRAM boot entry and no signature. The firmware fallback
  `\EFI\BOOT\BOOTX64.EFI` is the only entry point; Secure Boot must be off.
- The framebuffer path assumes a linear 32-bit surface. Palette and 24-bit modes
  are not handled.
- The kernel is single-format: `ET_EXEC` x86-64 ELF only, no PE, no 32-bit, no
  relocatable image.
- Boot time is measured with the TSC, which is calibrated later in the same
  function (`kernel/src/main.rs:563`). The number in `[ boot ] ready` depends on
  that calibration.
- The debug log is dead code. `kernel/src/dlog.rs` is still in the tree, but
  `mod dlog` is absent from the module list at `kernel/src/main.rs:37`, so no
  line of the tree calls its macros.

## See also

- [Memory](memory.md): what happens to the firmware map after the handoff.
- [Interrupts](interrupts.md): the IDT that replaces the firmware vector table.
- [Graphics](graphics.md): the framebuffer console the kernel builds here.
- [Security](security.md): NX, W^X, SMEP and SMAP, installed before paging.
- [Build guide](../guides/build.md): the exact commands that produce both
  binaries.
- [Boot guide](../guides/boot.md): QEMU and a real USB stick.
- [Debug guide](../guides/debug.md): reading the serial log and GDB.
- [ADR index](../adr/README.md): UEFI only, own bootloader, no external crates.
- [Documentation index](../README.md).
