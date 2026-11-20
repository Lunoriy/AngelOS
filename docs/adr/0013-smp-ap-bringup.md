# ADR-0013 — SMP: AP-Bring-up über INIT/SIPI und SMP-Spinlocks

**Status:** angenommen; M2 mit 2 und 4 vCPUs verifiziert (November 2026).
Scheduler, Threads, Preemption und IPIs sind inzwischen implementiert und in
`SCHEDULER_DESIGN.md` dokumentiert.

## Kontext

Die MADT nennt zwei CPUs (BSP APIC 0, AP APIC 1). Firmware-Enumeration ist kein
AP-Start. Der AP beginnt im Real Mode, muss in den Long Mode mit dem bereits
aktiven BSP-PML4 wechseln und einen eigenen Stack erhalten. Gleichzeitig müssen
Heap und Frame-Allocator von mehreren CPUs benutzt werden können.

## Entscheidungen

1. **Ein AP nach dem anderen.** Der BSP sendet INIT, wartet 10 ms, sendet zweimal
   SIPI (200 µs Abstand). Der zweite SIPI ist die Architekturvorgabe; der erste
   startet den AP in QEMU/OVMF zuverlässig. Jeder AP hat einen expliziten Zustand
   (`discovered`, `starting`, `online`, `failed`, `bsp`). `online` wird erst nach
   `angel_ap_entry` gesetzt, nie nach der MADT-Enumeration.
2. **Trampolin bei physisch 0x8000, SIPI-Vektor 0x08.** Der Blob wird aus
   `ap_tramp.S` gebaut, in eine reservierte Seite kopiert, vom BSP gepatcht
   (PML4, Entry, Stack, GDT-Pointer) und danach RX gemacht. Die Seite wird in
   `init_frames()` vor `seed_buddy()` reserviert, damit der Buddy sie nicht
   vergibt.
3. **Zwei GDT-Phasen.** Die lokale Trampolin-GDT liefert nur den 32-Bit-
   Codesegment-Deskriptor für den Paging-Setup. Vor dem 64-Bit-Far-Jump lädt der
   AP die bereits verifizierte BSP-GDT; damit teilen BSP und AP exakt dieselben
   64-Bit-Code-/Datenselektoren. Der AP setzt `EFER.LME|NXE`, `CR4.PAE`,
   `CR0.PG|PE|WP` und springt per Far-Jump.
4. **Per-CPU über GS.** Jeder AP erhält einen 16-KiB-Kernelstack und eine
   `PerCpu`-Struktur (APIC-ID, Zustand, Worker-Zähler, Stack-Top). Die GS-Basis
   wird mit `IA32_GS_BASE` auf die jeweilige Struktur gesetzt.
5. **SMP-Spinlocks, Ordnung HEAP → FRAME.** Heap und Buddy-Metadaten werden
   getrennt serialisiert. Der Heap hält sein Lock beim Frame-Alloc; kein Pfad
   nimmt die Locks in umgekehrter Reihenfolge. Die Allocator-Eintritte maskieren
   Interrupts vor dem Lock und stellen den vorherigen IF-Zustand erst nach dem
   Unlock wieder her. Damit kann ein Interrupt-Handler keine halb aktualisierte
   Free-List sehen.

## Konsequenzen

- Positiv: Der AP führt echten, unabhängigen Code aus; zwei CPUs können
  gleichzeitig allokieren und freigeben. Der Test ist reproduzierbar:
  `[smp] parallel` und `[smp] alloc` in `scripts/test.sh` mit `-smp 2`.
- Positiv: Der Scheduler nutzt Per-CPU-Run-Queues; Timer, Reschedule-, Wake- und
  TLB-IPIs laufen. `[sched] threads` und `[smp] ipi` sind mit 2 und 4 vCPUs PASS.
- Negativ zum Zeitpunkt dieser ADR: kein per-CPU-TSS/IST. **Nachtrag
  (2026-11-20):** Per-CPU-GDT/TSS/IST sind inzwischen implementiert; APs laden
  ihre eigenen Strukturen in `angel_ap_entry`. Kernel-Pool-Work-Stealing ist
  ebenfalls implementiert (`sched steal`); ein Parallel-User-Stresstest und
  User-Thread-Migration fehlen weiterhin.
- Negativ: Frame-/Heap-Locks sind interrupt-sicher, aber Lock-Debugging
  (Owner, Wartegraph) fehlt; die Ordnung ist dokumentiert und kommentiert,
  nicht zur Laufzeit geprüft.
- Die BSP-GDT wird vom AP nur gelesen; sie liegt im identitätsgemappten
  Kernel-Image. Eine spätere per-CPU-GDT/TSS muss diesen Pfad ablösen.

## Evidenz

- QEMU/OVMF, `-machine q35 -m 512M -cpu max -smp 2` und `-smp 4`.
- 2 vCPUs: `[ smp ] cpus 2 discovered | APs online 1/1`, `184799` Worker-Inkremente, `92158` Alloc/Free-Zyklen.
- 4 vCPUs: `[ smp ] cpus 4 discovered | APs online 3/3`, `274438` Worker-Inkremente, `85238` Alloc/Free-Zyklen (3 APs), 0 Fehler.
- Regression damals (M3-Stand): 59/59 Assertions PASS mit 2 und 4 vCPUs.
  Aktueller Stand: 193 Assertions auf 2 vCPUs PASS; der 4-vCPU-Lauf nach den
  Persistenzänderungen ist offen.
- 60-s-Drift: `apic drift 60` → 14 930/15 000 Ticks, 4 ‰ Fehler, PASS.
