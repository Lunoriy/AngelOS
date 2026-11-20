# ANGEL DRIVER — Design

**Status:** entworfen (ab M4). Es existiert heute genau ein Treiber: der UART.

## 1. Modell

Drei Objekte: **Bus**, **Device**, **Driver**.

- **Bus** enumeriert (PCIe über ECAM, später USB) und erzeugt Devices.
- **Device** beschreibt Ressourcen: MMIO-Bereiche, IRQs (MSI/MSI-X), DMA-Fähigkeit,
  Bus-Mastering, Power-Domain.
- **Driver** registriert sich mit Match-Kriterien (Vendor/Device/Class) und erhält
  beim Probe ein Device-Handle.

Keine globalen Gerätenamen: Zugriff erfolgt über Handles. Treiber liegen zunächst im
Kernel (monolithisch), User-Space-Treiber sind für nicht-kritische Geräte vorgesehen.

## 2. Lebenszyklus

```
register(driver) -> match(device) -> probe(device) -> attach
                                   -> suspend/resume (später)
                                   -> remove(device) -> detach
```

Regeln:

- `probe` darf fehlschlagen und muss alle bisher reservierten Ressourcen
  freigeben (kein halb initialisiertes Gerät).
- Ein fehlgeschlagener Probe blockiert keine anderen Treiber.
- `remove` ist idempotent; laufende I/O wird abgebrochen, nicht „vergessen".
- Jede Ressource hat einen Besitzer; doppelte Reservierung schlägt fehl.

## 3. Speicher und DMA

- DMA-Puffer kommen aus dem Buddy-Allocator mit expliziter Alignment-/Contiguity-
  Anforderung.
- DMA-Mapping ist eine eigene Operation (`map_dma`/`unmap_dma`), die später die
  IOMMU (DMAR) programmiert.
- **Regel:** Kein Gerätetreiber bekommt eine physische Adresse ohne DMA-Mapping —
  auch nicht „weil es ohne IOMMU ja geht".
- Cache-Kohärenz: x86 ist auf PCIe-Seite kohärent; explizite Flushes nur, wo die
  Gerätespezifikation sie verlangt (z. B. Descriptor-Ringe mit Ownership-Bits).

## 4. Interrupts

- MSI/MSI-X bevorzugt; ein Vektor pro Queue, Affinität zur verarbeitenden CPU.
- Der harte Handler macht nur das Minimum (Status lesen, Completion einsammeln,
  Arbeit einreihen); lange Arbeit läuft in einem Threaded IRQ.
- Interrupt-Statistik pro Vektor und Gerät.

## 5. Fehlerbehandlung

| Fall | Verhalten |
| --- | --- |
| Gerät antwortet nicht | Timeout, Reset-Versuch, Gerät als defekt markieren |
| DMA-Fehler (IOMMU) | betroffene Queue stoppen, Gerät zurücksetzen, Fehler loggen |
| MSI-X-Programmierung fehlgeschlagen | Fallback auf MSI, dann INTx; wenn nichts geht: Probe fehlgeschlagen |
| Hot-Unplug | laufende I/O mit Fehler beenden, Handles invalidieren |

## 6. Isolation (gestuft)

1. M4: Treiber im Kernel, aber mit klaren Grenzen (keine direkten Zugriffe auf fremde
   Strukturen), IOMMU für DMA.
2. Später: User-Space-Treiber für Geräte, deren Latenz es erlaubt (USB, Audio,
   Netzwerk optional), mit IPC-Protokoll und IOMMU-Sandbox.
3. Niemals: „Treiber im Kernel, weil es einfacher ist" ohne dokumentierte Begründung.

## 7. Tests

- Probe-Fehlerpfad: Treiber mit absichtlich falschem BAR -> sauberer Fehler, keine
  Ressourcenlecks.
- MSI-X-Test: Vektor kommt auf der erwarteten CPU an.
- DMA-Test: Puffer über IOMMU gemappt, Zugriff außerhalb -> Fault (M4).
- Stress: 1 Mio. Completions ohne Verlust, Queue-Overflow getestet.
