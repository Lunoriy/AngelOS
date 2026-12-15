# AngelOS! — Project Audit

**Base commit:** `efc8cce29304b2e0f6332aeb73197a84d94bb82f` (branch `main`, 2026-12-12)
**Audit date:** 2026-12-13
**Scope:** documentation, kernel, boot chain, libraries, userland, scripts. Read-only; no source change.
**Branch:** `docs/audit`

Labels used in this document, and only these:

- `IMPLEMENTED` — the code exists and does the thing described.
- `BUILT` — the artefact was produced by a build in this audit.
- `TESTED IN QEMU` — the behaviour was observed in a QEMU/OVMF run in this audit.
- `TESTED ON HARDWARE` — observed on a physical machine. Nothing in this document carries this label.
- `PLANNED` — designed or named in a document, no code.
- `PARTIAL` — code exists but stops at a stated point.
- `ABSENT` — no code and no design.

---

## 0. How this audit was verified

Everything below rests on one of three evidence classes. Each statement says which.

**A. Reproduced in this audit (commands and results, 2026-12-13).**

| Step | Command | Result |
| --- | --- | --- |
| Build | `bash scripts/build.sh` | exit 0. Kernel 4 735 312 B, loader 14 848 B, installer 4 777 472 B, 30 user ELFs |
| Full suite | `bash scripts/test.sh` (`ANGEL_TEST_CPUS=2`) | exit 0, `193 ok`, `0 FAIL`, `[test] PASS` |
| Boot smoke test | QEMU 7.2.22 + OVMF, `-machine q35 -m 512M -cpu max -smp 2`, ESP as `fat:rw:` | loader reads `KERNEL.ELF`, kernel reaches `root@angelos:/root#`, `sysinfo` answers |

Environment: 2 vCPU, 3 GiB RAM, Rust stable 1.100.1 (`rust-toolchain.toml` pins `channel = "stable"`), QEMU 7.2.22 from Debian bookworm, OVMF from the Debian `ovmf` package, TCG (no KVM). Kernel SHA-256 in this audit: `a7afac6a98b52d1df4c886e851333d0aef651a5418531090e2799ff15a985f27`.

**B. Read in the code and scripts** at the base commit. Cited with file and line.

**C. Claims taken from the project's own documents.** Cited with file and line, and marked as claims. They are not evidence.

**Not run in this audit:** `ANGEL_TEST_CPUS=4`, `scripts/test-persistence.sh`, `scripts/test-recovery.sh`, `scripts/test-installer.sh`, any physical hardware, any fuzzing, any benchmark comparison. Where the documents report results for those, they are quoted as claims only.

The working copy used for reading was hash-checked against the GitHub blob ids of `main`: 93 of 94 sampled files matched exactly; the only mismatch was `README.md`, which was then taken from `main` directly.

---

## 1. What is implemented in code

### 1.1 Boot and firmware

| Item | Label | Evidence |
| --- | --- | --- |
| UEFI loader `angel-boot`: opens `\EFI\BOOT\KERNEL.ELF` through SimpleFileSystem, validates ELF64, `AllocatePages`, copies PT_LOAD, zeroes BSS, `ExitBootServices`, jumps with `RDI = BootInfo*` | `IMPLEMENTED` | `boot/angel-boot/src/main.rs:363,511,519,306,595` |
| `BootInfo` v2, 160 B, magic/version/size/checksum shared through `libs/angel-bootinfo` | `IMPLEMENTED` | `libs/angel-bootinfo/src/lib.rs:70-110` |
| GOP framebuffer probe and pre-handoff banner | `IMPLEMENTED` | `boot/angel-boot/src/main.rs:444`; `kernel/src/splash.rs` |
| UEFI installer: own `x86_64-unknown-uefi` app, disk enumeration, protective MBR + GPT + FAT32 ESP, `AngelData` partition, readback verification | `IMPLEMENTED` | `boot/angel-installer/src/main.rs:650,1280,1162,1273` |
| Kernel-side UEFI entry (legacy path, kernel as UEFI app) | `ABSENT` | `kernel/src/uefi.rs` is a compatibility shim only; the loader is the boot path |

### 1.2 Memory

| Item | Label | Evidence |
| --- | --- | --- |
| Physical frame allocator: bitmap, then buddy allocator, `MAX_ORDER = 10` (4 MiB), intrusive free lists | `IMPLEMENTED` | `kernel/src/memmap.rs` (`init_frames`, `seed_buddy`) |
| 4-level paging, own CR3, 2 MiB identity leaves, image split to 4 KiB with per-section permissions, NX, CR0.WP | `IMPLEMENTED` | `kernel/src/paging.rs` (`init`, `protect_image`) |
| SMEP/SMAP with `stac`/`clac` around validated user copies, CPUID-gated | `IMPLEMENTED` | `kernel/src/paging.rs`, `kernel/src/syscall.rs` |
| Heap: slab classes 8..1024 B with redzones, buddy blocks up to 4 MiB, `GlobalAlloc` | `IMPLEMENTED` | `kernel/src/heap.rs:31,49,753` |
| Per-process address space: PML4 + PDPT per process, kernel half shared, user window `0x4000_0000..0x8000_0000` | `IMPLEMENTED` | `kernel/src/paging.rs:49,589` |
| Guard page below each user stack | `IMPLEMENTED` | `kernel/src/user.rs` |
| Demand paging, COW, swap, file-backed VMAs, ASLR/KASLR, NUMA zones | `ABSENT` | admitted in `docs/KNOWN_LIMITATIONS.md` |
| Per-CPU allocator magazines | `ABSENT` | one global heap lock |

### 1.3 CPU, interrupts, time

| Item | Label | Evidence |
| --- | --- | --- |
| GDT/TSS/IST per CPU, RSP0 switch, 16 KiB double-fault stack per CPU | `IMPLEMENTED` | `kernel/src/arch.rs`, `kernel/src/smp.rs` |
| Own IDT, 32 exception gates, PIC remap, PIT bootstrap | `IMPLEMENTED` | `kernel/src/interrupts.rs` |
| LAPIC timer as clock with ±10 % calibration, PIT fallback; IOAPIC with mask-verify; per-device vector allocator 0x60..0xFE | `IMPLEMENTED` | `kernel/src/apic.rs`, `kernel/src/irq.rs` |
| SMP: MADT parse, trampoline at 0x8000, INIT/SIPI, per-CPU init | `IMPLEMENTED` | `kernel/src/smp.rs`, `kernel/src/ap_tramp.S` |
| ACPI read-only parse: RSDP/XSDT/RSDT, MADT, MCFG, FADT, HPET | `IMPLEMENTED` | `kernel/src/acpi.rs` |
| HPET as an active clock source | `ABSENT` | read and mapped, used as timebase only |
| Tickless operation, x2APIC, MSI/MSI-X | `ABSENT` | `docs/KNOWN_LIMITATIONS.md`, `docs/adr/0012` |
| IOMMU | `ABSENT` | `kernel/src/dma.rs:8-12` |
| PCIe ECAM enumeration, read-only, no BAR programming | `IMPLEMENTED` | `kernel/src/pci.rs:1-12` |

### 1.4 Scheduling and processes

| Item | Label | Evidence |
| --- | --- | --- |
| Preemptive scheduler: fixed per-CPU run queues (`MAX_QUEUE = 32`), 4 priorities, `QUANTUM_TICKS = 2`, real stack switch via `iretq` | `IMPLEMENTED` | `kernel/src/sched.rs:34,38,202` |
| Idle thread per CPU with zombie reaping | `IMPLEMENTED` | `kernel/src/sched.rs` (`idle_entry`) |
| Blocking `SYS_SLEEP` on a TSC deadline with a global 32-entry sleep list | `IMPLEMENTED` | `kernel/src/sched.rs:426` |
| Work stealing for kernel pool threads only | `PARTIAL` | `kernel/src/sched.rs:1023`; user threads are spawned `pinned = true` (`kernel/src/user.rs:272`) |
| Periodic load balancing, user-thread migration | `ABSENT` | admitted in `docs/KNOWN_LIMITATIONS.md` |
| Wait queues, condition variables, semaphores, priority inheritance | `ABSENT` | no such primitive in `kernel/src` |
| Process table, 16 static slots, one thread per process, pid = slot + 1 | `IMPLEMENTED` | `kernel/src/process.rs:12` |
| `fork`, `execve`, COW | `ABSENT` | no such syscall |
| Threads per process (`clone`), thread join, TLS | `ABSENT` | singular `thread_id` in `kernel/src/process.rs` |
| Reaper for orphans, reparenting | `ABSENT` | slots free only in `wait` (`kernel/src/process.rs:201-222`) |

### 1.5 User mode and ABI

| Item | Label | Evidence |
| --- | --- | --- |
| Ring 3 entry through `SYSCALL`/`SYSRET`, per-thread kernel stack, FMASK clears TF/IF/DF/AC | `IMPLEMENTED` | `kernel/src/syscall.rs:44-120` |
| 15 syscalls, numbers 0..14, args `RDI RSI RDX R10 R8 R9`, error `u64::MAX` | `IMPLEMENTED` | `kernel/src/syscall.rs:18-32` |
| User pointer validation against the process PML4, writable flag, 1 MiB copy cap, `stac`/`clac` | `IMPLEMENTED` | `kernel/src/syscall.rs`, `kernel/src/paging.rs` (`user_range_ok`) |
| ELF64 `ET_EXEC` loader with strict header/segment validation, W^X rejection, overlap rejection, no allocation before validation | `IMPLEMENTED` | `kernel/src/elf.rs:103-263` |
| Images embedded in the kernel image at build time (`include_bytes!`, 30 images) | `IMPLEMENTED` | `kernel/src/elf.rs:21-50`, `kernel/src/user.rs:19-46` |
| `ET_DYN`/PIE, relocations, `PT_INTERP`, shared libraries, TLS, ASLR | `ABSENT` | `kernel/src/elf.rs:13,116` |
| Loading an executable from storage | `ABSENT` | spawn resolves a name against the embedded table |
| File descriptor layer (open/read/write with offsets, dup, pipe) | `ABSENT` | fds 0..2 are a 3-bit mask, `kernel/src/process.rs:29,94` |
| `read` that can block | `ABSENT` | `SYS_READ` returns an error when no byte is buffered |
| Signals, job control, `kill` | `ABSENT` | no code |

### 1.6 Storage, VFS, persistence

| Item | Label | Evidence |
| --- | --- | --- |
| Block layer: 512-byte synchronous sector API, typed errors, software queue depth 1, 16-sector write-through cache, DMA leases | `IMPLEMENTED` | `kernel/src/block.rs` |
| AHCI: init, one port, single-sector READ/WRITE DMA EXT, FLUSH CACHE EXT, polled completion, INTx test path | `IMPLEMENTED` | `kernel/src/ahci.rs` |
| NVMe: reset, one admin queue, Identify Controller/Namespace, one I/O queue, 512-byte read/write/flush, polled | `IMPLEMENTED` | `kernel/src/nvme.rs` |
| GPT parse: protective MBR, header CRC, entry CRC, 128 entries | `IMPLEMENTED` | `kernel/src/gpt.rs` |
| Backup GPT fallback | `ABSENT` | `kernel/src/gpt.rs` records `backup_lba`, never reads it |
| AHCI capacity via IDENTIFY DEVICE | `ABSENT` | block layer reports `sectors: 0` for AHCI |
| Persistent store on `AngelData`: legacy `ANGELDIR` 64 dir records, `ANGELUSR` 8 accounts, `ANGELFIL` 16 files × 4096 B fallback, CRC32 per table, superblock + one backup sector | `IMPLEMENTED` | `kernel/src/store.rs`; `docs/ANGELFS.md` |
| VFS: directory tree, parent/child, owner/mode, permission checks, path resolution | `IMPLEMENTED` | `kernel/src/vfs.rs` |
| AngelFS version 2 on `AngelData`: 620 inodes, 32 chained directory blocks, 8 direct + indirect block map, 256 KiB files, free-space bitmap, checksums, offline checker, version 1 compatibility | `IMPLEMENTED` | `libs/angelfs/src/lib.rs`; `docs/ANGELFS.md` |
| Rename inside a filesystem call, hard links, timestamps, user-space file syscalls | `ABSENT` | `kernel/src/vfs.rs`, `libs/angelfs/src/lib.rs` |
| Journal, A/B record banks, atomic multi-sector commit | `ABSENT` | `kernel/src/store.rs:36-38` |
| File content checksums | `ABSENT` | only table-level CRC32 |
| Mount/unmount, second filesystem, multi-device store | `ABSENT` | AHCI device is hard-coded in `kernel/src/store.rs`, `kernel/src/gpt.rs` |
| Legacy unmounted persistence beyond 16 files or 4096 B per file | `ABSENT` | `kernel/src/store.rs` keeps the old fixed `ANGELFIL` slots; the VFS warns and keeps larger unmounted files in RAM only |

### 1.7 Devices, console, graphics

| Item | Label | Evidence |
| --- | --- | --- |
| Serial console COM1 115200 8N1, polled | `IMPLEMENTED` | `kernel/src/serial.rs` |
| GOP text console with 13×15 bitmap font, ANSI CSI subset, uncached mapping after CR3 switch | `IMPLEMENTED` | `kernel/src/splash.rs` |
| PS/2 keyboard, scan-code set 1, polled from the shell | `IMPLEMENTED` | `kernel/src/input.rs` |
| PS/2 mouse, USB HID, USB host stack | `ABSENT` | `kernel/src/input.rs` discards mouse bytes |
| Modesetting, GPU driver, compositor, windows, hardware cursor | `ABSENT` | `kernel/src/splash.rs`, `docs/KNOWN_LIMITATIONS.md` |
| Bluetooth HCI over COM2 with H4 framing, reset, local version, BD_ADDR | `IMPLEMENTED` | `kernel/src/bluetooth.rs` |
| Bluetooth radio, pairing, L2CAP/SDP/GATT | `ABSENT` | `docs/adr/0023` |
| Audio | `ABSENT` | no file, no symbol |

### 1.8 Network

| Item | Label | Evidence |
| --- | --- | --- |
| NIC driver (e1000, virtio-net, anything) | `ABSENT` | no `net*.rs`; `kernel/src/shell.rs:1826` prints the boundary |
| Ethernet, ARP, IPv4/IPv6, ICMP, UDP, TCP, sockets, DHCP, DNS | `ABSENT` | zero lines of protocol code |
| PCI can classify a network controller | `IMPLEMENTED` | `kernel/src/pci.rs` class 0x02 |

### 1.9 Security and identity

| Item | Label | Evidence |
| --- | --- | --- |
| Accounts: 8 max, uid/gid, homes as real VFS directories, persistence on `AngelData` | `IMPLEMENTED` | `kernel/src/users.rs:17` |
| `su`, `sudo`/`fly`, `passwd`, `useradd`, `userdel`, `whoami`, `id` | `IMPLEMENTED` | `kernel/src/shell.rs`, `kernel/src/users.rs` |
| Password storage as salted FNV-1a tag, constant-time compare | `PARTIAL` | `kernel/src/users.rs:122`; the file itself calls it a prototype, not a password hash |
| Login session at boot / getty / PAM / logout | `ABSENT` | shell starts as root (`kernel/src/users.rs:91`) |
| Capabilities, setuid, file-permission enforcement in the kernel (not shell policy) | `ABSENT` | enforcement is in the VFS layer, gated by shell policy |
| Kernel-enforced privilege boundary between syscalls | `ABSENT` | any process may spawn any embedded image and use the console |
| Fault recovery for an intentional SMEP/SMAP or guard violation | `ABSENT` | faults are fatal (`docs/adr/0003`) |
| Secure Boot, image signing, disk encryption | `ABSENT` | `docs/KNOWN_LIMITATIONS.md` |

### 1.10 Userland and tooling

| Item | Label | Evidence |
| --- | --- | --- |
| 30 embedded ELF images in C11, C++17, `no_std` Rust and a native Python subset | `IMPLEMENTED` | `kernel/src/elf.rs:21-50`, `scripts/build-user.sh` |
| `init` as PID 1 supervising one service with restart, clean exit, three heartbeats | `PARTIAL` | `user/init.c`; sequencing is sleep-based |
| `ps` reading the process table through syscall 14 | `IMPLEMENTED` | `user/ps.c` |
| `ush`, a ring-3 shell with three commands | `PARTIAL` | `user/ush.c`; yield-polls a non-blocking `read` |
| User-space file I/O, coreutils, pipes, redirection, scripting | `ABSENT` | no such syscall exists |
| Kernel shell: 50 commands, in ring 0, history 16 entries, command-name completion | `IMPLEMENTED` | `kernel/src/shell.rs` |
| Shell quoting, `|`, `>`, `>>`, `$VAR`, globbing | `ABSENT` | parsing is `split_whitespace` |
| Host unit tests (`cargo test`) | `ABSENT` | 0 occurrences of `#[test]` in `kernel/src` |
| CI (`.github/`), Makefile, CHANGELOG, CONTRIBUTING, SECURITY, `docs/wiki/` on `main` | `ABSENT` | not in the tree at this commit; they exist on the `chore/*` branches only |

---

## 2. What builds

`BUILT` — artefact produced by `bash scripts/build.sh` in this audit, exit 0, no warnings on stderr.

| Artefact | Label | Size / note |
| --- | --- | --- |
| Kernel ELF (`x86_64-unknown-none`, release) | `BUILT` | 4 735 312 B |
| UEFI loader `BOOTX64.EFI` | `BUILT` | 14 848 B |
| UEFI installer `angel-installer.efi` | `BUILT` | 4 777 472 B |
| 30 user ELF images | `BUILT` | `build/user/*.elf` |
| GPT/FAT32 raw image (`scripts/make-image.sh`) | `BUILT` | 100 663 296 B, sha256 `38a38de0…` |
| Splash asset `build/splash/angelos.rgba` | `BUILT` | 1672×595 RGBA8, produced by Pillow |

Two build facts worth recording:

1. **A clean tree does not build with the pinned toolchain alone.** `rust-toolchain.toml` lists only `x86_64-unknown-uefi`, while `.cargo/config.toml` builds the kernel for `x86_64-unknown-none`. The first build in this audit failed with `can't find crate for 'core'` until `rustup target add x86_64-unknown-none` was run. The README states the requirement; the toolchain file does not.
2. **The build is not bit-reproducible.** The kernel is the same size as the one recorded in `docs/STATUS.md:372` (4 735 312 B) but has a different SHA-256 (`a7afac6a…` here, `bbd51fa9…` there). `docs/COMPLIANCE.md:19` claims a verified bit-reproducible build; `docs/BUILD_GUIDE.md:156` and `docs/STATUS.md:385` say the opposite. The audit confirms the latter: size stable, hash not.

`cargo build` alone is not a valid clean build: `kernel/src/elf.rs` and `kernel/src/splash.rs` embed generated files under `build/`, which is gitignored.

---

## 3. What is tested in QEMU

`TESTED IN QEMU` — observed by me in this audit, QEMU 7.2.22 + OVMF, 2 vCPUs, TCG.

| Item | Label | Observation |
| --- | --- | --- |
| Full documented suite, `scripts/test.sh` | `TESTED IN QEMU` | **193 ok, 0 FAIL**, exit 0, `[test] PASS` |
| Loader reads `KERNEL.ELF` from the ESP and hands over `BootInfo` v2 | `TESTED IN QEMU` | `[loader] file KERNEL.ELF (4735312 bytes)`, `[loader] bootinfo v2 160 bytes, 125 regions` |
| Kernel init to shell prompt | `TESTED IN QEMU` | `root@angelos:/root#`, boot 503 ms (suite run), 327 ms (smoke run) |
| SMP AP bring-up | `TESTED IN QEMU` | `APs online 1/1` with `-smp 2` |
| Framebuffer console and splash renderer | `TESTED IN QEMU` | `[splash] self-test 21 checks, 0 failures: PASS` |
| Heap | `TESTED IN QEMU` | `[heap] self-test 50 checks: PASS` |
| Block layer | `TESTED IN QEMU` | `[block] self-test 16 checks, 0 failures: PASS` |
| VFS | `TESTED IN QEMU` | `[vfs] self-test 40 checks, 0 failures: PASS` |
| Accounts | `TESTED IN QEMU` | `[users] self-test 20 checks, 0 failures: PASS` |
| Ring-3 user programs | `TESTED IN QEMU` | `[user] summary 15 checks, 0 failures: PASS` |
| User faults and malformed ELF rejection | `TESTED IN QEMU` | `[user] security summary 0 failures: PASS` |
| Process reaping | `TESTED IN QEMU` | `[user] cleanup 8 processes, 8 reaped, frames 115161 -> 115161 (delta 0)` |
| AHCI read/write through a GPT image | `TESTED IN QEMU` | `[ ahci ] sector 0 read 512 bytes | signature 0xaa55`; `[gpt]` header and entries CRC ok |
| NVMe read/write/flush with host-side readback | `TESTED IN QEMU` | `[nvme] self-test write/readback LBA 1: PASS`, `[test] LBA 1 pattern: PASS` |
| Bluetooth HCI transport against a test controller | `TESTED IN QEMU` | `[bt] self-test controller bring-up: PASS` |
| `init` supervision sequence through the kernel shell | `TESTED IN QEMU` | `[init] child pid=2`, restart, `clean stop`, `supervisor alive` |
| 4-vCPU configuration | not run | documented as PASS, not reproduced here; `docs/BLOCKERS.md` records a scheduler queue panic on an earlier 4-vCPU run |
| Persistence across reboots (`test-persistence.sh`) | not run | 4 boots, 21 assertions per the script |
| Superblock recovery (`test-recovery.sh`) | not run | 3 boots, 7 assertions |
| Installer (`test-installer.sh`) | not run | 16 checks |

**Assertion count, resolved.** `scripts/test.sh` contains exactly 192 `expect "…"` assertions plus one `expect_absent "FAIL"`, which is 193 checks. The README, `docs/STATUS.md` and `docs/TESTING_GUIDE` say 193 and are correct; `docs/TESTING_GUIDE.md:47` also says "192 fixed promises", which is the count of positive assertions only. `docs/BLOCKERS.md` (157) and `docs/NIGHT_RUN.md` (156) are stale.

**How the suite can and cannot mislead.** It greps a captured serial log, so it proves the guest printed a string, not that the subsystem is correct end-to-end. Two assertions are weak: `expect "PASS"` appears twice and will match any line containing `PASS`. `expect_absent "FAIL"` is one global check over the whole log, not per subsystem. The QEMU exit status is only printed, never asserted (`scripts/test.sh` treats 124 as expected). None of this invalidates the pass — 191 of 193 assertions are specific strings — but the suite is a smoke test, not a correctness proof.

---

## 4. What is tested on physical hardware

Nothing. `TESTED ON HARDWARE` would apply to zero items.

- The README says so itself: "Verified in QEMU/OVMF only; no physical hardware tested."
- `docs/PROJECT_STATUS.md`, `docs/KNOWN_LIMITATIONS.md`, `docs/BAREMETAL.md` and `docs/HARDWARE_SUPPORT.md` all state that no physical machine was used.
- The raw GPT/FAT32 image and the installer exist and are tested only by booting them in OVMF.
- Consequence: everything that depends on real firmware, a real AHCI/NVMe controller, a real display, real PS/2 or a real Bluetooth controller is unverified. See the AHCI defect in §7 — it is exactly the class of bug QEMU hides.

---

## 5. Partial features, and exactly where they stop

| Feature | Label | Where it stops |
| --- | --- | --- |
| Scheduler | `PARTIAL` | Per-CPU queues work; user threads are pinned at spawn (`kernel/src/user.rs:272`), there is no periodic balancing, no aging, and a full queue silently drops the thread (`kernel/src/sched.rs:34`) |
| Blocking | `PARTIAL` | Only `sleep_ms` blocks. `wait` busy-idles with a 5 s timeout; `read` cannot block; there is no wait queue |
| Process model | `PARTIAL` | One thread per process, 16 slots, no `fork`/`exec`, no orphan reaper; a `wait` frees the slot while the thread object is still alive |
| File descriptors | `PARTIAL` | fds 0..2 are a bitmask; 1 and 2 both mean "serial"; `close` is irreversible |
| Storage | `PARTIAL` | Sector layer, legacy fixed record store (16 files × 4096 B, 64 directories) and AngelFS version 2 in `libs/angelfs` (620 inodes, 32 chained directory blocks, 256 KiB files, offline checker); AHCI-only write path for the store and volume; NVMe has a block layer but no partition or store use |
| Crash consistency | `PARTIAL` | One backup sector per table; a torn record write outside the superblock loses the tree and resets to defaults |
| GPT | `PARTIAL` | Primary header only; the backup header is parsed but never used |
| AHCI | `PARTIAL` | One port, one command at a time, polling, no capacity read, no NCQ, no error recovery, no reset |
| NVMe | `PARTIAL` | One namespace, one queue pair, 4 KiB DMA page, polling, no MSI-X, no hotplug |
| Userland | `PARTIAL` | 30 images, but only `ps` is a real utility; `init` and `ush` are prototypes; no file I/O |
| Shell | `PARTIAL` | 50 commands in ring 0, no quoting, no pipes, no redirection, history in RAM only, command-name completion only |
| Accounts | `PARTIAL` | Persisted uid/gid and homes; password tag is a prototype hash; no login session; rights are shell policy |
| ELF | `PARTIAL` | `ET_EXEC` only, no relocations, no TLS, no interpreter |
| Graphics | `PARTIAL` | Boot banner and text console; no compositor, no modesetting, no mouse |
| Input | `PARTIAL` | PS/2 polling and serial; no USB HID, no mouse |
| Bluetooth | `PARTIAL` | HCI transport against a test double; no radio, no host stack |
| SMEP/SMAP | `PARTIAL` | Active and used around copies; no fault-recovery path, so a deliberate violation is fatal by design |
| Documentation | `PARTIAL` | 34 of 36 documents in `docs/` are in German, all dated 2026-11-19/20, three weeks older than the code; several contradict each other (§8) |

---

## 6. Planned but absent

All `PLANNED` or `ABSENT` as marked; no code exists for any of them.

| Item | Label | Source of the plan |
| --- | --- | --- |
| AngelFS: checksummed copy-on-write, extents, allocation bitmap, atomic root switch, offline fsck | `PLANNED` | `docs/FILESYSTEM_DESIGN.md`, `docs/adr/0007` |
| EEVDF scheduler, three classes, tickless | `PLANNED` | `docs/adr/0006` |
| Loader work stealing for user threads, periodic load balance | `PLANNED` | `docs/ROADMAP.md` (T16 open) |
| Threads per process, join, shared memory | `PLANNED` | `docs/ROADMAP.md` (T19) |
| Dynamic ELF, shared libraries, PLT | `PLANNED` | `docs/ROADMAP.md` (T19), `docs/ELF_LOADER.md` |
| IPC: pipes, shared memory, message queues, sockets | `PLANNED` | `docs/ROADMAP.md` (T19) |
| Networking: NIC, Ethernet, ARP, IPv4, ICMP, UDP, TCP, sockets, DHCP, DNS | `PLANNED` | `docs/ROADMAP.md` (T18), `docs/NETWORK_ARCHITECTURE.md` |
| USB host stack and HID | `PLANNED` | `docs/PORT_MANAGER.md` |
| GPU driver, modesetting, EDID/DDC, HDMI/DP hotplug | `PLANNED` | `docs/GRAPHICS_ARCHITECTURE.md` |
| Compositor and a user-space terminal | `PLANNED` | `docs/GRAPHICS_ARCHITECTURE.md` (M7) |
| Login/PAM, groups, capability system, setuid, encrypted store | `PLANNED` | `docs/SECURITY_MODEL.md`, `docs/USERS.md` |
| Physical hardware matrix | `PLANNED` | `docs/HARDWARE_SUPPORT.md` |
| Reproducible builds, CI, fuzzing, benchmarks | `PLANNED` | `docs/ROADMAP.md` (T20), `docs/PERFORMANCE_STRATEGY.md` |
| Real Bluetooth radio and host stack | `PLANNED` | `docs/adr/0023` |
| CPython, C++ standard library, Rust `std` in userland | `ABSENT` | `docs/BLOCKERS.md` (T15) |

---

## 7. Known bugs and technical blockers

Ordered by risk. Each entry names the file and line where I could pin it.

1. **AHCI writes the PRDT length field as 512.** `kernel/src/ahci.rs:249` and `kernel/src/ahci.rs:340` store `512` into command-header DW1, bits 15:0 of which are PRDTL, the number of PRDT entries. The comment at `kernel/src/ahci.rs:333` says "PRDTL remains one entry" and exactly one entry is built. QEMU moves 512 bytes and stops, so the suite passes; a controller that prefetches descriptors may read past the command table and DMA from arbitrary physical addresses. Highest-risk defect in the tree, invisible in emulation.
2. **User mappings collide with the identity map above 1 GiB RAM.** The identity map covers every physical frame (`kernel/src/paging.rs`), user mappings start at `0x4000_0000` (1 GiB, `kernel/src/paging.rs:49`), and `create_user_root` copies the kernel PDPT wholesale. With more than 1 GiB RAM, PDPT index 1 is already a 2 MiB leaf, `walk_in` returns `None`, no user segment can be mapped — and `destroy_user_root` frees that shared PD. The tests run `-m 512M` (`scripts/test.sh`), below the threshold. Not covered by any test.
3. **One global exception stack and one global interrupted-RSP slot for all CPUs.** `kernel/src/interrupts.rs:161-162`. Concurrent ring-3 faults on two CPUs overwrite each other's frames. Device IRQ gates have no IST at all.
4. **`static mut` state shared across CPUs without synchronisation.** `kernel/src/splash.rs` console (`static mut CONSOLE`), `kernel/src/input.rs:14-20` modifier state, `kernel/src/cpu.rs` `INFO` handed out as `&'static`, `kernel/src/profile.rs` `CURRENT`, and `kernel/src/store.rs:75` `static mut SUPER` guarded by two different locks (`STORE`, `FILE_STORE`). The store case can write one table's superblock into another table's sector if two commits overlap; today both paths run on the shell thread, so it is latent.
5. **Zombie list overflow leaks 64 KiB stacks and page tables.** `MAX_ZOMBIES = 32`, `kernel/src/sched.rs:933` ignores the push result; the address space is then never freed.
6. **`on_cpu` can stay set forever.** `kernel/src/sched.rs:707` stores the retired thread in a single slot cleared by the next tick; two switches inside one tick lose one, and a stealable kernel thread becomes permanently unstealable.
7. **No reaper for orphans.** Slots free only in `wait` (`kernel/src/process.rs:201-222`); 16 unwaited children exhaust the table. `wait` also frees the slot while the zombie thread still holds its index.
8. **Formal data race in the PCB.** `pid`, `parent`, `name` are plain fields written on spawn and read by `snapshot()` from another CPU (`kernel/src/process.rs:20-21,68,336`). Benign on x86 for aligned words, UB under the Rust memory model; a half-written name can be observed.
9. **No preemption point inside a syscall.** FMASK clears IF, so `SYS_WRITE` copies up to 1 MiB byte by byte into the UART with interrupts disabled; the timer on that CPU is blocked for the duration.
10. **Hardening is conditional on linker-symbol discovery.** NX, WP, SMEP and SMAP are enabled inside `if let Some(image) = kimage::discover()` (`kernel/src/paging.rs:141`). Inconsistent symbols silently boot with hardening off and only a log line.
11. **TSC calibration can hang the boot.** `kernel/src/bench.rs:46` waits for PIT ticks with no timeout and no message.
12. **PIRQ fallback programs the legacy PIC line as a GSI.** `kernel/src/irq.rs:853` uses `(raw & 0x0F)` for any chipset other than ICH9 instead of the MADT override.
13. **An AP not found in the MADT list gets CPU slot 0** (`kernel/src/smp.rs:722`), overwriting the BSP's per-CPU state.
14. **AHCI capacity is never read**, so `block::contains()` accepts every LBA (`kernel/src/block.rs:67-83`). The block layer's own out-of-range error is effectively NVMe-only.
15. **Persistence is wired to AHCI.** `kernel/src/store.rs` and `kernel/src/gpt.rs` pass `block::Device::Ahci` explicitly. An NVMe-only machine gets a RAM-only VFS and reports it as normal.
16. **`nvme write` destroys LBA 1** (`kernel/src/nvme.rs`), which is the GPT header of a GPT disk. Shell-only, but one keystroke from damaging a real disk.
17. **`remove_at` contains a dead branch** (`kernel/src/vfs.rs`, loop exits with `cursor == 0`, then tests `cursor == node`).
18. **Committed binary next to its source.** `kernel/src/ap_tramp.bin` (246 B, mode 755) sits beside `ap_tramp.S`; no build step regenerates it and nothing checks that they agree.
19. **Documentation is three weeks behind the code and contradicts itself.** All of `docs/STATUS.md`, `docs/STORAGE.md`, `docs/USERS.md`, `docs/BLOCKERS.md` and `TASK_QUEUE.md` are dated 2026-11-20. Conflicting numbers: assertion count 193/192/182/157/156/144/140/59; syscalls 15 vs "14"; NVMe writes "implemented" (`docs/STATUS.md:41`) vs "read-only" (`docs/KNOWN_LIMITATIONS.md:130`); file persistence "exists" (`docs/STORAGE.md`) vs "not persisted" (`docs/INSTALLER.md:164`); argv/envp "implemented" vs "absent" (`docs/ELF_LOADER.md:73`); PCI "7 devices/12 functions" vs "6/11"; bit-reproducible vs not; M2 "accepted" while the M2 gate asks for 10 000 context switches/s and the evidence is 83 switches.
20. **Language split.** 34 of 36 documents in `docs/` are German, including the three contracts future work must keep: syscall ABI, scheduler model and on-disk store layout. The README and `docs/BAREMETAL.md` are English.

---

## 8. Missing tests

| Gap | Why it matters | Cheapest fix |
| --- | --- | --- |
| No host unit tests at all (`#[test]` count in `kernel/src`: 0) | Parsers (GPT, ELF, BootInfo, ACPI), allocator and CRC code are only exercised through a full boot | A `#[cfg(test)]` crate header for pure functions, `cargo test` on the host |
| No test above 512 MiB RAM | Hides the 1 GiB user-window defect (§7.2) | Add a suite variant with `-m 2G` |
| No 4-vCPU run after the persistence changes | `docs/STATUS.md:218` admits it; an earlier run hit a scheduler queue panic | Re-run `ANGEL_TEST_CPUS=4` in CI |
| No torn-write, damaged-record-area or damaged-GPT-primary test | Crash consistency is the weakest storage claim | Damage the record area from the host, as `test-recovery.sh` does for the superblock |
| No two-disk, NVMe-only-persistence, or second-namespace test | Storage is AHCI-wired | Boot with NVMe only and assert the degraded mode |
| No concurrency test for the store (two commits) | `static mut SUPER` under two locks | Drive `write` and `useradd` from two threads |
| No test that AHCI PRDTL is correct | The one defect that only real hardware or a strict emulator model would show | Assert DW1 == 1 in a unit test on the command builder |
| No deliberate SMEP/SMAP or guard-violation recovery test | Faults are fatal by ADR; the hardening claim rests on the boot log | A `user secfault` case with a defined exit status |
| No PS/2 or framebuffer assertion | Keyboard and text console are only manually observed | Feed scan codes through the i8042 model, compare framebuffer checksums |
| No performance regression gate | Numbers in `docs/PERFORMANCE_STRATEGY.md` are single shots | Store `sched bench` medians and fail on >10 % drift |
| No fuzzing of ELF, GPT or the store CRC paths | Malformed input is attacker-controlled | A host-side fuzz target on the parsers |

---

## 9. Architecture problems visible in the code

1. **The interactive shell is a kernel thread in ring 0** (`kernel/src/sched.rs`, `kernel/src/shell.rs`). Every VFS and account operation runs with full privilege, so the user/kernel boundary protects nothing that the shell uses. It also makes the shell the only real user of the filesystem.
2. **Executables are kernel `include_bytes!` data** (`kernel/src/elf.rs`). Nothing can be installed, updated or run from disk; `spawn` is name lookup into a table. Every userland package is blocked behind this.
3. **No file descriptor layer anywhere.** The process holds a 3-bit mask; the VFS is path-based and called from ring 0. Adding pipes, redirection or coreutils requires an fd table first.
4. **Fixed-size tables everywhere**: 16 processes, 32 run-queue entries, 32 zombies, 32 sleepers, 128 PCI functions, 30 embedded images, the VFS 1024-node/620-file table and the legacy 64-directory/16-file/8-account tables. Each one is a ceiling; most overflow paths return an error, but several still drop work silently.
5. **Blocking is a special case, not a primitive.** One 32-entry global sleep list scanned by every CPU on every tick, no wait queues. `wait`, `read` and any future IPC cannot block properly.
6. **The store format is a set of fixed record tables, not a filesystem.** `docs/FILESYSTEM_DESIGN.md` designs AngelFS around it, but the current layout (superblock + records + 16 content slots on one partition, AHCI-only) constrains every later step. Retrofitting extents/journal means a format break.
7. **Configuration is in the code, not in data.** Profile (tick rate), account defaults, device choice and image table are compile-time; there is no kernel command line, no config file, no boot entry parsing.
8. **Two Rust worlds.** The kernel is `x86_64-unknown-none`; user Rust images are built with `--emit=obj` for `x86_64-unknown-linux-gnu` (`scripts/build-user.sh`). That is a host-dependent path with no dedicated user target.
9. **Unsynchronised `static mut` is the default idiom** in `paging`, `acpi`, `apic`, `memmap`, `splash`, `input`, `store`, `cpu`, `profile`. 758 `unsafe` tokens across `kernel/src`. The `docs/UNSAFE_AUDIT.md` inventory does not cover the SMP cases above.
10. **Error handling is `u64::MAX` and strings.** Syscalls return `-1` for every failure; the shell prints prose. There is no errno, no structured error type across the boundary.
11. **No observability beyond the serial console.** No tracing, no counters exposed to userland, no crash dump, no symbol table in the image (crash addresses are resolved through the map file).
12. **Build inputs are implicit.** `cargo build` depends on generated `build/` artefacts, Pillow, a CWD-relative linker script (`-Tkernel/kernel.ld`) and a specific QEMU/OVMF pair. A clean-machine build is not a one-liner.

---

## 10. Dependencies between work packages

```
toolchain pin + reproducible build  ──► CI (build + suite)  ──► everything else
        │
        ├─► AHCI PRDTL / capacity fix ─┐
        │                              ├─► storage crash consistency ─► AngelFS
        └─► per-CPU exception stacks   │            │
                                       │            ▼
fd table + file syscalls ◄─────────────┘      userland file coreutils
        │                                            │
        ├─► user-space shell (pipes, redirection, history, completion)
        │
        └─► wait queues / blocking read ──► scheduler balancing ──► threads per process ──► dynamic ELF/IPC
                                                                          │
                                                                          └─► networking ─► sockets ─► userland network tools
graphics/compositor ──► user-space terminal (needs input + framebuffer + a terminal fd)
hardware matrix, fuzzing, benchmarks ── last, they measure what the above built
```

Hard ordering constraints found in the code:

- File syscalls need the fd table; userland file utilities need file syscalls; a real shell needs both plus pipes.
- Pipes need a blocking primitive; blocking needs wait queues; wait queues are a scheduler change.
- AngelFS needs a multi-block, fd-based file layer; without it a CoW tree has nothing to store into.
- Networking needs interrupt-driven device I/O; the current block path is polling-only, so the IRQ path is a prerequisite, not a parallel track.
- Any RAM-size fix (user window) must precede any hardware matrix that boots machines with more than 1 GiB.

---

## 11. Priority order for the next phases

**Phase 0 — keep the ground truth true (days).**
Pin the toolchain so a clean clone builds (§2.1); regenerate `ap_tramp.bin` or delete it; make CI run build + `scripts/test.sh`; re-run 4 vCPUs; fix the assertion-count and NVMe-write contradictions in the docs. Nothing else should land before the suite is green in CI on a clean machine.

**Phase 1 — correctness and portability of what exists (1–2 weeks).**
AHCI PRDTL, AHCI capacity, per-CPU exception stacks, the `static mut` cluster in `store`/`input`/`splash`, zombie/`on_cpu` leaks, the 1 GiB user window, and a `-m 2G` test. These are the bugs that a physical machine would find first.

**Phase 2 — file descriptors and files (2–3 weeks).**
An fd table in the process, `open`/`read`/`write`/`close`/`seek`/`dup` syscalls, files larger than 4 KiB, then crash consistency (A/B record banks + CRC + recovery test). This unblocks everything in userland.

**Phase 3 — userland (2–3 weeks).**
Load executables from storage, then file coreutils, then a user-space shell with pipes, redirection, persistent history and completion, then a real login.

**Phase 4 — scheduler and blocking (2–3 weeks).**
Wait queues, blocking `read`/`wait`, unpinned user threads with periodic balancing, then threads per process.

**Phase 5 — runtime (2 weeks).**
`ET_DYN` with relocations, a shared library, IPC on top of the fd table.

**Phase 6 — storage v2 (2–3 weeks).**
AngelFS as designed: superblock A/B, extents, bitmap, checksums, atomic commit, offline fsck.

**Phase 7 — networking (3–4 weeks).**
IRQ-driven NIC, Ethernet/ARP, IPv4/ICMP/UDP, TCP, sockets, DHCP/DNS.

**Phase 8 — graphics and terminal (3 weeks).**
Compositor, modesetting, user-space terminal, mouse or USB HID.

**Phase 9 — production (continuous).**
Hardware matrix, fuzzing of ELF/GPT/store parsers, security audit against `docs/SECURITY_MODEL.md`, benchmark gate, reproducible builds.

Rationale for the order: the project's weakest claims are exactly the ones QEMU cannot check (hardware defects), and its weakest structure is the one that blocks all userland work (no fds, no exec from disk). Doing storage and userland before the scheduler keeps the dependency graph acyclic; doing networking before an IRQ-driven I/O path would produce a driver nobody can test.
