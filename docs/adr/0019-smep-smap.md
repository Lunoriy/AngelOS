# ADR 0019 — SMEP/SMAP und STAC/CLAC um User-Kopien

**Status:** angenommen (19. November 2026)  
**Kontext:** M3-Härtung, Ring-3-Syscalls, QEMU/CPU mit SMEP/SMAP

## Entscheidung

Wenn CPUID SMEP/SMAP meldet, setzt AngelOS `CR4.SMEP` und `CR4.SMAP` auf dem
BSP in `paging::init()` und auf jedem AP in `angel_ap_entry()`.

- SMEP verhindert, dass Ring 0 Anweisungen aus User-Seiten ausführt.
- SMAP verhindert Ring-0-Datenzugriffe auf User-Seiten, solange `RFLAGS.AC`
  nicht gesetzt ist.
- Nur die drei validierten Syscall-Kopierpfade (`write`, `read`, `spawn`-Name)
  öffnen das Fenster mit `stac` und schließen es mit `clac`. Syscalls laufen mit
  `IF=0`; in diesem Fenster findet kein Scheduling statt.
- `FMASK` löscht AC beim Syscall-Eintritt.

## Begründung

Die U/S-Page-Bits schützen User vor Kernel-Speicher, aber nicht den Kernel vor
versehentlichen User-Zeigern. SMEP/SMAP ergänzen die bestehende
Zeigerprüfung um eine CPU-erzwungene Grenze. Das AC-Fenster ist bewusst klein
und nur um bereits gegen `user_range_ok` geprüfte Bereiche gelegt.

## Konsequenzen

- Auf CPUs ohne SMEP/SMAP bleiben die Bits aus; der Bootlog meldet dies.
- Die Härtung ist auf QEMU/OVMF mit `-cpu max` aktiv (`CR4.SMEP=yes`,
  `CR4.SMAP=yes`). Es gibt noch keinen Fault-Recovery-Test, der absichtlich
  aus User-Code in Ring 0 springt; ein solcher Fault wäre nach ADR-0003 fatal.
- Per-CPU-TSS/RSP0, Argumente/Env und ein vollständiger Fault-Recovery-Pfad
  bleiben offen.
