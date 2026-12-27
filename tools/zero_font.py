"""Bitmap fonts (`font` chunks in core.lvl): the HUD's text.

A font chunk holds NAME; HEAD, the glyph count (u16), page count (u8), line
height (u8) and baseline (u8); FTEX, the glyph pages as textures; and FBOD,
24 bytes per glyph: the character code (u16), its page (u8), advance (u8),
its box x0, x1, y0, y1 in pixels from the pen and the line's top (u8 each),
then u0, u1, v0, v1 (f32) on the page.
"""

import struct
from itertools import chain

from ucfb import child, chunks, cstr_at, iter_all_archives, iter_archives
from zero_texture import decode_texture, safe_name

GLYPH = 24
HUD_FONT_ROLES = ("gamefont_tiny", "gamefont_small", "gamefont_medium", "gamefont_large")


def _visible_pages(font):
    pages = font.get("pages") or ()
    for row in font.get("glyphs") or ():
        if len(row) >= 11 and row[3] < row[4] and row[5] < row[6]:
            idx = row[1]
            yield pages[idx] if isinstance(idx, int) and 0 <= idx < len(pages) else ""


def _coverage(font):
    """Rank empty, partial and fully backed faces, ignoring blank glyphs."""
    names = set(_visible_pages(font))
    if not names or names == {""}:
        return 0
    return 1 if "" in names else 2


def _read_font(data, body, stop):
    head = child(data, body, stop, b"HEAD")
    ftex = child(data, body, stop, b"FTEX")
    fbod = child(data, body, stop, b"FBOD")
    if not (head and ftex and fbod) or head[1] - head[0] < 5:
        return None
    count, _, line_height, baseline = struct.unpack_from("<HBBB", data, head[0])
    names = []
    images = []
    for tag, b, e in chunks(data, *ftex):
        if tag != b"tex_":
            continue
        parsed = decode_texture(data, b, e, lazy=True, font_page=True)
        # Keep slot indices aligned, including pages that cannot be decoded.
        names.append(parsed[0] if parsed and parsed[1] else "")
        images.append(parsed[1] if parsed else None)
    glyphs = []
    for i in range(min(count, (fbod[1] - fbod[0]) // GLYPH)):
        at = fbod[0] + i * GLYPH
        code, page, advance, x0, x1, y0, y1 = struct.unpack_from("<HBBBBBB", data, at)
        u0, u1, v0, v1 = struct.unpack_from("<4f", data, at + 8)
        glyphs.append([code, page, advance, x0, x1, y0, y1, u0, v0, u1, v1])
    return {"lineHeight": line_height, "baseline": baseline, "pages": names, "glyphs": glyphs}, images


def collect_fonts(data):
    """Fonts by name, each {lineHeight, baseline, pages, glyphs} with glyphs as
    [code, page, advance, x0, x1, y0, y1, u0, v0, u1, v1]; and the page
    textures, name -> (width, height, rgba)."""
    # Preserve the game's usual scope (root, or direct packages for lvl_-first
    # archives). Other scopes can supply missing or broken faces only.
    primary = dict.fromkeys(iter_archives(data))
    extra = (section for section in iter_all_archives(data) if section not in primary)
    selected = {}
    for start, end in chain(primary, extra):
        stock_scope = (start, end) in primary
        for tag, body, stop in chunks(data, start, end):
            if tag != b"font":
                continue
            name = child(data, body, stop, b"NAME")
            if not name:
                continue
            font_name = cstr_at(data, *name)
            key = font_name.lower()
            previous = selected.get(key)
            if not stock_scope and previous and previous[0] == 2:
                continue
            parsed = _read_font(data, body, stop)
            if not parsed:
                continue
            font, images = parsed
            coverage = _coverage(font)
            if previous:
                old_coverage, old_name = previous[:2]
                if coverage < old_coverage:
                    continue
                if coverage == old_coverage and (not stock_scope or (old_name == key and font_name != key)):
                    continue
            selected[key] = coverage, font_name, font, images

    # Assign texture names only for the chosen faces. A rejected candidate
    # cannot rename or leave behind a page from a different package.
    fonts = {}
    pages = {}
    seen = {}
    for _, font_name, font, images in selected.values():
        fonts[font_name] = font
        for idx, (name, image) in enumerate(zip(font["pages"], images)):
            if not name:
                continue
            key = safe_name(name).lower()
            rgba = (image.width, image.height, image.rgba)
            if key in seen:
                if pages[seen[key]] == rgba:
                    font["pages"][idx] = seen[key]
                    continue
                # Distinct sheets may have the same case-insensitive file name.
                base = f"{font_name}_{name}"
                name = base
                suffix = idx
                while safe_name(name).lower() in seen:
                    name = f"{base}_{suffix}"
                    suffix += 1
                key = safe_name(name).lower()
                font["pages"][idx] = name
            pages[name] = rgba
            seen[key] = name
    return fonts, pages


def normalize_hud_font_keys(fonts):
    """Use the standard HUD role spelling while retaining other font names."""
    out = {}
    for name, font in fonts.items():
        lower = name.lower()
        key = lower if lower in HUD_FONT_ROLES else name
        if key in out:
            old, new = _coverage(out[key]), _coverage(font)
            if new < old or (new == old and name != key):
                continue
        out[key] = font
    return out


def incomplete_hud_fonts(fonts, tex_paths):
    """Return diagnostic notes for any HUD font role that is missing or has visible
    glyphs without a written atlas texture."""
    lower_fonts = {name.lower(): font for name, font in fonts.items()}
    lower_paths = {name.lower(): path for name, path in tex_paths.items()}
    problems = []
    for role in HUD_FONT_ROLES:
        font = lower_fonts.get(role)
        if not font or not font.get("glyphs"):
            problems.append(f"{role} missing")
            continue
        missing = sum(not page or page.lower() not in lower_paths for page in _visible_pages(font))
        if missing:
            problems.append(f"{role} has {missing} glyph(s) without an atlas page")
    return problems
