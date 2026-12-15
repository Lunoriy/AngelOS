#!/usr/bin/env python3
"""Check one framebuffer screenshot against the screen it should show.

    python3 scripts/check-screen.py build/screenshots/01-boot.png boot
    python3 scripts/check-screen.py shot.png Network --font window

Every picture of the `screenshots` workflow goes through this check, so a
blank frame, a frame of one colour, or a frame without the expected text can
never reach docs/media/screens.

The check has three parts:

  1. the file opens and is at least 320x200;
  2. it is not one colour: at least 3 distinct colours, and at least 200
     pixels that differ from the most common colour;
  3. the expected word is in the rendered frame.

Part 3 needs no OCR. The kernel draws text from bitmap fonts and a glyph pixel
takes the font's alpha byte as its grey value (`write_gray_pixel` in
kernel/src/splash.rs), so the frame can be read back exactly: the checker
rebuilds the cell grid and compares every cell with the glyphs of the font the
screen was drawn with. Two fonts matter:

  console  assets/font/angel-13x15.fnt, the boot console and the Files window:
           13x15 cells at x = 16 (CONSOLE_MARGIN) and at a row origin that the
           checker takes from the bands of text on the black background.
  window   kernel/src/terminal/font8x16.rs, the terminal and window font: 8x16
           cells, drawn at any position, so the x origin is searched too.

The word has to sit on the cell grid, which is what a real render gives. A
word that is cut in half, drawn over a highlighted row, or missing fails.
"""

from __future__ import annotations

import pathlib
import re
import sys
import time

from PIL import Image, ImageChops

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONSOLE_FONT = ROOT / "assets" / "font" / "angel-13x15.fnt"
WINDOW_FONT = ROOT / "kernel" / "src" / "terminal" / "font8x16.rs"

#: Left edge of the console grid, in pixels (CONSOLE_MARGIN in splash.rs).
CONSOLE_MARGIN = 16
#: A glyph pixel is a grey value >= this. The renderer writes the alpha byte
#: as the pixel, so the same threshold on both sides keeps the masks equal.
INK_MIN = 8
#: The window font is light text on a dark panel; the console is grey on black.
WINDOW_INK_MIN = 96
#: Below either of these the frame counts as blank or as one colour.
MIN_INK = 200
MIN_COLOURS = 3
MIN_SIZE = (320, 200)
#: Share of the word's ink pixels that may differ from the frame.
INK_TOLERANCE = 0.25
#: Wall clock budget for one word search, seconds.
SEARCH_BUDGET = 60.0


class Font:
    """One bitmap font: cell size and a row mask per character."""

    def __init__(self, name, width, height, glyphs):
        self.name = name
        self.width = width
        self.height = height
        self.glyphs = glyphs

    def glyph(self, character):
        return self.glyphs.get(character)


def console_font(path=CONSOLE_FONT):
    """Parse assets/font/angel-13x15.fnt: header, then one alpha byte a pixel."""
    data = pathlib.Path(path).read_bytes()
    if data[:8] != b"ANGLFONT":
        raise SystemExit("not an AngelOS font file: %s" % path)
    width, height, first, count = data[8], data[9], data[10], data[11]
    pixels = data[12:]
    if len(pixels) != count * width * height:
        raise SystemExit("font %s has %d alpha bytes, not %d"
                         % (path, len(pixels), count * width * height))
    glyphs = {}
    for index in range(count):
        base = index * width * height
        rows = []
        for y in range(height):
            mask = 0
            for x in range(width):
                if pixels[base + y * width + x] >= INK_MIN:
                    mask |= 1 << (width - 1 - x)
            rows.append(mask)
        glyphs[chr(first + index)] = rows
    return Font("console", width, height, glyphs)


def window_font(path=WINDOW_FONT):
    """Parse the GLYPHS array in kernel/src/terminal/font8x16.rs."""
    text = pathlib.Path(path).read_text(errors="replace")
    marker = text.find("pub static GLYPHS")
    if marker < 0:
        raise SystemExit("no GLYPHS array in %s" % path)
    body = text[marker:]
    start = body.find("= [")
    end = body.find("];", start)
    if start < 0 or end < 0:
        raise SystemExit("the GLYPHS array in %s has no body" % path)
    values = [int(number) for number in re.findall(r"\d+", body[start:end])]
    width = 8
    height = 16
    first = 32
    count = 95
    if len(values) < count * height:
        raise SystemExit("font8x16.rs holds %d bytes, expected %d"
                         % (len(values), count * height))
    glyphs = {}
    for index in range(count):
        base = index * height
        rows = []
        for y in range(height):
            byte = values[base + y]
            mask = 0
            for x in range(width):
                if byte & (0x80 >> x):
                    mask |= 1 << (width - 1 - x)
            rows.append(mask)
        glyphs[chr(first + index)] = rows
    return Font("window", width, height, glyphs)


def ink_rows(image, threshold):
    """One integer a row, bit set where the pixel is ink (leftmost is MSB)."""
    red, green, blue = image.split()
    bright = ImageChops.lighter(ImageChops.lighter(red, green), blue)
    cut = [0 if value < threshold else 255 for value in range(256)]
    bits = bright.point(cut).tobytes()
    to_digit = bytes(0x31 if value else 0x30 for value in range(256))
    width, height = image.size
    return [int(bits[y * width:(y + 1) * width].translate(to_digit), 2)
            for y in range(height)]


def word_masks(font, word):
    """Row masks for the whole word, and its ink pixel count."""
    if not word:
        raise SystemExit("the expected word is empty")
    span = len(word) * font.width
    rows = [0] * font.height
    for index, character in enumerate(word):
        glyph = font.glyph(character)
        if glyph is None:
            raise SystemExit("font %s has no glyph for %r" % (font.name, character))
        shift = (len(word) - 1 - index) * font.width
        for row in range(font.height):
            rows[row] |= glyph[row] << shift
    ink = sum(bin(row).count("1") for row in rows)
    return rows, span, ink


def distance(rows, frame_width, font, target, span, x, y):
    """How many pixels of the word differ from the frame at x, y, or None."""
    if y < 0 or y + font.height > len(rows) or x < 0 or x + span > frame_width:
        return None
    total = 0
    shift = frame_width - x - span
    for row in range(font.height):
        cell = (rows[y + row] >> shift) & ((1 << span) - 1)
        total += bin(cell ^ target[row]).count("1")
    return total


def band_tops(rows, font):
    """Top row of every band of ink that a line of text could sit in.

    A band taller than two cells is artwork, not text (the banner picture), so
    it gives no origin.
    """
    tops = []
    start = None
    for y, row in enumerate(rows + [0]):
        if row and start is None:
            start = y
        elif not row and start is not None:
            if y - start <= 2 * font.height:
                tops.append(start)
            start = None
    return tops


def row_origins(rows, font):
    """Row origins to try: every band top, shifted by one glyph top."""
    seen = set()
    for top in band_tops(rows, font):
        for offset in range(font.height):
            origin = top - offset
            if origin >= 0:
                seen.add(origin)
    return sorted(seen)


def column_origins(rows):
    """Columns where ink starts a run, the left edge of a window word."""
    starts = set()
    for row in rows:
        previous = 0
        for position in range(row.bit_length()):
            bit = (row >> position) & 1
            if bit and not previous:
                starts.add(row.bit_length() - 1 - position)
            previous = bit
    return sorted({start + offset for start in starts for offset in (0, 1, 2)})


def find_word(rows, frame_width, font, word, mode, budget=SEARCH_BUDGET):
    """Return (found, x, y) for the first place the word renders on the grid."""
    target, span, ink = word_masks(font, word)
    tolerance = max(8, int(ink * INK_TOLERANCE))
    started = time.monotonic()
    origins = row_origins(rows, font)
    if mode == "console":
        for y_origin in origins:
            line = 0
            while y_origin + line * font.height + font.height <= len(rows):
                y = y_origin + line * font.height
                column = 0
                while CONSOLE_MARGIN + column * font.width + span <= frame_width:
                    x = CONSOLE_MARGIN + column * font.width
                    if distance(rows, frame_width, font, target, span, x, y) <= tolerance:
                        return True, x, y
                    column += 1
                line += 1
            if time.monotonic() - started > budget:
                return False, None, None
        return False, None, None
    columns = column_origins(rows)
    for y in origins:
        if y + font.height > len(rows):
            continue
        for x in columns:
            tally = distance(rows, frame_width, font, target, span, x, y)
            if tally is not None and tally <= tolerance:
                return True, x, y
        if time.monotonic() - started > budget:
            return False, None, None
    return False, None, None


def read_text(rows, frame_width, font, origin, lines=6):
    """Recover the text of a grid, for the log when a check fails."""
    out = []
    for line in range(lines):
        y = origin + line * font.height
        if y + font.height > len(rows):
            break
        text = []
        for column in range((frame_width - CONSOLE_MARGIN) // font.width + 1):
            x = CONSOLE_MARGIN + column * font.width
            best, best_distance = " ", None
            for character, glyph in font.glyphs.items():
                tally = distance(rows, frame_width, font, glyph, font.width, x, y)
                if tally is None:
                    continue
                if best_distance is None or tally < best_distance:
                    best, best_distance = character, tally
            text.append(best)
        out.append("".join(text).rstrip())
    return out


def check_image(image, word, mode="console"):
    """Return (ok, reason, detail) for one open image."""
    if image.size[0] < MIN_SIZE[0] or image.size[1] < MIN_SIZE[1]:
        reason = "the frame is %dx%d, smaller than %dx%d" % (
            image.size[0], image.size[1], MIN_SIZE[0], MIN_SIZE[1])
        return False, reason, ""
    rgb = image.convert("RGB")
    colours = rgb.getcolors(maxcolors=1 << 20)
    if colours is None or len(colours) < MIN_COLOURS:
        return False, "the frame has fewer than %d colours: blank or one colour" % MIN_COLOURS, ""
    common = max(colours)[1]
    other = sum(count for count, colour in colours if colour != common)
    if other < MIN_INK:
        return False, "only %d pixels differ from the main colour: blank" % other, ""

    font = console_font() if mode == "console" else window_font()
    threshold = INK_MIN if mode == "console" else WINDOW_INK_MIN
    rows = ink_rows(rgb, threshold)
    found, x, y = find_word(rows, rgb.size[0], font, word, mode)
    if not found:
        origins = row_origins(rows, font)
        detail = "\n".join(read_text(rows, rgb.size[0], font, origins[0])) if origins else ""
        return False, "the word %r is not on the screen" % word, detail
    return True, "the word %r is at %d,%d in the %s font" % (word, x, y, font.name), ""


def check_file(path, word, mode="console"):
    """Return (ok, reason, detail) for one file on disk."""
    try:
        with Image.open(path) as image:
            return check_image(image, word, mode)
    except OSError as error:
        return False, "cannot read %s: %s" % (path, error), ""


def main(argv):
    if len(argv) < 3:
        print(__doc__.strip())
        return 2
    path, word = argv[1], argv[2]
    mode = "console"
    rest = argv[3:]
    while rest:
        if rest[0] == "--font" and len(rest) > 1:
            mode = rest[1]
            rest = rest[2:]
        else:
            print("unknown argument: %s" % rest[0])
            return 2
    if mode not in ("console", "window"):
        print("unknown font: %s (use console or window)" % mode)
        return 2
    ok, reason, detail = check_file(path, word, mode)
    if ok:
        print("OK   %s  %s" % (path, reason))
        return 0
    print("FAIL %s  %s" % (path, reason))
    if detail:
        print(detail)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
