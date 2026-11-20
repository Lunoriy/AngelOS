# ANGEL SECURITY — Modell und M3-Stand

**Status:** Ring-3-Isolation implementiert und auf QEMU/OVMF getestet. Das ist
**keine** vollständige Sicherheitszusage. Die folgende Tabelle trennt
durchgesetzte Maßnahmen von geplanten.

## 1. Bedrohungsmodell (aktueller Ausschnitt)

| Angreifer | Fähigkeiten | Heute relevant |
| --- | --- | --- |
| Fehlerhafte User-Anwendung | Code im eigenen Adressraum, beliebige Syscall-Argumente | ja |
| Böswillige User-Anwendung | versucht Kernel-Speicher, fremde Prozesse, Rechteausweitung | ja, im Rahmen der unten genannten Grenzen |
| DMA-Gerät | beliebiger Speicherzugriff | nein, es gibt keine Treiber/IOMMU |
| Netzwerk | Pakete | nein, kein Netzwerk |
| Physisch/Firmware | Boot-Medien, RAM, Firmware | nicht gelöst |

Nicht im Modell: Seitenkanäle, kompromittierte Firmware, bösartige CPU,
Hardware-Fault-Injection.

## 2. Durchgesetzt und getestet

| Schutz | Implementierung | Test |
| --- | --- | --- |
| Ring 0 / Ring 3 | GDT `0x08/0x10` Kernel, `0x33/0x2B` User, IRETQ/SYSRET | `ring` liest `CS=0x33`, `CPL=3` |
| U/S-Page-Bits | User-Mappings `U/S=1`, Kernel-Mappings supervisor-only | `kernelaccess` liest `0x100000` → #PF, Prozess stirbt |
| NX | `EFER.NXE`; Daten/BSS/Stack/Heap NX; Code RX | `codewrite` schreibt auf RX → #PF |
| W^X | ELF-Loader lehnt `PF_W|PF_X` ab; `mmap` lehnt `PROT_WRITE|PROT_EXEC` ab | `badwx.elf` → `WriteExecute`; `syscall_test` W+X |
| `CR0.WP` | aktiv; Kernel schreibt nicht versehentlich in RO-Seiten | `vm test` prüft WP |
| SMEP/SMAP | `CR4.SMEP`/`SMAP` auf BSP und AP, wenn CPUID sie meldet; `stac/clac` nur um validierte User-Kopien | Bootlog `CR4.SMEP=yes CR4.SMAP=yes`; `user test`/`security`/`ush` PASS |
| Private Adressräume | eigene PML4 pro Prozess; User nur PDPT-Index 1 | `isolation`; `memtest`; `cleanup` |
| Guard-Page | 15 Stack-Seiten, eine unmapped darunter | `fault`, `stackoverflow` |
| Syscall-Zeigerprüfung | `user_range_ok` über Prozess-PML4, Längenlimit 1 MiB | ungültiger Zeiger → `-1`, kein Fault |
| Ungültige Syscall-Nummern | Default → `-1` | `syscall_test` |
| ELF-Validierung | Header, Segmente, Alignment, Overlap, Entry, W^X vor Allokation | 3 malformed Images |
| Prozess-Exit | User-Fault beendet nur den Prozess; Kernel bleibt bedienbar | `user security` |
| FD-Prüfung | FD-Bitmaske 0–2; Doppel-Close → Fehler | `syscall_test` |

Die U/S-Trennung schützt **User vor Kernel-Speicher**. Zusätzlich verhindert
SMAP Ring-0-Datenzugriffe auf User-Seiten außerhalb der bewusst kleinen
`stac/clac`-Fenster; SMEP verhindert Ring-0-Ausführung aus User-Seiten. Die
Fenster liegen nur um Bereiche, die vorher mit `user_range_ok` geprüft wurden,
und Syscalls haben `IF=0`, sodass dort kein Scheduling stattfindet. Ein
Fault-Recovery-Test für einen absichtlichen SMEP/SMAP-Verstoß fehlt weiterhin,
weil Faults nach ADR-0003 fatal sind.

## 3. Nicht aktiv / nicht vorhanden

- **Kein ASLR/KASLR.** Code bei `0x4000_0000`, Stack bei `0x5000_0000`,
  mmap bei `0x6000_0000`; Kernel-Image identitätsgemappt.
- **Keine Capabilities/Handles.** Nur FD 0–2; kein Rechtesystem.
- **Kein IOMMU.** Es gibt noch keine DMA-Treiber; sobald sie kommen, ist das
  eine offene Lücke.
- **Kein Secure Boot, keine Signaturen, keine Krypto.**
- **Kein Audit-Ringpuffer, keine Login-Sitzung.** Es gibt persistente Konten
  und Passwort-Tags auf `AngelData`; der Tag ist ein FNV-1a-Prototyp, kein
  sicherer Passwort-Hash, und der Store ist nicht verschlüsselt.
- **Kein Stack-Protector/TLS** in User-Programmen.
- **Ein Thread pro Prozess.** Es gibt keine Shared-Memory- oder
  Thread-Isolationsfrage, weil es noch keine Threads in einem Prozess gibt.
- **Per-CPU-TSS/RSP0/IST sind vorhanden.** Jede CPU besitzt eigene
  GDT/TSS-Strukturen; `arch::set_rsp0` adressiert nur die aktuelle CPU. Der
  SMP-Test startet Ring-3-Prozesse auf AP 1 und parallel auf allen Online-CPUs.
  Das ist ein getesteter QEMU/OVMF-Pfad, keine vollständige SMP-Sicherheitszusage.

## 4. Syscall-Grenze im Detail

1. `syscall` betritt den Kernel mit `IF=0` (FMASK) und wechselt auf den
   Kernel-Stack des Threads.
2. Der Dispatcher prüft Prozess, Root, Pointerbereich, Mapping, Rechte, Länge
   und FD.
3. `copy_user_bytes`/`copy_user_string` dereferenzieren erst nach der Prüfung;
   SMAP wird für genau diesen kopierenden Abschnitt mit `stac`/`clac` geöffnet.
4. Ein Fehler ist `-1`; kein Panic, kein Halt.
5. `exit`/User-Fault setzen den Prozess auf ZOMBIE; der Idle-Reaper zerstört
   den Adressraum.
6. `sysretq` stellt CS/SS/RSP/RFLAGS wieder her. Die User-RSP wird im
   Syscall-Frame gespeichert, damit ein blockierter Syscall nicht von einem
   anderen Thread überschrieben wird.

## 5. Explizit getestete Angriffe

| Angriff | Erwartung | Ergebnis |
| --- | --- | --- |
| Lesen von Kernel-Adresse `0x100000` | #PF, nur Prozess stirbt | PASS (`cr2=0x100000`) |
| Schreiben auf RX-Code | #PF, nur Prozess stirbt | PASS (`cr2=0x40000180`) |
| Schreiben unter den Stack (Guard) | #PF, nur Prozess stirbt | PASS (`cr2=0x4fff0000`) |
| Stack-Overflow | Guard-Fault, nur Prozess stirbt | PASS |
| Kind schreibt in „gemeinsame“ VA | Elternwert bleibt unverändert | PASS |
| `write` mit unmapped Zeiger | `-1` | PASS |
| Syscall-Nummer `0x7fffffff` | `-1` | PASS |
| `mmap(PROT_WRITE|PROT_EXEC)` | `-1` | PASS |
| `munmap` eines unmapped Bereichs | `-1` | PASS |
| Doppeltes `close(2)` | zweites `-1` | PASS |
| `bad.elf`, `badmagic.elf`, `badwx.elf` | vor Allokation abgelehnt | PASS |
| 8 Prozesse erzeugen/beenden | 8 reaped, 0 Frame-Leak | PASS |

## 6. Was daraus **nicht** folgt

Erfolgreiche Ring-3-Ausführung und diese Negativtests beweisen **keine**
vollständige Sicherheit. Es fehlen unter anderem ASLR, Capabilities, IOMMU,
ein Fault-Recovery-Test für SMEP/SMAP, Fuzzing über längere Zeit,
Nebenläufigkeits-Tests mit mehreren User-Threads und Bare-Metal-Tests. Die Aussage dieses Dokuments ist eng:
die genannten Pfade verhalten sich auf QEMU/OVMF wie beschrieben.

## 7. Nächste Sicherheitsschritte (M3-Rest/M4)

1. Fault-Recovery-Tests für SMEP/SMAP und ein Dauerlast-SMP-User-Test.
2. ASLR für Stack, mmap und ELF-Basis; KASLR für den Kernel.
3. Capability-Handles für Dateien/Geräte, bevor Treiber entstehen.
4. IOMMU vor dem ersten DMA-Treiber.
5. Syscall-Fuzzing und ein Prozess-Isolationstest über echte getrennte
   physische Seitenadressen.
