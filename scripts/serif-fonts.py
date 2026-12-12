"""Builds the title faces: Geist Serif's Latin over Noto Serif's CJK, one family per language.

Rune's named family is one name with only the sans stack behind it, so a Geist Serif title
would set its Chinese in the sans. One merged font keeps both serif.

    python -m venv /tmp/ft && /tmp/ft/bin/pip install fonttools brotli
    /tmp/ft/bin/python scripts/serif-fonts.py path/to/GeistSerifVF.woff2

GeistSerifVF.woff2 comes from the `geist` npm package (dist/fonts/geist-serif), OFL-1.1.
The CJK half comes from Noto Serif SC and Noto Serif JP (OFL-1.1, https://github.com/notofonts/noto-cjk).
Put those fonts, subset to the characters the titles need, at
client-rune/assets/fonts/NotoSerifSC.ttf and NotoSerifJP.ttf before running; they are not kept in the tree.
"""

import sys
import tempfile
from pathlib import Path

from fontTools.merge import Merger
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont, newTable
from fontTools.varLib.instancer import instantiateVariableFont

FONTS = Path(__file__).resolve().parent.parent / "client-rune/assets/fonts"
# Tables the merger cannot combine across these sources and the titles do not need.
DROP = ["BASE", "VORG", "vhea", "vmtx", "STAT", "meta", "HVAR", "gasp", "prep", "fpgm", "cvt "]


def glyf(font: TTFont) -> TTFont:
    """CFF outlines as quadratic TrueType ones, so the font merges with Geist's."""
    if "CFF " not in font:
        return font
    glyphs = font.getGlyphSet()
    table = newTable("glyf")
    table.glyphOrder = font.getGlyphOrder()
    table.glyphs = {}
    for name in table.glyphOrder:
        pen = TTGlyphPen(glyphs)
        glyphs[name].draw(Cu2QuPen(pen, max_err=1.0, reverse_direction=True))
        table.glyphs[name] = pen.glyph()
    font["glyf"] = table
    font["loca"] = newTable("loca")
    del font["CFF "]
    font.sfntVersion = "\0\1\0\0"
    font["maxp"] = maxp = newTable("maxp")
    maxp.tableVersion = 0x00010000
    for field in (
        "maxZones maxTwilightPoints maxStorage maxFunctionDefs maxInstructionDefs "
        "maxStackElements maxSizeOfInstructions maxComponentElements"
    ).split():
        setattr(maxp, field, 0)
    maxp.maxZones = 1
    font["post"].formatType = 2.0
    font["post"].extraNames = []
    font["post"].mapping = {}
    font["head"].glyphDataFormat = 0
    return font


def strip(font: TTFont, keep_layout: bool) -> TTFont:
    for tag in DROP + ([] if keep_layout else ["GDEF", "GSUB", "GPOS"]):
        if tag in font:
            del font[tag]
    return font


def build(geist: Path, source: str, family: str) -> None:
    latin = strip(instantiateVariableFont(TTFont(geist), {"ELSH": 0}), True)
    cjk = TTFont(FONTS / source)
    metrics = (cjk["hhea"].ascent, cjk["hhea"].descent, cjk["hhea"].lineGap)
    os2 = cjk["OS/2"]
    typo = (os2.sTypoAscender, os2.sTypoDescender, os2.sTypoLineGap, os2.usWinAscent, os2.usWinDescent)
    weight = os2.usWeightClass
    cjk = strip(glyf(cjk), False)
    # The first font wins a shared code point: Latin from Geist, the rest from Noto.
    with tempfile.TemporaryDirectory() as scratch:
        paths = [str(Path(scratch) / f"{i}.ttf") for i in range(2)]
        for font, path in zip((latin, cjk), paths):
            font.save(path)
        merged = Merger().merge(paths)
    # Noto's line box, so CJK keeps the height and room the titles were laid out with.
    merged["hhea"].ascent, merged["hhea"].descent, merged["hhea"].lineGap = metrics
    o = merged["OS/2"]
    o.sTypoAscender, o.sTypoDescender, o.sTypoLineGap, o.usWinAscent, o.usWinDescent = typo
    o.usWeightClass = weight
    name = merged["name"]
    for record in list(name.names):
        if record.nameID in (1, 3, 4, 6, 16, 17, 21, 22):
            name.removeNames(nameID=record.nameID)
    name.setName(family, 1, 3, 1, 0x409)
    name.setName("Regular", 2, 3, 1, 0x409)
    name.setName(family, 4, 3, 1, 0x409)
    name.setName(family.replace(" ", ""), 6, 3, 1, 0x409)
    name.setName(f"{family}; merged from Geist Serif and {source}", 3, 3, 1, 0x409)
    merged.save(FONTS / (family.replace(" ", "") + ".ttf"))


if __name__ == "__main__":
    geist = Path(sys.argv[1])
    build(geist, "NotoSerifSC.ttf", "Genmu Serif SC")
    build(geist, "NotoSerifJP.ttf", "Genmu Serif JP")
