# ADR-0003: Own loader, kernel as a separate ELF at a fixed address

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

A UEFI application is a PE32+ image that the firmware relocates and runs with
firmware services still active. A kernel is an ELF image that must run after the
firmware is gone, at addresses it controls. Putting both in one binary means the
kernel inherits the PE layout and starts inside the firmware's address space.

## Decision

Two artifacts, one handoff structure.

| Artifact | Form | Built by |
| --- | --- | --- |
| `BOOTX64.EFI` | PE32+, UEFI loader | `boot/angel-boot` |
| `KERNEL.ELF` | ELF64, `x86_64-unknown-none` | `kernel`, linked at `0x0400_0000` |
| `BootInfo` | 160-byte `repr(C)` block, version 2 | `libs/angel-bootinfo` |

The loader reads `KERNEL.ELF` from the volume it was started from, copies every
`PT_LOAD` segment to `0x0400_0000`, builds `BootInfo`, calls `ExitBootServices`
and jumps with the block in `RDI` (`docs/UEFI_BOOT.md`). The kernel validates the
block before it uses a single field (`kernel/src/bootinfo.rs:120`).

The address is fixed, not relocated: `kernel/kernel.ld:6` links at
`0x0400_0000` and the loader allocates exactly that address.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| Embed the kernel in the EFI image | the kernel keeps the PE layout and the firmware's memory placement |
| Relocate the kernel at boot | needs a relocation table and a position-independent kernel; more moving parts for no gain at this size |
| Load by an unvalidated ELF parser | the loader checks `ET_EXEC`, `EM_X86_64`, segment bounds and the first `p_paddr` |
| Pass a `SystemTable` pointer | it is invalid the moment `ExitBootServices` returns; `BootInfo` copies what is needed |

## Consequences

- A firmware that already uses `0x0400_0000` stops the boot with
  `AllocateAddress for kernel failed`. The loader does not relocate.
- The handoff is a structure with a magic number, a version, a size and a
  checksum, so a stale or mismatched pair fails loudly instead of silently.
- The loader and the kernel are separate builds; a change to `BootInfo` touches
  both and the version field (`libs/angel-bootinfo/src/lib.rs:17`).
- The memory map buffer must stay mapped after the handoff, because the kernel
  re-parses the loader's copy.
- One `ExitBootServices` attempt, no retry loop.

## Limits

- Only one kernel image per ESP: the file name is fixed.
- The kernel must fit below the first hole the firmware leaves; nothing reserves
  space above the loaded segments.
- `BootInfo.version` is 2 in this tree. Nothing serves version 1.

## See also

- [Architecture: boot](../architecture/boot.md)
- [Guides: boot](../guides/boot.md)
- [ADR-0001](0001-uefi-only.md)
- [Decision index](README.md)
