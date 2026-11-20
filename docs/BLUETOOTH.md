# AngelOS! — Bluetooth: HCI over UART

Stand: 20. November 2026

## Kurzfassung

AngelOS! hat eine **HCI-over-UART-Grundlage** auf COM2. Der Kernel spricht
echtes H4-Framing, führt einen Controller-Reset aus und liest Local Version,
BD_ADDR und Buffer Size. Ein `bluetooth`-Shellbefehl macht den Zustand sichtbar.

Das ist **kein vollständiger Bluetooth-Stack** und **kein Nachweis einer
Funkverbindung**. QEMU 7.2 emuliert keinen Bluetooth-Controller, der
Cloud-Worktree hat keinen HCI-Adapter und der Kernel hat keinen USB-Host-Stack.
Der automatisierte Test verwendet deshalb einen HCI-Testcontroller auf der
Gegenseite des zweiten UARTs.

## Implementierung

| Baustein | Ort | Umfang |
| --- | --- | --- |
| UART-Transport | `kernel/src/bluetooth.rs` | COM2 (`0x2F8`), 115200 8N1, Polling, FIFO |
| H4-Framing | `kernel/src/bluetooth.rs` | Command `0x01`, Event `0x04`; Längenprüfung |
| HCI-Kommandos | `kernel/src/bluetooth.rs` | Reset, Read Local Version, Read BD_ADDR, Read Buffer Size, Set Event Mask |
| Event-Auswertung | `kernel/src/bluetooth.rs` | Command Complete, Opcode-Abgleich, Status, Timeout |
| Shell | `kernel/src/shell.rs` | `bluetooth [info\|init\|test]` |
| Testcontroller | `scripts/bt-hci-emulator.py` | Unix-Socket, HCI-Testdouble, keine Funk-/Host-Stack-Logik |
| Testverkabelung | `scripts/test.sh` | QEMU COM1 = Konsole, COM2 = HCI-Socket; 4 zusätzliche Assertions |

### Ablauf von `bluetooth init`

1. COM2 wird als 16550-UART initialisiert (keine Interrupts, Polling).
2. `HCI_Reset` (`0x0C03`) wird gesendet; auf Command Complete mit Status 0
   gewartet.
3. `HCI_Read_Local_Version` (`0x1001`) liefert HCI-/LMP-Version, Revision und
   Manufacturer.
4. `HCI_Read_BD_ADDR` (`0x1009`) liefert die Controller-Adresse.
5. `HCI_Read_Buffer_Size` (`0x1005`) liefert ACL-/SCO-MTU und Paketanzahlen.
6. `HCI_Set_Event_Mask` (`0x0C01`) aktiviert die Standard-Events.
7. Der Zustand wird nur bei vollständig plausiblen Antworten als
   `initialized` markiert; bei Timeout, falschem Opcode, zu kurzer Antwort oder
   Status ungleich 0 bleibt der Bericht `FAIL`.

## Evidenz

Der damalige HCI-/Port-Manager-Slice meldete 106/106 Assertions PASS auf 2 und
4 vCPUs; der aktuelle Gesamtlauf meldet **193 Assertions auf 2 vCPUs PASS**:

```text
[bt] controller  HCI 0x0b rev 0x0100 | LMP 11 | manufacturer 0xffff | BD_ADDR 01:EE:DD:CC:BB:AA
[bt] buffers     ACL MTU 1024 x8 | SCO MTU 64 x4
[bt] transport  COM2 115200 8N1 | HCI commands 5 | events 5
[bt] self-test  controller bring-up: PASS
```

Logs:

- `build/night-nvme-test4.log`
- `build/night-nvme-test3.log`
- `build/bt-hci.log` (empfangene HCI-Kommandos)

Der Testcontroller liefert bewusst eine feste Identität. Die Adresse
`01:EE:DD:CC:BB:AA` ist **keine Hardware-Adresse**.

## Was ausdrücklich nicht funktioniert

- **Keine Funkverbindung:** kein echtes Bluetooth-Gerät, kein Pairing, kein
  Scanning, keine Verbindung, keine Übertragung.
- **Kein Host-Stack:** kein L2CAP, SDP, RFCOMM, GATT/ATT, SMP oder Profil.
- **Kein USB:** kein xHCI, kein USB-Bluetooth-Dongle.
- **Keine Interrupt-/DMA-Anbindung:** reines Polling, keine Flusskontrolle
  (RTS/CTS wird nicht ausgewertet).
- **Keine physische Hardware:** kein Modul, kein Board, kein Adapter getestet.
- **Kein Multi-Controller-Management:** genau ein COM2-Pfad.

Der Testcontroller ist ein **Testdouble**, kein emuliertes Funkgerät. Ein
bestandener Test belegt den H4-/HCI-Pfad des Kernels, nicht Bluetooth über Luft.

## Pfad zu echter Hardware

Ein echtes H4-Modul könnte an einem freien UART angeschlossen werden. Dafür
wären mindestens nötig:

1. Pegelwandler (die üblichen Module arbeiten mit 3,3 V, ein RS-232-Port
   nicht), korrekte RX/TX-Kreuzung und gemeinsame Masse.
2. Ein Controller, der H4 und die verwendeten HCI-Kommandos unterstützt.
3. Ein Host-Stack für die gewünschte Funktion (z. B. LE-Scan oder Pairing).
4. Ein Hardware-Test auf einem echten Board; QEMU/TCG ersetzt das nicht.

Bis dahin bleibt Bluetooth in `docs/HARDWARE_SUPPORT.md` auf Stufe 2
(initialisierter HCI-Transport), nicht auf Stufe 3 oder höher.
