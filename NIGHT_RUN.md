# AngelOS! — NIGHT RUN

> **Historischer Laufbericht (19./20. November 2026).** Die Hashes, Assertion-
> Zahlen und der Account-Stand unten beschreiben den Lauf zu diesem Zeitpunkt.
> **Aktueller Stand (20. November 2026):** 156 Assertions auf 2 vCPUs PASS;
> Verzeichnisse und Konten sind persistent auf `AngelData`, der Installer
> installiert ein bootfähiges Zielsystem. Maßgeblich sind `STATUS.md`,
> `STORAGE.md`, `USERS.md` und `INSTALLER.md`.

**Run started:** 2026-11-19 (autonomous overnight mode)  
**Current task:** M3.5-Fundament plus gleichzeitiger Multi-CPU-User-Test: Per-CPU-GDT/TSS/GS, eigener RSP0/IST, `user parallel` mit peak 4 Ring-3-Prozessen, `fly`-Elevation und Passwort-Manager (`passwd -s/-l/-u`).  
**Last completed:** BootInfo v1, Args/Env, HCI/H4, `manager`-Inventar, NVMe, User-Manager, Sprach-Runtimes, Per-CPU-TSS/GS, Parallel-User-Selbsttest und `fly`/Passwort-Manager  
**Next task:** M3.5-Rest (Work-Stealing/Migration und Dauerlast-Stress), danach M4 VFS/Block-Layer. Loader-Split und M5–M8 bleiben eigene, noch nicht begonnene Systeme.

## Verified state at end of this run (historical)

- Kernel: **4,526,080 bytes**, SHA-256
  `d1dc139052f54a53120863524fbfbd7f4219ab6dfa1f4b14d043970e435df5ec`.
- Bare-metal image: 96 MiB GPT/FAT32, SHA-256
  `e05c44bbdf89ecb4067e6763ecca728efd8fc386ca8b964805d84c8764b2e1f1`.
- `scripts/test.sh`: **140 assertions**, 2 and 4 vCPUs PASS. It boots from
  `build/AngelOS-baremetal.img` through AHCI, not from QEMU `fat:rw`.
- User manager: `users` reports root uid=0/home=/root and angel uid=1000/
  home=/home/angel; `users test` 20 checks PASS. `su` switches identity,
  `fly` elevates one command and restores the previous identity afterwards;
  both reject a wrong password, and `sudo` remains a tested compatibility alias.
- Password manager: `passwd -s [user]` reports lock/password state, `-l` locks
  and `-u` unlocks only accounts with a real password; `root` cannot be locked.
  `fly passwd -s root` proves the command survives the masked password prompt
  and executes with root identity.
- Ring-3 credentials: `user run id` prints `uid=0 gid=0` as root and
  `uid=1001 gid=1001` as the temporary account `bob`; UID/GID are inherited by
  syscall-spawned children.
- Languages: `hello_cpp` (C++17, no libstdc++), `hello_rust` (Rust `no_std`)
  and `python` (native Python-3 subset, not CPython) all pass in `user test`.
  The Python demo prints `sum = 15`, `arithmetic OK` and `self-test PASS`.
- User images: 27 ELF files; C++/Rust/Python use the same strict loader and
  syscall ABI as the C programs.
- NVMe: QEMU controller `1b36:0010`, 8-MiB namespace, 512-byte LBA, LBA 0
  read with payload `ANGEL-NVME-TEST!`; `[nvme] self-test ... PASS`.
- Bluetooth: HCI/H4 on COM2, five commands, test controller on QEMU's second
  UART; `[bt] self-test controller bring-up: PASS`. **No radio.**
- Port manager: `manager` reports 1 PCI network controller, HCI COM2, AHCI disk
  port 0, no PCI USB controller, GOP 1280x800 and no HDMI/DP connector manager.
- SMEP/SMAP: boot log reports `CR4.SMEP=yes CR4.SMAP=yes`.
- Per-CPU architecture: BSP and every AP install their own GDT, 64-bit TSS,
  RSP0 and IST1 double-fault stack. `arch::set_rsp0` writes only the current
  CPU's TSS; `gs:0`/`gs:8` remain the per-CPU SYSCALL slots.
- SMP user: `user smp` starts a Ring-3 process on AP 1; `user parallel`
  starts one `sleepyield` process on every online CPU and observes peak
  concurrency 2/2 (2 vCPUs) and 4/4 (4 vCPUs).
- BootInfo: `captured v1 (144 bytes)`; after `ExitBootServices` validated with
  framebuffer, RSDP, memory-map metadata and kernel range; the memory map is
  re-parsed from the handoff (`memory map re-parsed from handoff`) and the
  frame allocator is built from it; `bootinfo` PASS.
- User args/env: `argspawn` starts `args`; observed
  `args: argc=3 argv[0]=args argv[1]=alpha argv[2]=beta env[0]=ANGEL=1: PASS`.
- Heap: redzones, slot headers, corruption counter and live-block view;
  `heap test` 50 checks PASS.
- IOAPIC: MADT type-2 overrides parsed; `apic route` delivers ISA IRQ0 through
  GSI 2 and vector `0x50` (8 PIT interrupts in QEMU/q35), then re-masks it.
- Clockevent: `apic oneshot` delivers a ~10 ms LAPIC one-shot on vector `0x51`
  and uses the enabled HPET main counter as an independent timebase. The
  periodic scheduler timer is restored; tickless idle is **not** claimed.
- PCIe/AHCI/GPT read-only paths from T2–T4 remain intact and tested against the
  real 96-MiB GPT image.

## Changed files (this run)

### BootInfo slice

- `kernel/src/bootinfo.rs` — versioned `repr(C)` structure, checksum,
  validation, ACPI-root adoption.
- `kernel/src/uefi.rs` — last memory-map snapshot for BootInfo.
- `kernel/src/main.rs` — capture before `ExitBootServices`; validate, restore
  framebuffer, adopt RSDP and re-parse the memory map after it.
- `kernel/src/memmap.rs` — shared classifier plus `adopt_from_bootinfo`; the
  frame allocator is built from the handoff map.
- `kernel/src/splash.rs` — validated `restore` path from BootInfo.
- `kernel/src/shell.rs` — `bootinfo` command.
- `docs/BOOTINFO.md`, ADR-0022.

### User args/env

- `kernel/src/syscall.rs` — `SYS_SPAWN_ARGS` (11), bounded copy of name, argv
  and envp from validated user pages.
- `kernel/src/user.rs` — stack builder writes strings/tables near the bottom
  of the mapped stack, bootstrap words at the top; stack-frame and alignment
  fix.
- `user/runtime.h`, `user/runtime.c` — `syscall5`, `user_spawn_args`, assembly
  `_start` that reads argc/argv/envp before any C prologue.
- `user/args.c`, `user/argspawn.c` — child and parent test images.
- `kernel/src/elf.rs`, `scripts/build-user.sh` — embed/build 23 images.
- `docs/SYSCALL_ABI.md`, `docs/USER_RUNTIME.md`, `docs/PROCESS_ARCHITECTURE.md`.
- `scripts/test.sh` — six BootInfo assertions and two args/env assertions.

### Bluetooth HCI slice

- `kernel/src/bluetooth.rs` — COM2 UART, H4 command/event framing, Reset,
  Local Version, BD_ADDR, Buffer Size, Event Mask, bounded timeouts.
- `kernel/src/shell.rs` — `bluetooth [info|init|test]` and report.
- `kernel/src/main.rs` — module registration.
- `scripts/bt-hci-emulator.py` — HCI testcontroller over a Unix socket.
- `scripts/test.sh` — second UART chardev plus four Bluetooth assertions.
- `docs/BLUETOOTH.md`, ADR-0023.

### Port-manager slice

- `kernel/src/shell.rs` — `manager [info|network|bluetooth|disk|usb|display|hdmi|displayport]`,
  PCI/AHCI/HCI/GOP inventory and explicit driver boundaries.
- `docs/PORT_MANAGER.md` — command reference, evidence and limits.
- `scripts/test.sh` — `manager` input plus six assertions.

### M3.5 per-CPU-TSS/GS slice

- `kernel/src/arch.rs` — per-CPU GDTs, TSS entries, RSP0, double-fault IST
  stacks and `install_cpu(index)`; the BSP compatibility entry is
  `install()` → CPU 0.
- `kernel/src/smp.rs` — every AP installs its own architecture state before
  enabling its LAPIC/scheduler; GS base remains the PerCpu selector.
- `kernel/src/sched.rs` — per-CPU RSP0 path, instant idle scheduling after a
  wake, active-user peak accounting, and a remote reschedule request on enqueue.
- `kernel/src/paging.rs` — identical-CR3 switches are skipped; this is a
  correctness-preserving fast path, but the measured `sched bench` result did
  not improve beyond noise.
- `kernel/src/shell.rs` — `user parallel` and the 1024-idle-tick cleanup wait.
- Evidence: `user parallel` peak 2/2 and 4/4, then 140/140 assertions on 2 and
  4 vCPUs.

### Language-runtime slice

- `user/hello_cpp.cpp` — C++17 freestanding smoke test via the C runtime.
- `user/hello_rust.rs` — Rust `#![no_std]` image with own `_start`, panic
  handler and direct syscall asm.
- `user/python.c` — native Python-3-subset interpreter (integers, strings,
  variables, print, if/else, while, for/range; no CPython).
- `user/runtime.h`, `user/runtime.c` — `extern "C"` bindings and memcpy/memset.
- `scripts/build-user.sh` — g++/rustc build rules, 27 images.
- `kernel/src/elf.rs`, `kernel/src/user.rs`, `kernel/src/shell.rs` — embed,
  name mapping and `user test` checks.
- `scripts/test.sh` — language output assertions; 138 total.
- `docs/LANGUAGES.md`.

### User-manager slice

- `kernel/src/users.rs` — account table, root/angel, home metadata (seit dem
  20.11. persistent auf `AngelData`),
  locked `useradd`, `passwd`, salted prototype credential tags, shell login
  identity.
- `kernel/src/process.rs` — per-process UID/GID and credential inheritance.
- `kernel/src/syscall.rs` — `getuid`/`getgid` (12/13), credential-preserving
  spawn.
- `kernel/src/shell.rs` — `users`, `whoami`, `id`, `home`, `useradd`,
  `userdel`, `passwd`, `su`, `sudo`, masked secret input, root-only gating.
- `user/id.c`, `user/runtime.h`, `scripts/build-user.sh`, `kernel/src/elf.rs` —
  Ring-3 `id` image.
- `scripts/test.sh` — 23 additional assertions, including wrong-password
  rejection and UID propagation.
- `docs/USERS.md`.

### NVMe slice

- `kernel/src/nvme.rs` — PCI discovery, BAR0 mapping, controller reset, admin
  and I/O queue pairs, Identify Controller/Namespace, read-only LBA-0 read.
- `kernel/src/main.rs` — boot-time NVMe bring-up and diagnostics.
- `kernel/src/shell.rs` — `nvme [info|test]`, `manager nvme` and manager line.
- `scripts/test.sh` — 8-MiB QEMU NVMe disk with known payload plus five assertions.
- `docs/NVME.md`.

## Tests actually executed

| Task | Command | Result | Log |
| --- | --- | --- | --- |
| BootInfo + map | `bash scripts/build.sh` | PASS, warning-free | `build/night-p2-map-build.log` |
| BootInfo + map | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **91/91 PASS** | `build/night-p2-map-test2.log` |
| BootInfo + map | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **91/91 PASS** | `build/night-p2-map-test4.log` |
| Args/env | `bash scripts/build.sh` | PASS, warning-free | `build/night-t7b-args-build4.log` |
| Args/env (before map assert) | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **90/90 PASS** | `build/night-t7b-args-test2g.log` |
| Args/env (before map assert) | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **90/90 PASS** | `build/night-t7b-args-test4.log` |
| Bluetooth HCI | `bash scripts/build.sh` | PASS, warning-free | `build/night-bt-final-build.log` |
| Bluetooth HCI | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **95/95 PASS** | `build/night-bt-final-test2.log` |
| Bluetooth HCI | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **95/95 PASS** | `build/night-bt-final-test4.log` |
| Port manager | `bash scripts/build.sh` | PASS, warning-free | `build/night-manager-build.log` |
| Port manager | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **101/101 PASS** | `build/night-manager-test2.log` |
| Port manager | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **101/101 PASS** | `build/night-manager-test4.log` |
| NVMe | `bash scripts/build.sh` | PASS, warning-free | `build/night-nvme-build2.log` |
| NVMe | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **106/106 PASS** | `build/night-nvme-test4.log` |
| NVMe | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **106/106 PASS** | `build/night-nvme-test3.log` |
| User manager | `bash scripts/build.sh` | PASS, warning-free | `build/users-build5.log` |
| User manager | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **129/129 PASS** | `build/users-test2vcpu-final2.log` |
| User manager | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **129/129 PASS** | `build/users-test4vcpu-final.log` |
| Languages | `bash scripts/build.sh` | PASS, warning-free | `build/lang-build2.log` |
| Languages | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **138/138 PASS** | `build/lang-test4.log` |
| Languages | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **138/138 PASS** | `build/lang-test4vcpu.log` |
| M3.5 per-CPU TSS | `bash scripts/build.sh` | PASS, warning-free | `build/m35-build5.log` |
| M3.5 per-CPU TSS + parallel users | `ANGEL_TEST_CPUS=2 bash scripts/test.sh` | **140/140 PASS**, peak 2 users, `fly` PASS | `build/fly-test2b.log` |
| M3.5 per-CPU TSS + parallel users | `ANGEL_TEST_CPUS=4 bash scripts/test.sh` | **140/140 PASS**, peak 4 users, `fly` PASS | `build/fly-test4.log` |

All runs are QEMU/OVMF; physical hardware was not tested.

## Repairs during this run

- `image::discover` expected `u64`; cast via function pointer.
- BootInfo capture needed `rsdp.unwrap_or(0)`.
- `write_user` used `?` in a `bool` function; replaced with explicit match.
- `_start` as a C function adjusted RSP before reading argc/argv; replaced with
  an assembly entry.
- `argv` was loaded with `lea` instead of the pointer value; corrected to
  `movq 8(%rsp)`/`movq 16(%rsp)`.
- Argument strings originally sat just below the bootstrap words and were
  overwritten by the child's own stack frame; moved to the bottom of the
  mapped stack.
- `user cleanup` raced the idle reaper (7/8 reaped, negative frame delta);
  the measurement now waits for deferred reaping before applying its existing
  tolerance.

## Open errors / blockers

- P2/T6 complete loader split: second UEFI binary, kernel target change and
  separate boot test remain blocked. BootInfo v1 and the memory-map handoff
  are complete and tested.
- M3.5 is only partly complete: per-CPU TSS/GDT/RSP0/IST and simultaneous
  Ring-3 execution on 2/4 CPUs are tested, but the scheduler still has no work
  stealing or thread migration. The parallel test is a short `sleepyield`
  check, not a sustained multi-user stress test.
- The CR3 fast path did not produce a measurable `sched bench` gain: 4-vCPU
  median was 79/s before and 80/s after (QEMU/TCG noise); no speedup is claimed.
  The idle-wake path is validated functionally, not by a latency benchmark.
- The early BSP installation still assumes MADT index 0; QEMU/OVMF satisfies
  that. A non-zero-BSP rebind is not implemented (the attempted rebind blocked
  the user test and was reverted).
- No general device IRQ routing, vector allocator, MSI/MSI-X or IRQ affinity;
  only the bounded ISA-IRQ0 route is proven.
- No tickless idle: the scheduler still needs periodic ticks. The one-shot
  primitive is tested, not a tickless kernel.
- No fault-recovery test for an intentional SMEP/SMAP violation.
- `cargo fmt --check` is unavailable because rustfmt is not installed.
- No radio: no Bluetooth adapter is available in QEMU or in the cloud
  worktree, and the kernel has no USB host stack. The HCI transport is tested
  against a test controller only; pairing/scanning/L2CAP/GATT do not exist.
- No network driver: the e1000 controller is inventoried, but there is no
  MAC/link setup, RX/TX ring, ARP/IP/DHCP or socket path.
- No USB host driver: the test QEMU exposes no PCI USB controller, and there is
  no xHCI/EHCI port enumeration or transfer path.
- No HDMI/DisplayPort manager: no GPU/modesetting, EDID/DDC, DP AUX, HDMI
  infoframe, connector or hotplug path. GOP is the only display output.
- NVMe is read-only: exactly one LBA, one admin/I-O queue pair, no PRP lists,
  writes, flush/trim, interrupts/MSI-X, hotplug or block layer. Only QEMU's
  NVMe controller was tested, not physical NVMe hardware.
- Language limits: no libc/libstdc++/Rust std, no dynamic libraries, no
  exceptions/RTTI. Python is a small native subset, not CPython: no `def`,
  classes, imports, floats, lists/dicts, exceptions, file I/O or REPL. The
  embedded demo is the interpreter self-test. The Rust target
  `x86_64-unknown-linux-gnu` is used only as an ELF object backend; no libc is
  linked.
- **Zum Zeitpunkt dieses Laufs** waren User accounts nur im RAM: kein
  `/etc/passwd`/`/etc/shadow`, keine Persistenz, keine Login-Session und keine
  echten Home-Verzeichnisse. **Inzwischen** sind Konten und Homes persistent auf
  `AngelData`; der gesalzene FNV-Tag bleibt ein Prototyp, kein sicherer
  Passwort-Hash. Root-only-Gating ist weiterhin Shell-Policy, keine
  Kernel-Capability.
- No physical-hardware verification.

## Resume instructions

1. Read `NIGHT_RUN.md`, `TASK_QUEUE.md` and `BLOCKERS.md`.
2. P4/P5, BootInfo v1 and Args/Env v1 are complete; do not redo those patches.
3. Per-CPU TSS/GDT/RSP0/IST are complete; the next M3.5 step is work stealing
   plus a two-CPU user stress test. The complete loader split and M4 storage
   remain separate architectural steps; neither is a superficial patch.
4. Do not describe the ISA-IRQ0 test as general IRQ routing, the one-shot test
   as tickless operation, BootInfo v1 as a completed loader split, or the HCI
   test as working Bluetooth radio.
5. For Bluetooth, the next honest step is hardware: an H4 controller on a UART
   with level shifting, or a USB controller plus an xHCI/USB stack. Without
   that, only protocol-level tests are possible.
6. For Network/USB/HDMI/DP, implement one driver at a time and do not present
   the `manager` inventory as a working stack.
7. NVMe writes, PRP lists, multiple queues/namespaces and a block layer are
   separate slices; the current proof is one read-only LBA over QEMU NVMe.
8. Der User-Manager hat inzwischen einen schreibbaren Verzeichnis-/Account-Store
   und echte persistente Homes. Nicht als sicher bezeichnen: der FNV-Tag ist
   kein langsamer KDF, es gibt keine Login-Policy und keine Dateiinhalte.
9. Do not call the Python subset CPython or claim arbitrary `.py` support.
   A real CPython port needs a POSIX/libc layer, heap, file I/O and dynamic
   loading; it is a separate, much larger slice. C++/Rust are freestanding
   smoke tests, not standard-library ports.
