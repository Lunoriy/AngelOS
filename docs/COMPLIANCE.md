# AngelOS! — Masterprompt-Compliance

Stand: AngelOS! 0.1.0 (M0 abgeschlossen, M1-Fundament mit offenen Resten,
M2 für QEMU/OVMF abgenommen, M3 Ring-3/Prozesse/Syscalls für QEMU/OVMF
abgenommen; M4 teilweise: persistente Verzeichnis-/Account-Metadaten, AHCI-
Schreibpfad und UEFI-Installer sind QEMU/OVMF-getestet, Dateien/AngelFS fehlen).
Dieses Dokument prüft
jeden Abschnitt des Masterprompts gegen den tatsächlichen Stand. Es ist bewusst
streng: „geplant" ist kein Fortschritt, und „entworfen" ist keine Umsetzung.

Legende: **✅ erfüllt** · **◐ teilweise** · **○ entworfen, nicht implementiert** ·
**— nicht anwendbar in dieser Stufe**

| § | Forderung | Status | Evidenz | Offene Lücke |
| --- | --- | --- | --- | --- |
| 1 | Rolle: eigenständiger Systementwickler | ✅ | gesamte Codebasis, ADR-0001 | — |
| 2 | Projektidentität, Slogan, Standards | ✅ | Banner, README, MASTER_ARCHITECTURE §1 | — |
| 3 | Philosophie: Korrektheit, Sicherheit, Kontrolle, Ehrlichkeit | ◐ | Fault-Policy, Messpolitik, User-Faults statt Kernel-Halt, dokumentierte Grenzen | Keine vollständige Sicherheit (ASLR/Capabilities/IOMMU offen; SMEP/SMAP aktiv) |
| 4 | Rust `no_std`, Asm, LLVM/LLD, Cargo, UEFI, QEMU/OVMF, GDB, reproduzierbare Builds | ◐ | Toolchain gepinnt; **Build bit-reproduzierbar** (`/Brepro`, verifiziert); `scripts/debug.sh` | GDB-Workflow nicht ausgeführt (kein GDB installiert); CI fehlt |
| 5 | Zielhardware, Unterstützungsstufen 1–6, Kompatibilitätsmatrix | ✅ | HARDWARE_SUPPORT.md, `hw`-Kommando | Nur CPU wird erkannt; andere Zeilen sind ehrlich „nicht unterstützt" |
| 6 | Subsystemarchitektur mit Verantwortlichkeiten | ✅ | MASTER_ARCHITECTURE §3.2/§3.4 | Implementierung erst ab M1/M2 |
| 7 | ANGEL HW (AHI): Erkennung, Fähigkeitsdatenbank, „erkannt ≠ nutzbar", adaptive Konfiguration | ◐ | CPUID, Caches, Topologie, Feature-Bits; ACPI (MADT, MCFG, FADT, HPET); LAPIC/IOAPIC initialisiert und MMIO-verifiziert; Profile als Datenmodell | Keine persistente Fähigkeitsdatenbank; ISA-IRQ0 und AHCI-INTx/IOAPIC getestet, Routing hinter PCI-Brücken und MSI/MSI-X offen; NVMe erkannt/getestet (LBA-0-Read, 512-Byte-Write/Flush/Readback); AHCI/NVMe-Block-Layer schreibfähig; GPU/Netz ohne Treiber |
| 8 | ANGEL PERFORMANCE (APE): Profile, Prioritäten, keine undokumentierten MSR-Eingriffe | ◐ | 5 Profile, Tickrate wirksam (LAPIC-Timer 250/1000 Hz, PIT-Fallback); Policy-Vektor als Daten | Policy-Felder werden noch nicht vom Scheduler/IRQ konsumiert; kein tickless Betrieb |
| 9 | Scheduler: Multicore, Latenz, Fairness, Cache/NUMA, P/E, keine unnötigen Migrationen | ◐ | Threads, Kontextwechsel, Per-CPU-Run-Queues, Prioritäten 0–3, Präemption, IPIs, per-CPU-TSS/GDT/IST, Kernel-Pool-Work-Stealing (`sched steal` PASS), `sched test/bench` mit 2/4 vCPUs PASS; SCHEDULER_DESIGN.md | Nur Kernel-Pool-Threads migrieren; Shell/User bleiben affin, kein periodisches Load-Balancing, keine Fairness-EEVDF, kein NUMA/P-E |
| 10 | Speicher: physisch/virtuell, Paging, Heap, Isolation, W^X, NUMA, Diagnose | ◐ | Buddy (100k Stress), 4-Level-Paging, NX/W^X (9 Checks), Slab-Heap (50 Checks, Redzones), SMP-Spinlocks, private PML4 pro Prozess, Guard-Page, mmap/munmap, `user cleanup` 0 Frame-Delta; ADR-0015 | Keine VMAs/NUMA/COW/Demand Paging; kein Leak-Report pro Aufrufer |
| 11 | Sicherheit: Capabilities, Isolation, ASLR, W^X, Secure Boot, IOMMU, Audit | ◐ | Ring 3, U/S, private Adressräume, NX/W^X, SMEP/SMAP, Syscall-Zeigerprüfung, Guard-Page, User-Fault nur Prozess; `kernelaccess`/`codewrite`/`isolation` PASS; SECURITY_MODEL.md, ADR-0014/0015/0019 | Kein ASLR/KASLR, keine Capabilities, kein IOMMU, kein Secure Boot/Audit, kein SMEP/SMAP-Fault-Recovery-Test |
| 12 | Dateisystem: VFS unabhängig, Crash-Konsistenz, Checksums, On-Disk-Format | ◐ | persistenter `ANGELDIR`/`ANGELFIL`/`ANGELUSR`-Store mit CRC32 und Backup-Superblöcken; Verzeichnisse, Dateien (16 × 4096 Byte) und Konten überleben Reboots; synchroner AHCI/NVMe-Block-Layer; FILESYSTEM_DESIGN.md, ADR-0007 | Kein AngelFS, kein Mount/Unmount, keine Journal-/A/B-Crash-Garantie, kein Rename/Extents |
| 13 | Netzwerk: Ethernet/IP/UDP/TCP, Sockets, Firewall, Offloads, Lasttests | ○ | NETWORK_ARCHITECTURE.md | Kein Stack vor M6 |
| 14 | Terminal-zentriert, Shell-Funktionen, Terminal, kein Desktop-Zwang | ◐ | Kernel-Shell mit Line-Editor/History/Completion; User-Shell `ush` läuft in Ring 3 und startet Prozesse | Kein Scripting, keine Aliases/Plugins/Pipes/Job-Control; kein grafisches Terminal/Compositor |
| 15 | GPU: Discovery, Framebuffer, Modesetting, Treiber, keine Scheinunterstützung | ◐ | BOOT_SPLASH.md, GRAPHICS_ARCHITECTURE.md | GOP-Banner (invertiert), Live-Framebuffer-Konsole, Bitmap-Font und PS/2-Eingabe; keine Laufzeitgrafik, kein Modesetting, kein GPU-Treiber |
| 16 | Systemverwaltung: Init, Services, Benutzer, Logging, Monitoring | ◐ | `angel-init` als PID 1, Service-Supervisor mit Fehlschlag/Restart/Clean-Exit, User-Space-`ps`, persistente root/angel- und `useradd`-Konten, Homes, `su`/`sudo`; M5.1-Test in QEMU | Kein Login/PAM, keine Datei-Coreutils/Pipes/Scripting, keine persistente Root-FS; M5 nicht abgenommen |
| 17 | Bench: Metadaten, Wiederholungen, Statistik, Vergleich, keine Erfindung | ◐ | `bench` mit Kernel/CPU/Profil/Methode, 3 Samples + Median | Kein Linux/FreeBSD-Vergleich, keine Bare-Metal-Messung (M8) |
| 18 | Repository-Struktur bewerten, keine leeren Crates, klare Verträge | ✅ | ADR-0002, MASTER_ARCHITECTURE §13/§3.4 | Crates entstehen erst mit echtem Konsumenten |
| 19 | 9-Stufen-Roadmap | ✅ | ROADMAP mit Stufen-Mapping | — |
| 20 | 15 Entwicklungsregeln (keine Fake-APIs, `unsafe`-Begründung, kleine Schritte, Tests) | ◐ | Keine Platzhalter, Fault-Tests, Boot-Test mit 193 Assertions (2 vCPUs PASS), `UNSAFE_AUDIT.md` | `unsafe`: Modul-Invarianten + kritische Blöcke inline dokumentiert; vollständige Inline-Abdeckung offen |
| 21 | 15 Pflichtdokumente + Status mit Stufen | ✅ | alle Dokumente vorhanden (siehe unten) | — |
| 22 | Arbeitsweise: prüfen → planen → implementieren → kompilieren → testen → dokumentieren | ✅ | Audit, Implementierung, Build, 193 Assertions (2 vCPUs PASS), Doku | — |
| 23 | Autonomes, kritisches Engineer-Verhalten | ✅ | Widersprüche aufgelöst, Fault-Recovery verworfen, Tickraten-Kritik | — |
| 24 | TASK 1–7 (Bewertung, Architektur, Repo, ADRs, Roadmap, Build-Infra, erster Boot) | ✅ | MASTER_ARCHITECTURE, ADR 0001–0010, ROADMAP, Skripte, Boot | GDB-Teil von TASK 6 unverifiziert |
| 25 | Langfristige Erfolgsdefinition | — | ROADMAP M8 | Kein Endzustand in dieser Stufe behauptbar |
| 26 | Erste Antwort mit sechs Punkten, dann Umsetzung | ✅ | vorherige Antwort + dieser Stand | — |

## 24 — TASK-Details

| Task | Stand |
| --- | --- |
| 1 Architekturbewertung | ✅ MASTER_ARCHITECTURE §1 (Risiken, Widersprüche, fehlende Komponenten) |
| 2 Finale Architektur | ✅ §3–§12 + Subsystemtabelle §3.4 |
| 3 Repository-Design | ✅ §13, ADR-0002 |
| 4 ADRs | ✅ 0001–0011 |
| 5 Roadmap | ✅ ROADMAP inkl. Mapping auf die 9 Masterstufen |
| 6 Build-Infrastruktur | ◐ Cargo/Target/Linker, QEMU/OVMF, Test-Harness, reproduzierbarer Build; GDB-Skript vorhanden, nicht ausgeführt; CI offen |
| 7 Erster bootfähiger Kernel | ✅ exakt geforderte Ausgabe: `AngelOS!`, `Built for Performance. Engineered for Control.`, `Kernel initialization successful.` — per Test geprüft |

## Dokumentationspflicht (§21)

| Dokument | Datei | Status |
| --- | --- | --- |
| Master-Architektur | `MASTER_ARCHITECTURE.md` | ✅ |
| Kernel-Design | `KERNEL_DESIGN.md` | ✅ |
| Speicherverwaltung | `MEMORY_MANAGEMENT.md` | ✅ |
| Scheduler | `SCHEDULER_DESIGN.md` | ✅ |
| Hardware-Unterstützung | `HARDWARE_SUPPORT.md` | ✅ |
| Treiberarchitektur | `DRIVER_ARCHITECTURE.md` | ✅ |
| Sicherheitsmodell | `SECURITY_MODEL.md` | ✅ |
| Dateisystem | `FILESYSTEM_DESIGN.md` | ✅ |
| Netzwerk | `NETWORK_ARCHITECTURE.md` | ✅ |
| Grafik | `GRAPHICS_ARCHITECTURE.md` | ✅ |
| Performance-Strategie | `PERFORMANCE_STRATEGY.md` | ✅ |
| Build | `BUILD_GUIDE.md` | ✅ |
| Testing | `TESTING_GUIDE.md` | ✅ |
| Roadmap | `ROADMAP.md` | ✅ |
| Bekannte Grenzen | `KNOWN_LIMITATIONS.md` | ✅ |
| Projektstatus | `STATUS.md` | ✅ |
| Querschnitt: Unsafe-Audit | `UNSAFE_AUDIT.md` | ✅ |

## Die drei größten ehrlichen Lücken

1. **Keine vollständige Sicherheit.** Ring-3-Isolation und die dokumentierten
   Fault-Tests funktionieren, aber SMEP/SMAP, ASLR/KASLR, Capabilities, IOMMU
   und Secure Boot fehlen. Wer das anders darstellt, beschreibt ein anderes
   System.
2. **Keine Hardware-Verifikation.** Alle Ergebnisse sind QEMU/OVMF. Bare-Metal-Boot
   ist nicht getestet, und QEMU-Zahlen sind keine Leistungsaussagen.
3. **Kein Vergleich mit Linux/FreeBSD.** Es gibt keine Grundlage für „schneller als";
   die Benchmarks messen ausschließlich den eigenen Kernel gegen sich selbst.

## Nächste Schritte, die diese Matrix schließen

- M3-Härtung: Threads pro Prozess, Argumente/Env, ASLR/KASLR; SMEP/SMAP und
  per-CPU-TSS/GDT/IST sind bereits umgesetzt → §3/§9/§10/§11.
- M1-Rest: Hardware-Bootzeit-Baseline,
  VMAs/tickless Clockevent → §4/§8/§10.
- M4: Storage/Dateisystem → §12.
- M8: Bare-Metal-Messreihen und Linux/FreeBSD-Vergleich → §17, §5.

