# ANGEL GRAPHICS — Architektur

**Status:** GOP-Banner, Live-Framebuffer-Konsole, Bitmap-Font und PS/2-Eingabe
implementiert (G0). Kein Compositor, kein Modesetting, kein GPU-Treiber; COM1
bleibt der vollständige Diagnose- und Rückfallpfad.

## 1. Grundsatz

Der Kernel stellt **Mechanismus** bereit (Framebuffer, Modesetting, DMA, IRQs),
keine UI-Politik. Terminal, Compositor und GPU-Beschleunigung sind User-Space.

## 2. Stufen

| Stufe | Inhalt | Voraussetzung |
| --- | --- | --- |
| G0 | GOP-Framebuffer, Textmodus über Bitmap-Font, keine Beschleunigung | UEFI-Handoff (M1) |
| G1 | Double-Buffering, Schaden-Erkennung, 2D-Blits | eigener Speichermanager |
| G2 | Compositor mit Fenstern, Schatten, Transparenz (CPU) | IPC, Shared Memory |
| G3 | GPU-Beschleunigung über eine schmale 2D/3D-API | GPU-Treiber, IOMMU |
| G4 | Video-Decode/Encode | Herstellerdoku oder offene Firmware |

Jede Stufe muss ohne die nächste nützlich sein. G0 ist die Rückfallebene, wenn
Treiber fehlen.

## 3. Framebuffer und Modesetting

- Der UEFI-Loader übergibt GOP-Informationen (Adresse, Auflösung, Pitch, Pixelformat).
- Das Banner nutzt den aktuellen GOP-Modus direkt vor `ExitBootServices`:
  schwarzer Clear, Buildzeit-Invertierung von `Banner.jpg`, volle Breite,
  maximal 68 % Höhe. Unterstützt RGB-, BGR- und Bitmask-Modi; `BltOnly` wird
  abgelehnt.
- Nach dem CR3-Wechsel mappt der Kernel den Framebuffer writable/NX/uncached
  (`PCD`/`PWT`), bevor die Live-Konsole weiterzeichnet. Write-Combining ist eine
  spätere Optimierung, keine Voraussetzung für Korrektheit.
- Die Live-Konsole spiegelt die serielle Ausgabe, filtert ANSI-Sequenzen und
  nutzt einen 13x15-Alpha-Font. Die Shell liest COM1 und PS/2.
- Modesetting über GOP nur während des Boots; später über den GPU-Treiber.
- Kein Kernel-Zeichnen von UI-Elementen außer Boot-Splash, Boot-Konsole und
  Panic-Screen. Details: [BOOT_SPLASH.md](BOOT_SPLASH.md).

## 4. Terminal

- Der Terminal-Prozess besitzt einen Zeichen-Puffer und rendert in ein Shared-Memory-
  Surface; der Compositor komponiert.
- Schrift: eigener Bitmap-Font in G0; später Vektor-/SDF-Font im User-Space.
- Features (Tabs, Splits, Transparenz, Hintergründe) sind Terminal-Features, keine
  Kernel-Features.
- Rendering muss auch ohne GPU flüssig sein; Beschleunigung ist optional.

## 5. GPU-Treiber

- Zuerst Framebuffer + 2D (Copy/Fill), dann 3D.
- AMD: offene Dokumentation, daher realistischer erster Kandidat.
- NVIDIA: ohne belastbare Dokumentation kein Versprechen; ein Reverse-Engineering-
  Pfad wäre ein eigenes Projekt mit unklarem Ausgang.
- Kein Treiber wird als „unterstützt" geführt, solange nicht mindestens ein Modus
  gesetzt und ein Bild dargestellt wurde.

## 6. Input

- Tastatur: PS/2-Polling ist implementiert (Scancode-Set 1, Shift/Caps/Ctrl,
  Pfeile). USB-HID und Maus bleiben offen.
- Events gehen als Nachrichten an den fokussierten Prozess; der Kernel kennt keine
  Fenster.

## 7. Tests

- G0: Boot-Konsole auf 1024x768 und 1920x1080 korrekt (Pixel-Screenshot-Vergleich).
- Double-Buffering: kein Tearing im Testmuster (Frame-Zähler).
- Compositor: 60 fps bei 1080p mit N Fenstern (gemessen, CPU-Zeit pro Frame).
- GPU: Mode-Set + Clear + Blit, danach erst 3D.
