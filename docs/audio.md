# Audio

AngelOS drives one Intel High Definition Audio controller (PCI class 04
subclass 03) through BAR0. Interrupts stay masked (`INTCTL = 0`); codec verbs
and stream refills are driven synchronously from the kernel.

## Controller and codec

`audio::init` maps BAR0 uncached, enables memory space and bus mastering,
resets the controller through `GCTL`, reads `STATESTS` for the codec addresses
and starts 256-entry CORB/RIRB rings. For every present codec address it asks
for the audio function group, scans the widgets from `NODE_COUNT`, follows the
connection lists from an output pin back to an output converter and sets up
the pin, selector/mixer path, amplifier gain and stream format (`0x0011`: 48
kHz, 16-bit, stereo, stream tag 1). Output pins are ranked speaker, headphone,
then line-out; digital pins and pins without an output capability are skipped.
No codec address, function group node or converter number is assumed.

`audio::init` returns a report. When no controller or no usable codec is
found, the boot logs one `[audio]` line and continues silently. The boot plays
an 880 Hz, 120 ms beep only when an output path was configured.

## Stream and refill

The controller's first output stream uses a four-entry buffer descriptor list
over a 16 KiB ring (four fragments of 1024 stereo frames, 4096 bytes each).
The ring is filled with an integer-interpolated 256-entry sine table at about
-8.5 dBFS. `audio::play_tone(hz, ms)` validates the range (20..20000 Hz,
1..10000 ms), starts the stream with `RUN`, polls the link position register
from the TSC timer every 250 us, and refills each completed fragment with the
next block while keeping phase continuous. A short silent drain follows the
requested duration, then `RUN` is cleared. The whole wait is bounded by a
timeout that stops the stream on failure.

## Shell and tests

`tone <hz> <ms>` calls the kernel API and prints one line with the frequency,
duration, frame count, refill count, codec path and result.

Host tests in `tests/audio.rs` cover the protocol constants and verbs, BDL
entries, amplifier and pin helpers, connection lists, the sine generator and
RMS/peak math, the LPIB refill state machine over a simulated long sound, and
codec probing/mixer setup against a fake transport with a non-zero codec
address and non-default converter/pin nodes.

`scripts/test-audio.sh` runs the host tests, boots QEMU with an HDA controller
and `hda-output` codec behind a WAV capture device, logs in, runs
`tone 440 300`, checks the serial marker and reports the WAV peak and RMS. The
whole probe is limited to 30 seconds and is called from `scripts/test.sh`.
The stream uses timer polling, not interrupts; capture requires QEMU's `wav`
audio backend.
