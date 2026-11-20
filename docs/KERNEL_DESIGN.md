# AngelOS! — Kernel Design

**Status:** M0 implementiert (Boot, Konsole, Memory Map, Frame-Allocator, GDT/TSS/IST,
IDT, Timer, Shell); aus M1 sind Buddy, Paging mit NX/W^X, ACPI-Discovery inklusive
FADT/HPET, der Slab-Heap und LAPIC/IOAPIC mit LAPIC-Timer implementiert. Aus
M4 sind GPT, ein AHCI-Einsektor-Schreibpfad sowie ein persistenter Verzeichnis-
und Account-Store auf `AngelData` vorhanden; die übrigen Teile sind entworfen.

## 1. Kernel-Modell

Modularer monolithischer Kernel. Alle Kernsubsysteme laufen im Ring 0 im selben
Adressraum; die Modularität ist eine **Code- und Vertragsgrenze**, keine
Isolationsgrenze. Begründung: Kernel-interne Nachrichten-IPC kostet Latenz und
Komplexität, ohne in dieser Stufe Sicherheit zu gewinnen. Isolation gegen Fehler
entsteht durch Paging/IOMMU und optionale User-Space-Treiber (später).

## 2. Modulmap (heute)

| Datei | Subsystem | Verantwortung |
| --- | --- | --- |
| `main.rs` | Kernel-Core | Bootpfad, Init-Reihenfolge, Panic |
| `uefi.rs` | ANGEL BOOT | UEFI-ABI: System/Boot Services, Memory Map, Handoff |
| `arch.rs` | ANGEL ARCH | GDT, TSS, IST, Kernel-Entry-Stack |
| `interrupts.rs` | Kernel-Core/IRQ | IDT, Exception-Entry, PIC/PIT-Bootstrap, Idle |
| `cpu.rs` | ANGEL HW (AHI) | CPUID-Erkennung, Topologie, Caches, Features |
| `memmap.rs` | ANGEL MEMORY | Map-Klassifikation, Bitmap-Boot-Allocator, Buddy |
| `paging.rs` | ANGEL MEMORY | 4-Level-Tabellen, eigenes CR3, NX/W^X, map/unmap/translate |
| `kimage.rs` | ANGEL IMAGE | Linker-Symbole und Segmentgrenzen für W^X im `x86_64-unknown-none`-Kernel |
| `image.rs` | ANGEL IMAGE | Legacy-PE-Scan nur für den nicht getesteten UEFI-Kernelpfad |
| `heap.rs` | ANGEL MEMORY | Slab-Allocator, `GlobalAlloc`, `Box`/`Vec`, Audit/Trim |
| `acpi.rs` | ANGEL HW | RSDP/XSDT/RSDT, MADT-Topologie, MCFG-ECAM, FADT, HPET |
| `apic.rs` | ANGEL IRQ | LAPIC/IOAPIC, MMIO, Timer-Kalibrierung, Clockquelle |
| `serial.rs` | ANGEL COM | UART-Treiber, `fmt`-Senke |
| `profile.rs` | ANGEL PERFORMANCE (APE) | Profile, Policies |
| `bench.rs` | ANGEL BENCH | Messungen |
| `shell.rs` | ANGEL SHELL | Kommando-Interpreter, Line-Editor |
| `gpt.rs` | ANGEL STORAGE | GPT-Parser, Partitionssuche per Name, CRC32 |
| `ahci.rs` | ANGEL STORAGE | Ein-Sektor-Lese-/Schreibpfad und Flush |
| `store.rs` | ANGEL STORAGE | persistenter Verzeichnis- und Account-Store auf `AngelData` |
| `vfs.rs` | ANGEL VFS | Verzeichnisbaum, Pfadauflösung, Rechte, `mkdir`/`rmdir`, Persistenz |
| `users.rs` | ANGEL SECURITY | Konten, UID/GID, Homes, Passwort-Tag, Account-Persistenz |

## 3. Init-Reihenfolge

```
serial init                  (vor allem anderen: Diagnose)
system table + boot services validieren
CPUID-Erkennung
Memory Map einlesen
ExitBootServices
Frame-Allocator installieren (Bitmap -> Buddy)
Paging aufbauen und eigenes CR3 laden
ACPI-Tabellen parsen (MADT, MCFG, FADT, HPET)
GDT + TSS + IST laden
IDT installieren, PIC remappen, PIT starten, Interrupts frei
TSC gegen PIT kalibrieren
LAPIC/IOAPIC initialisieren, LAPIC-Timer kalibrieren (PIT-Fallback)
Kernel initialization successful.
Shell
```

Regeln: Diagnose vor Allocation; Allocation vor Interrupts; Interrupts vor
Zeitmessung; Zeitmessung vor Shell. Jeder Schritt hat einen Fehlerpfad, der auf der
Konsole endet — nie ein stiller Abbruch.

## 4. Logging und Diagnose

- `kprint!`/`kprintln!` sind die einzigen Ausgabeprimitiven (UART, kein Firmware-
  `ConOut`).
- Format: `[ komponente ] thema   wert`. Farben nur über ANSI, damit Logs auch ohne
  Terminal lesbar bleiben.
- Panic: Meldung + Halt. Kein Unwinding (`panic=abort`).
- Exception: vollständiger Frame (Vektor, Error, RIP, CS, RFLAGS, CR2, RSP) + Halt.
- Ziel M1: Ringpuffer im Kernel, damit die letzten N Zeilen nach einem Crash
  ausgelesen werden können.

## 5. Synchronisation (M2)

- Spinlock mit Debug-Modus: Besitzer-CPU, Rekursionserkennung, `cli`-Disziplin.
- Per-CPU-Daten über GS-Basis; kein globaler Lock im Scheduler-Hotpath.
- IRQ-Sperren: `irqsave`-äquivalent (Flags speichern/wiederherstellen), keine
  verschachtelten `cli`-Annahmen.
- Später: TLB-Shootdown-IPIs, RCU-freie Varianten für frühe Pfade.

## 6. Kernel-Threads und Arbeitsteilung (M2)

- Threaded IRQs für lange Handler, Work-Queues für verzögerte Arbeit.
- Kein Daemon im Leerlauf: alle Kernel-Threads blockieren auf Ereignissen.
- Idle-Thread pro CPU (`hlt`), damit „Leerlauf" messbar null Last bedeutet.

## 7. User/Kernel-Grenze (M3)

- Syscall-Einstieg über MSR (`LSTAR`/`SFMASK`), eigener Trap-Frame, keine
  Linux-Syscall-Nummern.
- Argumente werden validiert (`copy_from_user`, Größenüberlauf, Handle-Prüfung).
- Fehler sind Fehlercodes, keine Panics; ein User-Fault beendet den Prozess.
- Rückkehr über `iretq` mit kontrolliertem Frame (gleiche Disziplin wie ADR-0003).

## 8. Safety-Invarianten

- `unsafe` nur an klar benannten Grenzen: Firmware-ABI, Port-I/O, Assembly,
  rohe Statics, volatile Gerätespeicher.
- Es gibt **keine** Nebenläufigkeit im Kernel bis M2 — bis dahin gilt: single-threaded
  BSP, Interrupts nur zwischen definierten Punkten. Der Heap maskiert Interrupts
  für die Dauer jeder Operation und stellt den IF-Zustand wieder her.
- Statische Puffer werden nie gleichzeitig als Stack und als Datenstruktur genutzt.
- Firmware-Zeiger sind nur vor `ExitBootServices` gültig; danach wird nichts aus
  UEFI-Strukturen gelesen.

## 9. Tests

- Boot-Test (193 Assertions, 2 vCPUs): Init-Reihenfolge, Handoff, GDT/TSS/IST,
  Exception, Timer, Shell, Bench, Paging inklusive NX/W^X, ACPI, Heap,
  SMP-Discovery, AP-Online, parallele AP-Arbeit, parallele Heap-Allokation,
  VFS-Persistenz und Account-Store.
- M1: Fault-Injection, Paging-/W^X-Tests, Heap-Selbsttest; Heap-Debug (Redzones) offen.
- M2: AP-Bring-up und SMP-Alloc/Free-Stress vorhanden; Lock-Debug, Threads,
  Preemption, IPIs und Langlauf offen.
