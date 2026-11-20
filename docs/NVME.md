# AngelOS! — NVMe (read/write block path)

Stand: 20. November 2026

## Kurzfassung

AngelOS! bringt einen NVMe-Controller über PCIe/ECAM hoch, legt eine
Admin-Queue und eine I/O-Queue an und führt synchrone 512-Byte-Read-,
Write- und Flush-Kommandos aus. Der Boot-Pfad liest LBA 0; Schreiben ist ein
expliziter, destruktiver Test über `nvme write`.

```text
[ nvme ] controller  BAR0=0xe000000000 | version 0x10400 | maxq 2048 | dstrd 0
[ nvme ] namespace   16384 blocks x 512 B | 8 MiB | LBA 0 read 512 bytes | first 41 4e 47 45

[block] device    nvme | available yes | sector 512 B | sectors 16384 | ok
[nvme] write      LBA 1 | 512 bytes | write 0x0000 flush 0x0000 read 0x0000 | mismatches 0
[nvme] self-test  write/readback LBA 1: PASS (ok)
```

## Implementierung

- **Discovery:** PCI-Klasse `01/08/02` (Mass Storage / NVM / NVMe), BAR0 als
  64-Bit-MMIO; Mapping über `paging::map_mmio`.
- **Controller:** `CAP`/`VS`, Interrupts maskiert, `CC.EN=0` mit Warten auf
  `CSTS.RDY=0`, Admin-Queue-Attribute und -Basisadressen, `CC.EN=1` mit
  `CSTS.RDY=1`.
- **Admin-Queue:** vier Einträge, Polling, Command-Complete mit Phasenbit,
  Status- und Timeout-Prüfung.
- **Identify:** Controller (Model/Serial) und Namespace (NSZE, FLBAS/LBAF,
  LBA-Größe); der Block-Layer akzeptiert 512-Byte-LBAs.
- **I/O-Queue:** `Set Features (Number of Queues)`, Create I/O CQ und SQ,
  Queue-ID 1, jeweils vier Einträge, physisch zusammenhängende 4-KiB-Seiten.
- **Read:** `Read` (Opcode `0x02`), NLB=0 (ein Block), PRP1 auf eine
  4-KiB-DMA-Seite, Polling der I/O-Completion.
- **Write:** `Write` (Opcode `0x01`), NLB=0, PRP1 auf die DMA-Seite; der
  Rückgabestatus wird geprüft. Ein Write ist erst nach erfolgreichem
  `Flush` (Opcode `0x00`) als dauerhaft zu behandeln.
- **Block-Layer:** `kernel/src/block.rs` bietet AHCI und NVMe dieselbe
  typisierte `read`/`write`/`flush`-Schnittstelle für 512-Byte-Sektoren, einen
  Write-Through-Cache und ein Request-Gate. `block info`, `block stats`,
  `block queue` und `block test` zeigen Zustand und Grenzen.
- **DMA:** Datenpuffer werden aus dem 8×4-KiB-Pool in `kernel/src/dma.rs`
  geliehen; Queue-/Identify-Seiten bleiben statische BSS-Seiten. Der Kernel
  läuft mit eigener Identitätsabbildung; die virtuellen Adressen sind deshalb
  auch die physischen PRP-Adressen.
- **Shell:** `nvme [info|test|write]`, `block [info|stats|queue|test]` und
  `manager nvme`.

## Test

`scripts/test.sh` erzeugt eine separate **8-MiB-Rohplatte** mit
`ANGEL-NVME-TEST!` an LBA 0 und hängt sie als QEMU-NVMe-Gerät an:

```text
-drive file=build/nvme-test.img,if=none,format=raw,id=nvme0
-device nvme,drive=nvme0,serial=ANGELNVME
```

Der Test prüft:

1. PCI-Erkennung und Bring-up.
2. `nvme test`: LBA-0-Read über Admin-/I/O-Queue und DMA.
3. `block info`: AHCI und NVMe sind als 512-Byte-Geräte verfügbar.
4. `nvme write`: Testmuster auf LBA 1, Flush, Readback und Bytevergleich.
5. Nach dem Lauf wird die QEMU-Rohplatte zusätzlich auf Host-Seite geprüft;
   LBA 1 enthält das erwartete Muster.

Der Write-Test ist **destruktiv für LBA 1**. Er läuft nur auf der separaten
Testplatte und niemals automatisch während des Boots.

## Grenzen

- **Ein synchroner Befehl pro Aufruf:** kein Request-Queueing, kein
  Asynchronous I/O, kein Caching.
- **Nur 512-Byte-LBAs im Block-Layer:** 4-KiB-LBAs werden vom Layer abgelehnt,
  obwohl Identify sie erkennen kann.
- **Kein AngelFS/VFS auf NVMe:** der persistente VFS-Store liegt weiterhin auf
  `AngelData` über AHCI. NVMe ist über den Block-Layer ansprechbar, aber nicht
  gemountet.
- **Keine Interrupts/MSI-X:** Polling, Interrupts maskiert.
- **Keine PRP-Listen:** nur ein einzelner 4-KiB-Puffer pro Befehl.
- **Keine Mehrfach-Namespaces/Queues:** NSID 1, Queue-ID 1, je eine Queue.
- **Kein Trim/Compare/Hotplug/Reset-Recovery/Fehlerwiederholung.**
- **Nur QEMU/OVMF getestet:** keine physische NVMe-Hardware.

Ein bestandener Test belegt den 512-Byte-Read/Write/Flush-Pfad auf dem
QEMU-NVMe-Controller, nicht Dateisysteme, Crash-Konsistenz oder
Bare-Metal-Kompatibilität.
