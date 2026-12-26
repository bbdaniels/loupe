"""Build prefix-bars-plain.ttf: a monospaced test font with digit glyphs and
ten bar glyphs whose heights grow with their index, and no layout tables.
Usage: python3 make-font.py OUT.ttf"""
import sys
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

UPEM = 1000
ADV = 600
digits = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"]
bars = [f"bar{k}" for k in range(10)]
order = [".notdef", "space"] + digits + bars

def rect(x0, y0, x1, y1):
    pen = TTGlyphPen(None)
    pen.moveTo((x0, y0)); pen.lineTo((x0, y1)); pen.lineTo((x1, y1)); pen.lineTo((x1, y0))
    pen.closePath()
    return pen.glyph()

def empty():
    return TTGlyphPen(None).glyph()

glyphs = {".notdef": rect(50, 0, 550, 700), "space": empty()}
for i, name in enumerate(digits):           # a box with a notch: stands in for a digit
    glyphs[name] = rect(100, 0, 500, 300 + 40 * i)
for k, name in enumerate(bars):             # bar k is 100 * (k + 1) units tall
    glyphs[name] = rect(150, 0, 450, 100 * (k + 1))

fb = FontBuilder(UPEM, isTTF=True)
fb.setupGlyphOrder(order)
cmap = {0x20: "space"}
cmap.update({0x30 + i: n for i, n in enumerate(digits)})
fb.setupCharacterMap(cmap)
fb.setupGlyf(glyphs)
fb.setupHorizontalMetrics({n: (ADV, 0) for n in order})
fb.setupHorizontalHeader(ascent=1000, descent=-200)
fb.setupNameTable({"familyName": "Prefix Bars", "styleName": "Regular"})
fb.setupOS2(sTypoAscender=1000, sTypoDescender=-200, usWinAscent=1000, usWinDescent=200)
fb.setupPost(isFixedPitch=1)
fb.save(sys.argv[1])
