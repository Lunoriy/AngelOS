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

## Volume, mute and persistence

The output converter's amplifier is scaled from 0 to 100 % with
`audio::set_volume`; 0 % and `audio::set_muted(true)` set the amplifier mute
bit, and unmuting keeps the chosen level. The value and mute flag are saved
as `volume=` and `mute=` in `/etc/settings.conf` beside the desktop settings,
and `audio::init` applies them before the boot beep. The quick-settings panel
shows the level as a slider with Mute, `-` and `+` buttons. A click on the
slider sets the level, the mouse wheel over the open panel steps it, and with
the panel open `M` toggles mute, `+`/`-` step the level, `0`..`9` jump to a
tens value and Escape closes the panel. The profile row stays clickable and
`profile <name>` remains the shell route.

## Shell and tests

`tone <hz> <ms>` plays a sine tone. `play <file.wav>` reads a PCM WAV from the
VFS (or the boot volume), accepts 16-bit 44.1 kHz mono or stereo, resamples it
to 48 kHz stereo with linear interpolation, and stops the stream after a
short silent drain. `volume [0..100|mute|unmute]` shows or changes the level.
Missing hardware, unreadable files and unsupported WAV formats return one
clear error line.

Host tests in `tests/audio.rs` cover the protocol constants and verbs, BDL
entries, amplifier and pin helpers, volume percent to gain conversion and the
mute bit, connection lists, the sine generator and RMS/peak math, the LPIB
refill state machine over a simulated long sound, WAV header parsing and
44.1-to-48 kHz mono/stereo resampling, and codec probing/mixer setup against a
fake transport with a non-zero codec address and non-default converter/pin
nodes.

`scripts/test-audio.sh` runs the host tests, boots QEMU with an HDA controller
and `hda-output` codec behind a WAV capture device, logs in, runs `tone
440 300`, `volume 35`, mute/unmute and `play TONE.WAV`, checks the serial
markers and reports the WAV size, frame count, peak and RMS. It writes the
cleaned serial log to `docs/images/latest/audio-hda.log`. The whole probe is
limited to 30 seconds and is called from `scripts/test.sh`. The stream uses
timer polling, not interrupts; capture requires QEMU's `wav` audio backend.
