# AngelOS! — Port- und Geräte-Manager

Stand: 20. November 2026

## Kurzfassung

Der `manager`-Shellbefehl ist die gemeinsame Sicht auf die vorhandenen
Gerätepfade. Er ist ein **Inventar- und Grenzen-Manager**, kein Netzwerk-,
USB-, GPU- oder HDMI-Treiber.

```text
ANGEL PORT MANAGER  inventory + driver boundaries
[pm] pci        7 devices | 12 functions | read-only ECAM
[pm] network    1 controller | driver: none | packets: no
[pm] bluetooth  HCI COM2 initialized=yes | radio: no
[pm] disk       AHCI read/write | port 0 | sector0=yes
[pm] nvme       read/write | namespace 16384 blocks x 512 B | read0=yes
[pm] usb        0 controller | driver: none | ports: not enumerated
[pm] display    GOP 1280x800 BGR | 1 PCI controller | GPU: none
[pm] hdmi/dp    no connector manager | no EDID | GOP framebuffer only
[pm] boundary   inventory only; network/USB/HDMI/DP drivers are not implemented
```

## Kommandos

| Kommando | Inhalt |
| --- | --- |
| `manager` / `manager info` / `manager ports` | Gesamtübersicht |
| `manager network` | PCI-Netzwerkcontroller; Treiberstatus |
| `manager bluetooth` | HCI-/H4-Zustand und Funkgrenze |
| `manager disk` | AHCI-Controller, Port, Sektor-0-Pfad und NVMe-Status |
| `manager nvme` | NVMe-Controller, Namespace und LBA-0-Pfad |
| `manager usb` | PCI-USB-Controller; keine Portenumeration |
| `manager display` | GOP-Framebuffer und PCI-Displaycontroller |
| `manager hdmi` / `manager displayport` | Connector-/EDID-Grenze |
| `pci list`, `ahci`, `bluetooth`, `splash` | unveränderte Detailkommandos |

## Was tatsächlich funktioniert

- PCI-/ECAM-Inventar: 7 Geräte, 12 Funktionen in QEMU/q35 (inklusive NVMe).
- Netzwerkcontroller werden als PCI-Gerät erkannt (`8086:10d3`), aber nicht
  initialisiert.
- Bluetooth: HCI-over-UART auf COM2 ist gegen den HCI-Testcontroller
  initialisierbar; kein Funk.
- Disk: AHCI liest Sektor 0 und schreibt/flusht die Metadatenbereiche des
  persistenten Stores; NVMe liest LBA 0 über Admin-/I/O-Queues und DMA. Beide
  Pfade sind noch keine allgemeine Block-API.
- Display: GOP-Framebuffer 1280x800 BGR; der Kernel zeichnet die Konsole.
- USB: Der Test-QEMU exponiert keinen PCI-USB-Controller; es gibt keinen
  xHCI/EHCI-Treiber.
- HDMI/DisplayPort: Es gibt keine Connector-, EDID/DDC-, DP-AUX- oder
  HDMI-Infoframe-Unterstützung.

## Ausdrückliche Grenzen

- **Network:** kein e1000/virtio-Treiber, keine MAC-/Link-Initialisierung, kein
  RX/TX, kein ARP/IP/DHCP/DNS. Der Manager zeigt nur das PCI-Gerät.
- **Bluetooth:** HCI-Transport, aber kein Pairing, Scanning, L2CAP, SDP, GATT
  oder Radio.
- **Disk:** AHCI und NVMe lesen/schreiben einzelne 512-Byte-Sektoren über den
  synchronen Block-Layer; der persistente VFS-Store nutzt weiterhin AHCI. Keine
  asynchrone Request-Queue, kein Dateisystem, kein Hotplug; ein 16-Sektor-
  Write-Through-Cache liegt im Block-Layer.
- **USB:** kein Host-Controller-Treiber, keine Portenumeration, keine
  USB-Transfers, kein USB-HID/Massenspeicher.
- **DisplayPort/HDMI:** kein GPU-Treiber, kein Modesetting nach dem Boot,
  keine Connector-Erkennung, kein EDID, kein Hotplug, kein Audio über HDMI.
- **Keine Hotplug-/Interrupt-Anbindung:** Die Bestandsaufnahme ist statisch und
  wird bei Bedarf aus den vorhandenen Bootdaten gelesen.

Damit ist der Manager ehrlich: Er macht sichtbar, was vorhanden ist und was
fehlt. Ein „Network Manager“, der Pakete verspricht, oder ein „HDMI Manager“,
der einen Connector erfindet, wäre in dieser Umgebung ein Fake.

## Evidenz

- `bash scripts/build.sh`: warning-free.
- Finaler Gesamtlauf: **193 Assertions, 2 vCPUs PASS**, inklusive `block test`, NVMe-Host-Readback und `user parallel peak 2`.
- Damaliger Port-Manager-Slice: 106/106 PASS auf 2/4 vCPUs
  (`build/night-nvme-test4.log`, `build/night-nvme-test3.log`).
- Sechs neue Assertions prüfen die Manager-Zeilen für Netzwerk, Bluetooth,
  Disk, USB, Display und HDMI/DP.

Alle Ergebnisse sind QEMU/OVMF; physische Hardware wurde nicht getestet.
