# Debug

Read from commit `e091c09`. Line numbers refer to that tree.

The debug surface is small on purpose: COM1, the framebuffer mirror,
`kprint!`/`kprintln!` and a QEMU GDB stub. There is no in-kernel debugger, no
symbol server and no stack unwinder.

## Where output goes

| Sink | Code | Notes |
| --- | --- | --- |
| COM1 at `0x3f8` | `kernel/src/serial.rs:92` | 115200 8N1, FIFO on, interrupts off |
| baud divisor | `kernel/src/serial.rs:105` | writes `1`, the divisor for 115200 |
| framebuffer console | `kernel/src/serial.rs:154` | `emit(text, uart, screen)` mirrors the same bytes |
| `kprint!` / `kprintln!` | `kernel/src/main.rs` and every module | no filtering, same two sinks |

`serial::init()` is the first call in both entry points
(`kernel/src/main.rs:129`, `kernel/src/main.rs:150`), before the memory map or
the heap exist. That is why a panic or a fault before `kernel_main` still leaves
a line on the wire.

The UART is probed with the scratch register at offset 7 using two patterns
(`kernel/src/serial.rs:77`); `serial::present()` reports the result
(`kernel/src/serial.rs:115`). A missing UART is not fatal: the framebuffer sink
stays on.

## The debug log is not wired up

`kernel/src/dlog.rs` still holds a levelled log: four levels at
`kernel/src/dlog.rs:19`, a filter at `kernel/src/dlog.rs:46`, `set_level`,
`set_sinks` and `filtered`. Nothing calls it. `mod dlog` is not in the module
list of `kernel/src/main.rs:37`-`72`, so the module is not compiled into the
kernel and no `dlog_*` macro can be expanded anywhere. The log calls that used
to sit in `main.rs` are gone; the boot stages print with `kprintln!` instead.

Two consequences for a session:

- There is no level to raise and no sink to switch. Every line the kernel prints
  is a `kprint!`/`kprintln!` line, and it always goes to both serial and screen.
- To use the levelled log again, add `mod dlog;` to `kernel/src/main.rs` and a
  caller of `dlog::set_level`; as the tree stands the file is dead code.

## Capturing the serial log

`scripts/run.sh` attaches COM1 to the terminal (`-serial stdio`) and prints a
banner with the QEMU path, the firmware and the CPU model. For a file:

```
make build
scripts/run.sh 2>&1 | tee build/serial.log
```

`scripts/test.sh` does this already: it writes the log to
`build/serial.log` (path at `scripts/test.sh:16`) and an escape-free copy to
`build/serial-clean.log` (`scripts/test.sh:333`). Strip escapes yourself with:

```
sed 's/\x1b\[[0-9;]*m//g' build/serial.log > /tmp/serial.txt
```

The QEMU monitor socket is how the test scripts take a screenshot and quit the
machine. Send commands into it like this:

```
-monitor unix:build/mon.sock,server=on,wait=off
socat - UNIX-CONNECT:build/mon.sock     # then: info registers
socat - UNIX-CONNECT:build/mon.sock     # then: screendump build/frame.ppm
```

`screendump` writes a PPM of the GOP surface; `scripts/screenshot.sh` converts
those to PNG with Pillow.

## GDB with QEMU

`scripts/debug.sh` boots halted with the GDB stub on `tcp::1234`
(`-s -S` at `scripts/debug.sh:40`), `q35`, 512 MiB, two vCPUs, COM1 on stdio,
the ESP as a `fat:rw:` directory (`scripts/debug.sh:43`).

The script only names `efi_main`, the loader entry. The loader is a PE/COFF
image that firmware relocates, so its link addresses are not its run addresses;
you need `add-symbol-file` with the load base from the log. The kernel is the
simpler target: `kernel/kernel.ld:6` links it at `0x0400_0000`, the loader copies
it there and the kernel identity-maps that range, so offsets in
`build/kernel.elf` match runtime addresses.

```
make build
scripts/debug.sh                     # terminal 1: QEMU paused, stub on :1234
gdb build/kernel.elf                 # terminal 2
  target remote :1234
  hb *0x04000000
  continue
```

Useful symbols, all `#[no_mangle]`:

| Symbol | Line | When it runs |
| --- | --- | --- |
| `_start` | `kernel/src/main.rs:127` | kernel entry, argument is `BootInfo *` in `RDI` |
| `kernel_main` | `kernel/src/main.rs:271` | after `BootInfo` validation |
| `angel_exception` | `kernel/src/interrupts.rs:661` | any CPU exception |
| `angel_syscall_entry` | `kernel/src/syscall.rs:73` | `syscall` instruction, assembly |
| `angel_syscall_dispatch` | `kernel/src/syscall.rs:284` | C ABI dispatcher, argument is `SyscallFrame *` |
| `angel_irq_dispatch` | `kernel/src/irq.rs:1016` | device vector, argument is the vector |
| `angel_timer_tick` | `kernel/src/interrupts.rs:609` | PIT tick |
| `angel_resched_ipi` | `kernel/src/interrupts.rs:521` | reschedule IPI |
| `angel_tlb_ipi` | `kernel/src/interrupts.rs:527` | TLB shootdown IPI |
| `angel_wake_ipi` | `kernel/src/interrupts.rs:534` | wake IPI |
| `angel_ap_entry` | `kernel/src/smp.rs:720` | application processor, Rust side |

`gdb` is not part of the project and `scripts/debug.sh` says so. Install it
separately. There is no `.gdbinit` and no scripted session in the tree.

## Reading a fault

`angel_exception` reads a six-word frame and prints it
(`kernel/src/interrupts.rs:666`-`671`):

```
[fault] exception 3 (breakpoint)  error=0x0
[fault] cpu=0 vector=3 error=0x0 ist=5
[fault] rip=0x0000000004012345  rsp=0x0000000004a1ff00  cs=0x0008  rflags=0x0000000000000202
[fault] cr2=0x0000000000000000  (page fault linear address)
[fault] stack=0x0000000004a20000 frame=0x0000000004a1fed0  (cpu 0 IST5 stack)
[fault] fatal: stage 2 has no fault recovery - halting, context preserved on the IST stack
```

| Field | Meaning |
| --- | --- |
| `cpu` | index of the CPU in MADT order |
| `vector` | the exception number, named by `vector_name` |
| `error` | the CPU error code, `0` for vectors that push none |
| `rip` | interrupted instruction pointer |
| `cs` | code selector; bit 0 set means ring 3 |
| `rflags` | flags at the fault |
| `cr2` | faulting linear address, page fault (vector 14) only |
| `stack`, `frame` | IST stack top and frame address |
| `ist` | which IST stack the vector used |

IST choice by vector: 8 uses `ist1`, 2 uses `ist_nmi`, 18 uses
`ist_machine_check`, 14 uses `ist_page_fault`, everything else uses
`ist_exception` (`kernel/src/interrupts.rs:709`).

A fault from ring 3 does not halt the kernel. When `cs & 3 == 3` the handler
calls `user::handle_user_fault` (`kernel/src/interrupts.rs:678`) and the process
is killed. The fatal line above appears for ring-0 faults, and the shell's
`fault` command reproduces it on purpose with `int3`
(`kernel/src/shell.rs:2601`).

## When the log stops

| Symptom | First thing to check |
| --- | --- |
| No `AngelOS!` banner at all | firmware did not start `\EFI\BOOT\BOOTX64.EFI`, or COM1 is absent |
| Loader lines, then nothing | `ExitBootServices` failed, or the jump landed wrong; `scripts/test.sh` shows the last line |
| Stops after `[ gop ]` | framebuffer mapping or the first font draw |
| QEMU resets in a loop | triple fault; drop `-no-reboot` to watch it, and add `-d int,cpu_reset -D build/qemu.log` |
| Guest alive, no new output | the CPU is in `cli; hlt` after a halt, which is the normal end of a fatal path |
| `[fatal]  BootInfo: ...` | the loader and kernel disagree; the string names the failed check |

`scripts/test.sh` is the fastest way to see where a boot stopped, because it
keeps the whole log and names the missing first assertion.

## Limits

- The GDB steps above were not executed for this page; they follow the flags in
  `scripts/debug.sh` and the link address in `kernel/kernel.ld`. No scripted
  kernel session exists in the tree.
- `.cargo/config.toml` sets no debug profile. A release build keeps function
  symbols but no DWARF, so line stepping needs
  `CARGO_PROFILE_RELEASE_DEBUG=2 make build`.
- No stack unwinding, no backtrace on panic: the handler prints the message and
  halts (`kernel/src/main.rs:104`).
- The levelled `dlog` is dead code at this commit: the module is not declared,
  so no message goes through it and no level can be selected.
- Output is unbuffered, so a message that starts on the wire may be cut by a
  halt. The partial line is still the last thing you have.
- The UART `absent` branch has never run in a test, because every test machine
  has COM1.
- KVM was not used for the numbers in this tree; TCG timing dominates every
  timeout.

## See also

- [Test](test.md)
- [Build](build.md)
- [Release](release.md)
- [Contribute](contribute.md)
- [Boot](../architecture/boot.md)
- [Interrupts](../architecture/interrupts.md)
- [Scheduler](../architecture/scheduler.md)
- [Syscalls](../architecture/syscalls.md)
- [Support matrix](../hardware/support-matrix.md)
- [Baseline](../performance/baseline.md)
