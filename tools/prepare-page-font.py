#!/usr/bin/env python3
"""Prepare the typefaces in rust/bfe-client/assets/fonts from their official releases.

    python -I tools/prepare-page-font.py SOURCES

SOURCES holds the downloads of `RELEASES` below, each checked against its checksum.
Requires fontTools and Brotli; installed system fonts are never used.

Saira draws Latin, Exo 2 Cyrillic and rare Latin letters, Chakra Petch Thai. Noto Sans CJK
draws Han, kana and Hangul in one collection: its four faces hold the Japanese, Korean,
Simplified and Traditional Chinese forms and share one set of outlines. All of them carry
Saira's line metrics, so a word in another script never moves the line it stands in.
"""
import hashlib
import io
import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTCollection, TTFont
from fontTools.varLib.instancer import instantiateVariableFont

OUT = Path(__file__).resolve().parents[1] / "rust/bfe-client/assets/fonts"
RELEASES = {  # file in SOURCES: (where it was published, SHA-256)
    "chakra/ChakraPetch-Bold.ttf":
        ("cadsondemak/Chakra-Petch at 3fc2b8f9, fonts/ChakraPetch-Bold.ttf",
         "c44620722a5fa412f54abe14f0323263f9ecc948d076f991a707476fcd48eba7"),
    "chakra/ChakraPetch-Medium.ttf":
        ("cadsondemak/Chakra-Petch at 3fc2b8f9, fonts/ChakraPetch-Medium.ttf",
         "0c08fcaedf812a509037ee4246703b55ee1a834150d6b1333e680497cb76fd6f"),
    "chakra/ChakraPetch-Regular.ttf":
        ("cadsondemak/Chakra-Petch at 3fc2b8f9, fonts/ChakraPetch-Regular.ttf",
         "bfaff92c373d2365e33701c0fa1fa0fa2475486af77c83dbc4f8dadab5207db3"),
    "chakra/ChakraPetch-SemiBold.ttf":
        ("cadsondemak/Chakra-Petch at 3fc2b8f9, fonts/ChakraPetch-SemiBold.ttf",
         "155c3449755f44172a1b6b565376fc2bf4ccd2ead5437079b2fef97b89f665d1"),
    "exo2/Exo2-Black.ttf":
        ("googlefonts/Exo-2.0 at f83ea8a0, fonts/ttf/Exo2-Black.ttf",
         "0a0e937699566724592eb1e879fc9091be53f4c44f395894ecfcd353618634d0"),
    "exo2/Exo2-Bold.ttf":
        ("googlefonts/Exo-2.0 at f83ea8a0, fonts/ttf/Exo2-Bold.ttf",
         "9c3646f933ba0f6296a1cfe3b31666144a175695a59b7fc69dac745f497ea186"),
    "exo2/Exo2-ExtraBold.ttf":
        ("googlefonts/Exo-2.0 at f83ea8a0, fonts/ttf/Exo2-ExtraBold.ttf",
         "088515c7121bff4e87eff87557455e0dea15ee4b51d47da6c833fabfea24f188"),
    "exo2/Exo2-Medium.ttf":
        ("googlefonts/Exo-2.0 at f83ea8a0, fonts/ttf/Exo2-Medium.ttf",
         "57821e0f5e19feb96bda0941981fa99361aaa675861d19d863a5295e64f18c03"),
    "exo2/Exo2-Regular.ttf":
        ("googlefonts/Exo-2.0 at f83ea8a0, fonts/ttf/Exo2-Regular.ttf",
         "cb876aebe2b89a6c7d6fa6552e6df2a94951dda1147b81a6810836ab52d6251c"),
    "exo2/Exo2-SemiBold.ttf":
        ("googlefonts/Exo-2.0 at f83ea8a0, fonts/ttf/Exo2-SemiBold.ttf",
         "65234b9df11abdc7d1fd0a0ff6fe717ae75c404cded83065686db374adb73d38"),
    "noto-cjk/NotoSansCJK-Medium.ttc":
        ("notofonts/noto-cjk at Sans2.004, Sans/OTC/NotoSansCJK-Medium.ttc",
         "197d5e1e019faca33a4d55931c7d68b8056f3b97cb862049f5cb8de9efdfb8ce"),
    "saira/Saira-wdth-wght.ttf":
        ("Omnibus-Type/Saira at c9d45ed2, Saira/fonts/variable/Saira[wdth,wght].ttf",
         "9d050fc5a01c85f74c4257c207d50b55d1e40c37308c642f974a2c5003231dde"),
}
SAIRA = [(700, 100, "700"), (800, 118, "800"), (900, 125, "900"), (800, 100, "800-normal"),
         (400, 100, "400"), (600, 100, "600"), (500, 100, "500")]
EXO2 = {400: "Regular", 500: "Medium", 600: "SemiBold", 700: "Bold", 800: "ExtraBold", 900: "Black"}
CHAKRA = {400: "Regular", 500: "Medium", 600: "SemiBold", 700: "Bold"}
# Latin-1, the European letters beyond it, and the punctuation of the menus.
LATIN = [*range(0x20, 0x7F), *range(0xA0, 0x180), *range(0x218, 0x21C), 0x1E9E, *range(0x2010, 0x2028),
         0x2030, 0x2032, 0x2033, 0x2039, 0x203A, 0x2044, 0x20A9, 0x20AC, 0x20BA, 0x20BD,
         0x2116, 0x2122, 0x2190, 0x2191, 0x2192,
         0x2193, 0x2212, 0x2215, 0x02C6, 0x02DA, 0x02DC]
CYRILLIC = [*range(0x400, 0x460), 0x490, 0x491, 0x2116, 0x301, 0x306, 0x308]
RARE_LATIN = [*range(0x180, 0x250), *range(0x1E00, 0x1F00), *range(0x300, 0x370)]
THAI = [*range(0xE01, 0xE3B), *range(0xE3F, 0xE5C), 0x25CC]
ASCENT, DESCENT = 1.135, 0.439  # Saira's line, in ems
FACES = ["JP", "KR", "SC", "TC"]  # the collection's order, here and in the release


def options(features):
    o = subset.Options()
    o.hinting = False
    o.layout_features = features
    o.name_IDs = [1, 2, 3, 4, 6, 13, 14, 16, 17]
    o.name_languages = [0x409]
    o.notdef_outline = True
    o.glyph_names = False
    return o


def saira_lines(font):
    em = font["head"].unitsPerEm
    up, down = round(ASCENT * em), round(DESCENT * em)
    font["hhea"].ascent, font["hhea"].descent, font["hhea"].lineGap = up, -down, 0
    os2 = font["OS/2"]
    os2.sTypoAscender, os2.sTypoDescender, os2.sTypoLineGap = up, -down, 0
    os2.usWinAscent, os2.usWinDescent = up, down


def cut(source, chars, features, out):
    font = TTFont(source, recalcTimestamp=False)
    tool = subset.Subsetter(options(features))
    tool.populate(unicodes=chars)
    tool.subset(font)
    saira_lines(font)
    font.save(out)


def encodable(codec):
    found = set()
    for code in range(0x80, 0x30000):
        try:
            chr(code).encode(codec)
            found.add(code)
        except UnicodeError:
            pass
    return found


def cjk(source, out):
    """Every Han character of the national standards, every kana and Hangul syllable."""
    chars = set().union(*map(encodable, ["gb2312", "gbk", "big5", "shift_jis", "shift_jisx0213", "euc_kr"]))
    chars = {c for c in chars if c >= 0x2000}
    for first, last in [(0x2000, 0x206F), (0x3000, 0x30FF), (0x3131, 0x318E), (0xAC00, 0xD7A3), (0xFF01, 0xFFEE)]:
        chars.update(range(first, last + 1))
    maps = []
    for index in range(len(FACES)):
        font = TTFont(source, fontNumber=index, lazy=True)
        assert FACES[index] in font["name"].getDebugName(4)
        maps.append({c: g for c, g in font.getBestCmap().items() if c in chars})
    # One outline table for the glyphs of all four faces, then a character map for each.
    base = TTFont(source, fontNumber=FACES.index("SC"), recalcTimestamp=False)
    o = options([])
    o.drop_tables += ["GSUB", "GPOS", "GDEF", "BASE", "VORG", "vhea", "vmtx", "DSIG"]
    tool = subset.Subsetter(o)
    tool.populate(glyphs={g for m in maps for g in m.values()}, unicodes=set(maps[FACES.index("SC")]))
    tool.subset(base)
    saira_lines(base)
    data = io.BytesIO()
    base.save(data)
    collection = TTCollection()
    collection.fonts = []
    for face, chars_of_face in zip(FACES, maps):
        font = TTFont(io.BytesIO(data.getvalue()), recalcTimestamp=False)
        for table in font["cmap"].tables:
            table.cmap = {c: g for c, g in chars_of_face.items() if table.format == 12 or c < 0x10000}
        for name in list(font["name"].names):
            if name.nameID in (1, 3, 4, 6, 16):
                font["name"].setName(name.toUnicode().replace("SC", face), name.nameID, name.platformID,
                                     name.platEncID, name.langID)
        collection.fonts.append(font)
    collection.save(out, shareTables=True)


def main(sources, only):
    for name, (_, digest) in RELEASES.items():
        found = hashlib.sha256((sources / name).read_bytes()).hexdigest()
        if found != digest:
            raise SystemExit(f"{name}: expected {digest}, found {found}")
    if not only or "small" in only:
        latin = TTFont(sources / "saira/Saira-wdth-wght.ttf", recalcTimestamp=False)
        tool = subset.Subsetter(options(["kern", "liga", "mark", "mkmk", "ccmp", "locl"]))
        tool.populate(unicodes=LATIN)
        tool.subset(latin)
        for weight, width, name in SAIRA:
            font = instantiateVariableFont(latin, {"wght": weight, "wdth": width}, inplace=False)
            # Slint asks for normal stretch (width class 5). Keep the expanded outlines and
            # advertise normal width so 850 and 900 match.
            font["OS/2"].usWidthClass = 5
            font["OS/2"].usWeightClass = 850 if name == "800" else weight
            for entry in list(font["name"].names):
                if entry.nameID in (1, 16):
                    font["name"].setName("Saira Thin", entry.nameID, entry.platformID, entry.platEncID, entry.langID)
            font.save(OUT / f"saira-{name}.ttf")
        for weight, style in EXO2.items():
            cut(sources / f"exo2/Exo2-{style}.ttf", CYRILLIC + RARE_LATIN, ["kern", "mark", "mkmk", "ccmp", "locl"],
                OUT / f"exo2-{weight}.ttf")
        for weight, style in CHAKRA.items():
            cut(sources / f"chakra/ChakraPetch-{style}.ttf", THAI, ["*"], OUT / f"chakra-petch-{weight}.ttf")
    if not only or "cjk" in only:
        cjk(sources / "noto-cjk/NotoSansCJK-Medium.ttc", OUT / "noto-sans-cjk.ttc")


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2:])
