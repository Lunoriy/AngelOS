# ADR-0002 — Workspace-Struktur: ein Kernel-Crate, Split nach Konsumenten

**Status:** akzeptiert (M0), überprüft in M1

## Kontext

Die Spezifikation schlägt ~15 Kernel-Crates (`angel-core`, `angel-arch`,
`angel-memory`, `angel-sched`, ...) plus Boot-, User- und Tool-Crates vor. In M0
existiert jedoch genau ein Konsument des Kerns: der Kernel selbst. Crate-Grenzen
ohne zweiten Konsumenten erzeugen nur Boilerplate, zyklische Abhängigkeiten
(Scheduler ↔ Prozess ↔ Speicher) und langsamere Builds.

## Entscheidung

1. **M0/M1:** ein Crate `kernel/` mit klar getrennten Modulen
   (`arch`, `cpu`, `memmap`, `interrupts`, `serial`, `profile`, `bench`, `shell`,
   `uefi`). Die Modulgrenzen sind die späteren Crate-Grenzen.
2. Ein Crate entsteht, wenn **einer** der Fälle eintritt:
   - ein zweiter Konsument existiert (Boot-Loader, User-Space, Test-Harness),
   - eine harte Isolationsgrenze nötig ist (z. B. `angel-abi` ohne Kernel-Typen),
   - ein Build-Target getrennt werden muss (Host-Tools).
3. Ab M1: `libs/angel-abi` (dependency-frei, `no_std`) und `boot/angel-boot`.
4. Ab M3: `user/*` für Init/Shell/Terminal, `fs/angel-fs` ab M4.
5. Abhängigkeitsrichtung strikt nach unten; keine Zyklen; `angel-abi` hat keine
   Abhängigkeiten.

## Konsequenzen

- Positiv: schnellere Iteration, keine leeren Crates, echte Schnittstellen statt
  geplanter.
- Negativ: Das Kernel-Crate wächst zunächst; die spätere Aufteilung erfordert
  Refactoring (geplant, mit Modulgrenzen als Vorlage).
- Regel: Kein Modul ohne Besitzer und ohne dokumentierte Schnittstelle — auch
  innerhalb eines Crates nicht.
