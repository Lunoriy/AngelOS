# ANGELOS! — Interrupts, IOAPIC und Clockevents

**Stand:** 20. November 2026. Alle Angaben sind QEMU/OVMF-Ergebnisse; keine
physische Hardware.

## 1. Bestehender Pfad

- Eigene IDT mit 32 Exception-Gates, LAPIC-Timer, drei IPI-Vektoren und
  Spurious-Gate.
- PIC auf `0x20/0x28` umgemappt; PIT-Channel 0 ist der Bootstrap-Timer und
  bleibt der Fallback, wenn die LAPIC-Kalibrierung scheitert.
- LAPIC-Timer löst nach Kalibrierung und beobachteter Zustellung den PIT als
  periodische Scheduler-Quelle ab.
- IOAPIC wird über ACPI-MADT gefunden, MMIO wird uncached gemappt; bei der
  Initialisierung werden **alle** Redirections maskiert und zurückgelesen.

## 2. MADT-Interrupt-Source-Overrides

`acpi::parse_madt` liest jetzt Typ-2-Einträge (Interrupt Source Override):

- Bus 0 (ISA), Source-IRQ 0–15, GSI und MPS-INTI-Flags.
- `acpi::isa_irq_gsi(irq)` liefert die explizite Abbildung; ohne Override gilt
  die ISA-Identität.
- QEMU/q35 meldet fünf Overrides; ISA-IRQ0 wird auf **GSI 2** abgebildet.

Die Flags werden in Polarität (active-low) und Trigger (level) übersetzt.

## 3. IOAPIC-Routing-Test

`apic route` führt einen begrenzten, echten Routing-Test aus:

1. Voraussetzung: LAPIC-Timer ist die aktive Clockquelle, der PIC-Timer ist
   maskiert.
2. ISA-IRQ0 wird über die MADT-Abbildung auf GSI 2 programmiert, Ziel ist die
   aktuelle BSP-LAPIC-ID, Vektor `0x50`.
3. Die Redirection wird entsperrt; der PIT erzeugt weiterhin seine echten
   Timer-Interrupts.
4. Der Handler zählt Zustellungen und sendet LAPIC-EOI.
5. Nach mindestens acht Zustellungen oder 200 ms wird die Redirection wieder
   maskiert. Der periodische Scheduler-Tick bleibt unverändert.

Beobachtet in QEMU/q35:

```
[apic] irq        ISA IRQ0 -> GSI 2 -> vector 0x50 dest 0 | 8 delivered in 14627 us: PASS
```

Das ist der ISA-Timer-Pfad; er bleibt als unabhängige Gegenprobe zum
allgemeinen Geräte-Router bestehen.

## 4. Geräte-INTx-Routing (PCI)

`kernel/src/irq.rs` bildet PCI-INTx auf IOAPIC-GSIs ab:

- **Vektor-Allocator:** Eine Bitmap verwaltet 159 Gerätevektoren
  `0x60..0xFE`; `alloc_vector` liefert den niedrigsten freien Vektor,
  `free_vector` gibt ihn zurück. Je Vektor existiert ein eigener
  Assembly-Stub, eine IDT-Gate und ein Slot mit GSI, Ziel-LAPIC, Polarität,
  Trigger, Link/PIRQ, Geräteadresse, Handler und Delivery-Zähler. Feste
  Vektoren (Exceptions, PIC `0x20..0x2F`, LAPIC-Timer/IPIs, IOAPIC-Probe
  `0x50`, One-Shot `0x51`, Spurious `0xFF`) liegen außerhalb des Pools.
  `irq alloc` prüft Exhaustion, Einmaligkeit, Free/Reuse sowie die Ablehnung
  ungültiger und doppelter Frees.
- **PCI-Swizzle:** nur Root-Bus-Funktionen; Pin A–D wird mit
  `(slot + pin - 1) & 3` auf PIRQ A–D abgebildet (Pin A = 1). q35/ICH9 hat
  für die Slots 25–31 die feste Ausnahme INTA–INTD → PIRQA–PIRQD. Geräte
  hinter Brücken werden abgelehnt, weil deren Swizzle die sekundäre
  Busnummer benötigt.
- **GSI:** Das ICH9-LPC (`00:1f.0`, `8086:2918`) liest die PIRQ-Register
  `0x60..0x63`. Im APIC-Modus von q35 gilt die feste Abbildung
  **PIRQ A–D → GSI 16–19**; das Low-Nibble (`0x0a`/`0x0b`) ist nur die
  Legacy-PIC-Route und wird hier nicht als GSI verwendet. Für andere
  Router bleibt das Low-Nibble der Fallback.
- **IOAPIC:** Die Redirection wird mit der aktuellen BSP-LAPIC-ID, dem
  allozierten Vektor und den aus ACPI übernommenen Polaritäts-/Trigger-Flags
  programmiert und entsperrt. `unroute` maskiert sie wieder.
- **Handler-Vertrag:** Der Handler muss die Geräteursache löschen; der
  Dispatcher sendet LAPIC-EOI **nach** dem Handler, damit eine Level-Leitung
  nicht sofort erneut auslöst.
- **Grenze:** pro Vektor genau eine Route; Shared-IRQs, MSI/MSI-X,
  IRQ-Affinität und threaded IRQs sind nicht implementiert.

`irq info` zeigt den Router-Zustand und die PIRQ-Register:

```
[irq] vectors     0x60-0xfe | 0 active | 159 free | 0 deliveries | 0 rejected
[irq] gate        0x60 -> 0x40045e7
[irq] pci         LPC 00:1f.0 | PIRQA=0x0a PIRQB=0x0a PIRQC=0x0b PIRQD=0x0b

[irq] alloc       159 vectors allocated, 159 free after, reuse=yes unique=yes: PASS
```

`irq test` routet den echten AHCI-Controller (`00:1f.2`, Pin A, Link 0,
PIRQ A) auf **GSI 16 / Vektor 0x60**, führt einen DMA-`READ DMA EXT` mit
PRD-Interrupt-Bit aus, aktiviert `PX_IE` (DHRS|DPS|TFES) und `GHC.IE` und
wartet auf die IOC-Completion. Der Handler liest `PX_IS`, löscht die
DHRS-Ursache und zählt die Zustellung; danach werden `PX_IE`, die Route und
`GHC.IE` wieder abgeschaltet. Beobachtet in QEMU/q35:

```
[irq] ahci        link 0 PIRQ 0x0a -> GSI 16 -> vector 0x60 | 1 interrupt(s), sector read=yes: PASS
```

Das belegt **INTx → PIRQ → IOAPIC → IDT → Handler** mit einer echten
Geräte-Completion, nicht mit einem künstlichen Zähler. Der normale
AHCI-Sektorleser bleibt polling-basiert; der Interrupt-Pfad ist ein eigener
Testpfad. Ein e1000-Test wurde verworfen, weil der QEMU-e1000-ICS-Weg in
diesem Slice keine Zustellung zeigte; er ist keine behauptete Funktion.

## 5. One-Shot-Clockevent

`apic oneshot` testet den LAPIC-Timer im One-Shot-Modus:

1. Periodischen Scheduler-Timer anhalten.
2. LVT auf Vektor `0x51`, One-Shot (kein Periodic-Bit), Dividierer 16.
3. Initialwert für etwa 10 ms programmieren und Interrupts freigeben.
4. Auf die Zustellung warten (maximal 100 ms); TSC und HPET-Hauptzähler messen
   die Zeit.
5. Timer anhalten, Redirection maskieren und den periodischen Scheduler-Timer
   wiederherstellen.

Beobachtet in QEMU/q35:

```
[apic] oneshot    vector 0x51 ~10000 us | 1 delivered in 10137 us | HPET 9992 us: PASS
```

Der HPET-Hauptzähler wird beim ACPI-Parsing aktiviert (General Configuration,
Bit 0) und über `acpi::hpet_counter()` gelesen. Er dient hier als unabhängige
Zeitbasis für die Messung; der Scheduler läuft weiterhin mit periodischen
LAPIC-Ticks. **Tickless Idle ist nicht implementiert.**

## 6. Grenzen

- Getestet sind ISA-IRQ0/GSI2 (`apic route`) und AHCI-INTx/GSI16 (`irq test`).
- Nur Root-Bus-PCI; Brücken-Swizzle, Shared-IRQs und MSI/MSI-X fehlen.
- Der Allocator deckt nur das Gerätefenster `0x60..0xFE`; Vektoren außerhalb
  sind fest reserviert. Keine IRQ-Affinität, keine IRQ-Migration und keine
  threaded IRQs.
- Der periodische Tick bleibt für den Scheduler erforderlich.
- HPET ist Zeitmessquelle, nicht die Clockevent-Quelle.
- Alle Ergebnisse sind QEMU/OVMF; echte Firmware kann andere Overrides liefern.
