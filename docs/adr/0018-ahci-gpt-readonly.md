# ADR 0018 — AHCI und GPT zuerst rein lesend

**Status:** angenommen (19. November 2026); Schreibpfad-Nachtrag 20. November 2026  
**Kontext:** M4.2/M4.3, Boot-Datenträger, QEMU/q35

> **Nachtrag 20.11.2026:** Die ursprüngliche Read-only-Entscheidung ist für den
> Metadaten-Store überholt. `WRITE DMA EXT` und `FLUSH CACHE EXT` sind
> implementiert; GPT bleibt lesend, der Store schreibt ausschließlich seine
> eigenen Sektoren. Ein allgemeiner Block-Layer, NCQ und Interrupt-Completion
> fehlen weiterhin. Maßgeblich sind `docs/STORAGE.md` und `docs/STATUS.md`.

## Entscheidung

Der erste Blockpfad ist ein minimaler AHCI-Treiber, der genau eine Operation
beherrscht: `READ DMA EXT` für einen 512-Byte-Sektor. Der GPT-Parser liest
darüber LBA 0/1 und die Partition-Entry-Tabelle und validiert beide CRC32-Werte.
Es gibt keine Schreib-, Flush-, TRIM-, NCQ- oder Interrupt-Completion-Pfade.

## Begründung

- Der QEMU-Boot-Datenträger ist ein echtes AHCI-Gerät; damit ist ein
  überprüfbarer Sektorleser ohne RAM-Fake möglich.
- GPT ist das Format des vorhandenen Bare-Metal-Rohabbilds und liefert eine
  klare, prüfbare Grenze zwischen Partition-Metadata und Dateisystem.
- Ein read-only-Pfad kann keine Partition oder Firmware-Daten beschädigen.
- CRC-Prüfung verhindert, dass korrupte Metadata als Wahrheit ausgegeben wird.

## Konsequenzen

- Schreiben, VFS, AngelFS und NVMe bleiben offene M4-Arbeit.
- Polling und statische DMA-Seiten begrenzen Nebenläufigkeit und Durchsatz.
- Das Datenpuffer-Design ist bewusst nicht SMP-parallel; Shell-Zugriffe laufen
  auf dem BSP.
- QEMU/OVMF ist die Evidenz; physische Hardware ist nicht verifiziert.
