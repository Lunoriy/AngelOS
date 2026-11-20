# ADR-0015 — Private Adressräume pro Prozess

**Status:** angenommen und implementiert (M3, November 2026), auf QEMU/OVMF
getestet.

## Kontext

Ring 3 allein isoliert keine Prozesse: ohne eigene Seitentabellen könnten zwei
User-Prozesse dieselben virtuellen Adressen auf dieselben physischen Seiten
abbilden. M3 verlangt getrennte Adressräume, Guard Pages, sauberes Aufräumen
und Schutz der Kernel-Mappings.

## Entscheidungen

1. **Eine PML4 pro Prozess.** `create_user_root` allokiert eine zeroed PML4
   und kopiert die Kernel-PDPT-Einträge. Der Kernel bleibt in jedem Adressraum
   sichtbar, aber supervisor-only.
2. **User nur in PDPT-Index 1.** `USER_BASE = 0x4000_0000`,
   `USER_LIMIT = 0x8000_0000`. `map_user_page` lehnt Adressen außerhalb dieses
   Fensters ab, auch wenn die Page-Table-Struktur es zulassen würde.
3. **Feste Layouts für den ersten Slice.** ELF ab `0x4000_0000`, Stack-Top
   `0x5000_0000`, 15 Stack-Seiten, Guard-Page bei `0x4FFF_0000`, `mmap` ab
   `0x6000_0000`. ASLR ist bewusst noch nicht implementiert.
4. **Guard Page ist nicht gemappt.** Ein Stack-Overflow oder ein Zugriff auf
   `0x4FFF_0000` erzeugt einen User-#PF; der Prozess stirbt, der Kernel
   bleibt aktiv.
5. **W^X pro Mapping.** ELF-Text RX, Rodata RO+NX, Daten/BSS RW+NX,
   Stack RW+NX; `mmap` lehnt `PROT_WRITE|PROT_EXEC` ab. `user_range_ok` prüft
   das tatsächliche NX-Bit.
6. **Zerstörung nur über PDPT-Index 1.** `destroy_user_root` gibt
   ausschließlich die User-Page-Table-Seiten frei. Die kopierten
   Kernel-Einträge dürfen nicht freigegeben werden. Ein früherer Fehler, der
   das tat, zerstörte LAPIC-/Kernel-Tabellen.
7. **Der Idle-Reaper besitzt die Zerstörung.** Ein Thread darf seinen eigenen
   Stack/die eigenen Tabellen nicht freigeben. Der Elternprozess gibt nur den
   Prozess-Slot frei; der Reaper zerstört den Adressraum nach dem Switch.
8. **Frame-Lock ist interrupt-sicher.** Der Reaper darf nicht mitten im
   Freigeben von einem Timer unterbrochen werden, während ein User-Syscall
   mit `IF=0` auf dem Frame-Lock spinnt. `FrameIrq` maskiert IF um den Lock.

## Konsequenzen

- Positiv: `isolation` zeigt, dass ein Kind dieselbe VA schreiben kann, ohne
  den Elternwert zu ändern; `multi` zeigt zwei getrennte Prozesse.
- Positiv: `user cleanup` zerstört acht Adressräume mit **0 Frame-Delta**.
- Positiv: `kernelaccess`/`codewrite` belegen U/S- und NX-Durchsetzung.
- Negativ: keine ASLR, kein Demand Paging, kein COW, keine Datei-VMAs.
- Negativ: ein Thread pro Prozess; keine geteilten Seiten zwischen Prozessen.
- Negativ zum Zeitpunkt dieser ADR: globaler TSS-RSP0. **Nachtrag
  (2026-11-20):** Per-CPU-TSS/GDT/RSP0/IST sind implementiert; ein
  Parallel-User-Dauerlasttest fehlt weiterhin.
- Negativ: SMP-TLB-Shootdown ist vorhanden, aber für den Ein-Thread-Fall nicht
  vollständig als User-Adressraum-Protokoll getestet.

## Evidenz

- `isolation: separate address spaces PASS`.
- `user cleanup    8 processes, 8 reaped, frames 117294 -> 117294 (delta 0)`.
- `[user] fault ... cr2=0x4fff0000` (Guard), `0x100000` (Kernel),
  `0x40000180` (RX).
- `memtest: mmap/write/read/munmap PASS`.
- `user smp: Ring-3 process on AP 1: PASS`.
