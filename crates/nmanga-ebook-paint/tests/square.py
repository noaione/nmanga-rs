"""Makes `square.ttf`, whose characters are squares, so that the tests know where each one is.

Run it with `uv run --with fonttools python square.py`.
"""

from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

TOP, BOTTOM = 880, -120
WHOLE = (0, BOTTOM, 1000, TOP)
# Brackets and stops only have ink in one half, which is another one in vertical text.
OPEN, CLOSE = (500, BOTTOM, 1000, TOP), (0, BOTTOM, 500, TOP)
LOWER, UPPER = (0, BOTTOM, 1000, 380), (0, 380, 1000, TOP)

glyphs = {".notdef": (1000, WHOLE), "space": (500, None), "wide": (1000, None)}
glyphs |= {"half": (500, (0, BOTTOM, 500, TOP)), "square": (1000, WHOLE)}
glyphs |= {"open": (1000, OPEN), "close": (1000, CLOSE)}
glyphs |= {"open.vert": (1000, LOWER), "close.vert": (1000, UPPER)}
letters = {0x20: "space", 0x3000: "wide"}
letters |= dict.fromkeys(map(ord, "abcdefghijklmnopqrstuvwxyz0123456789!?"), "half")
letters |= dict.fromkeys(map(ord, "一二三四五六七八九十あいうえしやつゃっょォオカケツヶ１ＡＢー…●"), "square")
letters |= dict.fromkeys(map(ord, "「（"), "open") | dict.fromkeys(map(ord, "」）、。"), "close")


def draw(box):
    pen = TTGlyphPen(None)
    if box:
        left, bottom, right, top = box
        corners = [(left, bottom), (left, top), (right, top), (right, bottom)]
        pen.moveTo(corners[0])
        for corner in corners[1:]:
            pen.lineTo(corner)
        pen.closePath()
    return pen.glyph()


font = FontBuilder(1000)
font.setupGlyphOrder(list(glyphs))
font.setupCharacterMap(letters)
font.setupGlyf({name: draw(box) for name, (_, box) in glyphs.items()})
font.setupHorizontalMetrics({name: (width, box[0] if box else 0) for name, (width, box) in glyphs.items()})
font.setupHorizontalHeader(ascent=TOP, descent=BOTTOM)
font.setupVerticalMetrics({name: (1000, TOP - box[3] if box else 0) for name, (_, box) in glyphs.items()})
font.setupVerticalHeader(ascent=500, descent=-500)
font.setupNameTable({"familyName": "Square", "styleName": "Regular"})
font.setupOS2(sTypoAscender=TOP, sTypoDescender=BOTTOM, usWinAscent=TOP, usWinDescent=-BOTTOM, sxHeight=500)
font.setupPost(underlinePosition=-100, underlineThickness=100)
feature = "feature vert { sub open by open.vert; sub close by close.vert; } vert;"
# A small capital is as wide as two letters.
feature += "feature smcp { sub half by square; } smcp;"
addOpenTypeFeaturesFromString(font.font, feature)
font.font["head"].created = font.font["head"].modified = 0
font.font.recalcTimestamp = False
font.save("square.ttf")
