# AngelOS! UEFI installer

**Status: TESTED IN QEMU/OVMF. Nicht auf physischer Hardware verifiziert.**

Der Installer ist ein eigenes bootfähiges UEFI-Binary. Er partitioniert eine
ganze Zielplatte neu, formatiert eine 64-MiB-FAT32-EFI-System-Partition, legt
die persistente `AngelData`-Partition an und kopiert den echten
AngelOS!-Loader nach `/EFI/BOOT/BOOTX64.EFI` sowie das separate Kernel-ELF nach
`/EFI/BOOT/KERNEL.ELF`. Beide Payloads sind in das Installer-Binary eingebettet,
werden aber auf der Zielplatte als getrennte Dateien geschrieben und vom Loader
zur Laufzeit über das UEFI-Dateisystem gelesen.

Es gibt keinen Host-`dd`-Schritt, keinen simulierten Erfolg und keine
Kernel-Beteiligung: Alle Schreibvorgänge laufen über das UEFI-Block-I/O-Protokoll,
alle Ergebnisse werden anschließend über dasselbe Protokoll zurückgelesen.

## Bauen

Voraussetzungen: Rust stable mit `x86_64-unknown-uefi`, `parted`, `dosfstools`
und `mtools`.

```bash
bash scripts/make-installer.sh
```

Ausgabe:

```text
build/AngelOS-installer.img
```

Das Image ist ein rohes GPT/FAT32-Image mit dem Installer unter
`/EFI/BOOT/BOOTX64.EFI`. Es kann auf einen USB-Stick geschrieben werden
(**zerstört dessen bisherigen Inhalt**):

```bash
sudo dd if=build/AngelOS-installer.img of=/dev/sdX bs=4M status=progress oflag=sync
sync
```

Im Firmware-Setup muss UEFI aktiv und **Secure Boot deaktiviert** sein. Der
Installer ist unsigniert und hat keinen Shim.

## Bedienung

Der Installer läuft auf dem UEFI-Console-Ausgang und liest Eingaben über die
UEFI-ConIn-Schnittstelle; COM1 wird als Rückfall für Ausgabe und Eingabe
unterstützt. Nach dem Booten listet er alle ganzen Datenträger mit
512-Byte-Blöcken auf:

```text
[installer] disk 0      64 MiB | 131072 sectors | fixed | writable | BOOT DISK
[installer] disk 1      128 MiB | 262144 sectors | fixed | writable | target candidate
```

Kommandos:

```text
list                 Datenträger erneut anzeigen
install <n>          Datenträger n als Ziel wählen
ERASE                die nachfolgende Sicherheitsabfrage bestätigen
reboot               UEFI-Kaltstart auslösen
```

Der eigene Boot-Datenträger wird als `BOOT DISK` markiert und von `install`
abgelehnt. Die Erkennung nutzt die Gerätepfad-Beziehung, wenn die Firmware sie
bereitstellt, und sonst das Volume-Label `ANGELINST` des Installer-ESP. Ein
Ziel mit demselben Label wird ebenfalls abgelehnt.

`install <n>` fragt zusätzlich nach `ERASE`. Erst danach wird die
Partitionstabelle ersetzt. **Der Installer überschreibt die Partitionstabelle,
die ESP und die `AngelData`-Partition; Sektoren außerhalb dieser Partitionen
werden nicht garantiert gelöscht.** Alte Daten außerhalb kann daher erhalten
bleiben. Ein Ziel muss mindestens 128 MiB groß sein, damit neben der 64-MiB-ESP
eine nutzbare Datenpartition bleibt.

Nach erfolgreicher Installation:

```text
[installer] verify      GPT primary+backup, FAT32, BOOTX64.EFI 14848 bytes, KERNEL.ELF 4653976 bytes: PASS
[installer] install     disk 1: PASS
[installer] next        detach installer media, boot the target, or type reboot
```

Installer-Medium entfernen und von der Zielplatte booten. Der Loader liest
`\EFI\BOOT\KERNEL.ELF` von der ESP und startet die normale AngelOS!-Shell.

## Was geschrieben wird

| Struktur | Umsetzung |
| --- | --- |
| Schutz-MBR | LBA 0, Partitionstyp `0xEE`, GPT-Signatur `0x55AA` |
| GPT primär | LBA 1, 128 Einträge à 128 Byte ab LBA 2, Header- und Entry-CRC32 |
| GPT Backup | Einträge bei `last_lba - 32`, Header bei `last_lba` |
| ESP | 64 MiB, LBA 2048 bis 133119, Typ `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`, Name `AngelOS!` |
| AngelData | LBA 133120 bis `last_lba - 33`, Typ `0FC63DAF-8483-4772-8E79-3D69D8477DE4`, Name `AngelData`; enthält den persistenten Verzeichnis- und Account-Store |
| FAT32 | 512-Byte-Sektoren, 1 Sektor/Cluster, 32 reservierte Sektoren, zwei FATs |
| Boot-Dateien | `/EFI/BOOT/BOOTX64.EFI` (Loader) und `/EFI/BOOT/KERNEL.ELF` (separates Kernel-ELF), jeweils mit Größe und Cluster-Kette |

Der Installer verifiziert nach dem Schreiben:

- primären und Backup-GPT-Header,
- den ESP-Typ, die ESP-Grenzen, den `AngelData`-Typ, Namen und Grenzen,
- FAT32-Bootsektor und FAT-Geometrie,
- die Verzeichniskette `EFI` → `BOOT` → `BOOTX64.EFI` und `KERNEL.ELF`,
- die Dateigröße und **jedes Byte** beider Payloads.

## Automatisierter Test

```bash
bash scripts/test-installer.sh
```

Der Test baut das Installer-Image, erzeugt eine leere 128-MiB-Zielplatte,
bootet den Installer in QEMU/OVMF, prüft die Ablehnung von `install 0`,
installiert auf `disk 1`, prüft den Readback und bootet anschließend **nur die
Zielplatte** ohne Installer. Er verlangt die separate Loader-Dateizeile
`KERNEL.ELF`, den echten Loader-Handoff sowie
`[ boot ] ready`, den Shell-Prompt, den `AngelData`-Store und ein `mkdir`.
Ein zweiter Boot derselben Zielplatte prüft, dass das Verzeichnis und das per
`useradd bob` angelegte Konto den Reboot überleben; der Test umfasst 16/16
Checks.

Ergebnis (QEMU/OVMF, 2 vCPUs):

```text
  ok    [installer] disk 0      64 MiB | 131072 sectors | fixed | writable | BOOT DISK
  ok    [installer] disk 1      128 MiB | 262144 sectors | fixed | writable | target candidate
  ok    [installer] error       disk 0 is not a writable 128+ MiB target
  ok    [installer] verify      GPT primary+backup, FAT32, BOOTX64.EFI 14848 bytes, KERNEL.ELF 4653976 bytes: PASS
  ok    [installer] install     disk 1: PASS
  ok    [loader] handoff    ExitBootServices
  ok    [ boot ] ready
  ok    root@angelos:/root#
  ok    [ vfs ] store      AngelData
  ok    [vfs] mkdir     /home/angel/keep
  ok    [users] useradd   bob
  ok    [vfs] entry     keep
  ok    [users] account   bob
  ok    persistent on AngelData
[installer-test] PASS - install, readback, detach and boot
```

Der Test hinterlässt die installierte 128-MiB-Zielplatte als
`build/installer-target.img` (mit Testverzeichnis und Testkonto `bob`); sie ist
kein sauberes Auslieferungsimage. Logs: `build/installer-test-install.log`,
`build/installer-test-boot.log`, `build/installer-test-boot2.log`.

## Grenzen

- **Nur QEMU/OVMF**, keine physische Hardware; keine Secure-Boot-Unterstützung.
- **Nur 512-Byte-logische-Blöcke.** 4K-native Datenträger werden nicht
  angeboten; es gibt keinen 4K-FAT-Pfad.
- **Mindestens 128 MiB** Zielkapazität (64-MiB-ESP plus nutzbare `AngelData`-Partition) und ein FAT32-gültiger Cluster-Count.
- **Kein Erhalt** bestehender Partitionen, Dateisysteme oder Bootloader; kein
  Dual-Boot-Setup, keine Größenauswahl und keine Migrations-/Rollback-Funktion.
- **Nur eine ESP, eine `AngelData`-Partition und zwei Boot-Dateien** (Loader
  und `KERNEL.ELF`); kein Kernel-Update, keine zusätzlichen Treiber oder
  Nutzerdateien.
- **Kein vollständiges Dateisystem.** Der Installer richtet den UEFI-Bootpfad
  und die persistente Metadaten-Partition ein; der Kernel liegt separat auf der
  ESP, die Nutzer-Images bleiben im Kernel eingebettet. `mkdir`/`rmdir`-Verzeichnisse überleben
  Reboots; Konten und Passwort-Tags bleiben ebenfalls erhalten. Dateien und
  Dateiinhalte werden weiterhin nicht persistiert.
- **Kein vollständiges Löschen** der Zielplatte; nur Partitionstabelle, ESP und
  `AngelData` werden ersetzt. Siehe Sicherheitshinweis oben.
- **Keine Hardware-Evidenz.** Die Aussage „bootet nach Installation“ gilt für
  den dokumentierten QEMU/OVMF-Lauf, nicht für einen konkreten Laptop oder USB-
  Stick.
