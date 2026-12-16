#!/usr/bin/env python3
"""Check one framebuffer screenshot against the screen it should show.

    python3 scripts/check-screen.py build/screenshots/login.png Username --font card
    python3 scripts/check-screen.py build/screenshots/desktop.png root@angelos --font window

Every picture of the `screenshots` workflow goes through this check, so a
blank frame, a frame of one colour, or a frame without the expected text can
never reach docs/media/screens.

The check has three parts:

  1. the file opens and is at least 320x200;
  2. it is not one colour: at least 3 distinct colours, and at least 200
     pixels that differ from the most common colour;
  3. the expected word is in the rendered frame.

Part 3 needs no OCR. The kernel draws text from bitmap fonts, so the frame can
be read back exactly: the checker finds a cell origin and compares the pixels
with the glyphs of the font the screen was drawn with. Three fonts and modes
matter:

  console  assets/font/angel-13x15.fnt, the boot console: 13x15 cells at
           x = 16 (CONSOLE_MARGIN) and a row origin from the text bands.
  window   kernel/src/terminal/font8x16.rs, the terminal and window font: 8x16
           cells, light text on a dark panel, drawn at any position.
  card     the login card: the same 13x15 font as the console, drawn at any
           position as light text on the dark glass card. Its thresholds are
           cut for the blended card pixels, not for alpha bytes on black.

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
#: The login card draws light text on dark glass: the body is about 14 on the
#: 8-bit grey scale, the text 242. The glyph mask is cut at the font coverage
#: that lands on CARD_INK_MIN after blending over the card body.
CARD_INK_MIN = 56
CARD_GLYPH_ALPHA = 48
#: The card advances the 13px glyph by one extra gap pixel (14 px a cell).
CARD_ADVANCE = 14
#: A row with fewer ink pixels than this is a window border line, not text, so
#: it must not join separate text lines into one tall band.
ROW_INK_MIN = 4
#: Below either of these the frame counts as blank or as one colour.
MIN_INK = 200
MIN_COLOURS = 3
MIN_SIZE = (320, 200)
#: Share of the word's ink pixels that may differ from the frame.
INK_TOLERANCE = 0.25
#: Wall clock budget for one word search, seconds.
SEARCH_BUDGET = 60.0


class Font:
    """One bitmap font: cell size, advance and a row mask per character."""

    def __init__(self, name, width, height, glyphs, advance=None):
        self.name = name
        self.width = width
        self.height = height
        self.glyphs = glyphs
        self.advance = width if advance is None else advance

    def glyph(self, character):
        return self.glyphs.get(character)


def console_font(path=CONSOLE_FONT, alpha_min=INK_MIN, advance=None):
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
                if pixels[base + y * width + x] >= alpha_min:
                    mask |= 1 << (width - 1 - x)
            rows.append(mask)
        glyphs[chr(first + index)] = rows
    return Font("console" if alpha_min == INK_MIN else "card", width, height, glyphs, advance)


def window_font(path=WINDOW_FONT):
    """Parse the GLYPHS array in kernel/src/terminal/font8x16.rs."""
    text = pathlib.Path(path).read_text(errors="replace")
    marker = text.find("pub static GLYPHS")
    if marker < 0:
        raise SystemExit("no GLYPHS array in %s" % path)
    body = re.sub(r"//[^\n]*", "", text[marker:])
    start = body.find("= [")
    end = body.find("];", start)
    if start < 0 or end < 0:
        raise SystemExit("the GLYPHS array in %s has no body" % path)
    values = [int(number, 16) for number in re.findall(r"0x[0-9A-Fa-f]+", body[start:end])]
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
    span = (len(word) - 1) * font.advance + font.width
    rows = [0] * font.height
    for index, character in enumerate(word):
        glyph = font.glyph(character)
        if glyph is None:
            raise SystemExit("font %s has no glyph for %r" % (font.name, character))
        shift = (len(word) - 1 - index) * font.advance
        for row in range(font.height):
            rows[row] |= glyph[row] << shift
    ink = sum(bin(row).count("1") for row in rows)
    return rows, span, ink


def distance(rows, frame_width, font, target, span, x, y, tolerance=None):
    """How many pixels of the word differ from the frame at x, y, or None."""
    if y < 0 or y + font.height > len(rows) or x < 0 or x + span > frame_width:
        return None
    total = 0
    shift = frame_width - x - span
    mask = (1 << span) - 1
    for row in range(font.height):
        cell = (rows[y + row] >> shift) & mask
        total += bin(cell ^ target[row]).count("1")
        if tolerance is not None and total > tolerance:
            return total
    return total


def band_tops(rows, font):
    """Top row of every band of ink that a line of text could sit in.

    Rows with only a few ink pixels are window border lines: they would join
    every text line into one tall band, so they do not count as text rows. A
    band taller than two cells is artwork, not text (the banner picture), so
    it gives no origin.
    """
    active = [row.bit_count() >= ROW_INK_MIN for row in rows]
    tops = []
    start = None
    for y, ink in enumerate(active + [False]):
        if ink and start is None:
            start = y
        elif not ink and start is not None:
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


def left_bearing(font, character):
    """Empty columns before the first ink of a glyph."""
    rows = font.glyph(character)
    if rows is None:
        return 0
    for column in range(font.width):
        bit = 1 << (font.width - 1 - column)
        if any(row & bit for row in rows):
            return column
    return 0


def column_origins(rows, font, word, frame_width):
    """Columns where a run of ink starts, shifted back by the first glyph's
    left bearing, so the cell origin of the word is among the candidates."""
    bearing = left_bearing(font, word[0])
    origins = set()
    for row in rows:
        # Bit p of a row is pixel x = frame_width - 1 - p; a run starts where
        # the left neighbour (bit p + 1) is empty.
        starts = row & ~(row >> 1)
        while starts:
            low = starts & -starts
            position = low.bit_length() - 1
            origins.add(frame_width - 1 - position - bearing)
            starts ^= low
    return sorted(x for x in origins if x >= 0)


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
                    if distance(rows, frame_width, font, target, span, x, y,
                                tolerance) <= tolerance:
                        return True, x, y
                    column += 1
                line += 1
            if time.monotonic() - started > budget:
                return False, None, None
        return False, None, None
    columns = column_origins(rows, font, word, frame_width)
    for y in origins:
        if y + font.height > len(rows):
            continue
        for x in columns:
            tally = distance(rows, frame_width, font, target, span, x, y, tolerance)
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

    if mode == "console":
        font = console_font()
        threshold = INK_MIN
    elif mode == "card":
        font = console_font(alpha_min=CARD_GLYPH_ALPHA, advance=CARD_ADVANCE)
        threshold = CARD_INK_MIN
    else:
        font = window_font()
        threshold = WINDOW_INK_MIN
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
    if mode not in ("console", "window", "card"):
        print("unknown font: %s (use console, window or card)" % mode)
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
