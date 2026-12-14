# Audio

Read from branch `feat/audio`. Line numbers refer to that branch.

The machine can make a sound. One AC'97 controller, one output stream, WAVE
files only. There is no HDA path, no mixer between streams, no MP3 and no video.

## The device

| Item | Value |
| --- | --- |
| Class | PCI multimedia, subclass audio (0x04 / 0x01) |
| QEMU device | `-device ac97`, reported as Intel `8086:2415` |
| BAR0 | native audio mixer, an I/O port BAR (`NAM`) |
| BAR1 | bus-master engine, an I/O port BAR (`NABM`) |
| Sample rate | 48 kHz at reset; variable rate when the codec advertises VRA |
| Format | 16-bit signed stereo for playback; 8-bit or 16-bit mono or stereo accepted from a file |

`kernel/src/audio.rs` finds the function in the existing PCI table, enables I/O
space and bus mastering through the command register, resets the bus-master
registers, waits for the primary codec ready bit in `GLOB_STA`, and unmutes the
master and PCM-out paths at a fixed volume. It writes no other configuration
register.

The boot log prints what the device reports:

```
[ audio ] controller  8086:2415 | NAM=0xc000 NABM=0xc100 | codec ready=yes | variable rate=yes | 48000 Hz
[ audio ] stream      4 descriptors x 4096 B | ring 16384 B | 16-bit stereo | volume step 10
```

A machine without an AC'97 controller prints
`[ audio ] device      unavailable: no AC'97 controller on the PCI bus` and
boots on.

## The buffer

| Piece | Value |
| --- | --- |
| Descriptor list | one page, 4 entries of 8 bytes: address, length, control |
| Sample memory | 4 pages, one per descriptor, 4096 bytes each |
| Ring | 16 KiB of sample bytes, `kernel/src/audio_ring.rs` |
| Period | 1024 frames per descriptor at 16-bit stereo, about 21 ms at 48 kHz |
| Ownership | the DMA pages are leased once and kept for the rest of the boot, never returned to the pool |

The engine is programmed with the descriptor list base, the current index and
the last valid index. `audio::pump` reads the current index, refills the
descriptors the device has finished from the sample ring, pads with silence if
the ring is empty, and moves the last valid index forward. The player calls
`pump` from the thread that owns playback; the kernel never sleeps inside the
device path.

The known gap: this is a polling path, not an interrupt path. When the device
catches up with the last valid index it halts, sets its halted bit, and the
next `pump` restarts it. That can produce an audible click at a period
boundary. An interrupt handler on `irq::route_pci` is the next step and is not
implemented.

The descriptor length field is programmed in frames. The Intel ICH and QEMU
both accept that reading; a controller that expects bytes would play
quarter-length periods, which is still correct audio, only shorter.

## Format limits

| Property | Accepted |
| --- | --- |
| Container | RIFF/WAVE, chunk order irrelevant, odd chunk sizes word aligned |
| Encoding | PCM only (format tag 1); everything else is rejected by name |
| Channels | 1 or 2 |
| Sample width | 8 or 16 bit |
| Sample rate | 8000 Hz to 48000 Hz |
| Data before `fmt ` | accepted; the parser walks every chunk |

`kernel/src/wav.rs` returns a static error sentence for everything it cannot
play: `not a RIFF file`, `not a WAVE file`, `file ends inside the header`,
`chunk runs past the end of the file`, `no fmt chunk`, `no data chunk`,
`not linear PCM`, `channel count is not 1 or 2`, `sample width is not 8 or 16
bit`, `sample rate outside 8 kHz to 48 kHz`, `block alignment does not match the
format`, `data chunk is empty`. The player window shows that sentence on its
error line. A rejected file never reaches the speaker.

## Volume

One number, an attenuation step from 0 to 31. Step 0 is full scale, step 31 is
silence, the default is step 10. The same step is written to the codec master
volume and PCM-out registers as a five-bit field and used by the software
scaler `audio_ring::scale_sample`, so register and samples cannot drift apart.

The scaler is a straight linear ramp. The register field is a 1.5 dB
attenuation law, so the printed step and the perceived loudness do not line up
exactly. This is deliberate: an integer ramp is smaller and provable in a host
test, and no listening test here can tell the difference.

## The player window

There is no compositor and no window manager. `docs/architecture/graphics.md`
already says so. The player therefore owns a rectangle in the bottom right of
the framebuffer and draws into it with the same 13x15 bitmap font the console
uses, through four new public helpers in `kernel/src/splash.rs`:
`fill_rect`, `frame_rect`, `draw_text` and `draw_number`.

| Line | Content |
| --- | --- |
| title | `ANGEL PLAYER` |
| file | file name |
| state | `play`, `pause`, `idle`, `done` |
| time | position and length as `m:ss` |
| bar | progress rectangle, 8 pixels high |
| error | one line, only when a file is rejected |

The panel is not part of a stacking order. Console output can overwrite it, and
the next `player::draw` repaints it. The console never draws into a region it
does not own, so nothing corrupts the panel from the other side either.

The task description called this target a compositor with 8x16 font surfaces.
This tree has neither: there is one framebuffer, no surfaces, and the shipped
font is 13x15. The panel uses what exists instead of inventing a second
graphics stack.

## The demo

`player::demo` builds a 400 ms 440 Hz triangle tone as a real stereo 16-bit
WAVE image in BSS, parses it with the production parser, and plays it through
the device. The boot path calls it once when a controller was found, so a
machine with `-device ac97` makes a sound during boot and logs:

```
[ audio ] demo        440 Hz triangle, 19200 frames played | underruns 0
```

The same function is the entry point for a shell command. `shell.rs` is owned
elsewhere, so the command is not wired here: `player::demo()` plays the tone,
`player::play(name, bytes)` plays a WAV image, `player::tick()` services the
device without blocking, `player::status()` returns state, rate and volume.

## What is missing

| Missing piece | Consequence |
| --- | --- |
| Intel HDA | a machine that only has HDA stays silent |
| Interrupt-driven playback | period boundary clicks; `pump` must be called often |
| Mixing several streams | one stream at a time; a second `play` replaces the first |
| Recording | capture DMA is not programmed |
| MP3, OGG, FLAC, ADPCM | only linear PCM in a RIFF container is parsed |
| Resampling | no rate conversion; the codec is set to the file's rate |
| Video and MP4 | not started; there is no video decoder and no container parser |
| Audio on real hardware | untested; only the QEMU AC'97 shape is written |

## See also

- [Graphics](graphics.md) — the framebuffer and the one font.
- [Interrupts](interrupts.md) — why the first audio path polls.
- [Memory](memory.md) — identity mapping, which makes DMA addresses physical.
- [Documentation index](../README.md)
