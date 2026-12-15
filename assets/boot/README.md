# Boot banner assets

The current visible banner is **`docs/images/banner-light.jpg`** (1672x595, black
art on white). `scripts/build-splash.py` inverts it at build time, so the boot
screen shows **white art on black**. The original file is not modified. A
preview is written to `build/splash/banner-inverted.png`.

An official asset placed here takes precedence and is used **as supplied**:

```
assets/boot/angelos.png      # preferred
assets/boot/angelos.jpg      # alternative
assets/boot/angelos.jpeg     # alternative
```

The image is not decoded by the UEFI application. The build converts it to
`build/splash/angelos.rgba`, a validated RGBA8 asset compiled into the image
through `include_bytes!`.

Requirements:

- Keep the aspect ratio. The renderer scales to the screen width and caps the
  height at 68 % of the display; it never stretches.
- A transparent PNG is preferred for an official asset. Pixels are alpha-blended
  over black; an opaque white background becomes a white rectangle unless it is
  intentionally inverted first.
- PNG or JPEG, maximum 8192 pixels per dimension and 16 megapixels. Pillow is a
  build-time dependency when an asset is present.
- If no asset is found, the background stays black and the live boot console
  still runs. No unofficial placeholder is generated.

Verify the runtime path with:

```
splash info
splash test
```

`ANGEL_SPLASH_ASSET=/path/to/image.png scripts/build.sh` selects a different
image for a local test build. Add `ANGEL_SPLASH_INVERT=1` to invert that
override as well.
