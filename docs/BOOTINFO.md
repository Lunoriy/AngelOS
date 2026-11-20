# ANGEL BOOT — versionierter BootInfo-Handoff

**Status:** echter Boot-Split implementiert und in QEMU/OVMF getestet.

`boot/angel-boot` ist ein eigenes UEFI-Binary (`x86_64-unknown-uefi`). Es liest
das separat gebaute `build/kernel.elf` (Target `x86_64-unknown-none`) zur
Laufzeit über `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL` und `EFI_FILE_PROTOCOL` von der
ESP, lädt es an die im Linker-Skript festgelegte physische Adresse
`0x0400_0000`, übergibt eine gemeinsame `BootInfo`-Struktur, ruft
`ExitBootServices` und springt mit `RDI = BootInfo*` auf den in `BootInfo`
gemeldeten Kernel-Entry `_start`.

Der Kernel ist **kein** UEFI-Image mehr und wird auch nicht mehr in den Loader
eingebettet. `build/esp/EFI/BOOT/` enthält zwei getrennte Dateien:

```
build/esp/EFI/BOOT/BOOTX64.EFI   UEFI-Loader
build/esp/EFI/BOOT/KERNEL.ELF    separates Kernel-ELF
```

Der alte `efi_main`-Pfad im Kernel ist nur noch ein cfg-Legacy-Pfad und nicht
der getestete Standardboot.

## Gemeinsame ABI

Die Struktur liegt in `libs/angel-bootinfo`; Loader und Kernel verwenden
dieselbe Crate. `BootInfo` ist `repr(C)` mit **Version 2**:

| Feld | Bedeutung |
| --- | --- |
| `magic`, `version`, `size` | `0x414E47454C424F4F`, Version `2`, `size_of::<BootInfo>()` (160 Byte) |
| `framebuffer` | kopierte GOP-Geometrie (`Screen`: Base, Breite, Höhe, Stride, Format, Bytes) |
| `rsdp` | physische RSDP-Adresse (16-Byte-aligned oder `0`) |
| `memory_map_addr/bytes/key` | physische Adresse der Loader-Kopie der UEFI-Speicherkarte, Länge und Map-Key |
| `descriptor_size` | Größe eines UEFI-Deskriptors |
| `regions`, `descriptors`, `usable_bytes` | klassifizierte Speicherkarten-Metadaten |
| `kernel_base`, `kernel_size` | tatsächlich geladene Kernel-Range |
| `kernel_entry` | physische Einstiegsadresse aus dem ELF-Header; der Loader springt genau dorthin |
| `checksum` | Prüfsumme über die definierten Skalarfelder |

Die `Screen`-Definition stammt ebenfalls aus `angel-bootinfo`, damit Loader und
Kernel keine getrennten, auseinanderlaufenden Layouts besitzen. Padding wird
nicht in die Prüfsumme einbezogen; die Struktur wird als Ganzes kopiert, aber
nur definierte Felder validiert. Der Kernel prüft zusätzlich, dass
`kernel_entry` innerhalb von `[kernel_base, kernel_base + kernel_size)` liegt.

## Ablauf

1. Der Loader öffnet `\EFI\BOOT\KERNEL.ELF` über das Dateisystem der
   `LoadedImage`-Device und liest die Datei vollständig in einen
   `AllocatePool`-Puffer. Die Größe stammt aus `EFI_FILE_INFO`; ein leerer,
   zu großer oder kurzer Read bricht den Boot mit einer Meldung ab.
2. Er validiert `ET_EXEC`/`EM_X86_64`, die vier `PT_LOAD`-Segmente,
   Dateigrenzen und Segmentgrößen und übernimmt `e_entry`.
3. Er allokiert `kernel_size` Seiten mit UEFI `AllocateAddress` bei
   `0x0400_0000` (MemoryType `EfiLoaderData`, AllocateAddress) und kopiert
   jeden `PT_LOAD`-Bereich; die BSS-Fläche wird explizit genullt.
4. Der Loader liest GOP und RSDP (vor dem ELF-Laden) sowie die finale
   UEFI-Speicherkarte nach dem Laden. Die Karte wird in einer
   Loader-Allokation kopiert, damit sie nach `ExitBootServices` weiterlesbar
   ist.
5. `BootInfo` wird mit Magic, Version, Größe, `kernel_entry` und Checksumme
   versiegelt.
6. `ExitBootServices` wird mit dem aktuellen Map-Key aufgerufen; bei
   `EFI_INVALID_PARAMETER` wird die Karte einmal neu gelesen und der Aufruf
   wiederholt.
7. Ein expliziter `asm!`-Sprung setzt `RDI` auf `&BOOT_INFO` und springt zum
   ELF-Entry. Der Kernel prüft `magic`/`version`/`size`/Checksumme,
   Kernel-Entry-Range, Framebuffer-Range, RSDP-Alignment und Kartenmetadaten.
8. `memmap::adopt_from_bootinfo` klassifiziert die Karte neu;
   `bootinfo::adopt_acpi_root` übernimmt den RSDP; `splash::restore` übernimmt
   den Framebuffer; `paging::init` baut die eigenen Page Tables und die
   W^X-Grenzen aus den Kernel-Linker-Symbolen.

## Loader- und Kernel-Build

```
bash scripts/build.sh
  kernel  build/kernel.elf
          x86_64-unknown-none, ET_EXEC, Entry 0x04000000, 4 PT_LOAD
  loader  target/x86_64-unknown-uefi/release/angel-boot.efi
  ESP     build/esp/EFI/BOOT/BOOTX64.EFI
          build/esp/EFI/BOOT/KERNEL.ELF
```

Das Kernel-Linker-Skript `kernel/kernel.ld` legt `.text`, `.rodata`, `.data`,
`.bss` und die Symbole `__kernel_start`, `__text_start/end`,
`__rodata_start/end`, `__data_start/end`, `__kernel_end` fest. `kimage.rs`
liest diese Symbole für W^X; es gibt keinen PE-Scan mehr im Kernel.

`scripts/make-image.sh` kopiert beide Dateien in die FAT32-ESP des
Baremetal-Images. Der Installer bettet Loader und Kernel ein und schreibt beide
als getrennte FAT-Dateien auf die Zielplatte.

## QEMU/OVMF-Evidenz (20. November 2026)

```
[loader] image      0x1ea4c598
[loader] framebuffer 1280x800 stride 1280 base 0xc0000000
[loader] rsdp       0x1fb7e000
[loader] file       KERNEL.ELF (4653976 bytes)
[loader] kernel     15965 KiB at 0x4000000, entry 0x4000000
[loader] bootinfo   v2 160 bytes, 125 regions, 125 descriptors, 451 MiB usable
[loader] handoff    ExitBootServices
[loader] jump       bootinfo 0x1e03a000, magic 0x414e47454c424f4f, size 160
[ boot ] ready        1120 ms to shell prompt | profile ANGEL MAX PERFORMANCE
[bootinfo] header    magic=0x414e47454c424f4f version=2 size=160 checksum=0x2bd078474dcfc7fb
[bootinfo] framebuffer yes | base=0xc0000000 1280x800 stride=1280 bytes=4096000 | rsdp=0x1fb7e000
[bootinfo] memory    map=0x1e01a000 bytes=6000 key=0x9b4 desc=48 | 125 regions / 125 descriptors | usable 451 MiB
[bootinfo] kernel    base=0x4000000 size=15965 KiB entry=0x4000000 | validation: PASS
```

Die konkreten Adressen, Regionszahlen und Checksummen sind laufabhängig; der
Test prüft die Loader-Dateizeile, Struktur, Version/Größe, Validierung,
Framebuffer-/RSDP-Übernahme, Map-Reparse und den tatsächlichen Loader-Pfad,
keine festen Adressen.

## Bewusste Grenzen

- **Datei-Abhängigkeit:** Der Loader benötigt `\EFI\BOOT\KERNEL.ELF` auf
  derselben ESP. Fehlt die Datei oder ist sie zu groß/kurz, bricht der Boot mit
  einer Loader-Meldung ab. Ein Fallback auf ein eingebettetes Image existiert
  nicht.
- **Fester Dateipfad und Linkbereich:** Der Kernel wird unter
  `\EFI\BOOT\KERNEL.ELF` erwartet und ist auf `0x0400_0000` gelinkt; der Loader
  verlangt genau diese freie Adresse. Schlägt `AllocateAddress` fehl, bricht er
  ab, statt an eine andere Adresse zu springen.
- **Keine Signatur:** Secure Boot muss aus sein; es gibt keine
  Loader-/Kernel-Signatur.
- **QEMU/OVMF only:** keine physische Hardware verifiziert.
- **Kein Loader-Splash:** Der Loader zeichnet noch keinen Banner; der Kernel
  übernimmt den Framebuffer und mappt ihn für die Live-Konsole. Der
  Renderer-/Font-Selbsttest bleibt davon getrennt.
- **Legacy-Pfad:** `efi_main` ist für Diagnosezwecke noch kompilierbar, aber
  nicht der Standard- oder getestete Bootpfad.
- **ACPI:** Nur der RSDP-Zeiger wird übernommen; die Tabellen werden nach dem
  Handoff wie bisher geparst.
