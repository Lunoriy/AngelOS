# AngelOS! — Roadmap

Jeder Meilenstein hat ein **Gate**: Er gilt erst als abgeschlossen, wenn die
Abnahmekriterien auf der Zielhardware (oder klar benannt: nur in QEMU/OVMF) erfüllt
und im Status dokumentiert sind. Kein Meilenstein wird „teilweise fertig" genannt.

Aufwandsklassen: **S** (Tage), **M** (Wochen), **L** (1–3 Monate), **XL** (mehrere
Monate, risikobehaftet).

## Mapping auf die 9 Masterstufen

| Masterstufe | Inhalt | ANGEL-Meilenstein |
| --- | --- | --- |
| 1 | Bootfähige Foundation | **M0** (abgeschlossen) |
| 2 | Speicherverwaltung + Interrupts | **M1** |
| 3 | SMP + Scheduler | **M2** |
| 4 | User Mode + Syscalls | **M3** |
| 5 | Storage + Dateisystem | **M4** |
| 6 | Netzwerk | **M6** |
| 7 | Terminal + GUI | **M7** |
| 8 | GPU | **M7** (G0–G2), GPU-Treiber als eigenes Langfristziel |
| 9 | Optimierung, Bench, Kompatibilität | **M8** |

**Eingefügter Meilenstein:** **M5 (User Environment)** liegt zwischen Storage und
Netzwerk. Begründung: Eine Shell, die Dateien und Prozesse braucht, ist ohne
Dateisystem nicht benutzbar; Netzwerk ist für ein benutzbares Basissystem nicht
Voraussetzung. Die Reihenfolge folgt Nutzen, nicht der Nummerierung der Spezifikation.

---

## M0 — Bootbare Foundation (abgeschlossen)

**Ziel:** Ein eigener Kernel startet über UEFI, übernimmt die Maschine und bietet eine
interaktive Shell.

**Komponenten:** UEFI-Entry, ANGEL COM, ANGEL HW (CPUID), Memory Map, Frame-Allocator,
eigene GDT/TSS/IST, eigene IDT, PIC/PIT-Bootstrap, TSC-Kalibrierung, ANGEL SHELL,
ANGEL BENCH, Build-/Test-Infrastruktur.

**Abnahmekriterien:**
- Kernel bootet in QEMU/OVMF und erreicht die Shell. ✅
- `ExitBootServices` erfolgreich; danach kein Firmware-Aufruf. ✅
- Frame-Selbsttest (Schreiben/Lesen über zugewiesene Frames) besteht. ✅
- Exception-#BP wird mit korrektem Frame (Vektor, RIP, CS, RFLAGS, RSP) gemeldet. ✅
- Profilwechsel ändert die Tickrate wirksam (1000 Hz messbar). ✅
- `scripts/test.sh` läuft grün mit mindestens 15 Assertions. ✅ (18)
- Bare-Metal-Boot: **Rohabbild gebaut und über OVMF-Blockgerät gebootet**;
  physische Hardware nicht verifiziert.

**Risiken:** Firmware-Vielfalt (andere OVMF-Versionen, echte Boards), Speicherlayout
auf großen Maschinen.

---

## M1 — Speicher- und IRQ-Fundament (Stage 2) — **teilweise umgesetzt**

**Ziel:** Der Kernel verwaltet virtuellen Speicher selbst und nutzt moderne
Interrupt-/Timer-Hardware statt PIC/PIT.

**Stand:** Buddy-Allocator, 4-Level-Paging mit NX/W^X, Slab-Heap
(`GlobalAlloc`), ACPI-Discovery (MADT/MCFG/FADT/HPET) sowie LAPIC/IOAPIC mit
kalibriertem LAPIC-Timer und PIT-Fallback sind implementiert und im Boot-Test
verifiziert. Heap-Redzones und eine Live-Block-Leak-Ansicht sind implementiert
und werden mit absichtlicher Guard-Korruption getestet. ISA-IRQ0 und AHCI-INTx sind über den
IOAPIC/GSI-Pfad getestet; ein One-Shot-Clockevent mit HPET-Zeitbasis ist
implementiert, der Scheduler bleibt periodisch. Der echte Loader-/Kernel-Split
ist umgesetzt und im Boot-Test verifiziert. Offen: tickless Idle, Routing hinter PCI-Brücken, MSI/MSI-X und eine belastbare Hardware-Bootzeit-Baseline (QEMU/TCG ca. 0,8 s).

**Komponenten:**
1. Paging (4-Level, 2-MiB-/4-KiB-Mapping), Kernel-Mapping, W^X. ✅ (eigenes CR3, Text RX, Daten/Heap NX, `EFER.NXE`, `CR0.WP`; 9 Checks)
2. Buddy-Frame-Allocator (Ersatz für die Bitmap), Statistiken. ✅ (`mem stress`)
3. Kernel-Heap: Slab-Allocator + `GlobalAlloc` (`Box`/`Vec`), Double-Free-Erkennung, Audit und Trim. ✅ (Redzones + Live-Block-Leak-Ansicht, 50 Checks)
4. ACPI-Parsing: RSDP → XSDT → MADT, FADT, MCFG, HPET. ✅ (FADT-PM-Timer und HPET-Capabilities inklusive MMIO-Probe)
5. LAPIC + IOAPIC, Redirection-Maskierung, MMIO-Mapping, ISA-IRQ0-Test, PCI-INTx-Geräte-Routing. ✅ (MSI/MSI-X und Brücken offen)
6. LAPIC-Timer als Clockevent, PIT als Fallback, One-Shot-Test, tickless Idle. ◐ (periodisch; One-Shot + HPET-Zeitbasis geprüft, kein tickless)
7. `BootInfo`-Struktur + Trennung Loader (`boot/angel-boot`) und Kernel. ✅
   (eigenes UEFI-Binary liest `\EFI\BOOT\KERNEL.ELF` und lädt das
   `x86_64-unknown-none`-Kernel-ELF nach `0x0400_0000`, BootInfo v2 inkl.
   `kernel_entry`, RDI-Handoff, Map-Reparse im Boot-Test)

**Abhängigkeiten:** M0.

**Deliverables:** `kernel/src/paging.rs`, `kernel/src/memmap.rs`, `kernel/src/heap.rs`,
`kernel/src/acpi.rs`, `kernel/src/apic.rs`, `libs/angel-bootinfo` mit `BootInfo`,
Loader-Crate `boot/angel-boot`, Kernel-Linker-Skript `kernel/kernel.ld`.

**Abnahmekriterien:**
- Paging aktiv, Kernel läuft mit eigenem CR3; UART/PIT/IDT funktionieren weiter.
- W^X: Kernel-Text ist RX, Daten/Heap sind RW+NX, `EFER.NXE` und `CR0.WP` sind aktiv; per Page-Table-Test geprüft. ✅
- Buddy-Allocator: 1 Mio. Alloc/Free-Zyklen ohne Leck (Statistik vor/nach gleich). ✅
- Heap: `Box`/`Vec`-Nutzung im Kernel über eigenen Allocator möglich, Debug-Modus
  erkennt Double-Free, Guard-Korruption und Live-Blöcke. ✅ (50 Checks; kein
  automatischer Leak-Scan über alle Slots)
- LAPIC-Timer löst kalibriert aus und die gemessene Rate liegt innerhalb ±10 %; PIT ist als Interruptquelle abgeschaltet. ✅ (Live-Delivery und 60-s-Drift: 14 930/15 000 Ticks, 4 ‰ Fehler)
- ACPI-MADT liefert die erwartete Anzahl CPUs; MCFG liefert den ECAM-Bereich. ✅
- `bench` läuft unverändert; Bootzeit verschlechtert sich um < 10 % (gemessen). ❌ (keine reproduzierbare Baseline; QEMU/TCG streut stark)
- `BootInfo` + Loader-Split sind implementiert und im Boot-Test verifiziert. ✅
  Eine Hardware-Bootzeit-Baseline fehlt weiterhin; M1 bleibt daher nur
  hinsichtlich physischer Hardware und der allgemeinen IRQ-Routing-Abdeckung
  offen, nicht wegen des Loader-Splits.

**Teststrategie:** Boot-Test erweitert (Paging-Status, ACPI-Zähler, Timer-Drift),
Fault-Injection (doppeltes Free, unmapped access → erwarteter Fault-Dump),
Host-Unit-Tests für Allocator-Logik.

**Risiken:** Paging-Umstellung kann bestehende Identitätsannahmen brechen; ACPI-Tabellen
sind firmwareabhängig (Defensive-Programmierung nötig).

---

## M2 — SMP und Scheduler — **für QEMU/OVMF abgenommen**

**Ziel:** Alle erkannten Kerne laufen; Threads werden cache- und NUMA-bewusst
geplant.

**Stand:** AP-Bring-up, Kernel-Threads, Context-Switch, Per-CPU-Run-Queues,
Präemption, IPIs (Reschedule/Wake/TLB) und SMP-Spinlocks sind implementiert.
`scripts/test.sh` meldet **193 Assertions auf 2 vCPUs PASS**. Der 4-vCPU-Lauf
nach den Persistenzänderungen ist offen. Per-CPU-GDT/TSS/
RSP0/IST sind vorhanden; Work-Stealing für migrierbare Kernel-Pool-Threads ist
implementiert (`sched steal`). Offen bleiben User-Thread-Migration, volles
periodisches Load-Balancing, NUMA und Prioritätsvererbung. Diese sind nicht
Teil der M2-Abnahme dieses Targets.

**Komponenten:**
1. AP-Bring-up (INIT/SIPI-Sequenz), Per-CPU-Daten (GS-Basis), AP-Stacks. ✅
2. Synchronisation: Spinlocks, interrupt-sicherer Frame-Lock, TLB-Shootdown-IPIs. ✅
3. Context-Switch (Kernel-Threads), Run-Queues pro CPU. ✅
4. Scheduler-Prioritäten 0–3, Quantum 2 Ticks, Präemption über LAPIC-Timer. ✅
5. Affinität (feste CPU-Bindung), Lastverteilung/Migration. ◐ (Affinität ja, Migration nein)
6. Per-Core-CPUID: P/E-Erkennung (Leaf 0x1A) und Hybrid-Topologie. ☐
7. Kernel-Threads für verzögerte Arbeit (Threaded IRQs). ☐

**Abhängigkeiten:** M1 (Paging, APIC, BootInfo).

**Deliverables:** `kernel/src/sched/`, `kernel/src/smp.rs`, `kernel/src/sync/`.

**Abnahmekriterien:**
- N CPUs online (N = konfigurierte vCPUs), alle führen Kernel-Threads aus.
- 10 000 Kontextwechsel/Sekunde über 10 Minuten ohne Verlust/Deadlock.
- Stress-Test: parallele Alloc/Free- und Timer-Last ohne Datenkorruption.
- P99-Scheduling-Latenz unter Leerlauf und unter Last gemessen und dokumentiert
  (kein Zielwert ohne Baseline; Linux/FreeBSD-Vergleich erst auf Bare Metal).
- Hybrid: P/E-Kerne werden korrekt klassifiziert (nur auf Hardware mit Hybrid-CPU).

**Teststrategie:** SMP-Stresstests, Lock-Inversions-Erkennung im Debug-Modus,
Langlauf-Test (30 min) mit Watchdog, IPI-Latenzmessung.

**Risiken:** Race Conditions sind die teuerste Fehlerklasse; deshalb Debug-Locks und
deterministische Tests vor Optimierungen (XL).

---

## M3 — User Mode, Syscalls, Prozesse — **für QEMU/OVMF abgenommen**

**Ziel:** Ein ELF64-Programm läuft isoliert im Ring 3 und kommuniziert über den
nativen ABI.

**Stand:** Ring 3, SYSCALL/SYSRET, private PML4 pro Prozess, Guard Pages,
14 Syscalls, ELF64-Loader, C/C++/Rust-`no_std`/Python-Subset, 30 ELF-Dateien, User-Shell, User-Manager und SMP-User-Test
sind implementiert. `user test` 15/15, `user security` 0 Fehler, `user cleanup`
0 Frame-Delta, 193 Assertions mit 2 vCPUs PASS; Args/Env v1, der persistente
User-Manager mit `su`/`sudo` und die Sprach-Runtimes sind getestet.
SMEP/SMAP sind auf BSP/AP aktiv; Per-CPU-TSS/GDT/RSP0/IST sind implementiert.
Offen sind User-Thread-Migration, Threads pro Prozess und ASLR;
Kernel-Pool-Work-Stealing ist vorhanden.

**Komponenten:** User-/Kernel-Adressräume, `iretq`-Einstieg, Syscall-Gate (MSR
`LSTAR`/`SFMASK`), `copy_from_user`, Prozess-/Thread-Erzeugung, ELF-Loader,
Capability-Handles, `exit`/`wait`-Semantik, erste IPC-Primitive.

**Abhängigkeiten:** M1, M2.

**Abnahmekriterien:**
- Ein statisch gelinktes ELF64-Programm startet, gibt über einen Syscall aus und
  beendet sich mit Exit-Code.
- Ein absichtlicher Null-Pointer-Zugriff im User-Space beendet nur den Prozess,
  nicht den Kernel (Fault-Weiterleitung statt Halt).
- W^X im User-Space durchgesetzt (ein beschreibbares Mapping ist nicht ausführbar).
- Zwei Prozesse mit getrennten Adressräumen sehen gegenseitig keine Daten.
- Syscall-Fehlerpfade: ungültige Handle, ungültiger Zeiger, ungültige Größe →
  definierter Fehlercode, kein Panic.

**Teststrategie:** User-Space-Testprogramme als Teil des Boot-Images; Fault-Tests;
ABI-Fuzz-Test für Syscall-Argumente. Umgesetzt: 30 ELF-Dateien, 193 Assertions
auf 2 vCPUs,
Guard-/Stack-/Kernel-/RX-Faults, 3 malformed ELFs, Cleanup und SMP-User.

**Risiken:** ABI-Design ist später teuer zu ändern → Versionierung von Anfang an.

---

## M3.5 — High-Performance Kernel (begonnen)

**Stand:** Per-CPU-GDT/TSS/RSP0/IST und der AP-Installationspfad sind umgesetzt;
`user smp` läuft als Ring-3-Prozess auf AP 1, `user parallel` erreicht peak
2/2 bzw. 4/4 in grünen Läufen; die Gesamtsuite meldet 193 Assertions auf 2
vCPUs PASS. SMEP/SMAP waren bereits aktiv. **Noch offen:** User-Thread-Migration,
periodisches Load-Balancing, ein Parallel-User-Stresstest und eine gemessene
Lock-Contention-/TLB-Optimierung. Kernel-Pool-Work-Stealing ist umgesetzt und
mit `sched steal` getestet. Die vorhandenen TLB-Shootdown- und
Spinlock-Pfade werden nicht als „optimiert“ bezeichnet, solange keine Messung
vorliegt.

## M4 — Storage und Dateisystem

**Ziel:** Persistente Daten auf NVMe, gelesen und geschrieben über VFS und AngelFS. Ein synchroner AHCI/NVMe-Block-Layer mit 512-Byte-Write/Flush ist vorhanden; AngelFS, Mount/Unmount und Crash-Recovery fehlen.

**Stand:** Die Grundlage ist implementiert und auf QEMU/OVMF getestet:
PCIe/ECAM mit BARs und MSI/MSI-X-Erkennung, AHCI-`READ`/`WRITE DMA EXT`,
Flush, ein GPT-Parser mit Header-/Entry-CRC-Prüfung, ein VFS-Baum mit
`mkdir`/`rmdir`, eine persistente `ANGELFIL`-Tabelle mit `write`/`cat`/`rm`
(maximal 16 Dateien à 4096 Byte) sowie ein persistenter Account-Store
(`ANGELUSR`). Verzeichnisse, Dateiinhalte, Konten und Homes liegen auf der
GPT-Partition `AngelData` und überleben echte Reboots. **Nicht implementiert:**
AngelFS, Mount/Unmount und Crash-Konsistenz. Der Block-Layer ist synchron und
unterstützt AHCI/NVMe-Write/Flush. M4 ist daher nicht abgenommen.

**Komponenten:** PCIe-Enumeration (ECAM, BARs, MSI-X), NVMe-Treiber (Queue-Paare,
DMA, Completion), Block-Layer, GPT-Parser, VFS, AngelFS (CoW, Checksums, atomarer
Root-Switch).

**Bereits vorhanden:** PCIe/ECAM read-only, AHCI-Einsektorlesen und -schreiben
mit Flush, GPT-Parser/Schreiber im Installer, VFS mit persistentem
Verzeichnis-Store, `ANGELFIL`-Dateien (maximal 16 à 4096 Byte) und persistenter
Account-Tabelle, ein synchroner AHCI/NVMe-Block-Layer und ein expliziter
NVMe-Write/Flush-Test. **Offen:** AngelFS, Mount/Unmount und Crash-Konsistenz.

**Abhängigkeiten:** M1 (Paging, DMA-fähige Allokation), M2 (Threaded IRQs), M3
(für User-Space-Zugriff).

**Abnahmekriterien:**
- NVMe-Queue-Paare laufen mit MSI-X; sequenzieller und random Lesedurchsatz
  gemessen und dokumentiert.
- AngelFS: Datei schreiben, unmounten, neu booten, Datei korrekt lesen.
- Crash-Test: Stromausfall-Simulation zwischen zwei Commits → Dateisystem mountet,
  letzter Commit fehlt vollständig oder ist vollständig vorhanden (kein Halbzustand).
- Checksummenfehler werden erkannt und gemeldet, nicht stillschweigend akzeptiert.
- `fsck`-Äquivalent läuft offline und repariert definierte Fehlerklassen.

**Teststrategie:** Crash-Injection (QEMU-Snapshots), Fuzzing des On-Disk-Parsers,
Langzeit-I/O-Test.

**Risiken:** DMA-/IOMMU-Fehler sind schwer zu debuggen; On-Disk-Format ist
kompatibilitätskritisch (Versionierung + Magic).

---

## M5 — User Environment

**Ziel:** Ein benutzbares System mit Init, Shell und Basiswerkzeugen.

**Komponenten:** `angel-init` (PID 1, Service-Supervisor minimal), `angel-shell`
(History, Completion, Aliases, Scripting-Grundlage), Coreutils
(`ls`, `cat`, `cp`, `mv`, `rm`, `ps`, `top`-Äquivalent), Benutzer-/Rechteverwaltung,
Konfigurationsformat, Logging.

**Stand (M5.1, PARTIAL / TESTED IN QEMU):** `angel-init` läuft als erster
Ring-3-Prozess mit PID 1, startet den echten Test-Service `service`, beobachtet
Fehlschlag und Neustart, sieht dessen sauberen Exit 0 und startet danach eine
long-lived Instanz. `ps` liest die Prozessliste über den neuen Syscall 14
(`SYS_PROC_LIST`) und zeigt `init` (PID 1) und `service` (PPID 1). `SYS_SLEEP`
blockiert den Thread jetzt wirklich in einer Timer-Warteschlange, statt die CPU
zu beschäftigen; dadurch bleibt die interaktive Kernel-Shell bedienbar.
**Nicht umgesetzt:** User-Space-Datei-Coreutils (`cat`, `cp`, `mv`, `rm`, `ls`),
Pipes, Redirection, Scripting, History/Completion, Login/PAM und ein persistentes
Root-Dateisystem. Die Kernel-Shell hat `write`/`cat`/`rm` für den M4-Dateislice;
Datei-Descriptors und User-Space-Datei-I/O bleiben offen.

**Abhängigkeiten:** M3, M4.

**Abnahmekriterien:**
- System bootet bis zur interaktiven Shell auf einem persistenten Root-Dateisystem.
- Shell-Funktionen: History, Tab-Completion, Pipes/Redirection, Skript-Ausführung.
- Ein Dienst kann starten, neu starten und sauber beenden.
- Ein Benutzer ohne Rechte kann geschützte Dateien nicht lesen (Test).

**Risiken:** Shell-Scripting-Sprache wächst unbegrenzt → bewusst kleiner Kern,
Erweiterung über Plugins.

---

## M6 — Netzwerk

**Ziel:** Ethernet, IP, UDP, TCP und Sockets.

**Komponenten:** NIC-Treiber (z. B. Intel e1000/e1000e zuerst), RX/TX-Ringe, ARP,
IPv4, ICMP, UDP, TCP (Minimal-Congestion-Control), Socket-ABI, Firewall-Hooks.

**Abhängigkeiten:** M1–M4.

**Abnahmekriterien:**
- Ping (ICMP) zu einem Host im QEMU-Netz funktioniert.
- TCP-Verbindung: Handshake, Datentransfer, sauberer Abbau; Durchsatz gemessen.
- Paketverlust/-duplikate werden korrekt behandelt (Test mit `tc netem` im Host).
- Firewall-Regel blockiert definierte Ports nachweislich.

**Risiken:** TCP-Korrektheit (Retransmission, Window, Timeout) ist aufwendig;
Hardware-Offloads müssen verifiziert werden.

---

## M7 — Grafik und ANGEL TERMINAL

**Ziel:** Grafische Terminal-Umgebung, optional, ohne Desktop-Abhängigkeit.

**Komponenten:** GOP-Framebuffer, eigener Font-Renderer, Modesetting, Compositor
(User-Space), ANGEL TERMINAL (Tabs, Splits, Themes, Transparenz/Blur optional),
Eingabe (Tastatur/Maus), GPU-Discovery.

**Vorzieher:** GOP-Banner (invertiertes `Banner.jpg`), Live-Framebuffer-Konsole
mit eingebettetem Bitmap-Font und PS/2-Polling-Tastatur sind implementiert und
getestet. Das ist G0-Laufzeitgrafik für Boot und Shell, aber noch kein
Compositor, kein Modesetting und keine Maus/USB-HID.

**Abhängigkeiten:** M3, M5.

**Abnahmekriterien:**
- Boot in Grafikmodus mit funktionierendem Terminal; Umschalten auf serielle
  Konsole ohne Reboot möglich.
- Terminal: mehrere Tabs und Splits, Themes, konfigurierbare Schrift.
- Framebuffer-Rendering erreicht mindestens 30 FPS bei Volltext-Updates in QEMU.
- Ohne Grafikhardware bootet das System weiterhin seriell (Fallback getestet).

**Risiken:** GPU-Treiber (NVIDIA) bleiben langfristig; Modesetting ist
hardwareabhängig.

---

## M8 — Performance, Hardware-Matrix, Bench-Suite

**Ziel:** Messbare Optimierung und belastbare Hardware-Aussagen.

**Komponenten:** `angel-bench` (Host-Harness), standardisierte Messläufe,
Vergleichs-Baselines (Linux/FreeBSD auf identischer Hardware), Hardware-Matrix,
Regressionstracking, Profiling-Hooks, Trace-Ringe.

**Abhängigkeiten:** M0–M7 (Messobjekte müssen existieren).

**Abnahmekriterien:**
- Jede Optimierung hat Vorher-/Nachher-Messung mit identischer Methodik.
- Bootzeit, Scheduler-Latenz, Kontextwechsel, Speicherbandbreite, I/O-IOPS,
  Netzwerkdurchsatz und TCP-Latenz sind automatisiert messbar.
- Bare-Metal-Vergleich gegen Linux/FreeBSD dokumentiert (mindestens eine Plattform).
- Keine Aussage „schneller als X" ohne Messreihe und Konfigurationsangabe.

**Risiken:** Bare-Metal-Testinfrastruktur (Strommessung, Serial-Capture,
Thermik-Kontrolle) ist organisatorisch aufwendig.

---

## Querschnittsaufgaben (laufend)

- **Sicherheit:** Capability-Modell, W^X, ASLR, SMEP/SMAP, IOMMU, Audit — jeweils mit
  Durchsetzungstest.
- **Dokumentation:** ADR für jede strukturelle Entscheidung, Status-Matrix aktuell
  halten.
- **Toolchain:** gepinnte Versionen, reproduzierbare Builds, CI mit Boot-Test.
- **Code-Qualität:** `unsafe`-Begründungen, Debug-Assertions, keine stillen Fehler.
