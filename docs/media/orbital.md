# AngelOS! — ORBITAL

A monochrome motion-design loop, separate from the real QEMU boot recording.
The original logo is read from `docs/images/banner-light.jpg`. No mascot,
no audio, no synthetic boot log.

- 1280 × 800 (16:10), 30 fps, 270 frames, 9 seconds.
- Orbital rings, geometric transitions, original symbol and wordmark.
- Left third reserved for real boot logs, with a subtle translucent overlay.
- H.264 MP4 preview and VP9 WebM with alpha.

## Render on the host

Install Python 3, NumPy, OpenCV, Pillow and ffmpeg with libx264 and libvpx-vp9.
On Debian/Ubuntu:

```sh
sudo apt-get install python3-numpy python3-opencv python3-pil ffmpeg
python3 scripts/boot-orbital.py
```

The generated files are written to `build/boot-orbital/`:

- `AngelOS_Orbital.mp4`
- `AngelOS_Orbital_Alpha.webm`
- `AngelOS_Orbital_Preview.png`
- `AngelOS_Orbital_Storyboard.png`

## Native boot integration (not implemented)

AngelOS uses its own no_std Rust kernel and UEFI loader, not Linux or Plymouth.
The host renderer does not run inside the OS. MP4 and WebM are design exports,
not required boot dependencies. A native implementation should render the
animation in a bounded framebuffer region or use preprocessed monochrome
assets, reserve the left third for actual kernel diagnostics, and preserve
serial logging. Use elapsed time rather than blocking boot for nine seconds;
exit the animation as soon as the shell or graphical session is ready.
Never cover panic or failure diagnostics. Test framebuffer stride, pixel
format, resolution fallback, headless boot and handoff in QEMU before enabling
the animation by default.

The existing `scripts/boot-video.sh` and its workflow remain unchanged:
they record a real boot and must not be replaced by this design preview.
