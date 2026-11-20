# AngelOS! — Projektstatus

Dies ist das zentrale Statusdokument des Projekts (**PROJECT_STATUS**).
Stand: **20. November 2026**, AngelOS! 0.1.0.

## Kurzfassung

- **M1-Fundament:** implementiert und getestet. Der echte Boot-Split ist aktiv:
  `boot/angel-boot` ist ein eigenes UEFI-Binary, liest `\EFI\BOOT\KERNEL.ELF`
  (`x86_64-unknown-none`) über das UEFI-Dateisystem, lädt es nach `0x0400_0000`,
  übergibt `BootInfo` v2 inkl. `kernel_entry` und ruft `ExitBootServices`; der
  Kernel startet beim gemeldeten ELF-Entry ohne Firmware-Services.
  Heap-Redzones und Live-Block-Leak-Ansicht werden inklusive absichtlicher
  Guard-Korruption geprüft. Der 60-s-Timer-Drift-Test ist bestanden. Eine
  QEMU-Bootzeit-Baseline bis zum Prompt ist gemessen (ca. 0,9 s, TCG); eine
  Hardware-Baseline fehlt weiterhin. Ein generischer Root-Bus-INTx-Router
  (PIRQ → GSI 16–19, Vektor-Allocator `0x60..0xFE`) ist implementiert; `irq test`
  belegt eine echte AHCI-IOC-Completion in QEMU/OVMF.
- **M2:** SMP, Kernel-Threads, präemptiver Per-CPU-Scheduler, Kontextwechsel,
  IPIs (Reschedule/Wake/TLB) und SMP-Speicher sind implementiert und auf
  QEMU/OVMF mit 2 und 4 vCPUs verifiziert. **M2 ist für dieses Target
  abgenommen.**
- **M3:** echte Ring-3-Ausführung, SYSCALL/SYSRET, private Adressräume pro
  Prozess, Prozess-/Thread-Trennung (ein User-Thread pro Prozess), Syscall-ABI,
  ELF64-Loader, C-User-Runtime, 30 ELF-Dateien (27 Anwendungen) inklusive
  C++/Rust/Python-Subset und Sicherheits-/Isolationstests
  sind implementiert. **Die M3-Abnahmekriterien sind auf QEMU/OVMF verifiziert.**
  Offene, dokumentierte Grenzen: kein Bare-Metal-Test, keine dynamischen ELFs,
  keine Threads innerhalb eines Prozesses. Per-CPU-TSS/GDT/RSP0/IST sind
  implementiert; SMEP/SMAP sind auf QEMU/CPU mit Unterstützung aktiv.
- **M4 (begonnen):** PCIe/ECAM ist rein lesend implementiert (BARs,
  MSI/MSI-X-Capabilities), ein AHCI-Treiber liest und schreibt einzelne
  512-Byte-Sektoren per DMA und flusht den Laufwerkscache, und der GPT-Parser
  validiert Protective MBR, Header-CRC und Entry-CRC. Auf QEMU/OVMF wird die
  echte GPT-Platte mit ESP und `AngelData` gelesen. Ein VFS-Baum mit
  `mkdir`/`rmdir`, eine `ANGELFIL`-Tabelle für Dateien und ihre Inhalte
  (`write`/`cat`/`rm`, maximal 16 Dateien à 4096 Byte) und eine Account-Tabelle
  mit `useradd`/`userdel`/`passwd` speichern CRC-geprüft auf `AngelData`; vier
  reale Reboots bestätigen Verzeichnis-, Datei- und Konto-Persistenz. Ein
  synchroner Block-Layer verbindet AHCI und NVMe; NVMe führt explizite
  512-Byte-Write/Flush/Readback-Tests aus. **M4 ist nicht abgenommen:** kein
  vollständiges Dateisystem/AngelFS, kein Mounten und keine
  Crash-Konsistenzgarantie.
- **M5 (Grundlage M5.1, PARTIAL / TESTED IN QEMU):** `angel-init` läuft als
  erster Ring-3-Prozess mit PID 1 und supervidiert den echten Test-Service
  `service`: Versuch 1 endet mit Exit 1, Init startet neu; Versuch 2 beendet
  sich nach drei Heartbeats sauber mit Exit 0; Versuch 3 läuft long-lived.
  `ps` liest die Prozessliste über den neuen Syscall 14 (`SYS_PROC_LIST`) und
  zeigt `init` (PID 1, PPID 0) und `service` (PPID 1). `SYS_SLEEP` blockiert
  Threads jetzt in einer Timer-Warteschlange, damit der Supervisor die
  interaktive Shell nicht aushungert. **M5 ist nicht abgenommen:** es fehlen
  AngelFS als persistente Root-FS sowie User-Space-Datei-Coreutils (`cat`,
  `cp`, `mv`, `rm`, `ls`), Pipes/Redirection, Scripting/History/Completion und
  Login/PAM. Die Kernel-Shell hat für den M4-Slice `write`/`cat`/`rm`.
- **Bluetooth (HCI-Grundlage):** H4-Transport auf COM2, Reset, Local Version,
  BD_ADDR, Buffer Size und Event Mask sind implementiert und gegen einen
  HCI-Testcontroller getestet. Das ist **kein Funk-Stack**: kein Pairing,
  Scanning, L2CAP/SDP/GATT, kein USB und keine physische Hardware.
- **Port-Manager:** `manager` inventarisiert PCI-Netzwerk-, Display- und
  USB-Controller, den AHCI-Disk-Port, den HCI-Transport und den GOP-Ausgang.
  Er benennt die fehlenden Treiber ausdrücklich; Network/USB/HDMI/DisplayPort
  sind dadurch **nicht** implementiert.
- **NVMe:** Controller-/Namespace-Bring-up mit Admin- und I/O-Queue; LBA 0
  wird über einen echten NVMe-Read mit DMA gelesen. `nvme write` führt einen
  expliziten 512-Byte-Write/Flush/Readback-Test auf LBA 1 aus; der Boot-Pfad
  schreibt nicht. Der gemeinsame Block-Layer unterstützt AHCI und NVMe, aber
  ohne Request-Queue/Cache; nur QEMU/OVMF getestet.
- **UEFI-Installer:** bootfähige eigene UEFI-App, die eine Zielplatte mit
  Schutz-MBR, primärem/Backup-GPT und FAT32-ESP neu einrichtet, den
  eingebetteten Loader und das separate `KERNEL.ELF` kopiert und GPT/FAT/Payload
  per Readback prüft. Der
  End-to-End-Test installiert auf eine leere 128-MiB-Platte und bootet danach
  nur diese Zielplatte bis zur Shell; ein zweiter Boot bestätigt persistentes
  `mkdir` und `useradd bob`: **PASS** in QEMU/OVMF, 16 Checks, keine physische
  Hardware, nur 512-Byte-Blöcke.

**Statuslabels:** `IMPLEMENTED` = Code gebaut; `TESTED IN QEMU` = 2/4-vCPU-
Lauf; `TESTED ON PHYSICAL HARDWARE` = nicht vorhanden; `EXPERIMENTAL` = nicht
als stabil abgenommen; `PLANNED` = Roadmap. Per-CPU-TSS/GDT/IST und
`user parallel` sind **IMPLEMENTED + TESTED IN QEMU**. `fly`, der
`sudo`-Alias und der Passwort-Manager (`passwd -s/-l/-u`) sind ebenfalls
**IMPLEMENTED + TESTED IN QEMU**. M5.1 ist als partielle User-Environment-
Grundlage **IMPLEMENTED + TESTED IN QEMU**; die vollständige M5-Abnahme sowie
Kernel-Pool-Work-Stealing ist **IMPLEMENTED + TESTED IN QEMU**; User-Migration,
volles Load-Balancing und M4/M6–M8 sind **PLANNED** bzw. blockiert.

**Verifikationsstufen:**

| Kürzel | Bedeutung |
| --- | --- |
| P | geplant |
| D | entworfen |
| I | implementiert |
| C | kompiliert (warnungsfrei) |
| T | automatisiert auf QEMU/OVMF getestet |
| H | auf echter Hardware verifiziert |

**Es gibt kein H.** Alle Ergebnisse sind QEMU/OVMF-Ergebnisse. QEMU/TCG-Zahlen
sind keine Hardware-Performance-Aussagen.

## M4 — Storage-Grundlage und persistente Metadaten (nicht abgenommen)

| Komponente | Status | Evidenz |
| --- | --- | --- |
| PCIe/ECAM-Enumeration, BAR-Rohwerte, MSI/MSI-X/PCIe-Capabilities | I C T | `[ pci ]` 7 Geräte/12 Funktionen in QEMU/q35; SATA, Intel-NIC und NVMe erkannt |
| AHCI-Port, `READ DMA EXT`, `WRITE DMA EXT`, Flush, DMA-Verifikation | I C T | `PRDBC=512`, LBA-0-Signatur `0xAA55`; persistenter Store schreibt und liest nach Reboot zurück |
| GPT Protective MBR, Header-CRC32, Entry-CRC32, Partitionsliste | I C T | GPT-Image: `EFI system`/`ESP` und `Linux filesystem`/`AngelData`, beide CRCs gültig |
| NVMe Admin-/I/O-Queue, Identify, LBA-0-Read | I C T | QEMU `1b36:0010`, 8-MiB-Namespace, 512 B LBA, Payload `ANGEL-NVME-TEST!`; `nvme test` PASS |
| Block-Layer AHCI/NVMe + NVMe-Write/Flush | I C T | `block info` meldet AHCI und NVMe als 512-Byte-Geräte; `nvme write` schreibt LBA 1, flusht, liest 512 Byte zurück, 0 Mismatches; Host-Prüfung der QEMU-Rohplatte bestätigt das Muster |
| Block-I/O-Abstraktion, DMA-Pool, Cache und Fehler | I C T | typisierte `read`/`write`/`flush`-Fehler, 8×4-KiB-DMA-Leases, 16-Sektor-Write-Through-Cache, Request-Gate; `block test` 16/16 und Host-Readback PASS |
| VFS-Inode-/Dentry-Sicht und Formatversionen | I C T | `vfs inodes` zeigt Ino/PPID/Typ/Name; `vfs format` meldet Dir/Datei/Account v1, Backup-Superblöcke, keine Migration |
| VFS-Verzeichnisbaum + persistenter Store | I C T | `vfs test` 40 Checks PASS; `scripts/test-persistence.sh` legt `/home/angel/keep` an, rebootet, findet es, entfernt es und rebootet erneut |
| Persistente Dateien (`ANGELFIL`) | I C T | `write /home/angel/keep/note hello angel`, Reboot, `cat` liefert `hello angel`; `rm`, Reboot, `cat` liefert `file does not exist`; maximal 16 Dateien à 4096 Byte |
| Persistente Konten (`AngelUSR`) | I C T | `useradd bob`, Passwort setzen, Reboot: `passwd -s bob` ist `unlocked, password set`, `users` zeigt `bob`; `userdel`, Reboot: Konto weg |
| Backup-Superblock-Recovery | I C T | `scripts/test-recovery.sh`: Datei angelegt, primären `ANGELDIR`-Superblock auf Host-Seite zerstört, zwei Boots lesen die Datei über den Backup-Superblock; primärer Block danach wieder `ANGELDIR` |
| Vollständiges Dateisystem/AngelFS, Mount/Unmount, Journaling/COW, Crash-Konsistenz | ☐ | bewusst nicht implementiert; M4 bleibt offen |

### Storage-Matrix (20.11.2026)

| Anforderung | Status | Evidenz / Grenze |
| --- | --- | --- |
| Block-I/O-Abstraktion | **IMPLEMENTED / TESTED** | typisierte `read`/`write`/`flush`-Fehler, Request-Gate, `block test` |
| DMA-Speicherverwaltung | **IMPLEMENTED / TESTED** | 8×4-KiB-Pool, exklusive Leases, Alignment/Erschöpfung/Rückgabe getestet |
| Queue-Management | **PARTIAL** | NVMe-Admin-/I/O-Queue Tiefe 4 vorhanden, aber nur synchrone Polling-Nutzung; Software-Tiefe 1, kein asynchroner Manager |
| Fehlerbehandlung bei Geräteausfällen | **PARTIAL** | typisierte Fehler, Cache-Invalidierung, Zähler; kein Reset/Retry/Recovery-Pfad |
| Cache-Kohärenz | **PARTIAL / TESTED** | 16-Sektor-Write-Through-Cache, Flush-/Fehler-Invalidierung; keine Multi-CPU-Kohärenz- oder Hardware-Cache-Protokollschicht |
| VFS-Inodes und Dentries | **PARTIAL / TESTED** | Laufzeit-Inode-/Dentry-Tabelle (`vfs inodes`), Pfad-Persistenz; keine persistenten Inode-Nummern oder harten Links |
| Dateideskriptoren | **PLANNED** | User-FDs nur 0–2; Shell/VFS arbeitet pfadbasiert, keine prozessweite FD-Tabelle |
| Mount-System | **PLANNED** | kein Mount/Unmount; `AngelData` wird beim Boot direkt gebunden |
| Persistenz und Recovery | **PARTIAL / TESTED** | vier Persistenz-Boots und Backup-Superblock-Recovery; keine Record-A/B-Bänke oder Journal-Redozustand |
| Formatversionierung | **PARTIAL / TESTED** | Dir/Datei/Account v1 strikt geprüft, Backup-Superblöcke; keine Migration |

### Block-Layer-Slice (20.11.2026)

- **IMPLEMENTED:** `block::Device::{Ahci,Nvme}` mit typisiertem
  `read`/`write`/`flush` für 512-Byte-Sektoren. `gpt` und der persistente
  Store nutzen `Device::Ahci`; `block info`/`block stats` melden beide Geräte
  und den Cache-/Fehlerzustand.
- **IMPLEMENTED:** NVMe `Write` (Opcode `0x01`) und `Flush` (`0x00`) auf NSID 1,
  Queue-ID 1; `nvme write` ist ein expliziter, destruktiver
  Write/Flush/Readback-Test auf LBA 1. Der Boot-Pfad schreibt nicht.
- **TESTED IN QEMU:** `block info` (AHCI/NVMe), `nvme test` (LBA 0) und
  `nvme write` (512 Byte, 0 Mismatches). Auf Host-Seite enthält LBA 1 der
  QEMU-Rohplatte nach dem Lauf exakt das erwartete Muster. Persistenz über
  einen Reboot gelesen (`/tmp/blockcheck` → `hello block layer`).
- **IMPLEMENTED:** typisierte Block-Fehler, Software-Request-Gate (Tiefe 1),
  8×4-KiB-DMA-Pool mit exklusiven Leases, 16-Sektor-Write-Through-Cache mit
  Invalidierung nach Flush/Fehler sowie `block stats`/`block queue`.
- **IMPLEMENTED:** VFS-Inode-/Dentry-Sicht (`vfs inodes`) und explizite
  Formatversionen (`vfs format`: Dir/Datei/Account v1, Backup-Superblöcke).
  Die Inode-Nummern sind nur zur Laufzeit stabil; die Persistenz bleibt
  pfadbasiert.
- **TESTED IN QEMU:** `block test` **16/16** inklusive Cache-Miss/Hit/
  Invalidate, DMA-Erschöpfung und Out-of-Range; `nvme write` 0 Mismatches;
  unabhängige Host-Prüfung der NVMe-Rohplatte PASS.
- **TESTED IN QEMU:** `scripts/test.sh` **193/193 grün** (2 vCPUs, inklusive
  `user parallel peak 2`). `scripts/test-persistence.sh` PASS (vier Boots),
  `scripts/test-installer.sh` PASS (16/16) und `scripts/test-recovery.sh` PASS
  (Backup-Superblock nach zerstörtem Primär-Superblock).
- **Nicht Teil dieses Slices:** prozessweite Dateideskriptoren, Mount/Unmount,
  AngelFS, Journaling/COW, vollständige Crash-Konsistenz und physische
  Hardware. **M4 bleibt PARTIAL.**

Die Storage-Tests laufen jetzt gegen `build/AngelOS-baremetal.img` statt gegen
QEMU `fat:rw`; damit sind AHCI und GPT auf demselben realen Blockgerät wie ein
USB-Datenträger. Details: [PCI.md](PCI.md), [STORAGE.md](STORAGE.md), ADR
0017/0018.

## M5 — User Environment, Grundlage M5.1 (PARTIAL, TESTED IN QEMU)

M5 ist **nicht abgenommen**. Die folgende Grundlage ist implementiert und in
QEMU/OVMF mit 2 vCPUs getestet; sie ersetzt weder die Kernel-Shell noch ein
persistentes Root-Dateisystem.

| Komponente | Status | Evidenz |
| --- | --- | --- |
| `angel-init` als PID 1 | I C T | Kernel startet `init` als ersten Ring-3-Prozess; `[init] pid=1` und `ps` zeigen PID 1/PPID 0 |
| Service-Supervisor | I C T | `service` startet als echtes Kind (PPID 1); Versuch 1 Exit 1, Neustart; Versuch 2 drei Heartbeats + Exit 0; Versuch 3 long-lived |
| User-Space-`ps` | I C T | `ps` über `SYS_PROC_LIST` (14) zeigt `init`- und `service`-Einträge; fester 36-Byte-`repr(C)`-Snapshot, keine Kernel-Pointer |
| Blockierendes `SYS_SLEEP` | I C T | schlafende Threads verlassen die Run-Queue; Timer-Warteschlange weckt sie; Shell bleibt während der Supervisor-Läufe bedienbar |
| User-Space-Datei-Coreutils, Pipes/Redirection, Scripting/History/Completion, Login/PAM, persistente Root-FS | ☐ | Kernel-Shell hat `write`/`cat`/`rm`; User-Space-Datei-I/O, Pipes, Scripting usw. bleiben offen |

Neue User-Images: `init`, `service`, `ps` (27 Anwendungen, 30 ELF-Dateien
inklusive drei Negativ-Fixtures). Test: `scripts/test.sh` prüft 193 Assertions
(2-vCPU-Lauf PASS), darunter die komplette Init-/Restart-/Clean-Exit-Sequenz
und beide `ps`-Zeilen.
Details: [USER_RUNTIME.md](USER_RUNTIME.md),
[PROCESS_ARCHITECTURE.md](PROCESS_ARCHITECTURE.md), [SYSCALL_ABI.md](SYSCALL_ABI.md).

## UEFI-Installer (TESTED IN QEMU/OVMF)

| Komponente | Status | Evidenz |
| --- | --- | --- |
| Bootfähige UEFI-Installer-App | I C T | `boot/angel-installer`, eigenes `x86_64-unknown-uefi`-Binary; listet ganze 512-Byte-Block-I/O-Datenträger, markiert das Boot-Medium, verweigert `install 0` |
| GPT + FAT32 + Loader + Kernel | I C T | Schutz-MBR, primärer/Backup-GPT mit CRC32, 64-MiB-FAT32-ESP und `AngelData`-Partition, `/EFI/BOOT/BOOTX64.EFI` und `/EFI/BOOT/KERNEL.ELF`; Readback von GPT, FAT-Verzeichnissen und jedem Payload-Byte |
| Installer-End-to-End | **PASS** | `scripts/test-installer.sh`: `install 1` auf leere 128-MiB-Platte, Readback PASS, Installer entfernt, Zielplatte bootet bis `[ boot ] ready` und `root@angelos:/root#`; der Loader liest dabei die separate Datei `KERNEL.ELF`; zwei Ziel-Boots bestätigen `mkdir` und `useradd bob` über einen Reboot; 16/16 Checks, QEMU/OVMF 2 vCPUs |

Grenzen: nur 512-Byte-Blöcke, mindestens 128 MiB, kein Partitionserhalt/Dual-Boot,
kein vollständiges Platten-Wipe, kein Secure Boot und keine physische Hardware.
Details: [INSTALLER.md](INSTALLER.md).

## M2 — verifizierter Stand

| Komponente | Status | Evidenz |
| --- | --- | --- |
| AP-Bring-up (INIT/SIPI, Trampolin, Long Mode, Per-CPU/GS) | I C T | `APs online 1/1` bzw. `3/3` mit `-smp 2`/`-smp 4` |
| Kernel-Threads mit eigenem Stack und 20-Qwort-Kontextframe | I C T | `[sched] threads 2 CPUs, 2/2 exited`; 4 CPUs: 4/4 |
| Per-CPU-Run-Queues, Prioritäten 0–3, Quantum 2 Ticks | I C T | `[sched] threads ... PASS` |
| Work-Stealing für Kernel-Pool-Threads | I C T | `sched steal`: 8/8 done, **1 stolen**, 73 attempts; `on_cpu` verhindert Diebstahl eines noch laufenden Threads; Shell/User bleiben affin |
| Präemption durch LAPIC-Timer, Kontextwechsel per Stack-Switch | I C T | 83 Switches mit Work-Stealing (2 vCPUs); 35 Switches (früherer 4-vCPU-Lauf) |
| Idle-Thread, Zombie-Reaper, sicherer Thread-Abbau | I C T | `reaped`-Zähler; `user cleanup` → 8/8 reaped, 0 Frame-Delta |
| IPIs: Reschedule, Wake, TLB-Shootdown mit Ack | I C T | 2 vCPUs: `resched 1/1, wake 1/1, tlb 1/1`; 4 vCPUs: `3/3` |
| SMP-Heap und Frame-Allocator, Lockordnung HEAP → FRAME | I C T | `[smp] alloc ... 0 failures`; `[smp] parallel` PASS |
| SMP-Timer-Interrupt-Sicherheit des Frame-Locks | I C T | `FrameIrq` maskiert IF; Regressionstest bei 1000 Hz |
| PIT-Fallback ist scheduler-fähig | I C T | eigener PIT-Scheduler-Gate; `apic pit` + `user test` mit 4 vCPUs: 15/15 PASS |
| LAPIC-Kalibrierung mit Wiederholung | I C T | bis zu 3 Versuche, dann ehrlicher PIT-Fallback |
| Kontextwechsel-Benchmark | I C T | 2 vCPUs: `80 / 86 / 80`, Median **80/s**; 4 vCPUs früher Median **63/s** (QEMU/TCG) |
| Regressionstest | **PASS** | finaler Scheduler-/Block-/DMA-/Cache-Lauf: **193 Assertions, 2 vCPUs PASS**; 4-vCPU-Lauf nach den Persistenzänderungen nicht wiederholt |

**M2-Grenzen:** Work-Stealing gilt nur für migrierbare Kernel-Pool-Threads;
Shell- und User-Threads bleiben CPU-affin. Es gibt kein periodisches
Load-Balancing und keinen Dauerlast-Stresstest. `sleep` ist timer-basiert,
`wait` bleibt busy-idle mit 5-s-Timeout; Prioritätsvererbung fehlt.
Per-CPU-TSS/GDT/IST sind vorhanden.

## M3 — Abnahmekriterien und Evidenz

| Kriterium | Ergebnis | Evidenz |
| --- | --- | --- |
| Unabhängige ELF64-Anwendungen in Ring 3 | **PASS** | `ring: cs=51 CPL=3 PASS`; `hello`, `info`, `memtest`, `syscall_test`, `spawn_test`, `multi`, `ush`, `isolation`, `sysbench`, `sleepyield`, `exitstatus` |
| Getrennte Adressräume pro Prozess | **PASS** | private PML4 je Prozess; `isolation: separate address spaces PASS`; `mmap`/`munmap` in `memtest` |
| Syscall-Schnittstelle | **PASS** | 14 Syscalls (inkl. `proc_list`); `syscall: write PASS`; ungültige Nummer, ungültiger Zeiger, W+X-Mapping und doppeltes `close` werden abgelehnt |
| Kernel-Speicher geschützt | **PASS** | `kernelaccess` liest `0x100000` → User-#PF, Prozess beendet, Kernel lebt; `codewrite` schreibt auf RX → #PF |
| Prozess-Isolation | **PASS** | `isolation_child` schreibt in seine private Seite; Elternprozess sieht seinen Wert unverändert |
| Prozesse erzeugen/beenden | **PASS** | `spawn_test`, `multi`, `exitstatus` (Status 7), `user cleanup` (8 Prozesse, 8 reaped) |
| Kein simulierter User-Space | **PASS** | eigener ELF64-Loader, echte IRETQ/SYSRET-Übergänge, `CPL=3` in der CPU |
| Fehler sicher abfangen | **PASS** | Guard-Page, Stack Overflow, Kernel-Zugriff, RX-Schreibzugriff, ungültige Syscalls/Zeiger, 3 malformed ELFs |
| SMP-User-Scheduling | **PASS (mit Flake)** | `user smp`: Ring-3-Prozess auf AP 1 mit eigenem AP-TSS/RSP0; `user parallel`: peak 2/2 bzw. 4/4 in grünen Läufen, auf dem TCG-Runner gelegentlich peak 1 (vorbestehender Timing-Flake, siehe KNOWN_LIMITATIONS) |
| Per-CPU-Architektur | **PASS** | eigene GDT/TSS/RSP0/IST1 pro CPU; AP installiert sie vor IDT/Scheduler |
| User-Shell | **PASS** | `ush` liest Kommandos, startet `hello`/`info`/`memtest`, beendet sich mit `exit` |
| Passwort-Manager / `fly` | **PASS** | `passwd -s/-l/-u`, Lock/Unlock-Selbsttest, `fly` mit Passwortprüfung und Root-Rückkehr; `sudo` bleibt Alias |
| Regression | **PASS** | finaler Scheduler-/Block-/DMA-/Cache-Lauf 193 Assertions, 2 vCPUs PASS; fokussiertes `user test` 15/15, `vfs test` 40/40. 4 vCPUs nach den Persistenzänderungen offen. |

### M3-Tests im Detail

`users test` (20 Checks, alle PASS): root/Angel-Konten, gesperrte Neukonten,
Passwort-Ablehnung, Lock/Unlock, Schutz von root und echten Home-Verzeichnissen;
die Tabelle wird bei Änderungen auf `AngelData` committet.

`user test` (15 Checks, alle PASS):

1. `hello` — Ausgabe aus Ring 3.
2. `info` — PID und tatsächlicher CPL.
3. `memtest` — mmap, Schreiben, Lesen, munmap.
4. `syscall_test` — write, ungültige Nummer, ungültiger Zeiger, W+X-Ablehnung,
   munmap eines unmapped Bereichs, `close`/Doppel-Close.
5. `spawn_test` — Kind erzeugen und Status abwarten.
6. `multi` — zwei Prozesse mit getrennten Adressräumen.
7. `isolation` — Cross-Prozess-Schreibversuch bleibt im Kind.
8. `sysbench` — 100 000 `getpid`-Rundläufe; **346–851 Zyklen/Aufruf** in QEMU/TCG (schwankt mit Last).
9. `ring` — liest `CS` und prüft `CPL=3`.
10. `sleepyield` — `yield` und `sleep`.
11. `exitstatus` — KindExit 7 wird vom Elternprozess gelesen.
12. `id` — liest UID/GID per Syscall; als root `uid=0 gid=0`.
13. `hello_cpp` — C++17, freestanding ohne libstdc++/Exceptions.
14. `hello_rust` — Rust `no_std` mit eigenem `_start` und Syscall-Asm.
15. `python` — nativer Python-3-Subset-Interpreter, `sum = 15` und `arithmetic OK`.

`user security` (alle PASS):

- Guard-Page-Schreibzugriff und Stack-Overflow → nur der Prozess stirbt.
- Kernel-Speicherzugriff (`cr2=0x100000`) → #PF, Prozess stirbt.
- Schreiben auf RX-Code (`cr2=0x40000180`) → #PF, Prozess stirbt.
- `bad.elf` (`TooShort`), `badmagic.elf` (`BadMagic`), `badwx.elf`
  (`WriteExecute`) werden vor jeder Frame-Allokation abgelehnt.

`user cleanup`:

```
[user] cleanup    8 processes, 8 reaped, frames 117294 -> 117294 (delta 0), 0 failures: PASS
```

`user smp`:

```
[user] smp        Ring-3 process on AP 1: PASS
```

User-Shell:

```
angel-ush: type hello, info, memtest, exit
ush> Hello AngelOS! from Ring 3
ush> angel-info: pid=2 ring=3
[user] ush PASS
```

### M3-Sicherheitsgrenzen (keine Komplettbehauptung)

- **SMEP/SMAP sind aktiv**, wenn CPUID sie meldet: `CR4.SMEP`/`CR4.SMAP` auf
  BSP und APs, `stac/clac` nur um validierte User-Kopien. Es gibt noch keinen
  Fault-Recovery-Test für einen absichtlichen Verstoß (Faults sind fatal).
- **Kein ASLR, kein KASLR, keine Capabilities, kein IOMMU.**
- **Ein User-Thread pro Prozess.** Prozess und Thread sind getrennte Strukturen,
  aber Mehr-Thread-Prozesse sind noch nicht implementiert.
- **Per-CPU-TSS/GDT/RSP0/IST sind vorhanden.** Kernelthread-Wechsel
  überschreiben den RSP0 einer anderen CPU nicht. `user smp` läuft als
  Ring-3-Prozess auf AP 1; `user parallel` erreicht peak 2/2 bzw. 4/4 aktive
  User. Kernel-Pool-Work-Stealing ist implementiert; User-Thread-Migration,
  volles Load-Balancing und ein Dauerlast-Stresstest fehlen weiterhin. Der BSP wird auf seinen echten MADT-Index umgebunden und erhält
  vor dem Setzen von GS dessen GDT/TSS/IST; QEMU/OVMF liefert Index 0, daher
  wird der abweichende Pfad in den automatisierten Läufen nicht ausgeführt.
- **Argumente/Umgebung sind begrenzt:** `SYS_SPAWN_ARGS` unterstützt maximal
  8 argv- und 8 envp-Einträge (je 128 Byte). Ohne Argumente bleibt der
  Bootstrap bei `argc=0`, `argv=NULL`, `envp=NULL`.
- **Nur statische `ET_EXEC`-ELFs.** Keine dynamischen Bibliotheken, kein
  Relocation-/PLT-Support.
- **Kein vollständiges Dateisystem und keine User-Space-Datei-I/O.** `spawn`
  wählt aus eingebetteten Images; `close` verwaltet nur die FDs 0–2; `read` ist
  nicht blockierend. Die Kernel-Shell hat einen kleinen persistenten
  Dateislice (`write`/`cat`/`rm`, `ANGELFIL`), aber kein AngelFS und keine
  Datei-FDs für User-Prozesse.
- **`wait` hat ein 5-s-Timeout** und gibt dann `-1` zurück.
- **Keine Hardware-Verifikation.** Alles oben ist QEMU/OVMF.

## Boot-Banner und Live-Konsole

Der UEFI-Teil liest den aktuellen GOP-Modus **vor** `ExitBootServices`, löscht
den Framebuffer auf `#000000`, invertiert `Banner.jpg` zur Buildzeit zu weißer
Grafik auf Schwarz und zeichnet das Banner oben. Unter dem Banner wird die
Live-Boot-Konsole eingerichtet. Jede serielle Ausgabe wird zusätzlich dorthin
gespiegelt; ANSI-Sequenzen werden gefiltert. Nach dem Wechsel auf das eigene
CR3 mappt der Kernel die GOP-Fläche uncached, bevor er weiterzeichnet.

```
[ gop  ] framebuffer  0xc0000000 1280x800 stride 1280 format 1 (BGR)
[ gop  ] splash       1672x595 white-on-black banner | live boot console
[ gop  ] runtime      framebuffer mapped for live console: yes
[splash] self-test    21 checks, 0 failures: PASS
```

Der Screenshot `build/splash-final.png` zeigt Banner, die letzten Boot-Zeilen
und `angelos:max>` gleichzeitig; die Shell löscht die Konsole beim Start nicht
mehr. Details: [BOOT_SPLASH.md](BOOT_SPLASH.md). Das GPT-/FAT32-Rohabbild
`build/AngelOS-baremetal.img` bootet über einen echten Blockpfad in OVMF.
Physische Hardware bleibt ungetestet.

## M1 — offene Reste

Das M1-Fundament (UEFI-Entry, ExitBootServices, eigener UART, CPUID, ACPI,
Buddy, 4-Level-Paging, NX/W^X, GDT/TSS/IDT, Heap, LAPIC/IOAPIC) ist implementiert
und getestet. **Stand der M1-Punkte:**

| Punkt | Stand |
| --- | --- |
| BootInfo-/Loader-Split | **implementiert/getestet:** eigenes UEFI-Loader-Binary, separates Kernel-ELF bei `0x0400_0000`, Laden von `\EFI\BOOT\KERNEL.ELF` per UEFI-Dateisystem, gemeinsame `BootInfo`-v2-ABI in `libs/angel-bootinfo` inkl. `kernel_entry`, ELF-PT_LOAD/BSS-Laden, `ExitBootServices`, RDI-Handoff; Boot-Test prüft die separate Datei und `bootinfo` PASS |
| Heap-Redzones/Leak-Tracking | **implementiert:** 8-Byte-Slot-Header, Guard-Bytes im Slab und 16-Byte-Guard bei Large-Allokationen, `redzone_corruptions`, Live-Block-Ansicht; Selbsttest 50 Checks inklusive absichtlicher Slab-/Large-Guard-Korruption |
| Bootzeit-Baseline | QEMU/TCG-Messung ca. 921 ms bis Prompt (mit Splash-Paint und Loader; vorher 914–972 ms); keine Hardware-Baseline |
| 60-s-Timer-Drift | **PASS**: 14 930 von 15 000 erwarteten Ticks, 4 ‰ Fehler |
| IOAPIC/GSI-Routing | **ISA-IRQ0/GSI 2 und AHCI-INTx/GSI 16 getestet:** `apic route`, 8 echte PIT-Zustellungen; `irq test`, 1 echte AHCI-IOC-Completion; 159 Gerätevektoren mit Bitmap-Allocator, PIRQ-Router; MSI/MSI-X und Brücken-Routing offen |
| One-Shot-Clockevent | **PASS:** LAPIC-One-Shot ~10 ms, HPET-Zeitbasis; periodischer Tick bleibt, tickless Idle offen |
| Bare-Metal-Abnahme | nicht möglich in dieser Umgebung |

Deshalb wird **M1 nicht als vollständig abgenommen** bezeichnet, auch wenn die
einzelnen Komponenten laufen.

## Build und Reproduzierbarkeit

- Build: `bash scripts/build.sh` → Kernel-ELF `build/kernel.elf`, Loader
  `build/esp/EFI/BOOT/BOOTX64.EFI` und Kerneldatei
  `build/esp/EFI/BOOT/KERNEL.ELF`.
- Verifizierter Kernel: **4 735 312 Byte**, SHA-256
  `bbd51fa98217e003c878d8c212fc8df4c6fcbe1e137af161dadfb604ee5757b0`.
- Ausgelieferte Kerneldatei `build/esp/EFI/BOOT/KERNEL.ELF`: **4 735 312 Byte**,
  identisch mit `build/kernel.elf` (SHA-256
  `bbd51fa98217e003c878d8c212fc8df4c6fcbe1e137af161dadfb604ee5757b0`).
- Verifizierter UEFI-Loader: **14 848 Byte**, SHA-256
  `b6dd95723151b95ef1701d6154d7c83d490f77950c69302f2e66fd9fff031cc8`.
  Der Loader enthält kein Kernel-Image mehr; er liest `KERNEL.ELF` zur Laufzeit.
  Der finale **193-Assertion-Lauf mit 2 vCPUs** wurde mit diesem Build
  ausgeführt (`build/serial.log`) und war vollständig PASS. Der 4-vCPU-Lauf
  nach den Persistenzänderungen ist offen.
- Das Image enthält das invertierte Banner (3,8 MiB RGBA) und den 13x15-Font.
  Ohne Asset bleibt der Hintergrund schwarz, die Live-Konsole läuft weiter.
- Rohabbild: 96 MiB (100 663 296 Byte); der Image-Hash wird nach dem
  Block-Layer-Build neu erzeugt und ist wegen FAT-Zeitstempeln nicht über
  Builds hinweg reproduzierbar.
- Der Boot-Test startet über den echten Loader und prüft `bootinfo`,
  Map-Reparse, SMEP/SMAP, AP-Onlining und den Shell-Pfad.
- User-Images: 30 ELF-Dateien in `build/user/`, gebaut von
  `scripts/build-user.sh`.
- Installer-Binary: **4 729 344 Byte**, SHA-256
  `a63a11f17b7ffa31eb9f73c6e4efc5c47f41712e395f6c48a872a6c5056dc69e`.
- Installer-Image: **67 108 864 Byte**, SHA-256
  `8fe8bece22c83f7620f9ce4f4b721f431c20467aecb835578fcb476e49c8be14`
  (Zeitstempel im FAT machen den Hash nicht buildübergreifend reproduzierbar).
- Installer-Test: `bash scripts/test-installer.sh`; Logs
  `build/installer-test-install.log`, `build/installer-test-boot.log`.
- Installiertes Testabbild `build/installer-target.img`: **134 217 728 Byte**,
  SHA-256 `a580b7ac5749d02e434a23023c5a8c5e0d007c088d941878e600f59e796e1fc6`
  (FAT-Zeitstempel, daher nicht buildübergreifend reproduzierbar).
- Tests: `bash scripts/test.sh` (2 vCPUs), `ANGEL_TEST_CPUS=4 bash scripts/test.sh`.

## Dokumentation

| Dokument | Inhalt |
| --- | --- |
| `PROCESS_ARCHITECTURE.md` | Prozess-/Thread-Modell, Lebenszyklus, Reaping |
| `SYSCALL_ABI.md` | Syscall-Nummern, Register, Fehler, Pointerprüfung |
| `BOOTINFO.md` | echter Loader-/Kernel-Split, BootInfo v2, separates `KERNEL.ELF`, RDI-Handoff, Grenzen |
| `ELF_LOADER.md` | Validierung, PT_LOAD, W^X, BSS, Grenzen |
| `USER_RUNTIME.md` | C-Runtime, Apps, `ush`, `id`, Build |
| `USERS.md` | persistente Accounts, root/angel, echte VFS-Homes, UID/GID, `su`/`sudo` |
| `LANGUAGES.md` | C/C++/Rust-`no_std` und nativer Python-3-Subset-Interpreter |
| `MEMORY_MANAGEMENT.md` | Buddy, Paging, User-Adressräume, Guard Pages, Heap-Redzones |
| `SECURITY_MODEL.md` | tatsächlich durchgesetzte und getestete Grenzen |
| `SCHEDULER_DESIGN.md` | implementierter Scheduler und offene Punkte |
| `BOOT_SPLASH.md` | GOP-Banner, Invertierung, Live-Konsole, Font, Tests, Grenzen |
| `PCI.md` | PCIe/ECAM, BARs, MSI/MSI-X-Erkennung, INTx-Grenzen |
| `INTERRUPTS.md` | IDT/IOAPIC, Vektor-Allocator, PCI-INTx-Router, AHCI-IRQ-Test, Grenzen |
| `STORAGE.md` | AHCI-Lese-/Schreibpfad, DMA-Evidenz, GPT-Parser, persistenter Verzeichnis-/Account-Store und Grenzen |
| `BAREMETAL.md` | GPT/FAT32-Rohabbild, USB-Schreiben, Firmware-Einstellungen, Hardwaregrenzen |
| `INSTALLER.md` | bootfähiger UEFI-Installer, GPT/FAT32-Schreibpfad, Readback, Bedienung und Grenzen |
| `TESTING_GUIDE.md` | Testkommandos, 193 Assertions, Persistenz-Slices |
| `TEST_REPORT_M3.md` | reproduzierbarer M2/M3-Testbericht |
| `KNOWN_LIMITATIONS.md` | vollständige Grenzenliste |
| `BLUETOOTH.md` | HCI-over-UART, Testcontroller, Evidenz und Grenzen |
| `PORT_MANAGER.md` | `manager`-Inventar für Netzwerk, Bluetooth, Disk, USB, Display, HDMI/DP |
| `NVME.md` | NVMe-Controller, Admin-/I/O-Queue, LBA-0-Read, Write/Flush-Test und Grenzen |
| ADRs 0001–0023 | Architekturentscheidungen; 0014/0015 User Mode, 0016 Boot-Splash, 0017 PCIe, 0018 AHCI/GPT, 0022 BootInfo, 0023 HCI-over-UART |
