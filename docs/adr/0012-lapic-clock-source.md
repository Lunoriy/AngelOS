# ADR-0012 — LAPIC-Timer als Clockquelle, PIT als Bootstrap und Fallback

**Status:** angenommen (M1, November 2026)
**Kontext:** AngelOS! braucht einen präzisen, programmierbaren Tick für Profile und
den späteren Scheduler. Bis M1 war der PIT die einzige Quelle (1,193182 MHz,
Teiler-basiert, 100–1000 Hz).

## Entscheidung

1. ACPI MADT liefert LAPIC- und IOAPIC-Adresse; die im MSR `IA32_APIC_BASE`
   tatsächlich aktive LAPIC-Adresse gewinnt, ein MADT-Mismatch wird gemeldet.
2. LAPIC und IOAPIC werden über `paging::map_mmio` identisch, beschreibbar, NX und
   uncached (`PCD`/`PWT`) gemappt. Alle IOAPIC-Redirections werden initialisiert
   und **maskiert**; der PIC bleibt während der Übergangsphase die IRQ-Quelle.
3. Der LAPIC-Timer wird gegen den bereits kalibrierten TSC geeicht (Divide 16,
   Einmal-Lauf, TSC-Delta). Erst wenn innerhalb eines definierten Fensters echte
   Timer-Interrupts ankommen und die gemessene Rate innerhalb ±10 % liegt, wird
   die Quelle umgeschaltet; der PIT wird dabei am PIC maskiert.
4. Bei jedem Fehler (kein LAPIC, MMIO-Mapping fehlgeschlagen, x2APIC, keine
   Zustellung, Ratenabweichung) bleibt der PIT aktiv. Der Fehlergrund steht im
   Boot-Log und in `apic`.
5. Profilwechsel programmieren die aktive Quelle neu (`set_tick_hz`); schlägt das
   beim LAPIC fehl, wird dokumentiert auf den PIT zurückgefallen.

## Konsequenzen

- Der Tick ist unabhängig von der PIT-Hardware und je Profil fein einstellbar.
- Der PIT bleibt als bewusster Fallback erhalten, bis HPET und tickless Idle
  implementiert und getestet sind.
- IOAPIC-Routing, MSI/MSI-X und x2APIC sind **nicht** Teil dieser Entscheidung.
  Nachtrag: ADR-0020 testet ISA-IRQ0 über GSI 2; allgemeines Geräte-Routing,
  MSI/MSI-X und x2APIC bleiben offen.
- Die Kalibrierung hängt an der TSC-Genauigkeit. Ein nicht-invarianter TSC ist im
  Log sichtbar; auf solcher Hardware ist der PIT-Fallback vorzuziehen.
