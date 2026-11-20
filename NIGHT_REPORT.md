# AngelOS! — NIGHT REPORT

**Datum:** 2026-11-19  
**Modus:** autonom, Prioritäten P0–P9 und offene T6/T7b-Slices  
**Ergebnis:** P0/P1/P3–P9 sowie BootInfo v1 inklusive Speicherkarten-Reparse
und Args/Env v1 abgeschlossen; vollständiger Loader-Split und per-CPU-TSS
waren zum damaligen Zeitpunkt offen. **Nachtrag 20.11.2026:** Beide sind
inzwischen implementiert. Der aktuelle Stand umfasst einen persistenten
Verzeichnis- und Account-Store auf `AngelData`, einen Installer mit getesteter
Zielplatte und **156 Assertions auf 2 vCPUs PASS**; maßgeblich sind `STATUS.md`
und `BLOCKERS.md`. Keine Hardware-Behauptung.

## Abgeschlossen

- **P0 Audit:** Repository, Build-/Testpfade, STATUS und offene Punkte geprüft.
- **P1 Splash:** GOP-Banner, invertierte Boot-Konsole, UART; `splash test`
  21/21 PASS.
- **P3 Heap:** Slot-Header, Redzones, Korruptionszähler, Leak-Ansicht;
  50 Checks inklusive absichtlicher Slab-/Large-Guard-Korruption.
- **P4 IOAPIC-Routing:** MADT-Typ-2-Overrides, ISA IRQ0 -> GSI 2, Vektor
  `0x50`, acht echte PIT-Zustellungen, danach wieder maskiert.
- **P5 Clockevent:** LAPIC-One-Shot ~10 ms auf Vektor `0x51`, HPET-Hauptzähler
  als unabhängige Zeitbasis; periodischer Scheduler-Tick wiederhergestellt.
  **Kein tickless Idle.**
- **BootInfo v1 (P2/T6-Slice):** versionierte `repr(C)`-Struktur, Capture vor
  `ExitBootServices`, Validierung danach, Übernahme von Framebuffer und RSDP;
  die Speicherkarte wird nach dem Handoff aus BootInfo neu klassifiziert und
  der Frame-Allocator darauf aufgebaut; `memory map re-parsed from handoff`,
  `bootinfo` meldet `validation: PASS`.
- **Args/Env v1 (T7b-Slice):** neuer Syscall `SYS_SPAWN_ARGS` (11), validierte
  argv-/envp-Kopien, Stack-ABI und Assembly-`_start`; `argspawn`/`args`
  beobachten `argc=3`, drei argv-Strings und `envp[0]=ANGEL=1`.
- **P6–P8:** Threads, Scheduler, SMP/IPIs/TLB-Shootdown waren bereits
  implementiert und bleiben in der Suite grün.
- **P9:** Status, Roadmap, Limits, Testing Guide, ADR-0020/0021/0022,
  `docs/INTERRUPTS.md`, `docs/BOOTINFO.md`, `docs/SYSCALL_ABI.md` und
  `docs/USER_RUNTIME.md` aktualisiert.

## Tatsächlich ausgeführt

| Prüfung | Ergebnis | Log |
| --- | --- | --- |
| `bash scripts/build.sh` (BootInfo + Map) | PASS, warning-free | `build/night-p2-map-build.log` |
| BootInfo + Map, 2 vCPUs | **91/91 Assertions PASS** | `build/night-p2-map-test2.log` |
| BootInfo + Map, 4 vCPUs | **91/91 Assertions PASS** | `build/night-p2-map-test4.log` |
| QEMU/q35 `bootinfo` | v1, Map-Reparse, Framebuffer/RSDP, `validation: PASS` | `build/serial-clean.log` |
| QEMU/q35 `argspawn` | `args: argc=3 … env[0]=ANGEL=1: PASS`, `argspawn PASS` | `build/serial-clean.log` |

Alle Läufe sind QEMU/OVMF; physische Hardware wurde nicht getestet.

## Artefakte

- Kernel: **4 427 264 Byte**,
  SHA-256 `a6547c5bb4f3d7195658fb26af0a5379153e708a6f16c8dfdcdf8bf5153d951d`.
- Rohabbild: 96 MiB, SHA-256
  `e7e699acbac47a3d39ed53e547818666f533e1f1f0e4092b5422bdece737ac19`.
- User-Images: **23** ELF-Dateien.
- Neue Doku: `docs/BOOTINFO.md`, ADR-0022; aktualisiert:
  `SYSCALL_ABI.md`, `USER_RUNTIME.md`, `PROCESS_ARCHITECTURE.md`,
  `STATUS.md`, `ROADMAP.md`, `KNOWN_LIMITATIONS.md`, `TESTING_GUIDE.md`,
  `TASK_QUEUE.md`, `NIGHT_RUN.md`, `BLOCKERS.md`.

## Blockiert / nicht behauptet

- **P2/T6 vollständiger Loader-Split (Nachtrag 20.11.):** inzwischen
  umgesetzt; eigenes UEFI-Loader-Binary, `x86_64-unknown-none`-Kernel-ELF,
  BootInfo-Handoff und Loader-Boot-Test sind vorhanden. Dieser Abschnitt ist
  der historische Stand vom 19.11.
- **T7b per-CPU-TSS/RSP0 (Nachtrag 20.11.):** inzwischen umgesetzt; BSP und
  APs installieren eigene GDT/TSS/RSP0/IST-Strukturen, `user smp` und
  `user parallel` laufen auf 2/4 vCPUs. Ein Dauerlast-Test bleibt offen.
- **Kein allgemeines Geräte-IRQ-Routing:** nur ISA IRQ0/GSI 2 ist getestet;
  kein Vektor-Allocator, MSI/MSI-X oder IRQ-Affinität.
- **Kein tickless Idle:** der Scheduler braucht periodische Ticks; der
  One-Shot-Test ist eine Primitive, kein Tickless-Betrieb.
- **HPET** ist Zeitbasis für die One-Shot-Messung, nicht Clockevent-Quelle.
- **Kein SMEP/SMAP-Fault-Recovery-Test:** Faults sind nach ADR-0003 fatal.
- **`cargo fmt --check`:** nicht ausführbar, weil rustfmt fehlt.
- **Keine Hardware-Verifikation:** QEMU/OVMF ist kein Hardwarebeweis.
