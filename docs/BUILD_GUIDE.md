# AngelOS! — Build Guide

## 1. Toolchain

| Komponente | Anforderung | Getestete Version |
| --- | --- | --- |
| Rust | stable (`rust-toolchain.toml` pinnt den Kanal) | `rustc 1.100.0 (0ef1bc386 2026-11-09)` |
| Cargo | passend zur Toolchain | `cargo 1.100.0 (3acc79c0c 2026-11-05)` |
| Ziel | `x86_64-unknown-uefi` (PE32+, von Rust mitgeliefert) | `llvm-tools`, `rust-src` installiert |
| Linker | `rust-lld` (von Rust mitgeliefert, kein System-Linker nötig) | LLD aus 1.100.0 |
| Emulator | `qemu-system-x86_64` | `QEMU emulator version 7.2.22 (Debian 1:7.2+dfsg-7+deb12u18+b3)` |
| Firmware | OVMF (`OVMF_CODE.fd` + `OVMF_VARS.fd`) | EDK II aus `scripts/fetch-emulator.py` |
| Banner-Build | Python 3 + Pillow (invertiert `Banner.jpg` bzw. konvertiert das offizielle Asset) | Python 3.12 / Pillow 12.3.0 |
| User-Sprachen | C (`gcc`), C++ (`g++`), Rust `no_std` (`rustc`) | gcc/g++/rustc 1.100.0; Python-Subset ist C |
| USB-Image | `parted`, `dosfstools` (`mkfs.fat`), `mtools` (`mmd`, `mcopy`, `mdir`) | parted 3.6, dosfstools 4.2, mtools 4.0.43 |

Der Kernel hat **keine** externen Crate-Abhängigkeiten. `cargo build` braucht daher
keinen Netzzugriff, sobald Toolchain und Target installiert sind.

```bash
rustup target add x86_64-unknown-uefi
```

## 2. Build

```bash
scripts/build.sh                 # Release; invertiert Banner.jpg und baut die ESP
ANGEL_PROFILE=dev scripts/build.sh
ANGEL_SPLASH_ASSET=/pfad/test.png ANGEL_SPLASH_INVERT=1 scripts/build.sh   # lokaler Test
scripts/make-image.sh            # GPT/FAT32-Rohabbild für USB
test -x scripts/make-image.sh || chmod +x scripts/make-image.sh
```

Ergebnis:

```
target/x86_64-unknown-uefi/release/angel-boot.efi
build/esp/EFI/BOOT/BOOTX64.EFI
build/esp/EFI/BOOT/KERNEL.ELF
build/AngelOS-baremetal.img      # nach make-image.sh
```

## 3. Target- und Linker-Konfiguration

`.cargo/config.toml`:

```toml
[build]
target = "x86_64-unknown-uefi"      # default: the loader binary

[target.x86_64-unknown-none]
rustflags = [
  "-C", "relocation-model=static",
  "-C", "link-arg=-Tkernel/kernel.ld",
  "-C", "link-arg=--gc-sections",
  "-C", "link-arg=--build-id=none",
]

[target.x86_64-unknown-uefi]
rustflags = ["-C", "code-model=large", "-C", "link-arg=/Brepro"]
```

- `x86_64-unknown-uefi` erzeugt das PE32+-**Loader**-Binary `boot/angel-boot`
  (`efi_main`, `/subsystem:efi_application`).
- `x86_64-unknown-none` erzeugt das freestanding **Kernel-ELF** `build/kernel.elf`.
  `kernel/kernel.ld` legt den festen Linkbereich `0x0400_0000` und die
  W^X-Symbole fest; `relocation-model=static` ist für diesen Fixadress-Entry
  erforderlich.
- `code-model=large` ist für den Loader nötig, weil die Firmware ihn an eine
  beliebige Adresse laden darf. Der Kernel wird dagegen vom Loader gezielt nach
  `0x0400_0000` kopiert.
- `panic = "abort"` ist für `dev` und `release` gesetzt (kein Unwinder im `no_std`
  Target).
- `-C link-arg=/Brepro` entfernt den PE/COFF-Zeitstempel des Loaders. Ohne dieses
  Flag ist der Loader-Build **nicht** reproduzierbar, weil LLD sonst die aktuelle
  Zeit in den Header schreibt (verifiziert: zwei Builds mit unterschiedlichem
  Hash, danach identisch).
- Der Kernel besitzt ein eigenes Linker-Skript; der Loader nutzt das
  PE-Default-Layout von LLD. `scripts/build.sh` baut zuerst den Kernel nach
  `build/kernel.elf`, dann den Loader und kopiert `BOOTX64.EFI` und
  `KERNEL.ELF` als zwei Dateien nach `build/esp/EFI/BOOT/`.
- Der Loader liest `\EFI\BOOT\KERNEL.ELF` über das UEFI-Dateisystem, lädt den
  Kernel über `AllocateAddress` an die feste Adresse und übergibt `BootInfo` v2
  inkl. `kernel_entry` in `RDI`; Details und Grenzen stehen in
  [`BOOTINFO.md`](BOOTINFO.md).

## 4. Emulator ohne root

Wenn `qemu-system-x86`/`ovmf` nicht installiert werden können:

```bash
python3 scripts/fetch-emulator.py          # ~/.angel-tools/{pool,root}, env.sh
. ~/.angel-tools/env.sh                    # setzt ANGEL_QEMU, ANGEL_OVMF_DIR, LD_LIBRARY_PATH
```

Das Skript löst die Debian-Abhängigkeiten auf, entpackt die `.deb`s in ein lokales
Prefix und prüft mit `ldd`, dass keine Shared Library fehlt. `scripts/run.sh` und
`scripts/test.sh` laden `~/.angel-tools/env.sh` automatisch.

## 5. Starten

```bash
scripts/run.sh
ANGEL_CPUS=8 ANGEL_MEM=1G ANGEL_CPU=Skylake-Client scripts/run.sh
```

QEMU-Kommando (vereinfacht):

```
qemu-system-x86_64 -machine q35 -m 512M -cpu max -smp 4 \
  -display none -serial stdio -no-reboot \
  -drive if=pflash,format=raw,readonly=on,file=$OVMF_CODE \
  -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
  -drive format=raw,file=fat:rw:build/esp
```

- `-serial stdio` ist die ANGEL-Konsole (Stage 2).
- `build/OVMF_VARS.fd` ist eine beschreibbare Kopie; OVMF schreibt sie bei jedem Boot.
- Die ESP ist ein FAT-Verzeichnis (`fat:rw:`), kein Image — dadurch ist der
  Build-Zyklus schnell. Sie enthält `EFI/BOOT/BOOTX64.EFI` und
  `EFI/BOOT/KERNEL.ELF`.

## 6. Debugging

Der Kernel ist ein PE-Image ohne Symboltabelle im `.efi`. Start:

```bash
scripts/debug.sh          # baut und startet QEMU angehalten, GDB-Stub auf :1234
# zweites Terminal:
gdb -ex 'target remote :1234' \
    -ex 'break efi_main' \
    -ex 'continue'
```

Hinweise:

- Die Ladeadresse ist nicht die Link-Adresse (Firmware relokiert). Die tatsächliche
  Basis steht im Boot-Log implizit in den Adressen (z. B. `[ arch ] gdt 0x…`); sie
  kann per Breakpoint auf `efi_main` und `info proc mappings` bestimmt werden.
- Für symbolisches Debugging empfiehlt sich ein Build mit `debug = true` und ein
  Map-File (`-C link-arg=/MAP:...`). Das ist noch nicht Teil der Pipeline.
- Dieser Workflow ist **dokumentiert, aber nicht verifiziert** (siehe
  KNOWN_LIMITATIONS). `scripts/debug.sh` ist vorhanden; GDB selbst ist in der
  Build-Umgebung nicht installiert, daher wurde der Attach-Schritt nie ausgeführt.

## 7. Reproduzierbarkeit

- Toolchain ist über `rust-toolchain.toml` gepinnt.
- Keine externen Crates → kein Lockfile-Drift.
- **Aktueller Referenzbuild:** `bbd51fa98217e003c878d8c212fc8df4c6fcbe1e137af161dadfb604ee5757b0`
  (SHA-256, 4 735 312 Byte, mit invertiertem Banner und Font). Vor `/Brepro`
  unterschieden sich die Hashes; der Hash ändert sich mit dem Quellstand, nicht
  mit der Zeit.
- Banner-Invertierung und Font-Asset sind deterministisch: derselbe JPEG-/
  PNG-Eingang und dieselbe Pillow-Version ergeben dieselben RGBA-Bytes. Für den
  finalen Stand wurde kein zweiter identischer Build ausgeführt; die frühere
  Zwei-Build-Verifikation bezog sich auf einen älteren Kernelstand.
- Grenze: Reproduzierbarkeit gilt für gleichen Pfad, gleiche Toolchain und
  gleiche Pillow-Version. Andere Pfade können Pfadinformationen einbetten.

## 8. CI-Vorschlag

1. `cargo fmt --check`, `cargo clippy -- -D warnings`.
2. `scripts/build.sh`.
3. `scripts/test.sh` (headless Boot-Test inkl. User-Space, User-Manager, Sprach-Runtimes und `user parallel`, **193 Assertions, 2 vCPUs PASS**; QEMU mit `-smp 2`; `ANGEL_TEST_CPUS=4` für vier vCPUs, nach den Persistenzänderungen noch nicht wiederholt).
4. Optional: `-cpu Skylake-Client -smp 8 -m 1G` als zweite Matrixzeile.
5. Artefakt: `build/serial-clean.log` und der `.efi`-Hash.

## 9. Verzeichnisse

| Pfad | Inhalt |
| --- | --- |
| `kernel/src` | Kernel-Quellcode (ein Crate in M0/M1) |
| `scripts` | Build, Run, Test, Emulator-Bootstrap |
| `build` | ESP, OVMF-Vars, Logs (nicht versioniert) |
| `target` | Cargo-Artefakte (nicht versioniert) |
| `docs` | Architektur, Roadmap, Status, ADRs |
| `assets/boot` | Optionales offizielles Banner; `Banner.jpg` in der Wurzel wird invertiert |
| `assets/font` | 13x15-Bitmap-Font für die Live-Konsole |
