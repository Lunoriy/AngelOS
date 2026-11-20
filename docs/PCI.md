# AngelOS! — PCIe/ECAM-Enumeration (M4.1)

Stand: 20. November 2026. Implementiert in `kernel/src/pci.rs`, gestartet nach
ACPI und eigenem CR3 in `kernel/src/main.rs`.

## Umfang

- MCFG liefert ECAM-Basis, Segment und Busbereich (`start_bus`/`end_bus`).
- Pro PCI-Funktion wird **genau eine 4-KiB-Konfigurationsseite** als MMIO
  gemappt (`paging::map_mmio`: writable, NX, PCD/PWT).
- Gelesen werden Vendor/Device, Klasse/Subklasse/ProgIF, Header-Typ,
  Subsystem-IDs, BAR-Rohwerte und die Capability-Liste.
- Erkannt werden MSI (`0x05`), PCIe (`0x10`) und MSI-X (`0x11`).
- Maximal 128 Geräte; ein Überlauf wird als `TRUNCATED` gemeldet, nicht
  stillschweigend abgeschnitten.

## Bewusste Grenzen

- **Rein lesend:** kein BAR-Schreiben, keine Bus-Master-Aktivierung und keine
  MSI/MSI-X-Programmierung. PCI-INTx wird seit dem Geräte-IRQ-Slice über den
  ICH9-PIRQ-Router auf den IOAPIC abgebildet; Details und die Grenzen stehen in
  `INTERRUPTS.md`.
- Kein Legacy-CF8/CFC-Fallback; ohne MCFG bleibt die Ebene unavailable.
- Kein BAR-Sizing (keine Größenermittlung durch Schreiben von `0xFFFFFFFF`).
- Keine I/O-Portzugriffe über I/O-BARs; die Rohwerte werden nur berichtet.
- Kein Hotplug, kein AER, kein SR-IOV, kein PCIe-Tunnelmanagement.
- Keine physische Hardware verifiziert; Evidenz ist QEMU/q35 mit OVMF.

## Shell

```
pci          # erste 16 Geräte
pci list     # alle erkannten Geräte
```

Beispiel aus QEMU/q35:

```
[ pci ] ecam       segment 0 buses 0-255 | 7 devices, 12 functions | 8199 config pages
[pci] 00:02.0 8086:10d3 network [02/00/00] hdr 00 msi=yes msix=no pcie=yes
[pci] 00:1f.2 8086:2922 mass-storage/SATA [01/06/01] hdr 80 msi=yes msix=no pcie=no
```

## Verifikation

`scripts/test.sh` prüft `[ pci ] ecam segment 0 buses`, das SATA-Gerät
`00:1f.2`, `mass-storage/SATA`, `msi=yes` und `pcie=yes` sowie den echten
AHCI-INTx-Test (`irq test`, Link 0/PIRQ 0x0a → GSI 16/Vektor 0x60). Die Läufe
mit 2 und 4 vCPUs waren historisch grün (144 Assertions); der aktuelle Lauf
meldet 193 Assertions auf 2 vCPUs.
