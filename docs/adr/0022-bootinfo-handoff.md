# ADR 0022 — Versionierter BootInfo-Handoff und Loader-/Kernel-Split

**Status:** umgesetzt (19. November 2026, erweitert am 20. November 2026)

**Nachtrag:** BootInfo ist inzwischen Version 2 (160 Byte) mit `kernel_entry`;
der Loader liest `\EFI\BOOT\KERNEL.ELF` zur Laufzeit über das UEFI-Dateisystem.

**Kontext:** Der vollständige Loader-/Kernel-Split (T6/P2) verlangt ein zweites
UEFI-Binary, ein neues Kernel-Target und einen neuen Boot-Test. Der laufende
Kernel übergab Framebuffer, RSDP und Speicherkarten-Metadaten ursprünglich nur
über interne statische Variablen; ein definierter Vertrag fehlte.

## Entscheidung

Wir führen zuerst einen kleinen, unabhängig testbaren BootInfo-Slice ein:

- eine `repr(C)`-Struktur mit Magic, Version, Größe und Prüfsumme,
- Capture vor `ExitBootServices`,
- Validierung und Übernahme von Framebuffer und RSDP nach dem Handoff,
- einen `bootinfo`-Shellbefehl als sichtbaren Test.

Der Slice veränderte weder das Binärformat noch den Einstiegspunkt. Er schuf
den ABI-Vertrag, auf dem der anschließend umgesetzte Loader aufsetzt.

## Konsequenzen

- QEMU/OVMF: `bootinfo` meldet Version 2, gültige Prüfsumme, Framebuffer,
  RSDP, Speicherkarten-Metadaten, Kernel-Range und `kernel_entry`;
  `validation: PASS`.
- Der RSDP wird nach `ExitBootServices` aus BootInfo übernommen, nicht aus
  einer Firmware-Tabelle gelesen.
- Nach `ExitBootServices` aktualisiert `bootinfo::refresh_memory_map` die
  Metadaten aus dem letzten Firmware-Aufruf. `memmap::adopt_from_bootinfo`
  klassifiziert die Karte neu; `init_frames` baut den Allocator daraus auf.
- Der Loader-/Kernel-Split ist umgesetzt: `boot/angel-boot` ist ein eigenes
  `x86_64-unknown-uefi`-Binary, der Kernel ist `x86_64-unknown-none` und wird
  fest nach physisch `0x0400_0000` gelinkt. Der Loader liest
  `\EFI\BOOT\KERNEL.ELF` über das UEFI-Dateisystem, parst das Kernel-ELF,
  alloziert die Zielrange mit `AllocateAddress`, kopiert PT_LOAD und BSS und
  springt mit dem BootInfo-Zeiger in RDI auf den ELF-Entry.
- Die gemeinsame ABI liegt in `libs/angel-bootinfo`; der Kernel validiert
  Magic, Version, Größe, Prüfsumme und Grenzen, bevor er BootInfo übernimmt.
- `scripts/test.sh` bootet über `build/esp/EFI/BOOT/BOOTX64.EFI`; die
  Loader-Ausgaben `file       KERNEL.ELF`, `kernel`, `bootinfo` und `handoff`
  sind Teil des Boot-Logs und werden geprüft.
- Alle Aussagen sind QEMU/OVMF-Ergebnisse, keine Hardware-Verifikation.
