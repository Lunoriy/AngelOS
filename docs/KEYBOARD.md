# Keyboard

AngelOS has two keyboard layouts, US and German (DE), each one table with
three planes: plain, Shift and AltGr. The tables live in
[`kernel/src/keymap.rs`](../kernel/src/keymap.rs); the scancode decoder in
[`kernel/src/input.rs`](../kernel/src/input.rs) (PS/2) and
[`kernel/src/xhci_core.rs`](../kernel/src/xhci_core.rs) (USB HID) only reports
which key was pressed and which modifiers were down, then asks `keymap` for the
character. No layout rule is written as an `if` on the key.

The scancodes are the set-1 make codes both keyboards already reduce to. The set
is the 52 keys in `keymap::SCANCODES`: the main typing block, `Backspace`, `Tab`,
`Enter`, `Space`, and the ISO key next to left Shift (`0x56`). A `—` means that
key has no character on that plane.

| Scancode | US plain | US Shift | US AltGr | DE plain | DE Shift | DE AltGr |
| --- | --- | --- | --- | --- | --- | --- |
| `0x02` | 1 | ! | — | 1 | ! | ¹ |
| `0x03` | 2 | @ | — | 2 | " | ² |
| `0x04` | 3 | # | — | 3 | § | ³ |
| `0x05` | 4 | $ | — | 4 | $ | ¼ |
| `0x06` | 5 | % | — | 5 | % | ½ |
| `0x07` | 6 | ^ | — | 6 | & | ¬ |
| `0x08` | 7 | & | — | 7 | / | { |
| `0x09` | 8 | * | — | 8 | ( | [ |
| `0x0A` | 9 | ( | — | 9 | ) | ] |
| `0x0B` | 0 | ) | — | 0 | = | } |
| `0x0C` | - | _ | — | ß | ? | &#92; |
| `0x0D` | = | + | — | ´ | &#96; | ¸ |
| `0x0E` | Backspace | Backspace | — | Backspace | Backspace | — |
| `0x0F` | Tab | Tab | — | Tab | Tab | — |
| `0x10` | q | Q | — | q | Q | @ |
| `0x11` | w | W | — | w | W | ł |
| `0x12` | e | E | — | e | E | € |
| `0x13` | r | R | — | r | R | ¶ |
| `0x14` | t | T | — | t | T | ŧ |
| `0x15` | y | Y | — | z | Z | ← |
| `0x16` | u | U | — | u | U | ↓ |
| `0x17` | i | I | — | i | I | → |
| `0x18` | o | O | — | o | O | ø |
| `0x19` | p | P | — | p | P | þ |
| `0x1A` | [ | { | — | ü | Ü | ¨ |
| `0x1B` | ] | } | — | + | * | ~ |
| `0x1C` | Enter | Enter | — | Enter | Enter | — |
| `0x1E` | a | A | — | a | A | æ |
| `0x1F` | s | S | — | s | S | ſ |
| `0x20` | d | D | — | d | D | ð |
| `0x21` | f | F | — | f | F | đ |
| `0x22` | g | G | — | g | G | ŋ |
| `0x23` | h | H | — | h | H | ħ |
| `0x24` | j | J | — | j | J | ʒ |
| `0x25` | k | K | — | k | K | ĸ |
| `0x26` | l | L | — | l | L | ł |
| `0x27` | ; | : | — | ö | Ö | ˝ |
| `0x28` | &#39; | " | — | ä | Ä | ^ |
| `0x29` | &#96; | ~ | — | ^ | ° | ¬ |
| `0x2B` | &#92; | &#124; | — | # | &#39; | ’ |
| `0x2C` | z | Z | — | y | Y | » |
| `0x2D` | x | X | — | x | X | « |
| `0x2E` | c | C | — | c | C | ¢ |
| `0x2F` | v | V | — | v | V | „ |
| `0x30` | b | B | — | b | B | “ |
| `0x31` | n | N | — | n | N | n |
| `0x32` | m | M | — | m | M | µ |
| `0x33` | , | < | — | , | ; | · |
| `0x34` | . | > | — | . | : | … |
| `0x35` | / | ? | — | - | _ | – |
| `0x39` | Space | Space | — | Space | Space | — |
| `0x56` | &#92; | &#124; | — | < | > | &#124; |

DE follows Linux `de(nodeadkeys)` with the `latin(type4)` AltGr plane. The dead
keys of the traditional German layout are replaced by their spacing forms:
`´`, `` ` ``, `^`, `¨` and `¸` appear as characters and never wait for a
second key. The `0x56` key is the ISO key between left Shift and `y`; it is the
`< > |` key on a German board and the second `\ |` key on a US board.

Caps Lock flips only letters, including `ä ö ü Ä Ö Ü`, and leaves the Shift and
AltGr planes alone except that Shift combined with Caps Lock returns to the
plain letter. Control is applied to the character the layout produced, so
`Ctrl+C` stays `0x03` on both layouts and `Ctrl+Alt+L` is the layout switch
below. AltGr is right Alt; left Alt is tracked separately so the switch combo
does not fire while AltGr is held.

## Switching

There are two ways to switch. Both change the live layout and write it to
`/etc/settings.conf` as `layout=us` or `layout=de`:

* **Key combination:** `Ctrl+Alt+L` (left Alt, not AltGr, plus Ctrl and `L` with
  the make code `0x26`). It toggles US and DE and works in both the PS/2 and the
  USB HID decoder. The combo is checked before the key is translated, so `L`
  never leaks into the line as a character.
* **Shell command:** `layout` prints the current layout and how to switch;
  `layout us` and `layout de` select one explicitly, and an unknown name is
  rejected without changing anything. `help` lists `layout [us|de]`.

The prompt shows the current layout as `[US]` or `[DE]` before the path, and the
shell welcome prints the same sign after restoring the saved layout. At shell
start `keymap::restore` reads `/etc/settings.conf`, parses the `layout=` line
and falls back to US when the file or key is missing or unreadable. Saving
rewrites only the `layout=` line and keeps every other line of
`/etc/settings.conf` (desktop settings and comments included) in place; if the
key was absent it is appended.

On a host test build, persistence is a stub; the host test injects an in-memory
`Store` to check the file format and the reboot round trip.

## Encoding decision

**The terminal takes UTF-8 bytes on its input and output streams, and turns
them into Unicode code points for its cells.** It does not assume one byte per
character. This is one decision for the whole text path:

* The PS/2 and USB HID decoders call `keymap::encode_key`, which writes the
  UTF-8 bytes of the character for the active layout and modifiers into the
  input queue (`text::encode_char`, one to four bytes). Control characters stay
  one byte, so existing key handling and shortcuts keep working.
* `text::Utf8Decoder` decodes the byte stream incrementally. A multi-byte
  character split across two reads or two interrupts is held until its last
  byte arrives, and an invalid sequence becomes `U+FFFD` instead of consuming
  the rest of the line.
* The terminal keeps its cell as a two-byte pair: one byte is the character
  slot and one is the attribute. ASCII maps to itself. German letters, the euro
  sign and the common shifted symbols use extra slots starting at `0x80`
  (`text::EXTRA_CHARS`); the existing 95-glyph ASCII font is untouched and the
  extended glyphs live in `font8x16_ext.rs`. A code point with no glyph draws
  as `?` while the bytes in the stream and the buffer stay correct.
* The shell line editor, the password prompts and the editor use the same
  decoder. Any login console added to the tree must use the same helpers from
  `text` for its user name field. Backspace, Delete and the arrow keys move over
  whole code points, so
  a German character is never cut in half. The editor stores UTF-8 bytes, keeps
  the cursor on character boundaries, clips rows by display cells and expands
  tabs only for drawing. Saving writes the UTF-8 bytes to the VFS and loading
  reads the same bytes back, for both the file content and the file name.
* The password line stays invisible: each code point adds one `*`, and
  backspace removes the last whole character. The characters that arrive are the
  ones on the active layout's key.

Why UTF-8 bytes and not code points on the stream: the serial console, VFS
files and existing tests already speak bytes, files on disk are UTF-8, and a
byte stream lets the terminal sit behind any byte source (serial, keyboard,
test) without a second width convention. The cost is one incremental decoder
and careful boundary handling in the line editors; the host tests cover both.

## What is still missing

* **No dead keys.** The German dead keys are spacing characters (see above).
  Typing `^` then `a` gives `^a`, not `â`.
* **No compose key.** There is no multi-key compose sequence for characters
  outside the three planes.
* **No AltGr+Shift fourth level.** A key has exactly plain, Shift and AltGr
  characters; AltGr+Shift behaves like AltGr.
* **One cell per code point.** Combining marks are not attached to the previous
  glyph and East Asian wide characters are not given two cells; the stream
  still carries them, but the display does not shape them.
* **No glyph for characters outside the layouts.** Every character in the US
  and DE tables, plus `ẞ` from Caps Lock on `ß`, has an extended glyph. A
  character typed through a route other than these tables (a pasted file, a
  future layout) has no cell slot and draws as `?`; its bytes are still kept.
* **No key repeat setting and no layout selection in a settings window.** The
  layout is chosen through the key combination or `layout`, and persists in the
  text settings file.
* **No layout-aware virtual terminals beyond the kernel console.** Ring-3
  programs that read raw scancodes themselves would need the same `keymap`
  translation; the shell, editor and password prompts are the paths wired
  today. The `feat/login` module is not in this tree's main branch yet; its
  `TerminalConsole::read_line` still accepts only ASCII and must switch to
  `text::Utf8Decoder` before that branch merges after this one.

## Tests

[`tests/keymap.rs`](../tests/keymap.rs) runs on the host without booting:

```
rustc --edition 2021 --test tests/keymap.rs -o build/keymap_test
./build/keymap_test
```

It checks the complete US and DE tables for all 52 scancodes and all three
planes (plus Caps Lock and Control), UTF-8 encoding for every table character,
runtime switching and the `Ctrl+Alt+L` predicate, saving and restoring the
layout while keeping the other settings lines, the UTF-8 decoder and line
helpers, German text and extended glyphs in the terminal, the prompt layout
sign, the password path from DE scancodes through the masked line, and the
editor saving and reopening `grüße.txt` with German content, plus cursor and
delete movement over umlauts. Existing `tests/editor.rs`, `tests/terminal.rs`
and `tests/xhci_hid.rs` still run and keep their old guarantees.

Not covered by host tests: a real PS/2 controller and a real USB HID keyboard
(both decoders are tested in `tests/xhci_hid.rs` and by the keymap host test at
the report level), the pixel shapes on the framebuffer or serial console, the
real `/etc/settings.conf` on disk across a reboot, and the login screen if a
login module is present in the tree.
