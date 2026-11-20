# ADR-0010 — Keine externen Abhängigkeiten im Kernel

**Status:** akzeptiert (M0), laufend überprüft

## Kontext

Ein Kernel mit beliebigen Crates importiert fremden `unsafe`-Code, fremde
Panic-Strategien und fremde Annahmen über Allokatoren und Threading. Das ist mit
„Sicherheit als Architekturbaustein" und „jede Zeile ist prüfbar" schwer vereinbar.
Andererseits wäre vieles (z. B. ELF-Parsing, Checksums, Verschlüsselung) mühsam
selbst zu schreiben.

## Entscheidung

1. **Der Kernel bleibt dependency-frei**, solange eine eigene Implementierung klein
   und testbar ist. M0/M1 haben null externe Crates.
2. Eine Ausnahme braucht einen ADR-Nachtrag mit: Zweck, Lizenz, `unsafe`-Anteil,
   Wartungsstatus, Angriffsfläche und Größe.
3. Erlaubt (mit Prüfung) sind reine, `no_std`-fähige Kryptographie- und
   Kompressions-Crates, sobald sie gebraucht werden; nicht erlaubt sind
   Allokatoren, Scheduler oder HAL-Crates, die Annahmen über den Kernel machen.
4. **Toolchain-Crates** (`core`, `alloc`, `compiler_builtins`) sind kein Verstoß;
   `alloc` wird erst mit dem Heap (M1) eingeführt.
5. Die Dev-Umgebung (Emulator, Skripte) darf externe Werkzeuge nutzen — sie sind
   nicht Teil des Kernels.

## Konsequenzen

- Positiv: vollständige Kontrolle, keine versteckten Annahmen, kleiner Audit-Umfang,
  keine Supply-Chain-Angriffsfläche im Kernel.
- Negativ: mehr Eigenimplementierung (z. B. ELF-Parser, Checksums), längere
  Entwicklungszeit.
- Der Grundsatz wird pro Meilenstein überprüft; Ausnahmen werden dokumentiert, nicht
  stillschweigend eingeführt.
