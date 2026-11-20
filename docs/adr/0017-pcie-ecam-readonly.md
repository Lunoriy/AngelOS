# ADR 0017 — PCIe/ECAM wird rein lesend eingeführt

**Status:** angenommen (19. November 2026)  
**Kontext:** M4.1, ACPI-MCFG, QEMU/q35

## Entscheidung

AngelOS enumeriert PCIe ausschließlich über den ACPI-MCFG-ECAM-Bereich. Jede
Funktion erhält eine eigene 4-KiB-Konfigurationsseite als uncached MMIO. BARs
werden als Rohwerte gelesen; MSI/MSI-X/PCIe werden nur als Capability erkannt.
Es werden keine BARs geschrieben, keine Bus-Master-Aktivierung und keine
Interrupt-Programmierung vorgenommen.

## Begründung

- ECAM ist der moderne, spezifizierte Pfad und vermeidet Legacy-I/O-Ports.
- Eine seitenweise Abbildung hält den Mapping-Fußabdruck klein und ist auf
  großen Busbereichen beherrschbar.
- Lesen ist die kleinste sichere Grundlage für AHCI/NVMe/Ethernet, ohne die
  Hardware in einen unbekannten Zustand zu bringen.
- BAR-Sizing und MSI-Programmierung benötigen Treiberkontext und Tests; sie
  gehören nicht in die Discovery.

## Konsequenzen

- Ohne MCFG gibt es keine PCIe-Enumeration (kein CF8-Fallback).
- Maximal 128 Geräte im statischen Array; Überlauf wird berichtet.
- I/O-BARs werden nur beschrieben, nicht gelesen; MMIO-BARs sind für spätere
  Treiber verfügbar.
- QEMU/q35 mit 2/4 vCPUs ist die einzige Evidenz; echte Hardware bleibt offen.
