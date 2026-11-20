# ANGELOS! — Boot-Banner und Live-Konsole

**Status:** Renderer, Font und Live-Konsole sind implementiert und mit 2 und 4
vCPUs getestet. Seit dem echten Loader-Split malt der Loader selbst noch kein
Bild; der Kernel übernimmt die BootInfo-Framebuffer-Geometrie, mappt die Fläche
nach dem CR3-Wechsel und ruft `splash::paint_after_handoff()` auf. Physische
Hardware wurde weiterhin **nicht** getestet.

## 1. Ziel

Beim Start erscheint ein schwarzer Bildschirm mit dem breiten AngelOS!-Banner
als weißer Grafik auf schwarzem Grund. Unter dem Banner läuft die Boot-Konsole
mit; die letzten Zeilen bleiben nach dem Start über dem Shell-Prompt sichtbar.
Es gibt keine Menüs und keinen Ladebalken.

Die Grafik ersetzt **nicht** die serielle Diagnose: Jede Zeile wird weiterhin
vollständig über COM1 ausgegeben. Das Banner ist Hintergrund, der Boot-Text
liegt in der reservierten schwarzen Fläche darunter und überdeckt das Logo
nicht.

## 2. Ablauf

1. Die Firmware startet den UEFI-Loader `EFI/BOOT/BOOTX64.EFI`.
2. Der Loader liest die GOP-Geometrie und den RSDP, liest das separate
   Kernel-ELF aus `\EFI\BOOT\KERNEL.ELF`, lädt es nach `0x0400_0000`, versiegelt
   `BootInfo` v2 und ruft `ExitBootServices`.
3. Der Kernel übernimmt die Geometrie mit `splash::restore`; der alte
   `splash::init`-Pfad bleibt nur für den cfg-Legacy-UEFI-Build.
4. Nach `paging::init` mappt `splash::map_framebuffer` die physische
   Framebuffer-Fläche als writable, NX und uncached (`PCD`/`PWT`).
5. `splash::paint_after_handoff` löscht die Fläche, malt das invertierte
   `Banner.jpg` oben mit voller Breite (maximal 68 % der Höhe) und richtet die
   Live-Konsole darunter ein. Es wird **kein** GOP-Protokollzeiger benutzt.
6. Ein 13x15-Bitmap-Font ist als 8-Bit-Alpha-Asset eingebettet; es gibt keine
   Font-Engine im Kernel. Jedes Byte, das `serial::write_byte` ausgibt, wird
   zusätzlich an die Framebuffer-Konsole gespiegelt; ANSI-Sequenzen werden
   gefiltert, nicht gezeichnet.
7. Die Shell liest abwechselnd COM1 und die PS/2-Tastatur. Damit ist die
   lokale Konsole auf Hardware ohne seriellen Anschluss bedienbar.

## 3. Asset-Pipeline und Invertierung

Der UEFI-Code enthält **keinen PNG-/JPEG-Decoder**.
`scripts/build-splash.py` konvertiert das Bild vor dem Cargo-Build:

```
Banner.jpg (Repository-Wurzel, dunkel auf hell)
        |
        v  scripts/build-splash.py: ImageOps.invert(...)
build/splash/banner-inverted.png   (visuelle Prüfkopie)
        |
        v  Pillow, Buildzeit
build/splash/angelos.rgba          (8-Byte-Magic, W, H, Kanäle, RGBA8)
        |
        v  include_bytes!
Kernel-/UEFI-Image
```

- `Banner.jpg` und `banner.jpg` in der Wurzel werden automatisch invertiert.
- `assets/boot/angelos.png|jpg|jpeg` haben Vorrang und werden **unverändert**
  eingebunden; ein offizielles Asset mit transparentem Hintergrund bleibt so
  möglich.
- `ANGEL_SPLASH_ASSET=/pfad/bild.png` wählt ein lokales Testbild;
  `ANGEL_SPLASH_INVERT=1` invertiert diesen Override ebenfalls.
- Grenzen: 8192 Pixel pro Dimension, 16 Megapixel.
- Ein korruptes Asset bricht den Build mit einer klaren Fehlermeldung ab.
- Ohne Asset bleibt der Hintergrund schwarz; die Live-Konsole funktioniert
  weiter. Es wird kein Ersatzlogo erfunden.

Die Originaldatei `Banner.jpg` wird nie verändert.

## 4. Renderer und Konsole

- **Pixelformate:** GOP `RGB`, `BGR` und `BitMask` (RGB-Masken). `BltOnly`
  wird abgelehnt, weil kein direkt adressierbarer Framebuffer existiert.
- **Stride:** `PixelsPerScanLine` wird vollständig benutzt, inklusive Padding.
- **Banner:** volle Breite, proportional; maximal 68 % der Bildschirmhöhe.
  Kein Strecken, keine Verzerrung.
- **Alpha:** RGBA wird über den schwarzen Hintergrund geblendet.
- **Konsole:** 13x15-Zellen, 16 px Rand, Zeilenumbruch und seitenweises
  Weiterschalten; ANSI `2J`/`H`/`K`, `\r`, `\n`, Backspace und Tab werden
  behandelt. Farben werden ignoriert.
- **Sicherheit:** Jede Zielkoordinate wird gegen die sichtbare Fläche geprüft;
  Basis-, Stride- und Größenrechnungen sind überlaufsicher.
- **Tastatur:** Polling über 8042-Ports `0x64`/`0x60`, Scancode-Set 1,
  Shift/Caps/Ctrl, Enter, Backspace, Tab, Escape und die Pfeiltasten. Kein
  IRQ-Handler, damit keine Race mit Scheduler/Timer entsteht.

## 5. Tests

### Renderer-Selbsttest

```
angelos:max> splash test
[splash] self-test    21 checks, 0 failures: PASS
```

Geprüft werden RGB/BGR/BitMask-Packing, schwarze Ränder, Zentrierung, Alpha,
Aspect-Mathematik, Downscaling, Stride-Padding, das Font-Asset und die
Banner-Geometrie. Der Test verwendet ein synthetisches Testmuster, nicht das
Produktionsbanner.

### Automatisierter Boot-Test

`scripts/test.sh` besteht mit **193 Assertions auf 2 vCPUs**; der 4-vCPU-Lauf
nach den Persistenzänderungen ist offen. Der
Splash-Test ist darin enthalten. Die UART-Ausgabe bleibt byte-identisch; die
Framebuffer-Konsole ist eine zusätzliche Senke und beeinflusst den Test nicht.

### Visuelle Prüfung

- Der Renderer-/Font-Selbsttest prüft Geometrie und Packing mit einem
  synthetischen Muster; der neue Loader-Pfad wurde in QEMU/OVMF bis zum
  Shell-Prompt gebootet. Ein aktueller Screenshot des Loader-Bootpfads wurde in
  diesem Lauf **nicht** erstellt; die visuelle Prüfung bezieht sich auf den
  Renderer und den gemappten Framebuffer, nicht auf einen neuen Screenshot.
- Die Invertierung wurde als `build/splash/banner-inverted.png` geprüft:
  schwarzer Hintergrund, weiße Halo-/A-Grafik und weiße Wortmarke.

### Rohabbild

`build/AngelOS-baremetal.img` (GPT, 64-MiB-FAT32-ESP mit
`/EFI/BOOT/BOOTX64.EFI` und `AngelData`-Partition) wurde über `-drive if=virtio`
als **echtes Blockgerät** gebootet. Der Kernel erreicht die Shell, `version` antwortet und
`shutdown` hält die CPU an.

```
[loader] framebuffer 1280x800 stride 1280 base 0xc0000000
[ gop  ] runtime      framebuffer mapped for live console: yes
[ boot ] ready        921 ms to shell prompt | profile ANGEL MAX PERFORMANCE
```

## 6. Grenzen

- **Keine physische Hardware-Verifikation.** Das Rohabbild ist für UEFI-Hardware
  gebaut, aber nur in QEMU/OVMF gebootet.
- Kein Secure Boot; das Image ist unsigniert.
- Kein USB-HID, keine Maus, kein Modesetting nach dem Boot, kein Compositor.
- Die Konsole ist ein Boot-/Shell-Terminal, kein vollständiges ANGEL TERMINAL
  mit Tabs, Splits oder Themes.
- Der Framebuffer wird uncached gemappt; Write-Combining ist eine spätere
  Optimierung.
- Die Firmware wählt den Modus. Ein Blt-only-GOP hat keine lokale Anzeige; COM1
  bleibt der Rückfallweg.
- Ein sehr großes Asset vergrößert das Kernel-ELF und damit auch das vom Loader
  geladene Image entsprechend.
- Der Loader zeichnet noch keinen eigenen Splash; das Bild erscheint erst,
  nachdem der Kernel den Framebuffer gemappt hat.
