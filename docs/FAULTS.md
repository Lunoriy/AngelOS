# Fault safety

Status: implemented for stage 2 (report and halt). No recovery handler exists
yet; the document describes what the kernel guarantees when a fault happens.

## Exception stacks

Every CPU owns five separate stacks. They are static arrays per CPU in
`kernel/src/arch.rs` and their tops are written into that CPU's 64-bit TSS:

| IST | vector(s)                | size   | purpose |
|-----|--------------------------|--------|---------|
| 1   | 8 double fault           | 16 KiB | the stack itself may be broken |
| 2   | 2 NMI                    | 4 KiB  | NMI must not use an interrupted stack |
| 3   | 18 machine check         | 4 KiB  | reports are long, keep them isolated |
| 4   | 14 page fault            | 16 KiB | a fault while RSP0 is unusable still lands here |
| 5   | all other exceptions     | 16 KiB | breakpoint, #GP, #UD, alignment, ... |

The IDT gate of a vector carries its IST index (`arch::ist_for_vector`), so the
CPU switches stacks in hardware before the first stub instruction. No exception
stub switches stacks in software and no stub uses a global stack pointer, which
is what the previous single `EXC_STACK` + `EXC_RSP_SAVE` pair did for every CPU.

A fault on one CPU therefore cannot overwrite the frame of another CPU. The
boot-time self test proves it: it prints the double-fault and page-fault stack
tops of CPU 0 and CPU 1 (`[vm ] ist stacks`) and fails if any slot is zero or
shared.

## Fault report

`angel_exception` prints one block, then halts with interrupts disabled:

```
[fault] exception 14 (page fault)  error=0x0
[fault] cpu=0 vector=14 error=0x0 ist=4
[fault] rip=0x0000000004026a36  rsp=0x000000005bf8fde8  cs=0x0008  rflags=0x0000000000000246
[fault] cr2=0xffff900000000000  (page fault linear address)
[fault] stack=0x00000000047dd070 frame=0x00000000047dd038  (cpu 0 IST4 stack)
[fault] fatal: stage 2 has no fault recovery - halting, context preserved on the IST stack
```

Fields:

* `cpu` — index of the CPU in MADT order (`smp::current_index`).
* `vector` and `error` — as delivered by the CPU; a vector without an error
  code gets a zero pushed by its stub.
* `rip` and `rsp` — interrupted instruction pointer and stack pointer.
* `cr2` — page-fault linear address, printed only for vector 14.
* `stack`, `frame` — the IST stack that served the fault and where the saved
  frame starts.

A ring-3 fault is not fatal to the kernel: `handle_user_fault` prints the same
fields with the pid and CPU, then terminates only that process.

## User address space

The user window is `paging::USER_BASE = 0x0000_0080_0000_0000` (512 GiB) to
`USER_LIMIT` (one GiB later); the user stack sits 256 MiB inside that window and
the mmap cursor starts 16 MiB above the stack. The window is PML4 slot 1. The
kernel identity map lives entirely in PML4 slot 0 and never writes slot 1, so
the size of RAM cannot collide with user space.

User images are linked at 512 GiB (`user/user.ld`) and built with
`-mcmodel=large`, because absolute addresses above 4 GiB need 64-bit
immediates.

### Why the old layout broke above 1 GiB of RAM

The old constants were `USER_BASE = 0x4000_0000` (1 GiB),
`USER_LIMIT = 0x8000_0000`. That range is PML4[0] / PDPT[1]. The kernel
identity-maps all RAM inside PML4[0], covering PDPT entries
`0 .. ceil(RAM / 1 GiB)`. `create_user_root` copied the kernel PDPT entry by
entry into the new address space, so on a machine with 1 GiB of RAM or more
PDPT[1] was already a present 2 MiB-leaf identity-map entry that pointed at the
shared kernel page directory.

Mapping a user page at 1 GiB then walked into that shared directory. Because its
entries are 2 MiB leaves, `walk_in` refused (`value & HUGE != 0`) and
`map_user_page` returned false; loading any ELF image failed with `Overlap` and
no process could start. With 1 GiB or more of RAM the first user page also
aliased live kernel RAM, so even a successful mapping would have been wrong.

512 MiB machines were below the boundary, which is why the smoke test passed
while every machine with 2 GiB or more was affected.

## Self test

`paging::high_memory_test()` runs on every boot from `main`, right after the
APs are online, and prints `[vm ] self test`, `[vm ] high frame`,
`[vm ] user space`, `[vm ] ist stacks` and a `checks: PASS|FAIL` line. On a
machine with 1 GiB of RAM or less it reports that no frame above 1 GiB exists
instead of failing.

## Tests

* `scripts/test.sh` — the normal smoke test. Ends with a breakpoint fault and
  checks `exception 3 (breakpoint)` and the fatal message.
* `scripts/test-fault.sh` — boots with more than 1 GiB of RAM and 4 vCPUs, then
  checks the self-test lines, `arch`, a ring-3 fault (`user run fault`) and the
  kernel page fault from `vm fault`: CPU id, vector, error code, RIP, RSP and
  CR2 must all be present in the report.
