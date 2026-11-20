# ADR 0020 — ISA-IRQ0 über den IOAPIC routen

**Status:** angenommen (19. November 2026)  
**Kontext:** M1, IOAPIC ist initialisiert, aber alle Redirections sind maskiert.

## Entscheidung

MADT-Interrupt-Source-Overrides werden geparst. Ein begrenzter Routing-Test
programmiert ISA-IRQ0 (PIT) auf ihre GSI und Vektor `0x50`, entsperrt die
Redirection für höchstens 200 ms und maskiert sie danach wieder. Der Handler
zählt nur Zustellungen und sendet LAPIC-EOI. Der periodische Scheduler-Tick
bleibt unverändert.

## Begründung

Damit wird zum ersten Mal ein echter Interrupt über den IOAPIC verarbeitet,
ohne einen Gerätetreiber oder einen allgemeinen IRQ-Stack zu behaupten. Der
Test ist reproduzierbar, bounded und kann bei fehlender Zustellung ehrlich
fehlschlagen.

## Konsequenzen

- QEMU/q35 zeigt `ISA IRQ0 -> GSI 2 -> vector 0x50` mit acht Zustellungen.
- Der PIC bleibt für den normalen Timer-Fallback zuständig; die getestete
  Redirection wird nach dem Test wieder maskiert.
- Das allgemeine Geräte-IRQ-Routing und ein 159-Vektor-Allocator
  (`0x60..0xFE`) sind inzwischen implementiert und mit `irq test`/`irq alloc`
  getestet; MSI/MSI-X, Affinität und threaded IRQs bleiben offen.
