# ADR-0007 — AngelFS: Copy-on-Write mit Checksums statt Journal

**Status:** entworfen (M4)

## Kontext

Die Spezifikation nennt Journaling *oder* eine ausdrücklich begründete Alternative,
Checksums und Crash-Recovery. Journaling plus Checksums plus Recovery ist viel
Komplexität vor dem ersten persistenten Byte. Gleichzeitig ist ein Dateisystem
kompatibilitätskritisch: ein späterer Formatwechsel ist teuer.

## Entscheidung

1. **VFS ist unabhängig vom Format:** Pfad-Auflösung, Handles, Mounts und Rechte
   liegen über einer schmalen Inode-/Block-Schnittstelle.
2. **AngelFS ist ein checksummiertes Copy-on-Write-Dateisystem:**
   - Daten und Metadaten werden nie in-place überschrieben; neue Blöcke werden
     geschrieben und per Checksumme verifiziert.
   - Ein Commit ersetzt den Wurzelblock atomar (Superblock-Generation mit
     Prüfsumme und Generationzähler).
   - Crash-Konsistenz entsteht aus der Commit-Reihenfolge, nicht aus einem Journal.
   - Kein Journal, keine Replay-Logik; Recovery = Wahl der letzten gültigen
     Superblock-Generation.
3. **Start einfach:** M4 beginnt mit read-only Mount + einem RAM-basierten
   Dateisystem; Schreiben und CoW-Commits folgen, sobald der Block-Layer stabil ist.
4. **Versionierung:** Magic, Formatversion und Feature-Flags im Superblock;
   unbekannte Flags führen zu einem sauberen Mount-Fehler, nicht zu Fehlinterpretation.
5. **Offline-Prüfung:** ein `angel-fsck`-Äquivalent prüft Checksums und repariert
   definierte Fehlerklassen offline.

## Konsequenzen

- Positiv: keine Journal-Komplexität; Crash-Tests sind klar formulierbar
  („letzter Commit ganz oder gar nicht"); Checksums erkennen stille Korruption.
- Negativ: CoW erzeugt Schreibamplifikation und Fragmentierung; Garbage Collection
  alter Blöcke ist nötig (Referenzzählung oder Snapshot-basierte Freigabe).
- Risiko: On-Disk-Format ist langfristig stabil zu halten → Formatversion und
  dokumentiertes Layout vor der ersten Schreibimplementierung.
