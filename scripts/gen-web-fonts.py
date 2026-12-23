#!/usr/bin/env python3
"""Cut the TrueType faces of the browser down to the scripts it can show.

The browser scales real outlines (kernel/src/browser/face.rs), so it embeds
TrueType files. The full files are 100 to 340 KiB each; without hinting, layout
tables and unused scripts each is a fraction of that.

Needs fonttools and a directory with the original files, which come from the
npm packages @expo-google-fonts/inter, source-serif-4 and jetbrains-mono (all
SIL OFL 1.1, licences in assets/font/src):

    python3 scripts/gen-web-fonts.py <directory with the original .ttf files>

The names are dropped too: a changed file may not carry a reserved font name.
"""

import subprocess
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "assets" / "font" / "web"
FACES = {
    "Inter_400Regular.ttf": "sans.ttf",
    "Inter_700Bold.ttf": "sans-bold.ttf",
    "SourceSerif4_400Regular.ttf": "serif.ttf",
    "SourceSerif4_700Bold.ttf": "serif-bold.ttf",
    "JetBrainsMono_400Regular.ttf": "mono.ttf",
    "JetBrainsMono_700Bold.ttf": "mono-bold.ttf",
}
# Latin, Greek, Cyrillic, punctuation, currency, arrows, common signs.
RANGES = ("U+0020-007E,U+00A0-017F,U+0192,U+0218-021B,U+02C6-02DD,U+0386-03CE,U+0400-045F,U+0490-0491,"
    "U+1E9E,U+2000-206F,U+2070-209C,U+20A0-20BF,U+2100-2122,U+2150-215E,U+2190-21FF,U+2200-22FF,"
    "U+2300-23FF,U+25A0-25FF,U+2600-26FF,U+2700-27BF,U+FFFD")


def main() -> None:
    source = Path(sys.argv[1])
    OUT.mkdir(parents=True, exist_ok=True)
    for name, target in FACES.items():
        found = next(source.rglob(name))
        subprocess.check_call([sys.executable, "-m", "fontTools.subset", str(found), f"--unicodes={RANGES}",
            f"--output-file={OUT / target}", "--no-hinting", "--desubroutinize", "--layout-features=",
            "--drop-tables+=GPOS,GSUB,GDEF,DSIG,STAT,meta", "--notdef-outline", "--name-IDs=0,13,14"])
        print(f"[fonts] {OUT / target} {(OUT / target).stat().st_size} bytes")


if __name__ == "__main__":
    main()
