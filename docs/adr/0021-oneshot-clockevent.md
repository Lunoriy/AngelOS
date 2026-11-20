# ADR 0021 — One-Shot-LAPIC-Clockevent mit HPET-Zeitbasis

**Status:** angenommen (19. November 2026)  
**Kontext:** Der Scheduler benötigt weiterhin periodische Ticks; dennoch soll
die Clockevent-Primitive unabhängig geprüft werden.

## Entscheidung

`apic oneshot` hält den periodischen LAPIC-Timer an, programmiert einen
One-Shot auf Vektor `0x51` für etwa 10 ms und wartet auf die Zustellung. TSC
und der aktivierte HPET-Hauptzähler messen die verstrichene Zeit. Danach wird
der periodische Scheduler-Timer wiederhergestellt.

Der HPET wird beim ACPI-Parsing über General Configuration Bit 0 aktiviert und
über `acpi::hpet_counter()` gelesen. Er ist eine unabhängige Zeitbasis für
diesen Test, nicht die Clockevent-Quelle.

## Konsequenzen

- QEMU/q35: `1 delivered in 10137 us | HPET 9992 us: PASS`.
- Der Kernel bleibt periodisch; **tickless Idle wird nicht behauptet**.
- Überlauf- und Timeout-Pfade sind bounded: maximal 100 ms Wartezeit, TSC-
  Differenzen saturieren, HPET-Delta wird als `wrapping_sub` behandelt.
- HPET als dauerhafte Clockevent-Quelle, Timer-Overflow-Interrupt und tickless
  Scheduling bleiben offen.
