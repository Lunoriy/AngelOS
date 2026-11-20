# ADR 0016 — Boot-Banner, Live-Konsole und GOP-Mapping

**Status:** angenommen und erweitert (19. November 2026)  
**Kontext:** M0/M3-Bootpfad, Grafik-Stufe G0, Bare-Metal-Artefakt

## Entscheidung

Der UEFI-Teil zeichnet vor `ExitBootServices` ein schwarzes Bild, invertiert
`Banner.jpg` zur Buildzeit zu weißer Grafik auf Schwarz und legt das Banner oben
an. Unter dem Banner richtet er eine Live-Konsole mit eingebettetem
13x15-Bitmap-Font ein. Jedes Byte der seriellen Ausgabe wird dorthin gespiegelt.

Nach dem Wechsel auf das eigene CR3 mappt der Kernel die physische GOP-Fläche
writable, NX und uncached (`PCD`/`PWT`). Erst danach schreibt die Konsole weiter.
Schlägt das Mapping fehl, wird die Konsole abgeschaltet; das statische Banner
bleibt stehen.

Die Shell liest COM1 und PS/2. Das GPT-/FAT32-Rohabbild wird mit
`scripts/make-image.sh` erzeugt.

## Begründung

- Der GOP-Framebuffer ist vor dem Handoff ohne eigenen Grafiktreiber erreichbar.
- Ein Buildzeit-Decoder und ein Buildzeit-Invertierungsschritt vermeiden
  Bilddecoder-Code im Bootpfad.
- Die Rohdaten sind validierbar (Magic, Dimensionen, Kanäle, exakte Länge).
- Der Boot-Vorgang bleibt auf einem Rechner ohne seriellen Anschluss sichtbar.
- Das Banner bleibt Hintergrund; die Konsole nutzt die schwarze Fläche darunter
  und überdeckt das Logo nicht.
- Ein uncached Mapping ist konservativ korrekt; Write-Combining ist eine
  spätere Optimierung.

## Konsequenzen

- `Banner.jpg` in der Wurzel wird automatisch invertiert; die Originaldatei
  bleibt unverändert. `build/splash/banner-inverted.png` ist die Prüfkopie.
- `assets/boot/angelos.png|jpg|jpeg` hat Vorrang und wird unverändert
  eingebunden. Ein transparentes offizielles Asset bleibt möglich.
- Ohne Asset bleibt der Hintergrund schwarz; die Live-Konsole läuft weiter. Ein
  Platzhalterlogo ist bewusst nicht eingebaut.
- Der UEFI-Code unterstützt RGB, BGR und BitMask; `BltOnly` wird abgelehnt.
- Die Konsole schreibt nach dem Handoff in gemappten MMIO. Ein Loader-/Kernel-
  Split muss die `Screen`-Geometrie künftig in `BootInfo` übergeben.
- Kein Modesetting, kein Compositor, keine Maus, kein USB-HID. Das bleibt M7.
- Physische Hardware ist nicht verifiziert; das Rohabbild bootet in OVMF über
  ein echtes Blockgerät.
