# AngelOS! — Unsafe-Audit

Regel des Masterprompts: **Jede `unsafe`-Stelle braucht eine dokumentierte
Sicherheitsbegründung.** Dieses Dokument dokumentiert die Invarianten pro Modul; an
den kritischen Stellen (Firmware-ABI, Bitmap, Shell-Statics) steht die Begründung
zusätzlich inline als `// SAFETY:`.

**Stand:** M0 + M1-Slices + M2 (Threads, Scheduler, IPIs, SMP-Allocatoren) +
M3 (Ring 3, private PML4, Syscall-Frame, ELF-Loader, User-Fault) + GOP-Boot-Splash. Die frühere
Zählung von 351 Vorkommen in 15 Modulen wurde vor SMP erhoben; die neuen
Vorkommen sind noch nicht neu gezählt. Es gibt echte Nebenläufigkeit: BSP und
APs führen Threads aus, ein User-Prozess kann auf einem AP laufen. Heap- und
Buddy-Metadaten sind mit Spinlocks serialisiert; der Frame-Lock maskiert
zusätzlich Interrupts. Andere geteilte Statics (Shell, Serial, APIC-Info) sind
nicht vollständig SMP-auditiert. Ein vollständiger Audit aller Statics steht aus.

## 1. Gesamtinvarianten

1. **Threads auf BSP und APs:** Jeder Thread hat einen eigenen Kernelstack und
   einen gespeicherten Kontext. Der Timer-ISR allokiert keinen Speicher und
   ruft keine Shell-/Bench-/Profile-Funktion auf. Heap und Frame-Allocator
   maskieren Interrupts und nehmen zusätzlich ihr jeweiliges Spinlock
   (Ordnung HEAP → FRAME). Der Idle-Reaper darf nicht mitten im Freigeben
   unterbrochen werden; deshalb ist der Frame-Lock interrupt-sicher.
2. **Kein UEFI-Zugriff nach `ExitBootServices`.** Alle Firmware-Zeiger sind danach
   ungültig; der Code verwendet sie nicht mehr.
3. **Kernel-Identitätsmapping:** Kernel-Code/-Daten und Page-Table-Frames sind
   identisch gemappt. User-Adressräume sind private PML4s; der Kernel erreicht
   User-Frames über die physische Identität, nie über einen ungeprüften
   User-Zeiger.
4. **Ring 0 und Ring 3:** `in`/`out`, `lgdt`, `ltr`, `lidt`, `sti`/`cli` sind
   CPL0. User-Code läuft mit CS=0x33/CPL3; der Kernel führt keinen User-Code in
   Ring 0 aus. Der Übergang erfolgt per IRETQ/SYSRET, der Rückweg per
   validiertem Syscall-Frame.

## 2. Modulmatrix

| Modul | Unsafe-Bereiche | Invariante / Begründung | Bei Verletzung |
| --- | --- | --- | --- |
| `uefi.rs` | Firmware-Funktionszeiger (`transmute`), statischer Map-Puffer | Tabellenindizes sind UEFI-Spec-konstant (4 = GetMemoryMap, 26 = ExitBootServices); Signaturen entsprechen der EFI-ABI (`extern "efiapi"`); Puffer lebt statisch bis zum Handoff | Falscher Index/ABI → undefiniertes Verhalten, Firmware-Crash |
| `arch.rs` | `static mut GDTS/TSSES/Stacks` je CPU, `lgdt`, `ltr`, Segment-Reload | Jede CPU schreibt nur ihren Slot; BSP rebindet bei abweichendem MADT-Index, APs installieren vor Idle/Scheduler; Deskriptoren sind vorher vollständig initialisiert; Stacks sind statisch und aligned | Falscher Descriptor → #GP/#TS, Dreifach-Fault |
| `interrupts.rs` | IDT-Static, IST-Stacks, `global_asm!`-Stubs, Port-I/O, `sti/hlt` | Frame-Layout ist in Asm und Rust identisch (5 Wörter + Vektor/Error); IST1 ist für alle Exceptions gesetzt; Port-I/O nur CPL0 | Falsches Frame-Layout → falscher RIP/Stack, Halt ohne Diagnose |
| `memmap.rs` | Bitmap-Zeiger, Buddy-Free-Listen in freien Frames, `static mut`-Zähler | Bitmap liegt in einer aus der UEFI-Map reservierten Region; Blockindex < `FRAME_TOTAL >> order`; Frames sind exklusiv vergeben; Free-List-Links stehen nur in freien Blöcken | Out-of-bounds-Bitmap oder doppelt verlinkter Block → Speicherkorruption |
| `paging.rs` | Page-Table-Zeiger, CR3-Lesen/Schreiben, `invlpg` | Tabellen kommen zeroed vom Buddy; jede Walk-Stufe prüft das Present-Bit, `HUGE` wird abgelehnt, wo eine 4-KiB-Tabelle nötig ist; `invlpg` nur für gemappte/unmappte eigene Adressen | Falscher Tabellenzeiger → Fault/Dreifach-Fault |
| `apic.rs` | MMIO-Registerzugriffe (`volatile`), MSR-Zugriffe, Interrupt-Guard | LAPIC/IOAPIC/HPET werden erst nach `map_mmio` berührt; alle Registeroffsets sind Architekturkonstanten; `rdmsr`/`wrmsr` nur CPL0 und nur mit erhaltenen Bits; der Timer-Guard stellt IF wieder her | Falscher Offset oder ungemappte Seite → Fault mit Dump/Halt; kein stiller Fehlzugriff |
| `image.rs` | Rohe PE-Header-Lesezugriffe beim Scannen nach dem geladenen Image | Jeder Kandidat wird über DOS-/PE-Signatur, Maschinentyp, `SizeOfImage`, Sektionsanzahl und Tabellenlänge validiert; der Scan bleibt innerhalb des identitätsgemappten RAM und unterhalb des Ankers | Falsch erkannter Header → W^X wird nicht aktiviert (Fallback), nie eine ungeprüfte Sektion |
| `heap.rs` | Slab-Header und Free Lists in geliehenen Seiten, `GlobalAlloc`, große Blöcke über den Buddy | Jede Seite kommt zeroed vom Buddy; Magic, Klasse und Slot-Geometrie werden vor jedem Zugriff geprüft; Free-List-Links stehen nur in freien Slots; Doppel-Free und Fremdzeiger werden verworfen; Interrupts sind maskiert | Beschädigter Header oder doppelt verlinkter Slot → Speicherkorruption (durch Audit und Guards abgefangen, nicht ausgeschlossen) |
| `acpi.rs` | Rohe Lesezugriffe auf Firmwaretabellen, Checksummen, Zeiger aus RSDP/XSDT | Jede Tabelle wird vor dem Parsen über Länge (36 B–1 MiB) und Checksumme validiert; Eintragslängen werden gegen die Tabellenlänge geprüft; RSDP kommt aus der UEFI-Konfigurationstabelle | Korrupte Tabelle → definierter Skip, im schlimmsten Fall Fault mit Dump |
| `shell.rs` | `static mut Shell`, `static mut LINE`, `&'static mut`-Accessor | Zugriff nur aus der Shell-Schleife; keine Reentranz; Interrupts fassen diese Daten nicht an | Zwei gleichzeitige `&mut` → UB (bekannte Schwäche, siehe §3) |
| `serial.rs` | Port-I/O (`in`/`out`) | CPL0, COM1 nach Firmware-Init vorhanden; Ausgabe kann von BSP- und AP-Threads kommen, ist byteweise, nicht als Zeile serialisiert | Falscher Port → verlorene Ausgabe; verschachtelte Zeilen sind möglich (kein Serial-Lock) |
| `sched.rs` | rohe Thread-/Kontextzeiger, `angel_jump_context`, Zombie-Liste, Run-Queues | Threads werden nur nach erfolgreicher Queue-/Zombie-Operation freigegeben; ein Thread gibt nie seinen eigenen Stack frei; der Kontextframe liegt im eigenen Kernelstack; Queues und Zombies sind SpinLock-geschützt | Doppeltes Enqueue/Free → Korruption; der Frame-Lock/IRQ-Guard verhindert Reaper-Timer-Deadlock |
| `process.rs` | Prozess-Slots, `AtomicU8/U32/U64`, PML4-Zeiger | Slot per CAS reserviert; Felder vor Thread-Publikation gesetzt; `wait` prüft direkte Elternschaft; Adressraum wird nur vom Reaper zerstört | Race auf einem Slot → falsche PID/Leak; slot-Reuse nach Wait ist beabsichtigt |
| `syscall.rs` | User-Zeiger, Syscall-Frame, `sysretq`, `copy_user_*` | Bereich/Overflow/Mapping/Rechte werden über die Prozess-PML4 geprüft, bevor dereferenziert wird; Länge ≤1 MiB; User-RSP lebt im Kernel-Frame; `sysretq` nur mit gespeichertem CS/SS/RSP | Fehlerhafte Validierung → Kernel-Fault; ein unmapped User-Zeiger liefert `-1` |
| `user.rs` | ELF-Image, Stack-Frames, PML4, `spawn` | Images sind eingebettet und validiert; Stack wird über physische Frames geschrieben, nicht über aktives CR3; Guard-Page ist unmapped; User-Fault ruft `exit_code(-1)` | Falscher Frame/Stack → User-Fault; Kernel bleibt aktiv |
| `splash.rs` | GOP-Firmwarezeiger, Framebuffer-`write_volatile`, statische `Screen` | GOP wird nur vor `ExitBootServices` benutzt; Auflösung/Stride/Format/Basis/Größe werden validiert, die Zieladresse bleibt innerhalb der gemeldeten Framebuffer-Größe; das Asset wird per Magic/Länge/Dimensionen geprüft | Falscher Modus → Clear wird abgelehnt; kein Firmware-Zeiger nach dem Handoff |
| `elf.rs` | Lese-Zeiger auf eingebettete Bytes, `translate_in` | Alle Offsets/Längen werden gegen `bytes.len()` und das User-Fenster geprüft; kein ELF-Zeiger wird als Kernel-Zeiger benutzt; W^X vor Allokation | Malformed Image → `Error`, kein Prozess |
| `bench.rs` | `static mut`-Puffer, volatile Reads/Writes, `rdtsc` | Puffer sind exklusiv für `bench`, aligned, werden nur im Messpfad berührt; `rdtsc` ist auf x86-64 immer verfügbar | Aliasing → falsche Messwerte |
| `main.rs` | `rdtsc`, atomare Statics | Atomics für Zeitstempel; keine rohen geteilten Zustände | — |
| `cpu.rs` | `cpuid`, `static mut INFO` | INFO wird im Boot geschrieben und danach nur gelesen; `set_tsc_hz` läuft ebenfalls im Boot | Falsche Feature-Bits → falsche Policy |
| `profile.rs` | `static mut CURRENT` | Nur aus dem Single-Threaded-Kontext (Boot/Shell) geschrieben und gelesen; der ISR liest stattdessen das atomare `PIT_HZ` | Profile-Race → falsche Tickrate |

## 3. Bekannte Schwächen (ehrlich)

1. **`shell()` liefert `&'static mut Shell`.** Solange niemand gleichzeitig
   `shell()` und `shell_ref()` hält, ist das praktisch unkritisch, aber formal UB,
   wenn beide Referenzen überlappen. Fix in M1: Shell besitzen und `&mut`
   durchreichen, oder `UnsafeCell` mit dokumentiertem Zugriffsprotokoll.
2. **Firmware-ABI über `transmute`.** Die Signaturen sind handgeschrieben; ein
   Tippfehler wäre erst zur Laufzeit sichtbar. Der Boot-Test deckt die beiden
   benutzten Funktionen ab, aber nicht die gesamte Tabelle.
3. **Keine `unsafe`-Lint-Absicherung.** `unsafe_op_in_unsafe_fn` ist nicht erzwungen;
   in `heap.rs` gibt es `unsafe fn` (Slab-/Large-Pfad), deren Rümpfe explizit
   `unsafe`-Blöcke verwenden. Der Lint wird in M1 erzwungen.
4. **Raw-Statics statt `UnsafeCell`.** Heap-Klassen und -Zähler sind jetzt durch
   `HEAP_LOCK` geschützt, die Buddy-Metadaten durch `FRAME_LOCK`; die Per-CPU-
   Strukturen verwenden Atomics. Andere Roh-Statics (Shell, Serial, APIC-Info)
   sind noch nicht SMP-auditiert; sie werden derzeit nicht von APs beschrieben.
5. **Große Allokationen: Doppel-Free nur begrenzt erkennbar.** Nach dem Freigeben
   gehört der Block dem Buddy; ein zweiter Free wird dort über das Free-Bit
   abgefangen, solange der Block nicht erneut vergeben wurde. Ein Header-Marker
   im freigegebenen Block wäre ein Schreibzugriff auf fremden Speicher und ist
   deshalb bewusst nicht implementiert.
6. **ACPI-Parser liest ohne Copy.** Er arbeitet direkt auf den physischen
   Firmwaretabellen (identity-mapped). Das ist korrekt, solange die Tabellen nicht
   freigegeben werden; sobald ACPI-Reclaim-Speicher wiederverwendet wird, muss der
   Parser auf Kopien umgestellt werden.

## 4. Prüfplan

- M1: Shell-Aliasing beseitigen; `unsafe`-Blöcke mit inline `// SAFETY:` versehen
  (vollständiger Pass, 351 Vorkommen); `#![deny(unsafe_op_in_unsafe_fn)]`.
  Priorität: `paging.rs`, `apic.rs`, `image.rs`, `heap.rs` und `acpi.rs`, weil dort
  Zeiger auf fremde Quellen (Firmware, MMIO, PE-Header, RSDP, freigegebene Frames)
  verarbeitet werden.
- M3-Rest: Threads pro Prozess und Parallel-User-Stresstest; per-CPU-TSS/
  RSP0/GDT/IST und SMEP/SMAP mit `stac/clac` sind umgesetzt; vollständiger
  SMP-Audit der geteilten Serial-/Shell-/APIC-Statics.
- M2-Rest: Lock-Owner/Wartegraph-Debugging, Migration/Load-Balancing, NUMA.
- Laufend: Jeder neue `unsafe`-Block braucht im Review eine Begründung, sonst wird
  er nicht gemerged.
