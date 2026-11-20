# AngelOS! — Master Architecture

Status: lebendes Dokument. Es beschreibt die **angestrebte** Architektur und markiert
an jeder Stelle, was davon heute gebaut und geprüft ist. Der aktuelle Stand steht in
[STATUS.md](STATUS.md), die Reihenfolge in [ROADMAP.md](ROADMAP.md).

**Stand November 2026:** M2 (SMP/Scheduler/IPIs) und M3 (Ring 3, private
Adressräume, Syscall-ABI, ELF64-Loader) sind für QEMU/OVMF umgesetzt; aus M4
sind GPT, AHCI-Einsektor-Schreibpfad sowie ein persistenter Verzeichnis- und
Account-Store auf `AngelData` vorhanden. M5.1 ergänzt einen echten
User-Space-Init/Supervisor (PID 1), einen Test-Service und `ps`; M5 ist ohne
Dateien/AngelFS, Pipes/Redirection und Datei-Coreutils noch nicht abgenommen.
AngelFS und der allgemeine Block-Layer fehlen weiterhin. Die folgenden Abschnitte nennen die Zielarchitektur und die
noch offenen Teile.
Siehe `PROCESS_ARCHITECTURE.md`, `SYSCALL_ABI.md`, `ELF_LOADER.md` und
`TEST_REPORT_M3.md`.

## 1. Technische Bewertung

### 1.1 Was die Spezifikation richtig macht

- **Eigene Kernel-Architektur** ist die einzige Variante, in der „maximale
  Kontrolle" eine technische Bedeutung hat. Ein Distribution-Build kann Latenz und
  Speicherverbrauch nur an den Rändern beeinflussen.
- **Terminal-zentriert statt Desktop** ist eine echte architektonische Entscheidung:
  sie entfernt Compositor-, Toolkit- und D-Bus-artige Abhängigkeiten aus dem
  Basissystem und macht die Grafikschicht optional.
- **Messen statt behaupten** ist die einzige Grundlage, auf der Performance-Aussagen
  überhaupt vergleichbar werden.
- **UEFI/ACPI/PCIe/NVMe/ELF als Standards** ist kein Widerspruch zur Eigenständigkeit,
  sondern die Voraussetzung dafür, auf realer Hardware zu starten.

### 1.2 Die größten Risiken

| Risiko | Bewertung | Konsequenz |
| --- | --- | --- |
| Gesamtumfang (Kernel + FS + Netz + GPU + Terminal + Toolchain) | 50–200 Personenjahre; ein „fertiges" System ist kein Einzelprojekt | Strikte Stufen mit messbaren Gates; jede Stufe ist für sich nützlich |
| Eigene NVMe-/Netz-/GPU-Treiber | NVMe und Ethernet sind mit Dokumentation machbar; **RTX-50-Treiber sind ohne Herstellerdokumentation nicht realistisch** | Grafik: Framebuffer → AMD (offene Doku) → NVIDIA nur über dokumentierte/reverse-engineerte Schnittstellen, klar als Langfristziel |
| Sicherheit „ohne Overhead" | Sicherheitsmaßnahmen kosten immer etwas (SMEP/SMAP, KASLR, IOMMU, Spectre-Mitigationen) | Bedrohungsmodell + Profile: Kosten werden gemessen, nicht wegdefiniert |
| Hybrid-CPUs (P/E-Cores) | Erkennung pro Kern, nicht pro Sockel; erfordert SMP-Bring-up | Wird erst mit M2 sinnvoll; BSP-only-Erkennung ist bewusst als „vorläufig" markiert |
| NUMA | SRAT/SLIT, Distanzen, lokale Allokatoren, Migration | Ab M1/M2 vorbereitet, ab M2 gemessen |
| Eigene Toolchain-Kette | Rust `no_std` + PE/COFF für UEFI + ELF für User-Space | Kernel-Image ist PE32+ (UEFI-Vorgabe), User-Binaries ELF64; Toolchain bleibt Standard-Rust |
| Benchmark-Vergleiche gegen Linux/FreeBSD | Nur auf identischer Bare-Metal-Hardware mit kontrollierten Frequenzen/Thermik sinnvoll | QEMU-Zahlen gelten nur für Regressionen, nie für Überlegenheitsaussagen |
| Frequenz-/Leistungssteuerung | MSR-/P-State-Eingriffe sind riskant und herstellerspezifisch | Nur dokumentierte Schnittstellen (ACPI CPPC, HWP), keine undokumentierten MSR-Schreibzugriffe |

### 1.3 Technische Widersprüche in der Spezifikation (und Auflösung)

1. **„Ultra Low Latency" über eine 1000-Hz-Tickrate.** Ein periodischer Tick erzeugt
   Jitter und kostet pro Sekunde 1000 Interrupts. Niedrige Latenz entsteht durch
   *tickless* Betrieb (LAPIC-One-Shot-Timer), Preemption-Punkte und kurze
   Interrupt-Pfade. Auflösung: Die Tickrate ist in Stage 2 ein Bootstrap-Regler; mit
   M2 wird sie durch einen Deadline-/One-Shot-Timer ersetzt (ADR-0005).
2. **8259-PIC und PIT als dauerhafte IRQ-Basis.** Multicore-IRQ-Steuerung,
   MSI/MSI-X und Affinität sind damit nicht möglich. Auflösung: Der LAPIC-Timer
   ersetzt den PIT als Clockquelle (PIT bleibt Fallback); Geräte-IRQs laufen
   weiter über den PIC. IOAPIC-Routing, MSI/MSI-X und Affinität folgen in M2.
3. **„Eigene GPU-Treiber für RTX 5090"** ist ohne Herstellerdokumentation kein
   planbares Ziel. Auflösung: Grafik wird in Stufen gebaut (Framebuffer, Modesetting,
   Komposition im User-Space, dann Herstellertreiber); NVIDIA bleibt explizit
   „nicht unterstützt", bis eine dokumentierte Grundlage existiert.
4. **Secure Boot + eigener Kernel.** Secure Boot verlangt eine signierte Kette und
   einen im Firmware-Keystore eingetragenen Schlüssel. Auflösung: Secure Boot wird
   als Distributions-/Betriebsthema behandelt (Signierung, Key Enrollment), nicht als
   Kernel-Feature; der Kernel *unterstützt* die Kette, ersetzt sie aber nicht.
5. **„Keine Hintergrunddienste" vs. Monitoring/Audit.** Auflösung: Metriken werden
   pull-basiert bereitgestellt (Shared-Memory-Ringe, `angel-bench`), Audit ist ein
   Ringpuffer im Kernel; es gibt keinen Standard-Daemon.
6. **POSIX-Kompatibilität.** Die Spezifikation will eine eigene Architektur, aber
   Anwendungen erwarten POSIX. Auflösung: eigener nativer ABI im Kernel; POSIX wird
   als **User-Space-Bibliothek** (libangel-posix) über den nativen ABI realisiert,
   nicht als Kernel-POSIX.
7. **Journaling-Filesystem ab Tag 1.** Journaling plus Checksums plus Recovery ist
   viel Komplexität vor dem ersten Nutzen. Auflösung: AngelFS startet als
   checksummiertes Copy-on-Write-Dateisystem mit atomarem Root-Switch (kein Journal);
   Crash-Konsistenz kommt aus dem CoW-Commit, nicht aus einem Log (ADR-0007).
8. **Fünf-Level-Paging.** Nur mit LA57 und nur wenn der Adressraum es braucht.
   Auflösung: 4-Level ist der Standard, 5-Level wird hinter einer Boot-Option
   aktiviert, wenn CPUID es meldet.

### 1.4 Fehlende Komponenten in der Spezifikation

Diese Punkte sind für ein real lauffähiges System notwendig und im Masterplan
ergänzt:

- **Boot-Info-Übergabe** vom Loader an den Kernel (Memory Map, ACPI RSDP, GOP-Modus,
  SMBIOS) statt „Kernel holt sich alles selbst aus UEFI".
- **ACPI-Parsing**: MADT (APIC-IDs), SRAT/SLIT (NUMA), DMAR (IOMMU), FADT (Power),
  HPET, MCFG (PCIe ECAM).
- **PCIe-Enumeration** (ECAM, BARs, Capabilities, MSI-X) als Voraussetzung für NVMe,
  Ethernet und GPU.
- **Synchronisation**: Spinlocks mit Debug-Checks, Per-CPU-Daten, TLB-Shootdown,
  RCU-freie Varianten für frühe Stufen.
- **Zeit**: Clocksource/Clockevent-Trennung, invariante TSC-Prüfung, HPET/PM-Timer
  als Fallback, NTP-fähige Wall-Clock über RTC.
- **User/Kernel-Grenze**: `copy_from_user`, Syscall-ABI-Versionierung, Fault-Handling,
  Signal-/Ausnahme-Weiterleitung.
- **Speicher-Objekte**: `mmap`-artige VMAs, COW, Guard Pages, Slab-Allocator,
  Allokator-Statistiken, OOM-Policy.
- **Crash-Diagnose**: Kernel-Log-Ringpuffer, Symboltabelle im Image, Crash-Dump auf
  persistenten Speicher.
- **Testbarkeit**: Boot-Test-Harness (vorhanden), Host-Unit-Tests für reine Logik,
  Fault-Injection, Langzeit-/Lasttests.
- **Reproduzierbarkeit**: gepinnte Toolchain, dokumentierte Linkerflags, deterministische
  Builds, CI.

## 2. Leitprinzipien (abgeleitet)

1. Jede Stufe ist bootfähig und getestet, bevor die nächste beginnt.
2. Keine Firmware-Abhängigkeit nach `ExitBootServices`.
3. Keine Allokation im Handoff-Fenster.
4. Kein Subsystem ohne definierten Besitzer und definierte Schnittstelle.
5. Keine Optimierung ohne Messung; keine Messung ohne dokumentierte Methodik.
6. Keine Sicherheitsfunktion als Attrappe: entweder durchgesetzt oder als „nicht
   implementiert" markiert.
7. Keine externen Abhängigkeiten im Kernel, solange eine eigene, kleine Implementierung
   wartbar ist (ADR-0010).
8. Kein Modul ohne Test: Boot-Test, Unit-Test oder beides.

## 3. Systemarchitektur

### 3.1 Schichten

```
+--------------------------------------------------------------+
| Userspace: angel-init, angel-shell, angel-terminal, Tools     |
+--------------------------------------------------------------+
| ANGEL ABI: Syscalls, Handle/Capability-Modell, Fehlercodes    |
+--------------------------------------------------------------+
| Services: VFS/AngelFS, NET, DRIVER/HAL, GPU-Schnittstelle      |
+--------------------------------------------------------------+
| Core: MEMORY, SCHED, PROCESS, IPC, TIME, SECURITY, ASYNC       |
+--------------------------------------------------------------+
| Arch: GDT/IDT/TSS, IST, APIC, Paging, Context, SMP, CPUID      |
+--------------------------------------------------------------+
| Boot: UEFI-Loader -> BootInfo -> ExitBootServices             |
+--------------------------------------------------------------+
| Hardware                                                      |
+--------------------------------------------------------------+
```

Regel: Abhängigkeiten zeigen ausschließlich nach unten. Kein Core-Modul ruft
Services; Services nutzen Core-APIs. Der Boot-Loader kennt den Kernel, der Kernel
kennt den Loader nicht (nur `BootInfo`).

### 3.2 Subsysteme und Verantwortlichkeiten

| Subsystem | Verantwortung | Nicht zuständig für |
| --- | --- | --- |
| ANGEL BOOT | UEFI-Image, BootInfo, Handoff, Image-Validierung | Kernel-Logik, Treiber |
| ANGEL ARCH | GDT/IDT/TSS, IST, Segment-/Kontextwechsel, CPUID, MSR-Zugriff, APIC, SMP-Start | Policy, Scheduling-Entscheidungen |
| Kernel-Core | Logging, Panic, frühe Init, Sperren, Zeitbasis | Geräte, Dateisysteme |
| ANGEL MEMORY | Frame-Allocator, Paging, Heap/Slab, VMAs, COW, NUMA-Zonen | Prozess-Policy, Dateisystem-Cache |
| ANGEL SCHED | Run-Queues, Klassen, Preemption, Lastverteilung, Affinität | Prozess-Erzeugung, IPC |
| ANGEL PROCESS | Prozesse/Threads, Adressräume, ELF-Loader, Lifecycle | Scheduling-Policy |
| ANGEL IPC | Endpunkte, Nachrichten, Shared Memory, Events | Netzwerkprotokolle |
| ANGEL IRQ | IDT-Vektoren, APIC/IOAPIC, MSI-X, Affinität, Statistik | Treiber-Policy |
| ANGEL DRIVER/HAL | Geräte-Registrierung, Ressourcen, Lifecycle, DMA-Mapping | konkrete Geräteprotokolle |
| ANGEL STORAGE | NVMe/AHCI, Block-Layer, Queues, DMA | Dateisystem-Semantik |
| ANGEL VFS | Pfade, Handles, Mounts, Metadaten, Rechte | On-Disk-Format |
| ANGEL FS | On-Disk-Format, Allokation, Checksums, Recovery | Pfad-Auflösung |
| ANGEL NET | Ethernet, IP, TCP/UDP, Sockets, Firewall | Anwendungsprotokolle |
| ANGEL SECURITY | Capabilities, W^X, ASLR, Audit, IOMMU-Policy | Kryptographie-Bibliothek |
| ANGEL ASYNC | Completion-Queues, Timer, Work-Queues | Treiber-spezifische I/O |
| ANGEL GPU | Geräte-Discovery, Speicher, Command-Submission, Modesetting | Komposition, UI |
| ANGEL RUNTIME | ELF-Laden, libangel, Startsequenz | Kernel-ABI |

### 3.3 Subsystem → Modul → Meilenstein

Diese Tabelle ist der verbindliche Vertrag, wo ein Subsystem heute lebt und wann es
zu einem eigenen Crate wird. Ein Crate entsteht nur mit echtem Konsumenten
(ADR-0002), nicht als leerer Platzhalter.

| Subsystem | Heute | Crate ab | Meilenstein |
| --- | --- | --- | --- |
| ANGEL BOOT | `kernel/src/uefi.rs` (Kernel ist UEFI-Anwendung) | `boot/angel-boot` + `libs/angel-abi` | M1 |
| ANGEL ARCH | `kernel/src/arch.rs`, `interrupts.rs` | `kernel/src/arch/` | M1/M2 |
| Kernel-Core | `kernel/src/main.rs` | `kernel/src/core/` | M1 |
| ANGEL MEMORY | `kernel/src/memmap.rs` | `kernel/src/memory/` | M1 |
| ANGEL IRQ | `kernel/src/interrupts.rs` | `kernel/src/irq/` | M1/M2 |
| ANGEL HW (AHI) | `kernel/src/cpu.rs` | `kernel/src/hw/` | M2 |
| ANGEL SCHED | — | `kernel/src/sched/` | M2 |
| ANGEL PROCESS | — | `kernel/src/process/` | M3 |
| ANGEL IPC | — | `kernel/src/ipc/` | M3 |
| ANGEL ABI | lokale Fehlercodes | `libs/angel-abi` | M1 |
| ANGEL DRIVER/HAL | UART in `serial.rs` | `kernel/src/driver/` | M4 |
| ANGEL STORAGE | — | `kernel/src/storage/` | M4 |
| ANGEL VFS | — | `fs/vfs/` | M4 |
| ANGEL FS (AngelFS) | — | `fs/angel-fs/` | M4 |
| ANGEL NET | — | `kernel/src/net/` + `user/` | M6 |
| ANGEL SECURITY | Entwurf | `kernel/src/security/` | M3 |
| ANGEL ASYNC | — | `kernel/src/async/` | M2/M4 |
| ANGEL GPU | — | `kernel/src/gpu/` | M7 |
| ANGEL RUNTIME | — | `user/libangel/` | M5 |
| ANGEL SHELL | `kernel/src/shell.rs` (Kernel-Kontext) | `user/angel-shell/` | M5 |

### 3.4 Kernel-Modell

Modularer monolithischer Kernel: alle Kernsubsysteme im Kernel-Adressraum, klare
interne Schnittstellen, keine Nachrichten-IPC für Kernel-interne Aufrufe. Begründung:
Der IPC-Overhead eines Microkernels ist mit dem Ziel „minimale Latenz" schwer zu
rechtfertigen; Treiber-Isolation wird stattdessen über IOMMU und (später) optionale
User-Space-Treiber für nicht-kritische Geräte erreicht.

## 4. Boot-Architektur

1. Firmware lädt `\EFI\BOOT\BOOTX64.EFI` (PE32+, UEFI-Anwendung).
2. Der UEFI-Loader `angel-boot` liest `\EFI\BOOT\KERNEL.ELF` über das
   UEFI-Dateisystem, lädt das ELF nach `0x0400_0000` und liest Memory Map,
   ACPI RSDP und GOP-Info. SMBIOS ist noch nicht übernommen.
3. Der Loader baut **`BootInfo` v2** (inkl. `kernel_entry`), ruft
   `ExitBootServices` mit Map-Key-Retry und springt auf den gemeldeten Entry.
4. Der Kernel erhält `BootInfo` als einzigen Übergabeparameter, kennt keine
   UEFI-Typen mehr und besitzt danach CPU, Speicher und Geräte.

Der Split ist implementiert und in QEMU/OVMF getestet; der Kernel ist auch mit
Unit-Tests ohne Firmware prüfbar.

## 5. Speicherarchitektur

- **Physisch:** Buddy-Allocator (Orders 0..10) mit Per-CPU-Magazinen; heute
  Bitmap-Allocator (ADR-0004).
- **Virtuell:** 4-Level-Paging, optional 5-Level; getrennte Kernel-/User-Adressräume;
  W^X für Kernel-Text und User-Mappings; NX als Standard.
- **Heap:** Slab-Allocator pro Größenklasse, mit Debug-Modus (Redzones, Double-Free-
  Erkennung).
- **Objekte:** VMAs mit Rechten, COW, Guard Pages, `mmap`/`munmap`-Äquivalente.
- **NUMA:** Zonen aus SRAT/SLIT, lokale Allokation, spätere Migration.
- **Diagnose:** Allokator-Statistiken, Leak-Erkennung, OOM-Policy.

**Umgesetzt (M2/M3):** Buddy, 4-Level-Paging mit eigenem CR3, Kernel-W^X,
private PML4 pro Prozess, User-Fenster mit U/S/NX, Guard-Page,
`mmap`/`munmap`, SMP-Spinlocks und interrupt-sicherer Frame-Lock. Offen:
VMAs, COW, Demand Paging, ASLR, NUMA, Redzones.

## 6. Scheduler- und Prozessarchitektur

- **Schedulable Entity:** Thread (Kernel- oder User-Thread), nicht Prozess.
- **Run-Queues:** pro CPU, kein globaler Scheduler-Lock im Hot Path.
- **Klassen:** Latenz (interaktiv, Echtzeit-nah), Durchsatz (compute), Hintergrund;
  innerhalb der fairen Klasse EEVDF-artige virtuelle Deadlines.
- **Preemption:** tickless, Deadline-Timer pro CPU, Preemption-Punkte im Kernel.
- **Platzierung:** Affinität, Cache-Topologie (L3-Sharing), NUMA-Distanz, Hybrid
  (P/E) erst nach SMP + Per-Core-CPUID.
- **Migration:** nur bei Lastungleichgewicht oder Affinitätsverletzung; standardmäßig
  „nicht migrieren" für latenzkritische Threads.
- **Prozess:** eigener Adressraum, Capability-Tabelle, Ressourcen-Limits, ELF64-Loader.

**Umgesetzt (M2/M3):** Kernel-/User-Threads, Per-CPU-Run-Queues, Prioritäten
0–3, Präemption, IPIs, Idle-Reaper, private PML4, Prozess-Tabelle, Exit/Wait,
ELF64-Loader. Kernel-Pool-Work-Stealing ist implementiert; offen: EEVDF,
User-Thread-Migration/volles Load-Balancing, NUMA, Capabilities, Threads pro
Prozess. Per-CPU-TSS/GDT/IST sind implementiert.

## 7. IRQ- und Zeitarchitektur

- **IRQ:** IOAPIC/MSI-X, Vektoren pro CPU, Threaded IRQs für lange Handler,
  Affinität und Koaleszenz als Profl-Parameter.
- **Zeit:** TSC als Clocksource (nur mit Invariant-TSC-Zertifikat), HPET/PM-Timer als
  Fallback, LAPIC-Timer als Clockevent; Wall-Clock über RTC + Korrektur.
- **Bootstrap:** PIC/PIT bleiben nur so lange, wie es keine APIC-Initialisierung gibt.

## 8. IPC, ABI und Sicherheit

- **Handles:** Prozesse erhalten indizierte Handles auf Kernel-Objekte; Rechte sind
  pro Handle (Capability), nicht global pro Benutzer.
- **IPC:** synchrone Nachrichten an Endpunkte, Shared-Memory-Objekte, Event-Queues;
  keine globalen Namen — Übergabe nur über Handles.
- **Syscall-ABI:** registerbasiert, versioniert, mit expliziten Größen/Fehlercodes;
  `copy_from_user` validiert jede Grenze.
- **Sicherheit:** W^X, NX, ASLR für User-Mappings, SMEP/SMAP sobald Paging aktiv ist,
  IOMMU für DMA, Audit-Ringpuffer, Secure-Boot-Kette (Signierung).
- **Grundsatz:** Keine Sicherheitszusage ohne Durchsetzungspunkt im Code und ohne
  Test, der die Durchsetzung zeigt.

**Umgesetzt (M3/M5.1):** Register-ABI (RAX/RDI/RSI/RDX/R10/R8/R9), 14 Syscalls
(inkl. `proc_list`),
User-Zeigerprüfung über die Prozess-PML4, U/S/NX/W^X, Guard Pages, Fault führt
nur zum Prozess-Exit. Offen: Capabilities, IPC, ASLR/KASLR, SMEP/SMAP, IOMMU,
Audit.

## 9. Dateisystem- und Speicherarchitektur

- **Block-Layer:** Queue-Paare, DMA-Mapping, Completion-Queues (ANGEL ASYNC).
- **VFS:** Pfad-Auflösung, Handles, Mounts, Rechteprüfung; unabhängig vom On-Disk-Format.
- **AngelFS:** checksummiertes Copy-on-Write, atomarer Root-Switch, keine Journale;
  Start als read-only + RAM-basiertes tmpfs-Äquivalent. **Heute:** ein kleiner
  `ANGELDIR`/`ANGELUSR`-Store auf `AngelData` persistiert Verzeichnis-Metadaten
  und Konten; Dateien und AngelFS fehlen.
- **Crash-Konsistenz:** durch Commit-Reihenfolge (Superblock zeigt auf konsistenten
  Baum), nicht durch Log-Replay. Der aktuelle Store hat CRC32 und Backup-Super-
  blöcke, aber noch keine Journal-/A/B-Transaktion.

## 10. Netzwerkarchitektur

- Zero-Copy-Ringe wo möglich, ein Queue-Paar pro CPU, MSI-X-Affinität.
- Offloads (Checksum, TSO, RSS) nur nach Verifikation der Hardware-Fähigkeiten und
  mit Fallback im Software-Pfad.
- Reihenfolge: Ethernet → ARP → IPv4 → UDP → TCP → IPv6 → Firewall/Sockets.

## 11. Grafik- und Terminalarchitektur

- **Kernel:** Framebuffer, Modesetting-Grundlagen, DMA/IRQ-Primitive; **keine**
  UI-Logik.
- **User-Space:** ANGEL COMPOSITOR + ANGEL TERMINAL als normale Prozesse; Terminal
  spricht ein Protokoll mit dem Compositor, nicht mit dem Kernel.
- **GPU:** Discovery → Framebuffer → 2D-Beschleunigung → Compute; NVIDIA erst mit
  belastbarer Dokumentationsgrundlage.
- **Fallback:** Ohne Grafik bleibt das System voll funktionsfähig (serielle Konsole).

## 12. Userspace-Architektur

- `angel-init` (PID 1), `angel-shell`, `angel-terminal`, Coreutils, `angel-bench`.
- Native ABI (`angel-abi`) + POSIX-Kompatibilitätsbibliothek als User-Space-Layer.
- Kein Paketmanager in der ersten User-Space-Stufe; reproduzierbare Images sind
  wichtiger als Bequemlichkeit.

## 13. Repository-Struktur (verbindlich, stufenweise)

```
angel-os/
├── Cargo.toml                 # Workspace
├── rust-toolchain.toml        # gepinnte Toolchain + UEFI-Target
├── .cargo/config.toml         # Default-Target, Code-Model
├── kernel/                    # angel-kernel (bin: angel.efi) — heute
│   └── src/
│       ├── main.rs            # Bootpfad
│       ├── arch.rs            # GDT/TSS/IST
│       ├── uefi.rs            # UEFI-ABI (nur Boot)
│       ├── serial.rs          # ANGEL COM
│       ├── cpu.rs             # ANGEL HW
│       ├── memmap.rs          # ANGEL MEMORY (Frame-Allocator)
│       ├── interrupts.rs      # Kernel-Core/IRQ
│       ├── profile.rs         # ANGEL PERFORMANCE
│       ├── bench.rs           # ANGEL BENCH
│       └── shell.rs           # ANGEL SHELL
├── libs/
│   ├── angel-abi/             # Syscall-Nummern, Fehlercodes
│   └── angel-bootinfo/       # gemeinsame BootInfo-/Screen-ABI
├── boot/angel-boot/           # UEFI-Loader, getrennt vom Kernel
├── user/                      # angel-init, angel-shell, angel-terminal (M3+)
├── fs/angel-fs/               # On-Disk-Format (M4)
├── tools/angel-bench/         # Host-Benchmark-Harness (M8)
├── tests/                     # Boot-, Unit-, Integrationstests
├── docs/                      # Architektur, Subsystem-Designs, ADRs, Status
└── scripts/                   # build, run, test, emulator-Bootstrap
```

**Regeln für Crates:**

1. Ein Crate entsteht erst, wenn es einen zweiten Konsumenten gibt (Boot-Loader,
   Userspace, Test-Harness) oder eine harte Isolationsgrenze gebraucht wird.
2. Keine leeren Platzhalter-Crates. Die 15-Kernel-Crate-Struktur aus der Spezifikation
   wird **nicht** vorab angelegt; sie entsteht durch echte Schnittstellen.
3. Abhängigkeitsrichtung: `kernel → angel-bootinfo`, `kernel → angel-abi`,
   `boot → angel-bootinfo`, `user → angel-abi`. Niemals `kernel → boot`,
   `kernel → user`, `kernel → fs`.
4. `angel-abi` bleibt dependency-frei und `no_std`.

## 14. Open Decisions (mit Entscheidungskriterium)

| Entscheidung | Kriterium |
| --- | --- |
| Buddy vs. SLUB-artiger Allocator zuerst | Messung von Fragmentierung/Allokationslatenz unter Last |
| EEVDF vs. eigener Deadline-Scheduler | P99-Latenz und Fairness unter Mischlast |
| AngelFS Blockgröße / Checksum-Verfahren | Crash-Test + Durchsatz auf NVMe |
| Terminal-Protokoll (eigenes vs. ANSI-kompatibel) | Aufwand für Kompatibilität vs. Funktionsumfang |
| POSIX-Kompatibilitätstiefe | Anteil wiederverwendbarer Software vs. ABI-Komplexität |
| User-Space-Treiber für Netz/GPU | Isolation vs. Latenz, gemessen |

## 15. Was bewusst nicht Teil der Architektur ist

- Keine übernommenen Fremd-ABIs (keine fremden Syscall-Nummern, keine fremde
  `/proc`-Semantik im nativen ABI).
- Keine klassische Desktop-Umgebung, kein D-Bus im Basissystem.
- Keine vorgetäuschten Hardware-Fähigkeiten: jedes „unterstützt" hat eine Stufe in
  [HARDWARE_SUPPORT.md](HARDWARE_SUPPORT.md).
- Keine undokumentierten MSR-/Frequenz-Eingriffe.
