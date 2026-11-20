# ADR-0001 — UEFI-nativer Boot

**Status:** akzeptiert (M0); der in Punkt 4 geplante Loader-Split ist seit M1 umgesetzt (siehe ADR-0022 und `docs/BOOTINFO.md`).

## Kontext

AngelOS! braucht einen Startweg, der direkt auf der Firmware aufsetzt und auf
realer x86-64-Hardware funktioniert. UEFI ist auf moderner Hardware die einzige
flächendeckend verfügbare Firmware-Schnittstelle.

## Entscheidung

1. In M0 war das Kernel-Image selbst eine UEFI-Anwendung (PE32+, Target
   `x86_64-unknown-uefi`, Entry `efi_main`).
2. Der UEFI-Teil nutzt ausschließlich System Table, Boot Services (Memory Map,
   `ExitBootServices`, `AllocateAddress`) und übergibt danach die Kontrolle an
   einen separaten Kernel.
3. Die UEFI-Speicherkarte wird vor dem Handoff in eine Loader-Allokation kopiert;
   zwischen `GetMemoryMap` und `ExitBootServices` wird nicht mehr allokiert.
4. Seit M1 ist der Loader das eigene Crate `boot/angel-boot`; er lädt ein
   `x86_64-unknown-none`-Kernel-ELF nach `0x0400_0000` und übergibt eine
   gemeinsame `BootInfo`-Struktur in RDI. Der Kernel enthält keine UEFI-Typen
   mehr im Standardpfad.
5. **User-Space-Binaries werden ELF64** (eigener Loader in M3). PE bleibt auf den
   Boot-Pfad beschränkt.

## Konsequenzen

- Positiv: kein GRUB, kein externer Bootloader-Projektzwang; der Loader ist ein
  kleines, separates UEFI-Artefakt, und `ExitBootServices` ist der klare
  Eigentumsübergang.
- Negativ: zwei Binaries (Loader und Kernel-ELF) und eine feste Kernel-Linkadresse;
  Secure Boot erfordert später eine Signatur des Loaders; Legacy-BIOS wird nicht
  unterstützt.
- Risiko: Firmware-Vielfalt und `AllocateAddress`-Fehlschläge. Mitigation: nur
  dokumentierte Boot-Services nutzen, die `BootInfo`-Übergabe klein halten und
  einen fehlgeschlagenen Allocate-Aufruf klar melden statt an eine falsche Adresse
  zu springen.
