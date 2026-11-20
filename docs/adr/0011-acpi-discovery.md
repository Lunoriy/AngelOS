# ADR-0011 — ACPI: RSDP aus der UEFI-Konfigurationstabelle, keine Suche im Speicher

**Status:** akzeptiert und umgesetzt (M1, Discovery)

## Kontext

Ein Kernel kann den ACPI-RSDP auf drei Wegen finden: die UEFI-Konfigurations-
tabelle fragen, den EBDA/das BIOS-Fenster scannen, oder eine Adresse raten. Der
Scan ist der klassische Weg auf BIOS-Systemen; unter UEFI ist er unnötig und
fehleranfällig, weil die Firmware die Adresse bereits kennt und standardisiert
bereitstellt.

## Entscheidung

1. **Der RSDP kommt ausschließlich aus der UEFI-Konfigurationstabelle**
   (`EFI_CONFIGURATION_TABLE`, GUIDs für ACPI 2.0 und 1.0), und zwar **vor**
   `ExitBootServices`. Danach wird der Zeiger nicht mehr über Firmware aufgelöst.
2. **Jede Tabelle wird vor dem ersten Feldzugriff validiert:** Länge innerhalb
   [36 Byte, 1 MiB], Checksumme über die deklarierte Länge muss null ergeben,
   RSDP-Signatur und 20-Byte-Checksumme. Ungültige Tabellen werden gezählt und
   übersprungen, nie geparst.
3. **XSDT bevorzugt, RSDT als Fallback.** Ein ACPI-2.0-RSDP ohne XSDT-Zeiger
   (oder mit Nullzeiger) fällt auf die 32-bit-RSDT zurück; beide Pfade teilen
   denselben Parser.
4. **Discovery getrennt von Nutzung.** MADT/IOAPIC werden erkannt und gemeldet.
   Seit dem LAPIC-Slice werden LAPIC und IOAPIC initialisiert; im Normalbetrieb
   sind alle IOAPIC-Redirections maskiert. ADR-0020 testet ISA-IRQ0 über GSI 2;
   allgemeines Geräte-Routing und MSI bleiben offen.

## Konsequenzen

- Positiv: kein Speicher-Scan, keine Heuristik, reproduzierbar unter OVMF und auf
  realer UEFI-Hardware; korrupte Tabellen führen zu einer Meldung, nicht zu einem
  Absturz mitten im Parser.
- Negativ: Firmware, die keine ACPI-GUID bereitstellt, wird nicht unterstützt —
  das ist bei UEFI-Systemen mit ACPI ein Firmware-Fehler und wird als solcher
  gemeldet (`[ acpi ] tables unavailable: …`).
- Verifiziert in QEMU/OVMF: RSDT mit 6 Einträgen, MADT cpus=2, IOAPIC
  `0xfec00000`, MCFG-ECAM `0xb0000000`.
- Offen: FADT (Power/Reset), HPET, SRAT/SLIT (NUMA), DMAR (IOMMU). Sie folgen
  jeweils mit dem Subsystem, das sie braucht — nicht vorher.
