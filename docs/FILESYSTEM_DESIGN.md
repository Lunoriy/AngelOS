# ANGEL FS — Design

**Status:** AngelFS weiterhin entworfen (M4). Es gibt heute **kein vollständiges
Dateisystem**. Implementiert ist ein kleiner persistenter VFS-Verzeichnis-,
Datei- und Account-Store auf der `AngelData`-Partition sowie ein synchroner
512-Byte-Block-Layer für AHCI/NVMe. Dateien und ihre Inhalte überleben Reboots,
aber es gibt weder AngelFS noch Request-Queueing/Caching im Block-Layer.

## 1. VFS

Eine schmale Schnittstelle, formatunabhängig:

```
trait FileSystem {
    fn lookup(&self, parent: InodeId, name: &[u8]) -> Result<InodeId, FsError>;
    fn read(&self, inode: InodeId, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write(&self, inode: InodeId, offset: u64, buf: &[u8]) -> Result<usize, FsError>;
    fn create(&self, parent: InodeId, name: &[u8], kind: Kind) -> Result<InodeId, FsError>;
    fn unlink(&self, parent: InodeId, name: &[u8]) -> Result<(), FsError>;
    fn stat(&self, inode: InodeId) -> Result<Stat, FsError>;
    fn sync(&self) -> Result<(), FsError>;
}
```

Pfad-Auflösung, Mounts, Handles und Rechte liegen **über** dieser Schnittstelle.
Ein Dateisystem implementiert keine Sicherheitspolitik.

## 1a. Aktueller persistenter Datei-Slice (nicht AngelFS)

Der heutige Kernel speichert Verzeichnisse, Dateien und Konten in drei
unabhängigen, festen Tabellen auf `AngelData`:

- `ANGELDIR`: bis zu 64 Verzeichnis-Records (Pfad, UID/GID, Mode).
- `ANGELFIL`: bis zu 16 Datei-Records, je maximal 4096 Byte Inhalt in einem
  festen Content-Slot. Pfad, Owner, Mode und Größe stehen im Record.
- `ANGELUSR`: bis zu 8 Konten.

Der VFS unterscheidet Verzeichnis und Datei über ein explizites Node-Feld,
nicht über Mode-Bits. `write`/`cat`/`rm` arbeiten auf Dateien; `mkdir`/`rmdir`
auf Verzeichnissen. Die Rechteprüfung sitzt im VFS. Jede Tabelle wird mit
primärem und Backup-Superblock plus CRC32 geschrieben, aber ohne Journal oder
A/B-Record-Transaktion. Bei beschädigter Tabelle startet der VFS mit dem
Default-Baum bzw. ohne Dateien; es gibt keine Wiederherstellung.

**Grenzen dieses Slices:** feste Obergrenzen, keine Extents, keine Bitmap, kein
Rename, keine Zeitstempel, keine harten Links, keine Crash-Konsistenz und kein
User-Space-Datei-I/O. Er ist bewusst nur die M4-Grundlage für den späteren
AngelFS-Entwurf.

## 2. AngelFS — On-Disk-Layout

Copy-on-Write, checksummiert, ohne Journal.

```
Block 0        Superblock A
Block 1        Superblock B
...
Superblock {
    magic: [u8; 8]        "ANGELFS\0"
    version: u32
    generation: u64
    root: InodeRef        (block, offset)
    block_size: u32       (4096)
    total_blocks: u64
    checksum: u64         (xxhash-ähnlich, eigener Code)
}

Inode {
    kind, mode, uid, gid, size, times,
    extents: [ { logical, physical, length } ],
    checksum
}

Extent-Leaf {
    entries: [ { logical, physical, length, checksum } ]
}
```

- Alles wird über Checksums verifiziert; ein fehlerhafter Block wird als Fehler
  gemeldet, nicht stillschweigend verwendet.
- Freie Blöcke über Bitmap + Generation (CoW erzeugt alte Generationen, die erst
  nach dem Commit freigegeben werden).

## 3. Commit-Protokoll

1. Neue Datenblöcke schreiben und verifizieren.
2. Neue Metadatenblöcke (Inode, Extent-Leaf) schreiben.
3. Neuen Wurzelblock schreiben.
4. Superblock mit `generation + 1` und Checksumme schreiben (beide Kopien
   nacheinander; die zweite ist der Commit).
5. Erst danach alte Blöcke freigeben.

Crash zwischen 1 und 4: alter Superblock bleibt gültig. Crash nach 4: neue
Generation ist gültig. Es gibt keinen Zustand „halb committet".

## 4. Recovery

- Beim Mount: beide Superblöcke prüfen, höchste gültige Generation wählen.
- Bei beschädigter Checksumme: andere Kopie verwenden, Warnung loggen.
- `fsck` offline: prüft alle erreichbaren Blöcke, meldet verwaiste Blöcke und
  repariert definierte Fehlerklassen (keine Heuristik-Reparatur).

## 5. Rechte und Metadaten

- Unix-artige Bits plus ACL-Vorbereitung; Rechteprüfung im VFS, nicht im FS.
- Zeitstempel in UTC (Nanosekunden), keine Lokalzeit im On-Disk-Format.
- Keine impliziten Rechte durch Pfadbesitz.

## 6. Grenzen und Nicht-Ziele

- Kein Journal, keine Snapshots (CoW-Generationen sind kein Snapshot-API).
- Keine Verschlüsselung im ersten Format (kommt als Layer, nicht ins Basisformat).
- Keine Kompression im ersten Format.
- Maximalgröße wird durch das Format definiert, nicht durch „was gerade passt".

## 7. Tests

Der aktuelle Slice wird mit `vfs test` (40 Checks), `scripts/test.sh` (182
Assertions) und `scripts/test-persistence.sh` (21 Checks über vier Boots)
geprüft. Für den hier entworfenen AngelFS-Commit-Protokoll-Test gilt weiterhin:

- Format-Test: Mount nach simuliertem Crash an jedem Schritt des Commit-Protokolls.
- Checksum-Test: Bitkippen in Daten/Metadaten -> erkannter Fehler.
- CoW-Test: Überschreiben erzeugt neue Blöcke, alte bleiben bis Commit lesbar.
- Fuzzing: zufällige Blöcke -> Mount-Fehler, kein Panic.
- Langlauf: 1 Mio. Dateierzeugung/-löschung ohne Leck.
