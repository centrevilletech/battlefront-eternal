"""The post effects a mod sets for every battle, from the settings of the
Shader Patch (an open-source replacement renderer for the 2005 game, MIT
licence) that a mod ships: `shader patch.yml` and the effects config it names
(an `.spfx` file). Written to common/post-effects.json, which the client reads
when a battle loads. Only settings are read: no program or library of the
patch is ever loaded or run.

What the patch does with these files, and so what is written here:

- `Shader Patch Enabled: no` turns the patch off: the game draws as it always
  did and nothing is written.
- With `Graphics: Enable User Effects Config: yes` the file named by `User
  Effects Config` (beside the yml) is the effects config. Else, with `Enable
  Auto User Effects Config: yes` (the default), `shader patch.spfx` beside the
  yml is, when it exists. Without either the patch draws no effects of its
  own and nothing is written. (A map can carry its own effects config, which
  wins while that map is loaded; maps of that kind are not read here.)
- A preset shipped alone (an `.spfx` file without a yml) is read as the
  effects config with the patch's default settings.
- While its effects are on, the patch leaves out the game's own bloom, and
  leaves out the game's scene blur when its bloom is in the blended mode.
- Each effect is drawn when the config enables it and the yml's `Effects`
  switch for it is on. A setting the config leaves out takes the patch's own
  default, the same ones the patch uses when it reads the file.
- Colour grading is a 32 x 32 x 32 table: the same steps the patch bakes it
  with (filter, saturation, hue/saturation/value, channel mix, contrast around
  middle grey, lift/gamma/gain, then the tone mapper), indexed by its log
  encoding, each entry an sRGB byte triple as the patch stores it.

The file (version 1):
  {"version": 1, "from": "<config file name>", "mod": "<the mod's name>",
   "gameBloom": false,
   "sceneBlur": false|true,
   "bloom": null | {"blend": f, "threshold": f|null, "scale": [r,g,b],
                    "levels": [5 x [r,g,b]]},
   "grading": {"exposure": f, "size": 32, "lut": "<base64 rgba bytes>"},
   "vignette": null | {"start": f, "end": f},
   "sharpen": null | {"sharpness": f},
   "ssao": null | {"quality": i, "radius": f, "shadowMultiplier": f,
                   "shadowPower": f, "detailShadowStrength": f,
                   "blurPasses": i, "sharpness": f},
   "filmGrain": null | {...}, "depthOfField": null | {...},
   "notDrawn": [plain notes on settings this engine does not draw]}
"""

import base64
import json
import math
import os
import sys
from pathlib import Path

FILE = "common/post-effects.json"
VERSION = 1
LUT_SIZE = 32
AUTO_CONFIG = "shader patch.spfx"


# ---------------------------------------------------------------------------
# The YAML both files are written in: block mappings and sequences of plain or
# quoted scalars, flow sequences of scalars and comments.


def _strip_comment(line):
    quote = None
    for i, ch in enumerate(line):
        if quote:
            if ch == quote:
                quote = None
        elif ch in "\"'":
            quote = ch
        elif ch == "#" and (i == 0 or line[i - 1] in " \t"):
            return line[:i]
    return line


def _scalar(text):
    text = text.strip()
    if len(text) >= 2 and text[0] == text[-1] and text[0] in "\"'":
        return text[1:-1]
    return text


def _flow(text):
    inner = text.strip()[1:-1]
    return [_scalar(part) for part in inner.split(",") if part.strip()]


def _value(text):
    text = text.strip()
    if text.startswith("[") and text.endswith("]"):
        return _flow(text)
    return _scalar(text)


def parse_yaml(text):
    """The mapping a block-style YAML document holds. Scalars stay strings
    (each setting is converted where it is read, as the patch does); a
    document that is not a mapping, or a line that cannot be read, gives an
    empty mapping, as the patch reads a file it cannot load."""
    lines = []
    for raw in text.replace("\r\n", "\n").replace("\r", "\n").split("\n"):
        body = _strip_comment(raw).rstrip()
        if body.strip() and body.strip() not in ("---", "..."):
            lines.append((len(body) - len(body.lstrip(" ")), body.strip()))
    try:
        value, at = _block(lines, 0, 0)
    except ValueError:
        return {}
    return value if isinstance(value, dict) and at == len(lines) else {}


def _block(lines, at, indent):
    if at >= len(lines):
        return None, at
    if lines[at][1].startswith("- ") or lines[at][1] == "-":
        return _sequence(lines, at, lines[at][0])
    return _mapping(lines, at, lines[at][0])


def _sequence(lines, at, indent):
    out = []
    while at < len(lines) and lines[at][0] == indent and (lines[at][1].startswith("- ") or lines[at][1] == "-"):
        item = lines[at][1][1:].strip()
        at += 1
        if item:
            out.append(_value(item))
        elif at < len(lines) and lines[at][0] > indent:
            value, at = _block(lines, at, lines[at][0])
            out.append(value)
        else:
            out.append("")
    return out, at


def _mapping(lines, at, indent):
    out = {}
    while at < len(lines) and lines[at][0] == indent:
        line = lines[at][1]
        if line.startswith("- "):
            raise ValueError("sequence item where a key was expected")
        if line.endswith(":"):
            key, rest = line[:-1], ""
        elif ": " in line:
            key, rest = line.split(": ", 1)
        else:
            raise ValueError(f"not a key: {line}")
        key = _scalar(key)
        at += 1
        if rest.strip():
            out[key] = _value(rest)
        elif at < len(lines) and (lines[at][0] > indent or (
                lines[at][0] == indent and lines[at][1].startswith("-"))):
            value, at = _block(lines, at, lines[at][0])
            out[key] = value
        else:
            out[key] = None
    if at < len(lines) and lines[at][0] > indent:
        raise ValueError("indentation")
    return out, at


# ---------------------------------------------------------------------------
# Conversions as the patch's YAML library makes them: a setting that is
# missing or does not convert takes the fallback.

_TRUE = {"y", "Y", "yes", "Yes", "YES", "true", "True", "TRUE", "on", "On", "ON"}
_FALSE = {"n", "N", "no", "No", "NO", "false", "False", "FALSE", "off", "Off", "OFF"}


def as_bool(node, fallback):
    if isinstance(node, str):
        if node in _TRUE:
            return True
        if node in _FALSE:
            return False
    return fallback


def as_float(node, fallback):
    if isinstance(node, str):
        try:
            value = float(node)
        except ValueError:
            return fallback
        return value if math.isfinite(value) else fallback
    return fallback


def as_int(node, fallback):
    if isinstance(node, str):
        try:
            return int(node, 0)
        except ValueError:
            return fallback
    return fallback


def as_text(node, fallback):
    return node if isinstance(node, str) else fallback


def as_vec3(node, fallback):
    if isinstance(node, list) and len(node) == 3:
        values = [as_float(v, None) for v in node]
        if None not in values:
            return values
    return list(fallback)


def _item(node, index, fallback):
    return as_float(node[index], fallback) if isinstance(node, list) and index < len(node) else fallback


def _child(node, key):
    return node.get(key) if isinstance(node, dict) else None


# ---------------------------------------------------------------------------
# The effects config, read block by block with the patch's defaults.

ONE = (1.0, 1.0, 1.0)


def read_control(node):
    get = lambda key, d: as_bool(_child(node, key), d)  # noqa: E731
    return {"hdr": get("HDRRendering", False), "fpTargets": get("FPRenderTargets", False),
            "noLightRescale": get("DisableLightBrightnessRescaling", False)}


def read_bloom(node):
    if not isinstance(node, dict):
        return {"enabled": True, "blended": True, "threshold": 1.0, "blend": 0.05, "intensity": 1.0,
                "tint": list(ONE), "scales": [1.0] * 5, "tints": [list(ONE)] * 5, "dirt": False}
    # A missing mode reads as Threshold; a mode the patch does not know reads as Blended.
    mode = node.get("Mode")
    blended = isinstance(mode, str) and mode != "Threshold"
    out = {"enabled": as_bool(node.get("Enable"), True), "blended": blended, "threshold": 1.0, "blend": 0.05}
    if blended:
        out["blend"] = as_float(node.get("BlendFactor"), 0.05)
    else:
        out["threshold"] = as_float(node.get("Threshold"), 1.0)
    out["intensity"] = as_float(node.get("Intensity"), 0.75)
    tint = node.get("Tint")
    out["tint"] = [_item(tint, i, 1.0) for i in range(3)]
    scales, tints = [], []
    for name in ("Inner", "InnerMid", "Mid", "OuterMid", "Outer"):
        scales.append(as_float(node.get(name + "Scale"), 1.0))
        t = node.get(name + "Tint")
        tints.append([_item(t, i, 1.0) for i in range(3)])
    out["scales"], out["tints"] = scales, tints
    out["dirt"] = as_bool(node.get("UseDirt"), False)
    return out


def read_vignette(node):
    get = lambda key, d: as_float(_child(node, key), d)  # noqa: E731
    return {"enabled": as_bool(_child(node, "Enable"), True), "end": get("End", 1.0), "start": get("Start", 0.25)}


GRADING_DEFAULTS = {
    "ColorFilter": ONE, "Saturation": 1.0, "Exposure": 0.0, "Brightness": 1.0, "Contrast": 1.0,
    "Tonemapper": "Filmic", "FilmicToeStrength": 0.0, "FilmicToeLength": 0.5, "FilmicShoulderStrength": 0.0,
    "FilmicShoulderLength": 0.5, "FilmicShoulderAngle": 0.0, "FilmicHejiWhitepoint": 1.0,
    "ShadowColor": ONE, "MidtoneColor": ONE, "HighlightColor": ONE, "ShadowOffset": 0.0, "MidtoneOffset": 0.0,
    "HighlightOffset": 0.0, "HSVHueAdjustment": 0.0, "HSVSaturationAdjustment": 1.0, "HSVValueAdjustment": 1.0,
    "ChannelMixRed": (1.0, 0.0, 0.0), "ChannelMixGreen": (0.0, 1.0, 0.0), "ChannelMixBlue": (0.0, 0.0, 1.0),
}
TONEMAPPERS = {"Filmic": "filmic", "ACES sRGB Fitted": "aces", "Filmic Heji 2015": "heji2015",
               "Reinhard": "reinhard", "None": "none"}


def read_grading(node):
    out = {}
    for key, default in GRADING_DEFAULTS.items():
        value = _child(node, key)
        if key == "Tonemapper":
            out[key] = TONEMAPPERS.get(as_text(value, "Filmic"), "filmic") if value is not None else "filmic"
        elif isinstance(default, tuple):
            out[key] = as_vec3(value, default)
        else:
            out[key] = as_float(value, default)
    return out


def read_film_grain(node):
    get = lambda key, d: as_float(_child(node, key), d)  # noqa: E731
    return {"enabled": as_bool(_child(node, "Enable"), False), "colored": as_bool(_child(node, "Colored"), False),
            "amount": get("Amount", 0.035), "size": get("Size", 1.65), "colorAmount": get("ColorAmount", 0.6),
            "lumaAmount": get("LumaAmount", 1.0)}


def read_ssao(node):
    if not isinstance(node, dict):
        return {"enabled": False, "global": False, "radius": 1.5, "shadowMultiplier": 0.75, "shadowPower": 0.75,
                "detailShadowStrength": 0.5, "blurPasses": 2, "sharpness": 0.98}
    get = lambda key, d: as_float(node.get(key), d)  # noqa: E731
    # A missing mode reads as Global; a mode the patch does not know reads as Ambient.
    mode = node.get("Mode")
    return {"enabled": as_bool(node.get("Enable"), False),
            "global": mode == "Global" if isinstance(mode, str) else True,
            "radius": get("Radius", 1.5), "shadowMultiplier": get("Shadow Multiplier", 0.75),
            "shadowPower": get("Shadow Power", 0.75), "detailShadowStrength": get("Detail Shadow Strength", 0.5),
            "blurPasses": as_int(node.get("Blur Amount"), 2), "sharpness": get("sharpness", 0.98)}


def read_sharpen(node):
    return {"enabled": as_bool(_child(node, "Enable"), False), "sharpness": as_float(_child(node, "Sharpness"), 0.0)}


def read_dof(node):
    get = lambda key, d: as_float(_child(node, key), d)  # noqa: E731
    return {"enabled": as_bool(_child(node, "Enable"), False), "filmSize": max(get("FilmSize", 35.0), 1.0),
            "focusDistance": max(get("FocusDistance", 10.0), 0.0), "fStop": max(get("FStop", 16.0), 1.0)}


# ---------------------------------------------------------------------------
# The grading table, step by step as the patch bakes it. The patch works in
# floating point that never stops on a bad value (a log of zero is minus
# infinity, a division by zero an infinity); these helpers do the same so that
# odd settings give the patch's table, not an error.

INF = float("inf")
NAN = float("nan")


def _div(a, b):
    if b != 0.0:
        return a / b
    if a != a or a == 0.0:
        return NAN
    return math.copysign(INF, a) * math.copysign(1.0, b)


def _ln(v):
    if v > 0.0:
        return math.log(v) if v != INF else INF
    return -INF if v == 0.0 else NAN


def _exp(v):
    try:
        return math.exp(v)
    except OverflowError:
        return INF


def _exp2(v):
    try:
        return 2.0 ** v
    except OverflowError:
        return INF


def _pow(base, e):
    """pow for a base of zero or more, as the shader's pow (an exp2 of e * log2)."""
    if base == 0.0:
        return 0.0 if e > 0.0 else (1.0 if e == 0.0 else INF)
    if e != e or base != base:
        return NAN
    try:
        return base ** e
    except OverflowError:
        return INF


def _logc_to_linear(v):
    return (10.0 ** ((v - 0.386036) / 0.244161) - 0.047996) / 5.555556


def _linear_to_srgb(v):
    return v * 12.92 if v < 0.0031308 else 1.055 * _pow(abs(v), 1.0 / 2.4) - 0.055


def _saturate(v):
    if v != v:
        return 0.0
    return min(max(v, 0.0), 1.0)


def _rgb_to_hsv(r, g, b):
    k = 0.0
    if g < b:
        g, b = b, g
        k = -1.0
    if r < g:
        r, g = g, r
        k = -2.0 / 6.0 - k
    chroma = r - (g if g < b else b)
    return (abs(k + _div(g - b, 6.0 * chroma + 1e-20)), _div(chroma, r + 1e-20), r)


def _hsv_to_rgb(h, s, v):
    rgb = (abs(h * 6.0 - 3.0) - 1.0, 2.0 - abs(h * 6.0 - 2.0), 2.0 - abs(h * 6.0 - 4.0))
    return [((_saturate(c) - 1.0) * s + 1.0) * v for c in rgb]


def _signed_pow(v, e):
    if v != v:
        return NAN
    if v == 0.0:
        return 0.0
    return math.copysign(1.0, v) * _pow(abs(v), e)


def filmic_curve(g):
    """The patch's piecewise power curve (after John Hable's) for the filmic tone mapper."""
    toe_strength = _saturate(g["FilmicToeStrength"])
    toe_length = _saturate(g["FilmicToeLength"])
    shoulder_strength = max(g["FilmicShoulderStrength"], 0.0)
    shoulder_length = _saturate(g["FilmicShoulderLength"])
    shoulder_angle = _saturate(g["FilmicShoulderAngle"])
    x0 = toe_length * 0.5
    y0 = (1.0 - toe_strength) * x0
    remaining_y = 1.0 - y0
    initial_w = x0 + remaining_y
    y1_offset = (1.0 - shoulder_length) * remaining_y
    x1 = x0 + y1_offset
    y1 = y0 + y1_offset
    w = initial_w + (_exp2(shoulder_strength) - 1.0)
    x0, y0, x1, y1 = (_pow(v, 2.2) for v in (x0, y0, x1, y1))
    overshoot_x = (w * 2.0) * shoulder_angle * shoulder_strength
    overshoot_y = 0.5 * shoulder_angle * shoulder_strength

    x0 = _div(x0, w)
    x1 = _div(x1, w)
    overshoot_x = _div(overshoot_x, w)
    dx, dy = x1 - x0, y1 - y0
    m = 1.0 if dx == 0 else _div(dy, dx)
    b = y0 - x0 * m
    mid = {"ox": -_div(b, m), "oy": 0.0, "sx": 1.0, "sy": 1.0, "lna": _ln(m), "b": 1.0}
    y0 = max(1e-5, y0)
    y1 = max(1e-5, y1)

    def solve(xa, ya, slope):
        bb = _div(slope * xa, ya)
        return _ln(ya) - bb * _ln(xa), bb
    lna, bb = solve(x0, y0, m)
    toe = {"ox": 0.0, "oy": 0.0, "sx": 1.0, "sy": 1.0, "lna": lna, "b": bb}
    lna, bb = solve((1.0 + overshoot_x) - x1, (1.0 + overshoot_y) - y1, m)
    shoulder = {"ox": 1.0 + overshoot_x, "oy": 1.0 + overshoot_y, "sx": -1.0, "sy": -1.0, "lna": lna, "b": bb}
    segments = [toe, mid, shoulder]
    inv_scale = _div(1.0, _segment(1.0, shoulder))
    for s in segments:
        s["oy"] *= inv_scale
        s["sy"] *= inv_scale
    return {"inv_w": _div(1.0, w), "x0": x0, "x1": x1, "segments": segments}


def _segment(v, s):
    x = (v - s["ox"]) * s["sx"]
    y = _exp(s["lna"] + s["b"] * _ln(x)) if x > 0 else 0.0
    return y * s["sy"] + s["oy"]


def _filmic(v, curve):
    n = v * curve["inv_w"]
    index = 0 if n < curve["x0"] else (1 if n < curve["x1"] else 2)
    return _segment(n, curve["segments"][index])


def _aces(rgb):
    i = ((0.59719, 0.35458, 0.04823), (0.07600, 0.90834, 0.01566), (0.02840, 0.13383, 0.83777))
    o = ((1.60475, -0.53108, -0.07367), (-0.10208, 1.10813, -0.00605), (-0.00327, -0.07276, 1.07602))
    c = [sum(i[r][k] * rgb[k] for k in range(3)) for r in range(3)]
    c = [_div(v * (v + 0.0245786) - 0.000090537, v * (0.983729 * v + 0.4329510) + 0.238081) for v in c]
    c = [sum(o[r][k] * c[k] for k in range(3)) for r in range(3)]
    return [_saturate(v) * 1.8 for v in c]


def _heji(rgb, white):
    def f(v):
        a = 1.425 * v + 0.05
        return _div(v * a + 0.004, v * (a + 0.55) + 0.0491) - 0.0821
    w = f(white)
    return [_div(f(v), w) for v in rgb]


def grading_steps(g):
    """The constants the patch derives from the colour grading settings."""
    def centred(c):
        mean = sum(c) / 3.0
        return [v - mean for v in c]
    lift = [0.0 + (v + g["ShadowOffset"]) for v in centred(g["ShadowColor"])]
    gain = [1.0 + (v + g["HighlightOffset"]) for v in centred(g["HighlightColor"])]
    mid_grey = [0.5 + (v + g["MidtoneOffset"]) for v in centred(g["MidtoneColor"])]
    # As the patch writes it: 1 / (ln(0.5 - lift) / (gain - lift) / ln(mid_grey)).
    inv_gamma = [_div(1.0, _div(_div(_ln(0.5 - lift[k]), gain[k] - lift[k]), _ln(mid_grey[k]))) for k in range(3)]
    return lift, inv_gamma, gain


def grade(rgb, g, steps, curve):
    """One entry of the table: linear colour in, linear colour out."""
    lift, inv_gamma, gain = steps
    c = [rgb[k] * g["ColorFilter"][k] for k in range(3)]
    grey = 0.25 * c[0] + 0.5 * c[1] + 0.25 * c[2]
    c = [grey + g["Saturation"] * (v - grey) for v in c]
    h, s, v = _rgb_to_hsv(*c)
    h = _saturate(h + g["HSVHueAdjustment"])
    s = _saturate(s * g["HSVSaturationAdjustment"])
    v *= g["HSVValueAdjustment"]
    c = _hsv_to_rgb(h, s, v)
    mix = (g["ChannelMixRed"], g["ChannelMixGreen"], g["ChannelMixBlue"])
    c = [sum(c[k] * m[k] for k in range(3)) for m in mix]
    mid = math.log2(0.18)

    def contrast(v):
        if not v + 1e-5 > 0.0:  # the log is minus infinity or not a number: the max gives 0
            return 0.0
        return max(0.0, _exp2(mid + (math.log2(v + 1e-5) - mid) * g["Contrast"]) - 1e-5)
    c = [contrast(v) for v in c]
    c = [_signed_pow(c[k] * gain[k] + lift[k], inv_gamma[k]) for k in range(3)]
    tone = g["Tonemapper"]
    if tone == "filmic":
        c = [_filmic(v, curve) for v in c]
    elif tone == "aces":
        c = _aces(c)
    elif tone == "heji2015":
        c = _heji(c, g["FilmicHejiWhitepoint"])
    elif tone == "reinhard":
        c = [_div(v, v + 1.0) for v in c]
    return c


def _unorm(v):
    """A float stored to an 8-bit unsigned normalized channel (not a number stores 0)."""
    return int(math.floor(_saturate(v) * 255.0 + 0.5))


def bake_lut(g, size=LUT_SIZE):
    """RGBA bytes, red fastest, then green, then blue: each entry the sRGB
    encoding of the graded colour of the linear colour its log index stands for."""
    steps = grading_steps(g)
    curve = filmic_curve(g) if g["Tonemapper"] == "filmic" else None
    out = bytearray(size * size * size * 4)
    axis = [_logc_to_linear(i / (size - 1.0)) for i in range(size)]
    at = 0
    for b in range(size):
        for gg in range(size):
            for r in range(size):
                c = grade((axis[r], axis[gg], axis[b]), g, steps, curve)
                out[at:at + 4] = bytes((_unorm(_linear_to_srgb(c[0])), _unorm(_linear_to_srgb(c[1])),
                                        _unorm(_linear_to_srgb(c[2])), 255))
                at += 4
    return bytes(out)


# ---------------------------------------------------------------------------
# The patch's own settings file and the settings written for the renderer.

SSAO_QUALITY = {"Fastest": -1, "Fast": 0, "Medium": 1, "High": 2, "Highest": 3}


def _find(folder, name):
    """`name` (a path relative to `folder`, either slash) matched one part at
    a time without regard to case, as Windows opens it."""
    path = Path(folder)
    for part in name.replace("\\", "/").split("/"):
        if part in ("", "."):
            continue
        if part == "..":
            return None
        exact = path / part
        if exact.exists():
            path = exact
            continue
        if not path.is_dir():
            return None
        matches = sorted(p for p in path.iterdir() if p.name.lower() == part.lower())
        if not matches:
            return None
        path = matches[0]
    return path if path.is_file() else None


def read_text(path):
    return path.read_bytes().decode("utf-8", errors="replace")


def _finite(v):
    """A value the file can hold: one that is not a number or infinite is written as 0."""
    return v if math.isfinite(v) else 0.0


def bloom_levels(bloom):
    """The five scales of the bloom's upsampling chain, innermost first, as
    the patch sets them: each level's scale times its tint, divided in turn
    by the value already set for the level inside it."""
    levels = [[bloom["scales"][i] * bloom["tints"][i][k] for k in range(3)] for i in range(5)]
    for i in range(1, 5):
        levels[i] = [_div(levels[i][k], levels[i - 1][k]) for k in range(3)]
    return levels


def _section(user, key):
    value = user.get(key)
    return value if isinstance(value, dict) else {}


def effects_config(yml_path):
    """`(user settings, config name, config path)` for a `shader patch.yml`:
    the name is None when the patch draws no effects of its own, the path None
    when the named file cannot be opened (every effect then takes its default).
    A preset alone (an `.spfx` file) is its own config, drawn with the patch's
    default settings."""
    yml_path = Path(yml_path)
    if yml_path.suffix.lower() == ".spfx":
        return {}, yml_path.name, yml_path
    user = parse_yaml(read_text(yml_path))
    if not as_bool(user.get("Shader Patch Enabled"), True):
        return user, None, None
    graphics = _section(user, "Graphics")
    folder = yml_path.parent
    if as_bool(graphics.get("Enable User Effects Config"), False):
        name = as_text(graphics.get("User Effects Config"), "")
        return user, name, _find(folder, name) if name else None
    if as_bool(graphics.get("Enable Auto User Effects Config"), True):
        path = _find(folder, AUTO_CONFIG)
        if path:
            return user, AUTO_CONFIG, path
    return user, None, None


def sources(yml_path):
    """The files the settings are read from: the yml and the effects config it uses
    (a preset alone: that file)."""
    _, _, config_path = effects_config(yml_path)
    return list(dict.fromkeys([Path(yml_path)] + ([config_path] if config_path else [])))


def post_effects(yml_path, mod=""):
    """The settings for the renderer from a `shader patch.yml` (or a preset
    alone), or None when the patch draws no effects of its own with it. `mod`
    names the mod they come from."""
    user, name, config_path = effects_config(yml_path)
    if name is None:
        return None
    config = parse_yaml(read_text(config_path)) if config_path else {}
    graphics = _section(user, "Graphics")
    effects = _section(user, "Effects")
    switch = lambda key: as_bool(effects.get(key), True)  # noqa: E731

    control = read_control(config.get("Control"))
    bloom = read_bloom(config.get("Bloom"))
    vignette = read_vignette(config.get("Vignette"))
    grading = read_grading(config.get("ColorGrading"))
    grain = read_film_grain(config.get("FilmGrain"))
    dof = read_dof(config.get("DOF"))
    ssao = read_ssao(config.get("SSAO"))
    sharpen = read_sharpen(config.get("ContrastAdaptiveSharpening"))

    not_drawn = []
    if control["hdr"]:
        not_drawn.append("HDR rendering (the patch's linear lighting): drawn as without it")
    out = {"version": VERSION, "from": name, "mod": str(mod or ""), "gameBloom": False}
    alternative = as_bool(graphics.get("Enable Alternative Post Processing"), True)
    scene_blur = as_bool(graphics.get("Enable Scene Blur"), True) and not bloom["blended"]
    out["sceneBlur"] = scene_blur if alternative else True

    out["bloom"] = None
    if switch("Bloom") and bloom["enabled"]:
        out["bloom"] = {"blend": _finite(bloom["blend"]),
                        "threshold": None if bloom["blended"] else _finite(bloom["threshold"]),
                        "scale": [_finite(bloom["tint"][k] * bloom["intensity"]) for k in range(3)],
                        "levels": [[_finite(v) for v in level] for level in bloom_levels(bloom)]}
        if bloom["dirt"]:
            not_drawn.append("bloom dirt texture")
    out["grading"] = {"exposure": _finite(_exp2(grading["Exposure"]) * grading["Brightness"]), "size": LUT_SIZE,
                      "lut": base64.b64encode(bake_lut(grading)).decode("ascii")}
    out["vignette"] = ({"start": vignette["start"], "end": vignette["end"]}
                       if switch("Vignette") and vignette["enabled"] else None)
    out["sharpen"] = {"sharpness": _saturate(sharpen["sharpness"])} if sharpen["enabled"] else None
    out["ssao"] = None
    if switch("SSAO") and ssao["enabled"]:
        quality = SSAO_QUALITY.get(as_text(effects.get("SSAO Quality"), "Medium"), 1)
        out["ssao"] = {"quality": quality, "global": ssao["global"],
                       "radius": min(max(ssao["radius"], 0.1), 2.0),
                       "shadowMultiplier": min(max(ssao["shadowMultiplier"], 0.0), 5.0),
                       "shadowPower": min(max(ssao["shadowPower"], 0.0), 5.0),
                       "detailShadowStrength": min(max(ssao["detailShadowStrength"], 0.0), 5.0),
                       "blurPasses": min(max(ssao["blurPasses"], 0), 6),
                       "sharpness": _saturate(ssao["sharpness"])}
    out["filmGrain"] = None
    if switch("Film Grain") and grain["enabled"]:
        grain["colored"] = grain["colored"] and switch("Allow Colored Film Grain")
        out["filmGrain"] = grain
        not_drawn.append("film grain")
    out["depthOfField"] = dof if switch("Depth of Field") and dof["enabled"] else None
    if out["depthOfField"]:
        not_drawn.append("depth of field")
    out["notDrawn"] = not_drawn
    return out


def write_post_effects(yml_path, content_dir, mod=""):
    """Writes FILE under `content_dir` for the patch settings at `yml_path`.
    `mod` names the mod. Returns the settings written, or None when there was
    nothing to write."""
    settings = post_effects(yml_path, mod)
    if settings is None:
        return None
    path = Path(content_dir) / FILE
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_suffix(".json.part")
    temp.write_text(json.dumps(settings, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    os.replace(temp, path)
    return settings


def main(argv):
    if len(argv) != 3:
        print("usage: zero_post_effects.py <shader patch.yml> <content dir>", file=sys.stderr)
        return 2
    settings = write_post_effects(argv[1], argv[2])
    if settings is None:
        print("post effects: the patch draws no effects of its own with these settings")
    else:
        drawn = [k for k in ("bloom", "vignette", "sharpen", "ssao") if settings.get(k)]
        print(f"post effects: {settings['from']}: grading, {', '.join(drawn)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
