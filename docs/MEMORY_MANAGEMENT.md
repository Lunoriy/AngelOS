# ANGEL MEMORY — Design und Stand

**Status:** Buddy-Allocator, 4-Level-Paging, NX/W^X, SMP-Spinlocks,
per-Prozess-PML4, User-Mappings und Guard Pages sind implementiert und auf
QEMU/OVMF getestet. Demand Paging, COW, ASLR, VMAs und NUMA fehlen.

## 1. Physischer Speicher

### Boot

- Firmware-Memory-Map wird vor `ExitBootServices` in einen statischen Puffer
  kopiert.
- Die Bitmap dient als Boot-Allocator und zur Initialbefüllung; sie liegt in
  einer konventionellen Region mit 1 MiB Reserve.
- `mem test` schreibt/liest Muster über reservierte Frames.
- `mem stress 100000` prüft 100 000 Alloc/Free-Zyklen plus 1000
  Acht-Frame-Koaleszenz-Runden.

### Buddy (Orders 0–10)

- Free Lists pro Order, intrusiv in freien Blöcken; ein Free-Bit pro Block und
  Order.
- `alloc` nimmt die kleinste passende Order, splittet abwärts und trägt die
  Reste ein; `free` merged mit dem Buddy.
- Doppel-Free wird erkannt und verworfen.
- **SMP:** `FRAME_LOCK` serialisiert die Metadaten. `FrameIrq` maskiert
  Interrupts **vor** dem Lock und stellt den vorherigen IF-Zustand erst nach
  dem Unlock wieder her. Das ist wichtig, weil der Idle-Reaper einen
  Adressraum freigibt, während ein Timer einen User-Syscall wecken kann; ohne
  die Maskierung konnte ein User-`mmap` mit `IF=0` auf einem gehaltenen
  Frame-Lock spinnen. Der Fehler wurde mit `user info` → `user memtest` bei
  1000 Hz reproduziert und behoben.
- Lockordnung: **HEAP → FRAME**. Kein Pfad nimmt sie umgekehrt.
- Grenzen: eine Allokation max. 4 MiB; keine Per-CPU-Magazine, keine
  Redzones pro Slot und pro Large-Allokation; Live-Block-Zähler, aber kein
  automatischer Leak-Report pro Aufrufer.

## 2. Kernel-Adressraum

- Eigene 4-Level-PML4, eigenes CR3, 2-MiB-Identitätsmapping des bekannten RAM.
- Das geladene PE-Image wird an seinen Grenzen in 4-KiB-Seiten gesplittet:
  Text RX, Rodata RO+NX, Daten RW+NX, Heap/Stacks RW+NX.
- `EFER.NXE` und `CR0.WP` sind aktiv; `vm test` prüft die effektiven Rechte.
- MMIO (LAPIC/IOAPIC/HPET) wird identisch, RW, NX und uncached (`PCD`/`PWT`)
  gemappt.
- User-Mappings sind im Kernel-Adressraum **nicht** enthalten; der Kernel
  erreicht User-Frames über die Identitätsabbildung der physischen Adresse.

## 3. Per-Prozess-Adressraum (M3)

`paging::create_user_root()`:

1. allokiert eine zeroed PML4;
2. kopiert die Kernel-PDPT-Einträge (Supervisor, identisch);
3. lässt die User-Hälfte (PDPT-Index 1) leer.

Damit sieht jeder Prozess denselben Kernel-Code und dieselben Kernel-Daten,
aber eigene User-Seiten. Ein Prozess kann keine fremde User-Seite adressieren,
weil ihre PML4 sie nicht enthält.

### Adressfenster

| Bereich | Verwendung |
| --- | --- |
| `0x0000_0000..0x4000_0000` | Kernel / nicht für User gemappt |
| `0x4000_0000..0x8000_0000` | User-Fenster (`USER_BASE..USER_LIMIT`) |
| `0x4000_0000` | ELF-Basis |
| `0x4FFF_0000` | Guard-Page des Stacks |
| `0x4FFF_1000..0x5000_0000` | 15 Stack-Seiten |
| `0x5000_0000` | Stack-Top / RSP-Start |
| `0x6000_0000..` | `mmap`-Bump-Bereich |

### Rechte

| Inhalt | Flags | Ergebnis |
| --- | --- | --- |
| ELF-Text | `R|X` | RX, User |
| ELF-Rodata | `R` | RO+NX, User |
| ELF-Daten/BSS | `R|W` | RW+NX, User |
| Stack | `R|W` | RW+NX, User |
| `mmap` ohne `PROT_EXEC` | `R`/`RW` | RO/RW+NX |
| `mmap` mit `PROT_EXEC` | `R|X` | RX |
| `mmap` mit `W|X` | — | abgelehnt |
| Guard-Page | — | nicht gemappt |

`paging::user_range_ok(root, ptr, len, writable, executable)` prüft jede Seite
über die **Prozess-PML4**: Bereich, Overflow, Mapping, U/S, Schreib- und
Ausführbarkeit. Syscalls dereferenzieren erst nach dieser Prüfung.

### Erzeugen und Zerstören

- `map_user_page` alloziert ggf. PDPT/PD/PT-Seiten aus dem Buddy und trägt die
  physische Adresse mit U/S=1 ein.
- `unmap_user_page` entfernt den Eintrag und invalidiert die TLB-Seite.
- `destroy_user_root` läuft **nur** über PDPT-Index 1 und gibt ausschließlich
  User-Page-Table-Seiten frei. Die kopierten Kernel-Einträge werden nie
  freigegeben.
- Der Idle-Reaper zerstört den Adressraum, nachdem der Thread nicht mehr
  läuft; der Prozess-Slot kann vorher freigegeben werden.
- `user cleanup` zeigt 8 Prozesse, 8 reaped, **0 Frame-Delta**.

### TLB

- Jeder Prozesswechsel lädt eine andere CR3 (flush).
- `invlpg` für einzelne Unmappings.
- SMP-TLB-Shootdown-IPI mit Ack ist vorhanden und in M2 getestet. Er wird
  heute nicht für gleichzeitige User-Adressraumänderungen auf mehreren CPUs
  benötigt, weil ein Prozess einen Thread hat; das ist eine Grenze, keine
  allgemeine Garantie.

## 4. Heap

- Acht Slab-Klassen 8–1024 B, eine 4-KiB-Seite pro Slab, Header 64 B,
  intrusive Free List.
- Größere Objekte/Alignment > 16 B gehen an den Buddy (max. 4 MiB).
- `GlobalAlloc` für `Box`/`Vec`; `alloc_zeroed`, `realloc` in-place bei
  ausreichender Kapazität.
- `IrqGuard` + `HEAP_LOCK`, Lockordnung HEAP → FRAME.
- Diagnose: Doppel-Free, Fremdzeiger, Guard-Korruption, `heap audit`, `heap trim`;
  50 Checks (inklusive absichtlicher Slab-/Large-Redzone-Korruption).
- Offen: automatischer Leak-Report pro Aufrufer, Per-CPU-Magazine.

## 5. Fault-Verhalten

| Fall | Verhalten |
| --- | --- |
| Kernel-Fault | Exception-Dump, Halt (bewusste Stage-2-Policy) |
| User-Fault (Guard, U/S, NX, RX-Schreiben) | Prozess beendet, Kernel und Shell bleiben aktiv |
| Ungültiger Syscall-Zeiger | `-1`, kein Fault |
| OOM im User-`mmap` | sauberes Zurückrollen bereits gemappter Seiten, `-1` |
| OOM im ELF-Loader | Root zerstören, Prozess entsteht nicht |
| Doppel-Free | erkannt/verworfen, kein stiller Korruptionspfad |

## 6. Tests

| Test | Ergebnis |
| --- | --- |
| `mem test 8` | 8 Frames geschrieben/gelesen: PASS |
| `mem stress 100000` | 100 000 Zyklen + 1000 Koaleszenz: PASS |
| `vm test` | map/translate/unmap + NX/W^X: PASS |
| `heap test` | 50 Checks: PASS |
| `smp alloc` | parallele Alloc/Free: PASS, 0 Fehler |
| `user memtest` | mmap/write/read/munmap: PASS |
| `user isolation` | getrennte Adressräume: PASS |
| `user cleanup` | 0 Frame-Leak: PASS |
| `user security` | Guard/U/S/NX-Faults: PASS |

## 7. Offene Punkte

- Demand Paging, COW, Swap, VMAs mit Datei-Backing.
- ASLR/KASLR.
- Per-CPU-TSS ist vorhanden; ein Dauerlast-Test für gleichzeitige User-Prozesse
  auf mehreren CPUs fehlt.
- Automatischer Leak-Report pro Aufrufer (Live-Zähler vorhanden).
- NUMA/SRAT/SLIT.
- Guard Pages auch für Heap-/mmap-Enden (heute nur Stack).
- 5-Level-Paging/LA57 ist nicht aktiv.
