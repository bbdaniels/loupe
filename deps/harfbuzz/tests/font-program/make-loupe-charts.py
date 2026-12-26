"""Build assets/fonts/LoupeCharts.ttf, the font that draws a chart from text.

It compiles loupe-charts.c to WebAssembly and stores the result in the font's
`Wasm` table, beside the bars the program chooses among. Needs clang with
wasm-ld, and fontTools. The output depends only on the sources and the tools.

Usage: python3 make-loupe-charts.py [OUT.ttf]
"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

os.environ["SOURCE_DATE_EPOCH"] = "0"  # fontTools dates the font from this

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import newTable
from fontTools.ttLib.tables._c_m_a_p import CmapSubtable
from fontTools.ttLib.tables.DefaultTable import DefaultTable

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]

# The encoding. config/src/chart.rs holds the same range.
FIRST, LAST = 0xF4000, 0xFBFFF  # the values 0 to 32767

# The drawing, in font units. The bars stand on the baseline and stop at the
# height of a capital letter, so they stay inside any terminal cell.
UPEM, ADVANCE = 1000, 600
LEFT, RIGHT = 50, 550
SHORTEST, TALLEST = 40, 730
LEVELS = 64
BAR0 = 2  # glyph id of the shortest bar, after .notdef and point


def rect(x0, y0, x1, y1):
    pen = TTGlyphPen(None)
    pen.moveTo((x0, y0))
    pen.lineTo((x0, y1))
    pen.lineTo((x1, y1))
    pen.lineTo((x1, y0))
    pen.closePath()
    return pen.glyph()


def program():
    with tempfile.TemporaryDirectory() as tmp:
        wasm = Path(tmp) / "loupe-charts.wasm"
        defines = dict(FIRST=FIRST, LAST=LAST, LEVELS=LEVELS, BAR0=BAR0)
        subprocess.run(
            ["clang", "--target=wasm32-unknown-unknown", "-ffreestanding", "-O2", "-nostdlib",
             "-fvisibility=hidden", "-Wl,--no-entry", "-Wl,--allow-undefined", "-Wl,--strip-all",
             *(f"-D{k}={v}u" for k, v in defines.items()),
             "-I", str(HERE / "../../harfbuzz/src"),
             str(HERE / "loupe-charts.c"), "-o", str(wasm)],
            check=True,
        )
        return wasm.read_bytes()


def main(out):
    bars = [f"bar{k}" for k in range(LEVELS)]
    order = [".notdef", "point"] + bars
    assert order.index("bar0") == BAR0

    # The cmap gives every value the glyph `point`, a dot: what is drawn when
    # the program does not run, so that it cannot be mistaken for a chart.
    glyphs = {".notdef": rect(LEFT, 0, RIGHT, TALLEST), "point": rect(250, 300, 350, 400)}
    for k, name in enumerate(bars):
        height = SHORTEST + round((TALLEST - SHORTEST) * k / (LEVELS - 1))
        glyphs[name] = rect(LEFT, 0, RIGHT, height)

    fb = FontBuilder(UPEM, isTTF=True)
    fb.setupGlyphOrder(order)
    # Format 13 holds many codepoints with one glyph as a single entry.
    table = CmapSubtable.newSubtable(13)
    table.platformID, table.platEncID, table.language = 3, 10, 0
    table.cmap = {u: "point" for u in range(FIRST, LAST + 1)}
    fb.font["cmap"] = newTable("cmap")
    fb.font["cmap"].tableVersion = 0
    fb.font["cmap"].tables = [table]
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics({n: (ADVANCE, glyphs[n].xMin) for n in order})
    fb.setupHorizontalHeader(ascent=1020, descent=-300)
    fb.setupNameTable({
        "familyName": "Loupe Charts",
        "styleName": "Regular",
        "uniqueFontIdentifier": "Loupe Charts Regular",
        "fullName": "Loupe Charts",
        "psName": "LoupeCharts-Regular",
        "version": "Version 1.000",
    })
    fb.setupOS2(sTypoAscender=1020, sTypoDescender=-300, usWinAscent=1020, usWinDescent=300,
                sCapHeight=TALLEST)
    fb.setupPost(isFixedPitch=1)
    fb.font["Wasm"] = DefaultTable("Wasm")
    fb.font["Wasm"].data = program()
    fb.save(out)


main(sys.argv[1] if len(sys.argv) > 1 else REPO / "assets/fonts/LoupeCharts.ttf")
