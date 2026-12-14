"""Rebuild the private Windows fonts from the website's pinned Latin sources."""

from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parents[2]
FONTS = ROOT / "assets" / "fonts"


def build(family, style, weight):
    source = ROOT / "docs" / "fonts" / (family.lower().replace(" ", "-") + "-latin.woff2")
    font = TTFont(source, recalcTimestamp=False)
    instantiateVariableFont(font, {"wght": weight}, inplace=True)
    font.recalcTimestamp = False
    names = font["name"]
    postscript = family.replace(" ", "") + "-" + style
    for key, text in {1: family, 2: style, 4: family + " " + style, 6: postscript, 16: family, 17: style}.items():
        names.removeNames(nameID=key)
        names.setName(text, key, 3, 1, 0x409)
        names.setName(text, key, 1, 0, 0)
    font["head"].macStyle = 1 if weight == 700 else 0
    font["OS/2"].fsSelection = (font["OS/2"].fsSelection & ~0x61) | (32 if weight == 700 else 64)
    font["OS/2"].usWeightClass = weight
    font.flavor = None
    font.save(FONTS / (postscript + ".ttf"))
    print(f"[ok] {postscript}.ttf")


if __name__ == "__main__":
    FONTS.mkdir(exist_ok=True, parents=True)
    build("Albert Sans", "Regular", 400)
    build("Albert Sans", "Bold", 700)
    build("Azeret Mono", "SemiBold", 600)
