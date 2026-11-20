# AngelOS! — TASK QUEUE

Status values: `TODO`, `IN_PROGRESS`, `DONE`, `BLOCKED`.

## Prioritäten-Abgleich (20. November 2026)

| Priorität | Aufgabe | Status | Evidenz / Grund |
| --- | --- | --- | --- |
| P0 | Repository-, Status-, Build-/Test- und TODO-Audit | DONE | `STATUS.md`, `NIGHT_RUN.md`, `scripts/test.sh`; Ist-Zustand geprüft |
| P1 | Boot-Splashscreen (GOP, Banner, Boot-Konsole, UART) | DONE | `splash test` 21/21; `BOOT_SPLASH.md`; QEMU/OVMF |
| P2 | M1 BootInfo und Loader-Trennung | DONE | Eigenes UEFI-Loader-Binary `boot/angel-boot`, `BootInfo` v2 in `libs/angel-bootinfo`, Kernel als separates `x86_64-unknown-none`-ELF bei `0x0400_0000`, das der Loader aus `\EFI\BOOT\KERNEL.ELF` liest; QEMU/OVMF bootet über den Loader, `bootinfo` PASS |
| P3 | M1 Heap-Härtung (Redzones, Audit, Negative Tests) | DONE | 50 Checks inklusive absichtlicher Slab-/Large-Korruption; 106 Assertions grün |
| P4 | M1 IOAPIC-/GSI-Routing | DONE | MADT-Overrides; `apic route`: ISA IRQ0 -> GSI 2 -> Vektor 0x50, 8 echte PIT-Zustellungen |
| P5 | M1 One-Shot-Clockevent / HPET-Zeitbasis | DONE | `apic oneshot`: ~10 ms, Vektor 0x51, HPET 9992 us; periodischer Tick wiederhergestellt; kein Tickless |
| P6 | M2 Thread-Grundlagen | DONE | Kernel-Threads, Kontextwechsel, Start/Ende; `sched test` |
| P7 | M2 Scheduler | DONE | Run-Queues, Prioritäten, Präemption; `sched test`/`bench` |
| P8 | M2 SMP/IPIs/TLB-Shootdown | DONE | 2/4 vCPUs; `smp test`, `ipi`, `alloc`; QEMU/OVMF |
| P9 | Dokumentation und Qualität | DONE | STATUS/ROADMAP/ADRs/Limits; damalige Suite 144/144 mit 2 und 4 vCPUs, aktueller Stand 193 Assertions auf 2 vCPUs |
| P10 | Bootfähiger UEFI-Installer mit GPT/FAT32, `AngelData` und Readback | DONE | `boot/angel-installer`, `scripts/make-installer.sh`, `scripts/test-installer.sh` 16/16 PASS: Boot-Medium abgelehnt, 128-MiB-Ziel installiert, GPT/FAT32/Loader/`KERNEL.ELF` und `AngelData` verifiziert, Zielplatte ohne Installer bis zur Shell und über einen zweiten Boot mit persistentem `mkdir` und `useradd` gebootet; QEMU/OVMF, keine Hardware |

## Bestehende Task-Historie

| ID | Task | Gate / evidence | Status |
| --- | --- | --- | --- |
| T1 | Repository, status, roadmap, limitations and ADR audit | Source and docs inspected; no unverified claim added | DONE |
| T2 | M4.1 PCIe/ECAM enumeration, BAR summary, MSI/MSI-X capability discovery, `pci` shell command | Builds warning-free; QEMU/OVMF shows 6 devices/11 functions; `00:1f.2` SATA with MSI; 2 and 4 vCPU tests PASS | DONE |
| T3 | M4.2 storage prerequisite: initial AHCI sector path | Real QEMU AHCI device; `READ DMA EXT` LBA 0 returns 512 bytes, `PRDBC=512`, signature `0xAA55`; the later T17 slice added `WRITE DMA EXT`/`FLUSH CACHE EXT` | DONE — historische Lesestufe, durch T17 erweitert |
| T4 | M4.3 GPT parser and partition listing over the T3 block path | Real 96-MiB GPT image; protective MBR, header CRC and entry CRC valid; `ESP` listed as EFI system; shell + boot log tested | DONE |
| T5 | M1.1 heap redzone/leak tracking | 8-byte slot header + guard bytes, 16-byte large guard, corruption counter; 50-check self-test detects deliberate slab/large corruption; live-block view; 106 assertions PASS on 2/4 vCPUs | DONE |
| T6 | M1.2 BootInfo / loader split | Eigenes UEFI-Loader-Binary (`boot/angel-boot`) liest `\EFI\BOOT\KERNEL.ELF` über das UEFI-Dateisystem, lädt das separat gebaute `x86_64-unknown-none`-Kernel-ELF nach `0x0400_0000`, kopiert PT_LOAD/BSS, übergibt `BootInfo` v2 inkl. `kernel_entry` in RDI, ruft `ExitBootServices` und springt auf den ELF-Entry; Boot-Test prüft die separate Datei, Framebuffer/RSDP/Map-Reparse und `bootinfo` PASS | DONE — QEMU/OVMF, keine physische Hardware |
| T7a | M3 hardening: SMEP/SMAP on BSP/AP, `stac/clac` around validated user copies | CPUID-gated; boot log `CR4.SMEP=yes CR4.SMAP=yes`; `user test/security/ush` PASS; 106 assertions on 2/4 vCPUs | DONE |
| T7b | M3 hardening rest: per-CPU TSS/RSP0, user args/env | Args/env v1 plus per-CPU GDT/TSS/RSP0/IST; `user smp` on AP 1; `user parallel` peak 2/2 and 4/4; `fly` + `passwd` manager (lock/unlock/status); damals 140/140 on 2/4 vCPUs (T7d: 144/144) | DONE — per-CPU architecture; kernel-pool work stealing added, user migration still open |
| T8 | M5/M6/M7/M8 milestones | Storage/filesystem first; network, full terminal and hardware benchmark matrix remain out of scope for a single run | BLOCKED (dependency: T4+ and hardware) |
| T9 | Priority 4: IOAPIC/GSI routing | MADT type-2 overrides parsed; ISA IRQ0 -> GSI 2 -> vector 0x50; 8 real PIT deliveries observed in QEMU/q35; redirection re-masked | DONE |
| T10 | Priority 5: one-shot clockevent with HPET timebase | LAPIC one-shot ~10 ms on vector 0x51; TSC and HPET counter observed; periodic scheduler timer restored; no tickless claim | DONE |
| T11 | Bluetooth: HCI over UART (H4), controller bring-up, shell command | COM2 0x2F8, H4, Reset/Local Version/BD_ADDR/Buffer Size/Event Mask; test controller via QEMU COM2; 106/106 assertions on 2/4 vCPUs; **no radio/pairing/host stack** | BLOCKED — transport slice tested; radio and host stack need hardware |
| T12 | Port-/Geräte-Manager für Network, Bluetooth, Disk, USB, Display, HDMI/DP | `manager` plus Unterbefehle; PCI/AHCI/HCI/GOP-Inventar, Treibergrenzen; 6 neue Assertions, 106/106 auf 2/4 vCPUs | BLOCKED — Inventar DONE; Network/USB/HDMI/DP-Treiber fehlen |
| T13 | NVMe LBA/Block path | PCI 01/08/02, BAR0-MMIO, Reset, Admin-Queue, Identify Controller/Namespace, Set Features, I/O CQ/SQ, Read LBA 0; QEMU-NVMe-Testplatte; 512-Byte-Write/Flush/Readback über `nvme write`, `block test`/`block queue` | DONE — synchroner Block-Layer, eine Queue, 512-Byte-LBAs |
| T14 | Linux-like User-Manager: root, Homes, UID/GID, `su`/`sudo` | Persistente Konten (`AngelUSR`) mit root/angel, `useradd`/`userdel`/`passwd`, maskierter Eingabe, UID/GID in Prozess + Syscalls 12/13, Ring-3 `id`; echte persistente VFS-Homes; Reboot-Test grün | DONE — Passwort-Tag ist Prototyp, keine Dateiinhalte |
| T7c | Geräte-IRQ-Routing über PCI-INTx/IOAPIC | Root-Bus-INTx-Swizzle, ICH9-PIRQ A–D -> GSI 16–19, initial 32 Vektoren 0x60–0x7F, Handler-Registry; `irq info`, `irq test` mit echtem AHCI-IOC-Interrupt; damals 143/143 auf 2/4 vCPUs (T7d: 144/144) | DONE — MSI/MSI-X, Shared-IRQs und Affinität offen |
| T7d | Vektor-Allocator | Bitmap für 159 Gerätevektoren 0x60–0xFE, niedrigster freier Vektor, Free/Reuse, Exhaustion-, Duplikat-, Invalid- und Double-Free-Test (`irq alloc`); 144/144 auf 2/4 vCPUs | DONE — ein Vektor pro Route, keine Shared-IRQs/MSI |
| T15 | Native Sprach-Runtimes: C++17, Rust `no_std`, Python-3-Subset | C++ ohne libstdc++, Rust mit eigenem `_start`, nativer Python-Subset-Interpreter (print/if/while/for); 27 User-Images, 9 neue Assertions; Sprach-Slice 138/138, damalige Gesamtsuite 140/140 (T7d: 144/144) | DONE — kein CPython, keine stdlib/dynamischen Libraries |
| T21 | Bootfähiger UEFI-Installer | Eigene `x86_64-unknown-uefi`-App, Block-I/O-Enumeration, Schutz-MBR + primärer/Backup-GPT, 64-MiB-FAT32-ESP + `AngelData`, eingebetteter Loader und separates `KERNEL.ELF`, Readback von GPT/FAT-Verzeichnissen und jedem Payload-Byte; `install 0` wird als Boot-Medium abgelehnt; 16/16 PASS inklusive zweier Boots der Zielplatte, persistentem `mkdir` und persistentem `useradd` | DONE — QEMU/OVMF, nur 512-Byte-Blöcke, mindestens 128 MiB, kein Platten-Wipe/4K |

## Roadmap nach M3.5 (noch nicht implementiert)

| ID | Meilenstein | Status | Nächster Prüfstein |
| --- | --- | --- | --- |
| T16 | M3.5 Work-Stealing/Migration, Parallel-User-Stresstest | **PARTIAL / TESTED IN QEMU** | `sched steal` 8/8 done, 1 stolen, 73 attempts; offen: User-Thread-Migration, periodisches Load-Balancing und Dauerlast-Stresstest auf BSP/AP |
| T17 | M4 Storage Engine: AHCI/NVMe-Block-Layer, persistenter VFS-Verzeichnis-/Datei- und Account-Store | **PARTIAL / TESTED IN QEMU** | `mkdir`/`rmdir`, `write`/`cat`/`rm` (16 Dateien à 4096 Byte), `useradd`/`userdel`/`passwd` und Homes überleben Reboots; typisierte Blockfehler, DMA-Pool, 16-Sektor-Cache, `block test` 16/16, NVMe-Write/Flush, Backup-Superblock-Recovery; offen: prozessweite FDs, Mount/Unmount, AngelFS und Journaling/COW |
| T18 | M6 Networking: PCIe-NIC, Ethernet, ARP/IPv4/IPv6, UDP/TCP, Sockets | TODO | e1000 oder virtio-net mit nachweisbarem RX/TX und ARP |
| T22 | M5.1 User-Environment-Grundlage: `angel-init` (PID 1), Test-Service mit Restart/Clean-Exit, User-Space-`ps`, Syscall 14, blockierendes `SYS_SLEEP` | **PARTIAL / TESTED IN QEMU** | `scripts/test.sh` 193 Assertions (2 vCPUs PASS): Init-Sequenz, `ps` mit `init`/`service`; Shell bleibt trotz Supervisor bedienbar | Offen: User-Space-Datei-Coreutils, Pipes/Redirection, Scripting/History, Login/PAM, persistente Root-FS (M4) |
| T19 | M7 Advanced Runtime: Threads/Prozess, dynamischer ELF-Loader, Shared Libraries, IPC | TODO | Zwei Threads in einem Prozess, dann `ET_DYN`/PLT |
| T20 | M8 Production: Hardware-Matrix, SMP-Stress, Security-Härtung, Profiling, Reproducible Builds | TODO | Physische Hardware und reproduzierbarer Bit-Ident-Vergleich |

## Ordering rules

- T2 first; it is a read-only discovery layer and cannot corrupt storage.
- T3 only proceeds when the device can be identified from T2 and a real read is
  possible in QEMU. A fake/RAM block device is not acceptable evidence.
- Every parser gets malformed-input rejection tests before it is called usable.
- Bare-metal claims require physical hardware and are not made from QEMU.
- External crates remain forbidden in the kernel (ADR-0010).
- Do not claim tickless operation while the scheduler still needs periodic ticks.
- HCI transport tests are protocol tests against a test controller, not proof of
  Bluetooth radio, pairing, L2CAP/SDP/GATT or physical hardware.
- The `manager` output is an inventory and driver-boundary report, not proof of
  network, USB, HDMI or DisplayPort functionality.
- M5.1 (T22) is a user-environment foundation, not M5 acceptance: file
  coreutils, pipes/redirection and a persistent root filesystem remain M4/M5
  work. Do not mark M5 complete from the init/service/`ps` evidence alone.

## T5 acceptance notes

- Redzones must be checked on free/reallocation, with an explicit negative test
  that corrupts a guard and observes the failure.
- Leak accounting must report live allocations without hiding them.
- Existing 144 assertions must stay green on 2 and 4 vCPUs.
- M3.5 per-CPU architecture and kernel-pool work stealing are done; do not call
  user-thread migration, full load balancing or the M4–M8 roadmap items
  implemented without a dedicated test.
