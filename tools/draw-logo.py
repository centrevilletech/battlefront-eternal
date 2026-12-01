#!/usr/bin/env python3
"""Draw the Battlefront Eternal logo as the website draws it, for the game's menus.

The website sets BATTLEFRONT in Saira (weight 900, width 125 percent), tilts it
back in perspective over a stack of hard shadows, and lays the ETERNAL bar under
its right end. The game cannot tilt text, so this turns that styling into vector
art: glyph outlines from the shipped Saira, the same numbers as the site's CSS.
For each menu look and size it writes the sharp logo and, apart from it, its
soft shadows: blurring is slow to render and loses nothing when drawn small and
scaled up, so the game renders the shadows at a few pixels to the em. It also
writes the proportions the game's logo component lays them out with. Only the
colours differ between the looks.

Requires fontTools, Brotli and uharfbuzz:  python3 tools/draw-logo.py
"""
import io
import math
from pathlib import Path

import uharfbuzz
from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

from portable_math import cos, sin

ROOT = Path(__file__).resolve().parents[1]
FONT = ROOT / "rust/bfe-client/assets/fonts/saira-latin.woff2"
ART = ROOT / "rust/bfe-ui/art"
METRICS = ROOT / "rust/bfe-ui/ui/components/logo-art.slint"

# One em of the logo's font size in SVG units.
EM = 1000

# .logo-word: line height, letter spacing, weight and width of the face.
LINE = 0.84
TRACK = -0.01
WORD_FACE = (900, 125)
# transform: perspective(1100px) rotateX(16deg), about the word box's centre.
PERSPECTIVE_PX = 1100
TILT = math.radians(16)
# .logo-tag, in its own em (a quarter of the logo's).
TAG_EM = 0.25
TAG_FACE = (800, 112)
TAG_TRACK = 0.5
TAG_TOP = 0.42
TAG_END = 0.1
TAG_PAD = (0.18, 2.4, 0.18, 0.9)  # top, right, bottom, left
TAG_LINE = 1.2
TAG_CUT = 1.5
TAG_STOPS = ((0, 0), (0.42, 1), (1, 2))
# .logo: filter drop-shadow(0 .14em .22em rgba(0, 0, 0, .55)); the radius is the sigma.
DROP = (0.14, 0.22, 0.55)
# Room around the logo's box for its shadows, in em: left and right, above, below.
BLEED = (0.55, 0.41, 0.69)

# The two sizes the site uses: the header's small logo and the hero logo. Their
# shadows are pixel lengths, so each size is drawn at the font size it names.
# `depth` picks the steps of the look's eight shadow colours; the soft shadow is
# (offset, blur) in pixels.
SIZES = {
    "large": {"px": 136, "depth": ((1, 0), (2, 1), (3, 2), (4, 3), (5, 4), (6, 5), (7, 6), (8, 7)),
              "soft": (16, 26)},
    "small": {"px": 27, "depth": ((1, 0), (2, 3), (3, 6)), "soft": (6, 10)},
}
# Eternal is the website's own logo; the other looks keep their colours.
LOOKS = {
    "eternal": {
        "face": "#d7dde6",
        "depth": ("#8a929e", "#77808c", "#646d7a", "#535b67", "#434a55", "#353b45", "#292e36", "#1e222a"),
        "soft": ("#000000", 0.6),
        "word": ((0, "#ffffff"), (0.40, "#f1f4f8"), (0.72, "#b9c2cf"), (1, "#8e98a7")),
        "tag": ("#ffd27a", "#ffa42a", "#f57500"),
        "ink": "#1a1004",
    },
    "bf1": {
        "face": "#cfe4ff",
        "depth": ("#6f97d8", "#5d86cc", "#4c75bf", "#3c64b0", "#2f55a0", "#24478f", "#1a3a7d", "#122f6b"),
        "soft": ("#020a2c", 0.6),
        "word": ((0, "#ffffff"), (0.38, "#e2f0ff"), (0.70, "#9fc6f5"), (1, "#6f9ee3")),
        "tag": ("#ffd27a", "#ffa42a", "#f57500"),
        "ink": "#13204a",
    },
    "bf2": {
        "face": "#e9edf2",
        "depth": ("#9aa3ad", "#86909b", "#737d89", "#616b77", "#505965", "#404853", "#313842", "#232931"),
        "soft": ("#000000", 0.6),
        "word": ((0, "#ffffff"), (0.30, "#e4e8ec"), (0.52, "#a9b1ba"), (0.74, "#d9dee3"), (1, "#ffffff")),
        "tag": ("#f0554a", "#d2281c", "#94150c"),
        "ink": "#ffffff",
    },
}


class Outline(BasePen):
    """Collects a glyph's contours as SVG path data through a point mapping."""

    def __init__(self, glyphs, place, split):
        super().__init__(glyphs)
        self.place, self.split, self.parts, self.at = place, split, [], (0, 0)

    def emit(self, command, *points):
        mapped = [self.place(*p) for p in points]
        self.parts.append(command + " ".join(f"{round(x)} {round(y)}" for x, y in mapped))

    def _moveTo(self, p):
        self.emit("M", p)
        self.at = p

    def _lineTo(self, p):
        self.emit("L", p)
        self.at = p

    def _qCurveToOne(self, c, p):
        # Short pieces, so that mapping the control points follows the tilted curve.
        a = self.at
        for i in range(self.split):
            t0, t1 = i / self.split, (i + 1) / self.split
            def point(t):
                return tuple((1 - t) ** 2 * a[k] + 2 * t * (1 - t) * c[k] + t * t * p[k] for k in (0, 1))
            control = tuple((1 - t0) * (1 - t1) * a[k] + ((1 - t0) * t1 + t0 * (1 - t1)) * c[k]
                            + t0 * t1 * p[k] for k in (0, 1))
            self.emit("Q", control, point(t1))
        self.at = p

    def _curveToOne(self, c1, c2, p):
        raise ValueError("a TrueType face has no cubic curves")

    def _closePath(self):
        self.parts.append("Z")


class Face:
    def __init__(self, weight, width):
        source = TTFont(FONT, recalcTimestamp=False)
        self.font = instantiateVariableFont(source, {"wght": weight, "wdth": width}, inplace=False)
        self.font.flavor = None
        data = io.BytesIO()
        self.font.save(data)
        self.shaper = uharfbuzz.Font(uharfbuzz.Face(data.getvalue()))
        self.upm = self.font["head"].unitsPerEm
        self.ascent = self.font["hhea"].ascent / self.upm
        self.descent = -self.font["hhea"].descent / self.upm
        self.glyphs = self.font.getGlyphSet()
        self.names = self.font.getGlyphOrder()

    def shape(self, text, track):
        """(glyph name, pen x, y offset) in em, and the run's width with its letter spacing."""
        buffer = uharfbuzz.Buffer()
        buffer.add_str(text)
        buffer.guess_segment_properties()
        uharfbuzz.shape(self.shaper, buffer, {"kern": True, "liga": False})
        run, x = [], 0.0
        for info, pos in zip(buffer.glyph_infos, buffer.glyph_positions):
            run.append((self.names[info.codepoint], x + pos.x_offset / self.upm, pos.y_offset / self.upm))
            x += pos.x_advance / self.upm + track
        return run, x

    def baseline(self, line):
        """The baseline in a line box `line` em high (CSS half leading)."""
        return (line - self.ascent - self.descent) / 2 + self.ascent

    def path(self, run, x, y, size, mapping, split):
        parts = []
        for name, gx, gy in run:
            def place(px, py, gx=gx, gy=gy):
                return mapping(x + size * (gx + px / self.upm), y - size * (gy + py / self.upm))
            pen = Outline(self.glyphs, place, split)
            self.glyphs[name].draw(pen)
            parts.extend(pen.parts)
        return "".join(parts)


def write(path, view, definitions, body):
    defined = "\n".join(definitions)
    path.write_text(f"""<?xml version="1.0" encoding="UTF-8"?>
<!-- Written by tools/draw-logo.py from the shipped Saira (SIL OFL 1.1). Do not edit. -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view[0]} {view[1]} {view[2]} {view[3]}" width="{view[2]}" height="{view[3]}">
<defs>
{defined}
</defs>
{body}
</svg>
""", encoding="utf-8", newline="\n")


def main():
    word, tag = Face(*WORD_FACE), Face(*TAG_FACE)
    word_run, word_width = word.shape("BATTLEFRONT", TRACK)
    tag_run, tag_run_width = tag.shape("ETERNAL", TAG_TRACK)
    top, right, bottom, left = TAG_PAD
    tag_width = TAG_EM * (left + tag_run_width + right)
    tag_height = TAG_EM * (top + TAG_LINE + bottom)
    box_width = max(word_width, tag_width + TAG_EM * TAG_END)
    box_height = LINE + TAG_EM * TAG_TOP + tag_height
    tag_x = box_width - TAG_EM * TAG_END - tag_width
    tag_y = LINE + TAG_EM * TAG_TOP

    side, above, below = BLEED
    view = (-side * EM, -above * EM, (box_width + 2 * side) * EM, (box_height + above + below) * EM)
    view = tuple(round(v) for v in view)
    region = f'filterUnits="userSpaceOnUse" x="{view[0]}" y="{view[1] - EM}" width="{view[2]}" height="{view[3] + 2 * EM}" color-interpolation-filters="sRGB"'

    def flat(x, y):
        return x * EM, y * EM

    tag_text = tag.path(tag_run, tag_x + TAG_EM * left,
                        tag_y + TAG_EM * (top + tag.baseline(TAG_LINE)), TAG_EM, flat, 1)
    corners = [(tag_x, tag_y), (tag_x + tag_width - TAG_EM * TAG_CUT, tag_y),
               (tag_x + tag_width, tag_y + tag_height), (tag_x, tag_y + tag_height)]
    tag_bar = "M" + "L".join(f"{round(x * EM)} {round(y * EM)}" for x, y in corners) + "Z"

    ART.mkdir(parents=True, exist_ok=True)
    for size_name, size in SIZES.items():
        distance = PERSPECTIVE_PX / size["px"]
        cx, cy = word_width / 2, LINE / 2

        def tilted(x, y, cx=cx, cy=cy, distance=distance):
            dy = y - cy
            scale = distance / (distance - dy * sin(TILT))
            return (cx + (x - cx) * scale) * EM, (cy + dy * cos(TILT) * scale) * EM

        letters = word.path(word_run, 0, word.baseline(LINE), 1, tilted, 4)
        # The face's gradient runs down the word box; the stops follow the tilt.
        y0, y1 = tilted(cx, 0)[1], tilted(cx, LINE)[1]

        def px(value):
            # A CSS pixel at this size, in SVG units, foreshortened like the face.
            return value / size["px"] * EM

        soft_y, soft_blur = size["soft"]
        for look_name, look in LOOKS.items():
            stops = "".join(
                f'<stop offset="{(tilted(cx, at * LINE)[1] - y0) / (y1 - y0):.4f}" stop-color="{colour}"/>'
                for at, colour in look["word"])
            tag_stops = "".join(
                f'<stop offset="{at}" stop-color="{look["tag"][i]}"/>' for at, i in TAG_STOPS)
            soft = (f'<g filter="url(#soft)"><use href="#w" transform="translate(0 {px(soft_y) * cos(TILT):.1f})" '
                    f'fill="{look["soft"][0]}" fill-opacity="{look["soft"][1]}"/></g>')
            layers = []
            for offset, colour in reversed(size["depth"]):
                layers.append(f'<use href="#w" transform="translate(0 {px(offset) * cos(TILT):.1f})" '
                              f'fill="{look["depth"][colour]}"/>')
            layers.append(f'<use href="#w" fill="{look["face"]}"/>')
            layers.append('<use href="#w" fill="url(#g)"/>')
            layers.append(f'<path d="{tag_bar}" fill="url(#t)"/>')
            layers.append(f'<path d="{tag_text}" fill="{look["ink"]}"/>')
            body = "\n".join(layers)
            word_path = f'<path id="w" d="{letters}"/>'
            sharp = [word_path,
                     f'<linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" y1="{y0:.1f}" x2="0" y2="{y1:.1f}">{stops}</linearGradient>',
                     f'<linearGradient id="t" gradientUnits="userSpaceOnUse" x1="0" y1="{tag_y * EM:.1f}" x2="0" y2="{(tag_y + tag_height) * EM:.1f}">{tag_stops}</linearGradient>']
            # The drop shadow of the whole logo, soft shadow included, without the logo
            # itself; then the soft shadow, which lies under the letters.
            shadows = sharp + [
                f'<filter id="soft" {region}><feGaussianBlur stdDeviation="{px(soft_blur / 2):.1f}"/></filter>',
                f'<filter id="drop" {region}><feGaussianBlur in="SourceAlpha" stdDeviation="{DROP[1] * EM:.0f}"/>'
                f'<feOffset dy="{DROP[0] * EM:.0f}"/><feComponentTransfer><feFuncA type="linear" slope="{DROP[2]}"/>'
                f'</feComponentTransfer></filter>']
            write(ART / f"logo-{look_name}-{size_name}.svg", view, sharp, body)
            write(ART / f"logo-{look_name}-{size_name}-shadow.svg", view, shadows,
                  f'<g filter="url(#drop)">\n{soft}\n{body}\n</g>\n{soft}')

    images = []
    for size_name in SIZES:
        images.append(f"""    public pure function {size_name}(look: string) -> image {{
        return look == "bf1" ? @image-url("../../art/logo-bf1-{size_name}.svg")
            : look == "bf2" ? @image-url("../../art/logo-bf2-{size_name}.svg")
            : @image-url("../../art/logo-eternal-{size_name}.svg");
    }}""")
    for size_name in SIZES:
        images.append(f"""    public pure function {size_name}-shadow(look: string) -> image {{
        return look == "bf1" ? @image-url("../../art/logo-bf1-{size_name}-shadow.svg")
            : look == "bf2" ? @image-url("../../art/logo-bf2-{size_name}-shadow.svg")
            : @image-url("../../art/logo-eternal-{size_name}-shadow.svg");
    }}""")
    joined = "\n".join(images)
    METRICS.write_text(f"""// Written by tools/draw-logo.py. Do not edit.
// The logo's art and its proportions, in ems of the logo's font size: the box a screen
// lays out (BATTLEFRONT over the ETERNAL bar) and the room the art keeps around it.
export global LogoArt {{
    out property <float> box-width: {box_width:.4f};
    out property <float> box-height: {box_height:.4f};
    out property <float> bleed-side: {view[0] / -EM:.4f};
    out property <float> bleed-top: {view[1] / -EM:.4f};
    out property <float> art-width: {view[2] / EM:.4f};
    out property <float> art-height: {view[3] / EM:.4f};
{joined}
}}
""", encoding="utf-8", newline="\n")
    print(f"box {box_width:.4f} x {box_height:.4f} em, word {word_width:.4f} em, tag {tag_width:.4f} em")


if __name__ == "__main__":
    main()
