# AngelOS! — Storage: AHCI, GPT, NVMe und persistente Dateien (M4)

Stand: 20. November 2026. Implementiert in `kernel/src/ahci.rs`,
`kernel/src/gpt.rs`, `kernel/src/store.rs`, `kernel/src/vfs.rs` und
`kernel/src/nvme.rs`. Alle Evidenz ist **QEMU/OVMF**, keine physische Hardware.

## Was jetzt wirklich persistiert

Der VFS-Baum ist echt: Verzeichnisse und Dateien haben Namen, Eltern/Kinder,
Owner, Group, Mode und eine Pfadauflösung inklusive `.` und `..`. `mkdir` und
`rmdir` ändern den Verzeichnisbaum; `write`, `cat` und `rm` arbeiten auf
persistenten Dateien. Der Kernel schreibt Verzeichnis-, Datei- und
Account-Tabellen getrennt auf die GPT-Partition `AngelData` und lädt sie beim
nächsten Boot wieder.

`scripts/test-persistence.sh` belegt mit **vier echten Reboots** Verzeichnisse,
Dateiinhalte und Konten:

```text
mkdir /home/angel/keep
write /home/angel/keep/note hello angel
cat /home/angel/keep/note
hello angel
[reboot]
cat /home/angel/keep/note
hello angel
rm /home/angel/keep/note
[reboot]
rmdir /home/angel/keep
[reboot]
cat /home/angel/keep/note -> file does not exist
```

Der Store ist **kein vollständiges Dateisystem**. Dateien sind auf 16 Einträge
à maximal 4096 Byte begrenzt und liegen in einer eigenen `ANGELFIL`-Tabelle.
Es gibt keine Verzeichnis-Indizes, Extents, Allokations-Bitmap, kein Journal und
kein Rename. Konten, Homes, Verzeichnisse und diese Dateien bleiben über Reboots
erhalten, solange `AngelData` gültig ist.

## AHCI

1. `pci::init()` findet den AHCI-Controller und BAR5.
2. BAR5 wird als 8 KiB MMIO gemappt (writable, NX, uncached).
3. `PxSSTS.DET == 3` und `PxSIG == 0x101` wählen einen ATA-Port.
4. Port wird gestoppt, Command-List (4 KiB) und FIS-Receive (4 KiB) werden
   gesetzt, dann `FRE` und `ST` aktiviert.
5. Pro Befehl: Command-List, FIS, Command-Table und Datenpuffer werden genullt.
   Ein H2D-Register-FIS (`0x27`) beschreibt **einen 512-Byte-Sektor**:
   `READ DMA EXT (0x25)` oder `WRITE DMA EXT (0x35)`. Beim Schreiben wird das
   Write-Bit in Command-Header DW0 gesetzt und die Nutzdaten vor dem Start in
   die DMA-Seite kopiert.
6. Der Abschluss wird über `PxCI` und `PxIS`/`PxTFD` gepollt. Es gibt keinen
   Interrupt-Pfad.
7. Nach einem Store-Commit folgt `FLUSH CACHE EXT (0xEA)`.

Die Datenpuffer werden aus einem festen DMA-Pool geliehen
(`kernel/src/dma.rs`): acht 4-KiB-Seiten, 4-KiB-aligned, mit exklusiver Lease
und Rückgabe bei `Drop`. Der Kernel läuft mit identischem Mapping, daher sind
virtuelle und physische Adresse hier gleich. Command-List, FIS und Command-Table
bleiben statische BSS-Seiten, weil der AHCI-Port ihre Adressen dauerhaft hält.
Der Command-Table-Aufbau folgt AHCI 1.3: CFIS bei `0x00`, PRDT bei `0x80`,
PRDT-Eintrag `DBA (8)`, reserviert `(4)`, `DBC/flags (4)`.

## Block-Layer

`kernel/src/block.rs` bildet die gemeinsame, synchrone 512-Byte-Schnittstelle
für AHCI und NVMe:

```text
read(device, lba, out) -> Result<(), Error>
write(device, lba, input) -> Result<(), Error>
flush(device) -> Result<(), Error>
```

`Error` unterscheidet `NoDevice`, `NotReady`, `OutOfRange`, `DmaUnavailable`,
`Io` und `Busy`. Ein Request-Gate serialisiert alle Aufrufe; die Software-
Queue-Tiefe ist deshalb **1**, auch wenn der NVMe-Treiber eine I/O-Queue mit
Tiefe 4 besitzt. `block queue` meldet diese Grenze ausdrücklich. Es gibt keinen
asynchronen Queue-Manager, keine Retry-/Reset-Richtlinie und keine
Mehrsektor-Requests.

Der Layer hält einen **Write-Through-Cache** mit 16 Sektoren. Ein Read prüft
den Cache, ein erfolgreicher Write aktualisiert den Slot erst nach der
Gerätequittung; `flush` schreibt den Geräte-Cache und invalidiert anschließend
den Software-Cache. Ein fehlgeschlagener Write invalidiert den Geräte-Cache,
damit keine veralteten Daten autoritativ werden. `block stats` zeigt Reads,
Writes, Flushes, Hits/Misses/Evictions, Fehler und den letzten Fehler.
`block test` prüft Cache-Miss/Hit/Invalidate, DMA-Leases und eine
Out-of-Range-Anfrage, ohne zu schreiben.

`gpt` und der persistente Store lesen/schreiben ausschließlich über
`block::Device::Ahci`; der NVMe-Pfad ist über `block::Device::Nvme` erreichbar.
`block info` meldet Verfügbarkeit, Sektorgröße und – soweit vom Treiber bekannt –
die Sektoranzahl. Ein DMA-Pool-Lease ist kein IOMMU-Mapping und es gibt keine
Bounce-Puffer.

## Persistenter Verzeichnis-, Datei- und Account-Store

`kernel/src/store.rs` findet die Partition über den GPT-Namen `AngelData`.
Layout ab `first_lba`:

| Sektor | Inhalt |
| --- | --- |
| 0 | Verzeichnis-Superblock: Magic `ANGELDIR`, Version 1, Generation, Record-Anzahl, CRC32 |
| 1 | identische Backup-Kopie des Verzeichnis-Superblocks |
| 2..25 | bis zu 64 Verzeichnis-Records à 192 Byte (Pfad, UID, GID, Mode) |
| 26 | Account-Superblock: Magic `ANGELUSR`, Version 1, Anzahl, CRC32 |
| 27 | identische Backup-Kopie des Account-Superblocks |
| 28..29 | bis zu 8 Account-Records à 128 Byte (Name, UID/GID, Home, Shell, Salt, Tag, Flags) |
| 30 | Datei-Superblock: Magic `ANGELFIL`, Version 1, Generation, Record-Anzahl, CRC32 |
| 31 | identische Backup-Kopie des Datei-Superblocks |
| 32..37 | bis zu 16 Datei-Records à 192 Byte (Pfad, Mode, UID/GID, Größe) |
| 38..165 | 16 Content-Slots à 8 Sektoren (4096 Byte) |

### Recovery-Grenze

Primärer und Backup-Superblock sind getrennte Sektoren. `load()` versucht den
primären Block und fällt bei ungültiger Magic, Version oder CRC auf den Backup
zurück; nach erfolgreichem Laden schreibt der nächste Commit beide Kopien
wieder. `scripts/test-recovery.sh` zerstört den primären `ANGELDIR`-Block auf
Host-Seite und prüft zwei nachfolgende Boots. Das ist **Superblock-Recovery**,
keine transaktionale Crash-Konsistenz: Record-Bereiche haben keine A/B-Bänke
und keinen Journal-Redozustand.

Ein Verzeichnis-Record enthält einen absoluten Pfad (maximal 159 Byte plus
NUL-Puffer), UID/GID und Unix-Mode. Der Snapshot enthält alle lebenden
Verzeichnisse außer `/`; beim Laden werden sie nach Pfadtiefe sortiert neu
angelegt. Dateien werden getrennt als `FileRecord` gespeichert; ein Record
enthält Pfad, Owner, Mode, Größe und den Inhalt in einem festen 4-KiB-Slot.
`/` selbst ist nie Teil der Tabellen.

Die **Verzeichnis- und Datei-Erkennung ist ein explizites Node-Feld** und wird
nicht aus Mode-Bits abgeleitet. Dadurch bleibt `/root` mit Mode `0o700` ein
Verzeichnis und eine Datei wird auch bei restriktiven Rechten als Datei
erkannt. Dateien verwenden standardmäßig `0o644`; die VFS-Rechteprüfung gilt
für `cat`, `write` und `rm`.

Schreibreihenfolge:

- Verzeichnisse: Records, primärer Superblock, Backup-Superblock, Flush.
- Dateien: Content-Slots, Datei-Records, primärer Datei-Superblock,
  Backup-Superblock, Flush.
- Konten: Account-Records, primärer/Backup-Account-Superblock, Flush.

CRC32 deckt jeweils den Record-Bereich ab. Die drei Bereiche sind unabhängig;
`useradd`, `userdel`, `passwd` und Lock/Unlock committen die Account-Tabelle,
`mkdir`/`rmdir` den Verzeichnis-Baum und `write`/`rm` die Datei-Tabelle. Es gibt
**keine Journal- oder A/B-Record-Transaktion** und damit keine
Stromausfall-Garantie für den letzten Commit. Ist eine Tabelle beschädigt oder
fehlt sie, startet der VFS mit dem Default-Baum bzw. ohne Dateien und legt die
Tabelle beim nächsten Commit neu an; das ist keine Datenrettung. Der
Account-Tag ist gesalzenes FNV-1a, kein sicherer Passwort-Hash.

Ohne `AngelData`-Partition bleibt der VFS bewusst RAM-only; der Boot-Log meldet
das. Die minimale Partitionsgröße muss bis Sektor 165 reichen.

## Shell-Dateikommandos

- `write <path> [text...]` legt eine Datei an oder überschreibt sie komplett.
  Die Textargumente werden mit Leerzeichen verbunden; maximal 4096 Byte.
- `cat <path>` liest eine Datei und gibt sie über die serielle Konsole aus.
  Nicht-UTF-8-Inhalte werden als druckbare ASCII-Ersatzdarstellung ausgegeben.
- `rm <path>` entfernt eine reguläre Datei; Verzeichnisse müssen mit `rmdir`
  entfernt werden, und `rmdir` verweigert nicht-leere Verzeichnisse.

Das sind **Kernel-Shell-Kommandos**, keine User-Space-Coreutils und keine
Datei-Descriptors. `spawn` liest weiterhin eingebettete Images.

## GPT-Parser

`gpt::init()` liest über den AHCI-Block-Layer:

1. LBA 0: MBR-Signatur `0xAA55` und Protective-MBR-Eintrag Typ `0xEE`.
2. LBA 1: `EFI PART`, Header-Größe, Header-CRC32 (CRC-Feld während der Prüfung
   genullt), aktuelle/Backup-LBA, usable Range, Entry-LBA/-Anzahl/-Größe.
3. Partition-Entry-Array: CRC32 über die vollständige Tabelle.
4. Partitionen mit nicht-null Type GUID; Name als UTF-16LE, druckbare ASCII-
   Zeichen, sonst `.`. `find_name` findet die Datenpartition.

Bekannte Typen: EFI System, Microsoft Basic Data, Linux Filesystem; alles andere
wird als `other` gemeldet. Der Parser versteht **kein Dateisystem**.

## NVMe-Pfad

`kernel/src/nvme.rs` macht Controller-/Namespace-Bring-up, LBA-0-Read und
explizite 512-Byte-Write/Flush-Kommandos: PCI-Discovery (`01/08/02`), BAR0-MMIO,
Admin-Queue, Identify Controller/Namespace, Set Features, I/O CQ/SQ. `nvme write`
schreibt ein Testmuster nach LBA 1, flusht, liest zurück und vergleicht alle 512
Byte; der Boot-Pfad selbst schreibt nicht. Details und Grenzen: [NVME.md](NVME.md).

## Verifizierte Evidenz (QEMU/OVMF)

```text
[ ahci ] controller  BAR5=0xc1084000 | version 0x10000 | PI=0x3f | port 0
[ ahci ] sector 0    read 512 bytes | signature 0xaa55 | first 00 00 00 00
[ gpt ] header     revision 0x10000 | header CRC yes | entries CRC yes | 2 partitions
[ gpt ] partition 0  2048-133119 | EFI system | name 'AngelOS!'
[ gpt ] partition 1  133120-262110 | Linux filesystem | name 'AngelData'
[ vfs ] tree       8 directories, 0 files | root/owner/mode checks: PASS
[ vfs ] store      AngelData LBA 131072 | generation 1 | persistent directories: PASS
[ vfs ] files      0 files | ANGELFILE generation 1 | persistent file table: PASS
[block] device    ahci | available yes | sector 512 B | sectors unknown | blocks; capacity not queried
[block] device    nvme | available yes | sector 512 B | sectors 16384 | ok
[nvme] write      LBA 1 | 512 bytes | write 0x0000 flush 0x0000 read 0x0000 | mismatches 0
[nvme] self-test  write/readback LBA 1: PASS (ok)
```

`vfs test` meldet **40 Checks / 0 Failures** (inklusive Datei-Roundtrip und
Rechteprüfungen). `scripts/test-persistence.sh` meldet **21 Checks PASS über vier
Boots**: Verzeichnis anlegen/entfernen, Dateiinhalt `hello angel` über einen
Reboot lesen, `rm`, danach fehlende Datei sowie `useradd`, Passwort,
Lock-Status und `userdel`. `scripts/test-installer.sh` prüft zusätzlich zwei
Boots der installierten Zielplatte inklusive `useradd bob`. Der volle
Die Suite definiert jetzt **193 Assertions**; der finale 2-vCPU-Lauf meldete
**193/193 PASS**, inklusive `block test` 16/16, NVMe-Host-Readback,
`user parallel peak 2` und `vfs format`/`vfs inodes`. Ein 4-vCPU-Lauf wurde nach
den Persistenzänderungen nicht wiederholt. Details: `BLOCKERS.md`.

## Bewusste Grenzen

- **Kein vollständiges Dateisystem, kein AngelFS, kein Mounten.** Der Store ist
  ein dedizierter Verzeichnis-/Datei-Recordbereich, kein FAT-Treiber. Der
  Block-Layer ist synchron, ein Sektor pro Aufruf und ohne Request-Queue,
  Cache, Retry oder Partitionierungslogik.
- Maximal 16 Dateien, je 4096 Byte; ein `write` ersetzt den gesamten Inhalt.
  Kein Append, kein Rename, keine harten Links, keine Zeitstempel, keine
  freie-Speicher-Verwaltung und keine Verzeichnis-Indizes für Dateien.
- Kein NCQ, keine Port-Multiplier, kein Hotplug, keine Fehlerwiederholung.
- Keine Interrupt-gesteuerte Completion; Polling mit endlichem Timeout.
- Keine Kapazitätsermittlung per IDENTIFY DEVICE.
- NVMe unterstützt 512-Byte-Read/Write/Flush auf NSID 1, eine I/O-Queue und
  Polling; kein Trim/Compare, keine PRP-Listen, keine Mehrfach-Namespaces und
  kein USB-Massenspeicher. Ein Write-Test ist auf LBA 1 destruktiv und wird nur
  explizit über `nvme write` ausgeführt.
- Kein Write-Cache-Test auf echter Hardware; nur QEMU/OVMF.
- Keine physische Hardware verifiziert.
