# ADR-0005 — IRQ und Zeit: PIC/PIT nur als Bootstrap

**Status:** akzeptiert (M0); in M1 umgesetzt: ACPI-Discovery, LAPIC/IOAPIC initialisiert, LAPIC-Timer als Clockquelle mit PIT-Fallback (Details in ADR-0012)

## Kontext

M0 muss ohne ACPI und ohne APIC-Initialisierung Interrupts und eine Zeitbasis
bereitstellen. Der 8259-PIC und der PIT sind auf x86-64 immer vorhanden und ohne
Firmware-Informationen programmierbar. Für Multicore, MSI-X, IRQ-Affinität und
tickless Betrieb sind sie ungeeignet.

## Entscheidung

1. **M0:** PIC auf 0x20/0x28 umgemappt, nur IRQ0 (PIT) freigeschaltet; PIT Modus 3
   mit profilgesteuerter Frequenz; ISR auf eigenem Stack, EOI an den Master-PIC.
2. **M1:** ACPI-MADT/FADT parsen; LAPIC und IOAPIC initialisieren; LAPIC-Timer als
   Clockevent; PIT abschalten; HPET/PM-Timer als Fallback für die Clocksource.
3. **M2:** MSI/MSI-X, Vektor-Allocator, IRQ-Affinität; Threaded IRQs für lange
   Handler.
4. **Ticks:** Die Profil-Tickrate ist ein Bootstrap-Regler. „Ultra Low Latency"
   wird erst durch tickless Betrieb mit Deadline-Timern und Preemption-Punkten
   eingelöst; die 1000-Hz-Einstellung allein ist kein Latenzbeleg.
5. Die Profil-Policy (Platzierung, Migration, IRQ, I/O, NUMA) bleibt als Datenmodell
   bestehen und wird vom Scheduler/IRQ-Layer konsumiert, sobald dieser existiert.

## Konsequenzen

- Positiv: M0 funktioniert ohne ACPI; die Ablösung ist lokal begrenzt (PIC/PIT sind
  in `interrupts.rs` gekapselt).
- Negativ: Bis M1 gibt es keine IRQ-Affinität, keine MSI und keine Skalierung.
- Messung: Der Wechsel PIT → LAPIC wird mit Timer-Drift und Interrupt-Rate belegt.
