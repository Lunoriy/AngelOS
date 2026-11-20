# ADR-0004 — Speicher: Bitmap jetzt, Buddy + Slab + Paging in M1

**Status:** akzeptiert (M0); Buddy + Paging umgesetzt (M1), Slab-Heap offen

## Kontext

M0 braucht einen Frame-Allocator, der ohne Heap und ohne Paging funktioniert und
beweisbar echten RAM liefert. Ein Buddy-Allocator mit Per-CPU-Magazinen ist das
Ziel, setzt aber Paging, Heap und Sperren voraus.

## Entscheidung

1. **M0:** Bitmap-Allocator über 4-KiB-Frames.
   - Abdeckung endet am Ende der höchsten **RAM-fähigen** Region (Typen 1–10, 13);
     MMIO- und reservierte Adressfenster zählen nicht (sonst bläht ein 32-bit-PCIe-
     Fenster den Frame-Raum auf).
   - Die Bitmap selbst liegt in der größten konventionellen Region; ihre Seiten sind
     sofort belegt.
   - `alloc_frames(n)` sucht den ersten zusammenhängenden Lauf; `free_frames` gibt
     ihn zurück.
   - Ein Selbsttest schreibt und verifiziert ein Muster über die vergebenen Frames.
2. **M1:** Ersatz durch Buddy (Orders 0–10) + Slab-Heap; Bitmap bleibt nur als
   Boot-Allocator für die ersten Seiten.
3. **M1:** Paging (4-Level) mit getrennten Kernel-/User-Mappings; W^X-Vorbereitung.
4. Allokator-Statistiken und Debug-Checks (Double-Free, Redzones) werden Pflicht.

## Konsequenzen

- Positiv: M0 kommt ohne Paging/Heap aus; der Allocator ist klein und testbar;
  `mem test` beweist, dass die Frames nutzbar sind.
- Negativ: Bitmap-Suche ist O(n) und fragmentiert; nicht für Dauerlast geeignet.
- Akzeptiert, weil M1 den Ersatz ohnehin mitbringt und M0 ohne Paging keinen
  Nutzen aus einem Buddy hätte.
