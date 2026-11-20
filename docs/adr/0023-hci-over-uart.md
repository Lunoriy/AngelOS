# ADR-0023: HCI-over-UART als Bluetooth-Grundlage

- **Status:** Accepted (Transport-Grundlage, kein vollständiger Bluetooth-Stack)
- **Datum:** 20. November 2026
- **Kontext:** QEMU/OVMF, AngelOS! 0.1.0

## Kontext

Der Wunsch ist Bluetooth-Funktionalität. Die vorhandene Umgebung hat:

- keinen emulierten Bluetooth-Controller in QEMU 7.2 (der alte
  `usb-bt-dongle` wurde 2019 entfernt),
- keinen HCI-Adapter im Cloud-Worktree (`/sys/class/bluetooth` fehlt),
- keinen USB-Host-Stack und keinen xHCI-Treiber im Kernel,
- COM1 als Konsolen-UART und einen zweiten 16550-kompatiblen UART auf COM2.

Ein USB-HCI-Treiber wäre ohne Gerät und ohne USB-Stack nicht testbar. Ein
vollständiger Host-Stack (L2CAP/SDP/GATT) wäre ohne Controller ebenfalls nur
Code ohne Laufzeitprüfung.

## Entscheidung

1. Der Kernel erhält einen **H4-Transport über COM2** mit 115200 8N1 und
   Polling.
2. Die erste Stufe implementiert nur synchrone Bring-up-Kommandos:
   Reset, Local Version, BD_ADDR, Buffer Size und Set Event Mask.
3. Der Test verwendet einen **HCI-Testcontroller** (`scripts/bt-hci-emulator.py`)
   über einen Unix-Socket an QEMU COM2. Der Testcontroller liefert
   Command-Complete-Events und eine feste Testidentität.
4. Der Kernel markiert den Controller nur bei vollständig validen Antworten als
   initialisiert. Timeouts, falsche Opcodes und Statusfehler führen zu `FAIL`.
5. Es wird ausdrücklich **nicht** behauptet, dass Funk, Pairing, L2CAP, SDP
   oder GATT funktionieren.

## Konsequenzen

- Der H4-/HCI-Pfad ist real ausführbar und automatisiert geprüft.
- Die fehlende Radio-Hardware bleibt eine dokumentierte Grenze; der Test ist
  kein Hardware-Nachweis.
- Ein späterer USB-HCI-Transport kann dieselbe HCI-Kommando-/Event-Schicht
  nutzen, benötigt aber zusätzlich xHCI und einen USB-Gerätetreiber.
- Ein echter Host-Stack ist eine eigene, größere Stufe und nicht durch diesen
  ADR abgedeckt.
