#!/usr/bin/env python3
"""Native software-OpenGL renderer smoke test over synthetic public fixtures.

This script exercises the native Rust renderer, shader catalog, content loader,
and window host on Linux without prepared retail game files:

1. Cross-checks the shader manifest catalog (`rust/bfe-render/shaders/*/manifest.json`)
   across all 6 families (1,169 world, 554 actors, 167 effects, 15 interface,
   19 post-HUD and 24 utility programs, for a total of 1,948).
2. Runs `render-smoke` under software GL (`LIBGL_ALWAYS_SOFTWARE=1`) to compile
   and link all 1,948 shader variants through `bfe-render`'s own program builder
   and draw one representative scene for each family with RGBA8 framebuffer
   readback verification, written to a contact sheet PNG.

Before either, `run_strict_shader_checks` reads every program's two stages, as a
driver's compiler gets them in each form a context can ask for, the strict way
(tools/shader_lint.py) and with the reference compiler when it is installed:
software OpenGL compiles what several Windows drivers refuse.

`write_synthetic_content` also builds the synthetic map that
tools/platform-smoke-native.py runs the release client on.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
try:
    import resource
except ImportError:
    resource = None
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

# Expected shader family order and variant counts match the native render-smoke binary.
EXPECTED_FAMILY_ORDER = ("world", "actors", "effects", "interface", "post-hud", "utility")
EXPECTED_TOTAL_VARIANTS = 1948
# The stages of the programs outside the catalog that `render-smoke --dump-shaders` writes too
# (`other__*`): the five a Battlefront II battle makes from the particle programs and the depth
# prepass, in GLSL ES and both desktop forms (6 x 3 x 2), and the six the window and the movie
# player compile themselves, in GLSL ES and desktop GLSL (6 x 2 x 2).
EXPECTED_OTHER_STAGES = 60
EXPECTED_FAMILY_COUNTS = {
    "world": 1169,
    "actors": 554,
    "effects": 167,
    "interface": 15,
    "post-hud": 19,
    "utility": 24,
}
EXPECTED_SUB_FAMILIES = {
    "world": {"canopies": 2, "foliage": 4, "static": 1097, "terrain": 66},
    "actors": {"depth": 6, "rigid": 266, "skinned": 282},
    "effects": {
        "arc": 2,
        "basic": 8,
        "blaster": 2,
        "death": 2,
        "destruction": 6,
        "far": 2,
        "flame": 2,
        "fountain": 2,
        "glow": 4,
        "jet": 8,
        "jets": 2,
        "motion": 4,
        "ocean": 12,
        "particle": 6,
        "rain": 6,
        "shield": 4,
        "shock": 2,
        "sky": 31,
        "sniper": 4,
        "snow": 2,
        "spray": 2,
        "sprite": 2,
        "square": 2,
        "storm": 8,
        "sun": 1,
        "trail": 2,
        "view": 3,
        "volume": 4,
        "wake": 4,
        "water": 26,
        "wisps": 2,
    },
    "interface": {
        "basic": 2,
        "beam": 1,
        "column": 1,
        "face": 1,
        "floor": 1,
        "metal": 1,
        "model": 4,
        "points": 1,
        "quad": 1,
        "room": 1,
        "vignette": 1,
    },
    "post-hud": {
        "bilinear": 1,
        "bloom": 2,
        "composite": 1,
        "copy": 1,
        "fxaa": 2,
        "hdr": 2,
        "hud": 1,
        "look": 5,
        "motion": 1,
        "resolve": 1,
        "sharpen": 1,
        "spatial": 1,
    },
    "utility": {"line": 24},
}

# BfeFrame std140 uniform block layout from rust/bfe-render/src/shader.rs.
# Offsets are in f64 elements; total length is FRAME_FLOATS (200).
FRAME_FLOATS = 200
FRAME_OFFSETS = {
    "projectionMatrix": 0,
    "viewMatrix": 16,
    "cameraPosition": 32,
    "time": 35,
    "sunDirection": 36,
    "bump": 39,
    "sunColor": 40,
    "shadowStrength": 43,
    "ambient": 44,
    "aaSamples": 47,
    "ambientTop": 48,
    "terrainShade": 51,
    "ambientBottom": 52,
    "farAaSamples": 55,
    "characterAmbient": 56,
    "cascadeNear": 59,
    "fogColor": 60,
    "cascadeFar": 63,
    "fade": 64,
    "resolution": 66,
    "fogRange": 68,
}

# Synthetic foliage definitions for the room.
# Reusing these definitions exercises the same card generators in both the
# standalone geometry probe and the full native scene admission path.
STATIC_FIXTURE_FOLIAGE = [
    {
        "base": "grasspatch",
        "NumParticles": 35,
        "BoxSize": [2.8, 2.8],
        "MinSize": 1.2,
        "MaxSize": 1.5,
        "DarknessMin": 0.4,
        "DarknessMax": 1,
    },
    {
        "base": "grasspatch",
        "NumParticles": 50,
        "RadiusFadeMin": 2,
        "RadiusFadeMax": 8,
        "MinSize": 1,
        "MaxSize": 3,
        "YOffset": 0.2,
    },
    {
        "base": "leafpatch",
        "NumParticles": 55,
        "Seed": 321651321,
        "Radius": 4,
        "Height": 4,
        "HeightScale": 1,
        "MinSize": 1.7,
        "MaxSize": 2,
        "DarknessMin": 0.4,
        "DarknessMax": 1,
        "Offset": [1, 2, 3],
    },
    {
        "base": "leafpatch",
        "NumParticles": 50,
        "Seed": 651684651,
        "Radius": 1.3,
        "Height": 13,
        "HeightScale": 1.6,
        "ConeHeight": 8,
        "MinSize": 1.2,
        "MaxSize": 1.4,
    },
    {
        "base": "leafpatch",
        "NumParticles": 50,
        "Seed": 937377218,
        "Vine": [2, 0],
        "MinSize": 2,
        "MaxSize": 2.5,
        "VineLength": [2, 4],
        "VineSpread": 0.6,
    },
    {
        "base": "leafpatch",
        "NumParticles": 13,
        "Seed": 328552794,
        "BoxSize": [4, 5, 6],
        "MinSize": 1,
        "MaxSize": 2,
    },
]

# Synthetic water patch for the room.
STATIC_FIXTURE_WATER_DATA = {
    "cell": 32,
    "height": -4,
    "offset": [16, 16],
    "cells": [[0, 0, 0], [1, 0, 1]],
    "patches": [
        {
            "positions": [[0, -4, 0], [1, -4, 0], [0, -4, 1]],
            "uvs": [[0, 0], [1, 0], [0, 1]],
            "indices": [0, 1, 2],
        }
    ],
}


def sub_family_of(key: str) -> str:
    """Extract the sub-family prefix from a shader key (`<family>/<sub-family>-...`)."""
    rest = key.split("/", 1)[1] if "/" in key else key
    return rest.split("-", 1)[0]


def load_shader_manifests(repo_root: Path) -> dict[str, list[str]]:
    """Load and validate `rust/bfe-render/shaders/*/manifest.json` on disk."""
    shaders_dir = repo_root / "rust" / "bfe-render" / "shaders"
    disk_families: dict[str, list[str]] = {}
    seen_keys: set[str] = set()
    for entry in sorted(shaders_dir.iterdir(), key=lambda p: p.name):
        if not entry.is_dir():
            continue
        manifest_file = entry / "manifest.json"
        if not manifest_file.is_file():
            continue
        manifest = json.loads(manifest_file.read_text(encoding="utf-8"))
        if manifest.get("version") != 1 or not isinstance(manifest.get("programs"), list):
            raise RuntimeError(f"invalid shader family manifest: {manifest_file}")
        keys: list[str] = []
        for prog in manifest["programs"]:
            key = prog.get("key")
            if not isinstance(key, str) or not key.startswith(f"{entry.name}/") or key in seen_keys:
                raise RuntimeError(f"invalid or duplicate shader key in {manifest_file}: {key}")
            seen_keys.add(key)
            keys.append(key)
        disk_families[entry.name] = keys
    return disk_families


def encode_png_rgba(width: int, height: int, rgba_bytes: bytes, flip_vertical: bool = False) -> bytes:
    """Encode raw 8-bit RGBA pixels into a standard PNG image using stdlib zlib.

    OpenGL `glReadPixels` returns rows starting from the bottom-left corner,
    so `flip_vertical=True` converts framebuffer readbacks into top-down order.
    """
    stride = width * 4
    if len(rgba_bytes) != stride * height:
        raise ValueError(f"expected {stride * height} RGBA bytes, got {len(rgba_bytes)}")

    raw_rows = bytearray()
    for row_index in range(height):
        src_row = (height - 1 - row_index) if flip_vertical else row_index
        start = src_row * stride
        # Filter type 0 (None) prefixes each scanline.
        raw_rows.append(0)
        raw_rows.extend(rgba_bytes[start : start + stride])

    def chunk(tag: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(tag + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw_rows), level=6)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def verify_png_file(path: Path, expected_width: int, expected_height: int) -> dict:
    """Parse a PNG file header and verify that its dimensions match expectations."""
    data = path.read_bytes()
    if len(data) < 33 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError(f"{path}: invalid PNG signature")
    ihdr_len = struct.unpack(">I", data[8:12])[0]
    ihdr_tag = data[12:16]
    if ihdr_tag != b"IHDR" or ihdr_len != 13:
        raise RuntimeError(f"{path}: invalid IHDR chunk")
    width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", data[16:29])
    if (width, height) != (expected_width, expected_height):
        raise RuntimeError(
            f"{path}: PNG size {width}x{height} does not match expected {expected_width}x{expected_height}"
        )
    if (bit_depth, color_type) != (8, 6):
        raise RuntimeError(f"{path}: expected 8-bit RGBA PNG, got depth={bit_depth} color_type={color_type}")
    return {
        "bytes": len(data),
        "width": width,
        "height": height,
        "sha256": hashlib.sha256(data).hexdigest(),
    }


def make_checker_png(width: int, height: int, color_a: tuple[int, int, int, int], color_b: tuple[int, int, int, int]) -> bytes:
    """Build a small procedural RGBA PNG texture so drawn triangles have visible contrast."""
    pixels = bytearray()
    for y in range(height):
        for x in range(width):
            cell = ((x // 2) + (y // 2)) & 1
            pixels.extend(color_a if cell == 0 else color_b)
    return encode_png_rgba(width, height, bytes(pixels), flip_vertical=False)


def analyze_rgba(width: int, height: int, rgba_bytes: bytes) -> dict:
    """Measure pixel coverage and color diversity in a rendered RGBA8 framebuffer.

    Scene::draw_selected clears the target to `[0.04, 0.06, 0.09, 1.0]`, which
    quantizes to approximately `(10, 15, 23, 255)`. Any pixel whose RGB differs
    from that clear color by more than 3 counts is counted as drawn foreground.
    """
    total_pixels = width * height
    if len(rgba_bytes) != total_pixels * 4:
        raise RuntimeError(f"RGBA buffer length {len(rgba_bytes)} != {total_pixels * 4}")

    clear_r, clear_g, clear_b = 10, 15, 23
    non_clear = 0
    unique_colors = set()
    for offset in range(0, len(rgba_bytes), 4):
        r, g, b, a = rgba_bytes[offset : offset + 4]
        unique_colors.add((r, g, b, a))
        if abs(r - clear_r) > 3 or abs(g - clear_g) > 3 or abs(b - clear_b) > 3:
            non_clear += 1

    return {
        "pixels": total_pixels,
        "nonClearPixels": non_clear,
        "nonClearRatio": round(non_clear / max(1, total_pixels), 4),
        "uniqueColors": len(unique_colors),
    }


def perspective_webgl(fov_deg: float, aspect: float, near: float, far: float) -> list[float]:
    """Build a column-major OpenGL perspective projection matrix (depth -1..1), as rust/three makes it."""
    top = near * math.tan(math.radians(fov_deg) * 0.5)
    bottom = -top
    right = top * aspect
    left = -right
    x = 2.0 * near / (right - left)
    y = 2.0 * near / (top - bottom)
    a = (right + left) / (right - left)
    b = (top + bottom) / (top - bottom)
    c = -(far + near) / (far - near)
    d = -2.0 * far * near / (far - near)
    return [
        x, 0.0, 0.0, 0.0,
        0.0, y, 0.0, 0.0,
        a, b, c, -1.0,
        0.0, 0.0, d, 0.0,
    ]


def build_frame_bank(width: int, height: int, eye: list[float]) -> list[float]:
    """Construct the 200-float BfeFrame uniform bank looking along -Z from `eye`."""
    values = [0.0] * FRAME_FLOATS
    proj = perspective_webgl(60.0, width / height, 0.3, 20000.0)
    # Identity rotation view matrix translated by -eye.
    view = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        -eye[0], -eye[1], -eye[2], 1.0,
    ]

    def put(name: str, data: list[float]) -> None:
        at = FRAME_OFFSETS[name]
        values[at : at + len(data)] = data

    put("projectionMatrix", proj)
    put("viewMatrix", view)
    put("cameraPosition", eye)
    put("time", [0.25])
    put("sunDirection", [0.4, 0.8, 0.4])
    put("bump", [1.0])
    put("sunColor", [0.7, 0.7, 0.7])
    put("shadowStrength", [0.0])
    put("ambient", [0.6, 0.6, 0.6])
    put("aaSamples", [1.0])
    put("ambientTop", [0.6, 0.6, 0.6])
    put("terrainShade", [1.0])
    put("ambientBottom", [0.35, 0.35, 0.35])
    put("farAaSamples", [1.0])
    put("characterAmbient", [0.6, 0.6, 0.6])
    put("fogColor", [0.08, 0.12, 0.18])
    put("fade", [0.0, 20000.0])
    put("resolution", [float(width), float(height)])
    put("fogRange", [19999.0, 20000.0])
    return values


def pack_f32(values: list[float]) -> bytes:
    return struct.pack(f"<{len(values)}f", *values)


def pack_u32(values: list[int]) -> bytes:
    return struct.pack(f"<{len(values)}I", *values)


def write_synthetic_content(root: Path) -> None:
    """Populate `root` with a minimal synthetic content tree for map `room`.

    The foliage classes and water surface reuse the public synthetic fixtures
    so no game assets are needed.
    """
    map_dir = root / "maps" / "room"
    common_dir = root / "common"
    side_dir = root / "sides" / "rep"
    actors_dir = side_dir / "actors"
    for directory in (map_dir, common_dir, side_dir, actors_dir):
        directory.mkdir(parents=True, exist_ok=True)

    # Distinct procedural RGBA textures for world, sky, prop, foliage, and water.
    (map_dir / "wall.png").write_bytes(make_checker_png(8, 8, (220, 140, 70, 255), (120, 70, 35, 255)))
    (map_dir / "sky.png").write_bytes(make_checker_png(8, 8, (70, 145, 235, 255), (180, 215, 250, 255)))
    (map_dir / "prop.png").write_bytes(make_checker_png(8, 8, (235, 85, 65, 255), (245, 195, 65, 255)))
    (map_dir / "grass.png").write_bytes(make_checker_png(8, 8, (65, 190, 80, 255), (40, 135, 55, 255)))
    (map_dir / "leaf.png").write_bytes(make_checker_png(8, 8, (95, 210, 95, 255), (50, 155, 60, 255)))
    (map_dir / "water.png").write_bytes(make_checker_png(8, 8, (45, 130, 215, 220), (85, 175, 240, 220)))
    (map_dir / "foam.png").write_bytes(make_checker_png(8, 8, (235, 245, 255, 255), (170, 205, 235, 255)))

    # World geometry buffer:
    # - Mesh 0 (vertices 0..4, indices 0..6): near lit quad at z = -12 spanning [-10..10, -4..8].
    # - Mesh 1 (vertices 4..8, indices 6..12): sky backdrop quad at z = -50 spanning [-80..80, -60..60].
    # Each vertex has 8 floats: position (3), normal (3), uv (2).
    world_vertices = [
        # Near world quad (4 vertices)
        -10.0, -4.0, -12.0, 0.0, 0.0, 1.0, 0.0, 0.0,
         10.0, -4.0, -12.0, 0.0, 0.0, 1.0, 1.0, 0.0,
         10.0,  8.0, -12.0, 0.0, 0.0, 1.0, 1.0, 1.0,
        -10.0,  8.0, -12.0, 0.0, 0.0, 1.0, 0.0, 1.0,
        # Sky quad (4 vertices; indices are local to the slice per Geometry::world)
        -80.0, -60.0, -50.0, 0.0, 0.0, 1.0, 0.0, 0.0,
         80.0, -60.0, -50.0, 0.0, 0.0, 1.0, 1.0, 0.0,
         80.0,  60.0, -50.0, 0.0, 0.0, 1.0, 1.0, 1.0,
        -80.0,  60.0, -50.0, 0.0, 0.0, 1.0, 0.0, 1.0,
    ]
    world_indices = [
        0, 1, 2, 0, 2, 3,
        0, 1, 2, 0, 2, 3,
    ]
    (map_dir / "geom.bin").write_bytes(pack_f32(world_vertices))
    (map_dir / "index.bin").write_bytes(pack_u32(world_indices))

    # Collision geometry: one ground triangle below the camera so BVH and
    # TriangleGrid construction succeed cleanly.
    coll_pos = [-16.0, -4.0, -16.0, 16.0, -4.0, -16.0, 0.0, -4.0, 16.0]
    coll_idx = [0, 1, 2]
    (map_dir / "collision.bin").write_bytes(pack_f32(coll_pos))
    (map_dir / "collision_index.bin").write_bytes(pack_u32(coll_idx))
    (map_dir / "collision_poly.bin").write_bytes(pack_u32([0]))
    (map_dir / "terrain_collision.bin").write_bytes(pack_f32(coll_pos))
    (map_dir / "terrain_collision_index.bin").write_bytes(pack_u32(coll_idx))

    # Placed prop model: a large lit quad centered around the origin and placed
    # at (0, 2, -5) directly in front of the inspection camera.
    prop_vertices = [
        -3.5, -3.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
         3.5, -3.5, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0,
         3.5,  3.5, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0,
        -3.5,  3.5, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0,
    ]
    prop_indices = [0, 1, 2, 0, 2, 3]
    (map_dir / "props.bin").write_bytes(pack_f32(prop_vertices))
    (map_dir / "props_index.bin").write_bytes(pack_u32(prop_indices))
    props_json = {
        "models": {
            "banner_panel": {
                "bones": [
                    {
                        "name": "root",
                        "parent": -1,
                        "local": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
                    }
                ],
                "parts": [
                    {
                        "texture": "prop",
                        "flags": 1,
                        "bone": "root",
                        "vertexOffset": 0,
                        "vertexCount": 4,
                        "indexOffset": 0,
                        "indexCount": 6,
                    }
                ],
            }
        },
        "instances": [
            {
                "base": "prop",
                "model": "banner_panel",
                "matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 2, -5, 1],
            }
        ],
    }
    (map_dir / "props.json").write_text(json.dumps(props_json), encoding="utf-8")

    # Foliage classes reuse the first grasspatch and first leafpatch from
    # with Texture/NumParts metadata attached.
    grass_def = dict(STATIC_FIXTURE_FOLIAGE[0], Texture="grass", NumParts=1, Alpha=1.0)
    leaf_def = dict(STATIC_FIXTURE_FOLIAGE[2], Texture="leaf", NumParts=1, Alpha=1.0)

    # Water block reuses STATIC_FIXTURE_WATER_DATA with a broad surface patch
    # visible from the default inspection camera.
    water_block = {
        "cell": STATIC_FIXTURE_WATER_DATA["cell"],
        "grid": 2,
        "scale": 1.0,
        "height": -1.5,
        # Cell (i, j) spans x i*cell - offset[0] and z j*cell - offset[1]: the two cells cover the patch in front
        # of the camera, where the water's visibility test looks for them.
        "offset": [32.0, 32.0],
        "cells": STATIC_FIXTURE_WATER_DATA["cells"],
        "patches": [
            {
                "positions": [
                    [-12.0, -1.5, -2.0],
                    [12.0, -1.5, -2.0],
                    [12.0, -1.5, -18.0],
                    [-12.0, -1.5, -18.0],
                ],
                "uvs": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                "indices": [0, 1, 2, 0, 2, 3],
            }
        ],
        "look": {
            "MainTexture": ["water"],
            "FoamTexture": ["foam"],
            "PatchDivisions": [3, 7],
            "Tile": [2.0, 2.0],
            "Velocity": [0.05, 0.05],
            "RefractionColor": [70, 150, 230, 235],
            "WindDirection": [1.0, 0.0],
            "WindSpeed": [4.0],
        },
    }

    map_json = {
        "mission": {"name": "room", "era": "cw", "sides": ["rep"]},
        "lighting": {"sunDirection": [0.2, -0.9, 0.3]},
        "distance": {"farScene": [50.0, 3000.0]},
        "textures": {
            "wall": "wall.png",
            "sky": "sky.png",
            "prop": "prop.png",
            "grass": "grass.png",
            "leaf": "leaf.png",
            "water": "water.png",
            "foam": "foam.png",
        },
        "meshes": [
            {
                "texture": "wall",
                "vertexOffset": 0,
                "vertexCount": 4,
                "indexOffset": 0,
                "indexCount": 6,
                "stride": 8,
                "attributes": ["position", "normal", "uv"],
                "flags": 1,
            },
            {
                "texture": "sky",
                "sky": True,
                "skyLayer": 0,
                "vertexOffset": 128,
                "vertexCount": 4,
                "indexOffset": 24,
                "indexCount": 6,
                "stride": 8,
                "attributes": ["position", "normal", "uv"],
                "flags": 0,
            },
        ],
        "foliage": {
            "classes": {
                "grass_fixture": grass_def,
                "leaf_fixture": leaf_def,
            },
            "instances": [
                {
                    "class": "grass_fixture",
                    "matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1.5, -5.0, 1],
                    "tint": [0.85, 0.95, 0.85],
                    "terrain": False,
                },
                {
                    "class": "leaf_fixture",
                    "matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, -1.0, 0.0, -8.0, 1],
                    "tint": [0.8, 0.95, 0.8],
                    "terrain": False,
                },
            ],
        },
        "water": water_block,
    }
    (map_dir / "map.json").write_text(json.dumps(map_json), encoding="utf-8")

    # Shared common and side definitions required by bfe_content::battle::Battle::load.
    (common_dir / "anims.json").write_text(
        json.dumps({"fps": 30, "bones": ["root"], "clips": {}}),
        encoding="utf-8",
    )
    (common_dir / "anims.bin").write_bytes(b"")
    (common_dir / "common.json").write_text("{}", encoding="utf-8")
    (common_dir / "effects.json").write_text("{}", encoding="utf-8")
    (common_dir / "fxmodels.bin").write_bytes(b"")
    (common_dir / "fxmodels_index.bin").write_bytes(b"")

    (side_dir / "units.json").write_text(
        json.dumps(
            {
                "units": {
                    "rep_inf_jet_trooper": {
                        "base": "soldier",
                        "model": "trooper",
                    },
                    "rep_inf_clone_trooper": {
                        "base": "soldier",
                        "model": "trooper",
                    },
                }
            }
        ),
        encoding="utf-8",
    )
    (side_dir / "weapons.json").write_text(
        json.dumps({"models": {}, "firePoints": {}}),
        encoding="utf-8",
    )
    (side_dir / "weapons.bin").write_bytes(b"")
    (side_dir / "weapons_index.bin").write_bytes(b"")
    (actors_dir / "trooper.json").write_text(
        json.dumps(
            {
                "bones": [
                    {
                        "name": "root",
                        "parent": -1,
                        "local": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
                    }
                ],
                "parts": [],
            }
        ),
        encoding="utf-8",
    )
    (actors_dir / "trooper.bin").write_bytes(b"")
    (actors_dir / "trooper_index.bin").write_bytes(b"")


def driver_messages(variant_results: list[dict]) -> dict:
    """What the driver's compiler and linker said about the programs they accepted: how many
    programs drew a message, and every distinct message with its numbers taken out (lines,
    columns, counts), most frequent first. A driver that warns is one step from a driver that
    refuses: a message about any program fails the smoke (run_render_smoke)."""
    import re
    from collections import Counter

    distinct: Counter[str] = Counter()
    programs = 0
    for variant in variant_results:
        log = variant.get("driverLog") or []
        programs += bool(log)
        for line in "\n".join(log).splitlines():
            if line.strip():
                distinct[re.sub(r"\d+", "N", line.strip())] += 1
    return {"programsWithDriverMessages": programs,
            "driverMessages": [{"count": count, "message": message} for message, count in distinct.most_common(40)]}


# The developer switch that makes the renderer behave as if the driver had refused a feature
# (rust/bfe-render/src/driver.rs), and what it can withhold: each alone, and all together.
DRIVER_SWITCH = "BFE_DEV_DRIVER_WITHOUT"
# multi-draw: render-smoke draws each range by its own call either way, so its pictures cannot
# differ; the case holds the switch's name to the client's list.
# shared-context likewise runs on the window context in this tool.
DRIVER_NAMES = ["half-float", "half-float-msaa", "texture-storage", "texture-units", "multi-draw", "shared-context"]
DRIVER_CASES = DRIVER_NAMES + ["all"]


def driver_limits_row(events: list[dict], case: str) -> dict:
    """The smoke's report of the driver's limits: every target and image a Battlefront II battle
    asks for was made and is what the limits say, with exactly `case` withheld ("": nothing)."""
    row = next((e for e in events if e.get("stage") == "driver-limits"), None)
    if row is None:
        raise RuntimeError("render-smoke did not report the driver's limits")
    wanted = DRIVER_NAMES if case == "all" else [case] if case else []
    if row.get("without") != wanted:
        raise RuntimeError(f"the developer switch \"{case}\" withheld {row.get('without')}, not {wanted}")
    if not row.get("ok"):
        raise RuntimeError(f"without {case or 'nothing'}, the driver's limits did not give what a battle asks for: "
                           f"{json.dumps(row)}")
    return row


def run_driver_cases(
    render_smoke_bin: Path,
    content_dir: Path,
    work_dir: Path,
    width: int,
    height: int,
    backend: str,
    env: dict[str, str],
    records: list[dict],
    base_digests: dict[str, str],
) -> None:
    """The scene once more under each developer switch: as if the driver drew into no half-float
    image, took no multisampled half-float buffer, had no texture storage call, took no more than
    16 textures in a fragment shader, had no multi-draw call, and all of these at once. Each run
    has to make every target a battle asks for (the missing thing is stepped around, never an
    error) and draw the six families' pictures as the full driver does, pixel for pixel. The
    catalog is not compiled again: the main run already holds every program to 16 textures."""
    t0 = time.monotonic()
    from concurrent.futures import ThreadPoolExecutor

    def one(case: str):
        out = work_dir / f"driver-{case}.jsonl"
        proc = subprocess.run(
            [str(render_smoke_bin), "--scene-only", "--content", str(content_dir), "--map", "room",
             "--frame-json", str(work_dir / "frame.json"), "--width", str(width), "--height", str(height),
             "--backend", backend, "--output", str(out),
             *(["--context", env["BFE_SMOKE_CONTEXT"]] if env.get("BFE_SMOKE_CONTEXT") else [])],
            env={**env, DRIVER_SWITCH: case}, text=True, encoding="utf-8", errors="replace", capture_output=True)
        return case, proc, out

    with ThreadPoolExecutor(max_workers=min(len(DRIVER_CASES), os.cpu_count() or 2)) as pool:
        done = list(pool.map(one, DRIVER_CASES))
    for case, proc, out in done:
        if proc.returncode != 0:
            raise RuntimeError(f"render-smoke without {case} failed (exit {proc.returncode}):\n"
                               f"stderr: {proc.stderr.strip()[-2000:]}")
        events = [json.loads(line) for line in out.read_text(encoding="utf-8").splitlines() if line.strip()]
        row = driver_limits_row(events, case)
        digests = {e["family"]: e["digest"] for e in events if e.get("stage") == "family-draw"}
        if digests != base_digests:
            changed = sorted(family for family in base_digests if digests.get(family) != base_digests[family])
            raise RuntimeError(f"without {case}, these families draw another picture: {changed}")
        records.append({
            "step": "driver-case",
            "ok": True,
            "without": case,
            "limits": row["line"],
            "targets": [{"asked": t["asked"], "given": t["given"]} for t in row["targets"]],
            "temporalUpscaler": row["temporalUpscaler"],
            "imagesStored": row["imagesStored"],
            "levelsGivenAlone": row["levelsGivenAlone"],
            "samePictures": len(digests),
        })
    records.append({"step": "driver-cases", "ok": True, "cases": len(done),
                    "elapsedMs": round((time.monotonic() - t0) * 1000.0, 1)})


def run_render_smoke(
    repo_root: Path,
    render_smoke_bin: Path,
    content_dir: Path,
    work_dir: Path,
    width: int,
    height: int,
    backend: str,
    env: dict[str, str],
    stream_lines: list[str],
    records: list[dict],
) -> dict[str, str]:
    """Run `render-smoke` to compile/link all 1,948 variants and draw all 6 families. Returns
    each family's picture digest, for the runs under the developer switch to be held to."""
    t0 = time.monotonic()
    shader_manifests = load_shader_manifests(repo_root)

    # Verify the shader manifest catalog against EXPECTED_FAMILY_COUNTS and EXPECTED_SUB_FAMILIES.
    manifest_total = sum(len(keys) for keys in shader_manifests.values())
    if manifest_total != EXPECTED_TOTAL_VARIANTS:
        raise RuntimeError(
            f"Shader manifest total {manifest_total} != expected {EXPECTED_TOTAL_VARIANTS}"
        )

    frame_json = work_dir / "frame.json"
    frame_payload = {
        "size": [width, height],
        "values": build_frame_bank(width, height, [0.0, 2.0, 3.0]),
        "foliageRandom": None,
    }
    frame_json.write_text(json.dumps(frame_payload), encoding="utf-8")

    smoke_jsonl = work_dir / "render-smoke-events.jsonl"
    families_png = work_dir / "render-smoke-families.png"
    families_dir = work_dir / "families"

    proc = subprocess.run(
        [
            str(render_smoke_bin),
            "--content",
            str(content_dir),
            "--map",
            "room",
            "--frame-json",
            str(frame_json),
            "--width",
            str(width),
            "--height",
            str(height),
            "--backend",
            backend,
            "--output",
            str(smoke_jsonl),
            "--png",
            str(families_png),
            "--png-dir",
            str(families_dir),
            # BFE_SMOKE_CONTEXT=es|desktop: that kind of context alone (a driver compiles a
            # shader with a different compiler for each).
            *(["--context", env["BFE_SMOKE_CONTEXT"]] if env.get("BFE_SMOKE_CONTEXT") else []),
        ],
        env=env,
        text=True,
        encoding="utf-8",
        errors="replace",
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"render-smoke failed (exit {proc.returncode}):\nstderr: {proc.stderr.strip()}"
        )

    raw_lines = [
        line.strip()
        for line in smoke_jsonl.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    if not raw_lines:
        raise RuntimeError("render-smoke wrote an empty JSONL file")
    stream_lines.extend(raw_lines)

    events = [json.loads(line) for line in raw_lines]
    variant_starts = [e for e in events if e.get("stage") == "variant-start"]
    variant_results = [e for e in events if e.get("stage") == "variant-result"]
    family_results = [e for e in events if e.get("stage") == "family-result"]
    family_draws = [e for e in events if e.get("stage") == "family-draw"]
    final_report = next((e for e in reversed(events) if "runs" in e), None)
    if final_report is None or not final_report.get("runs"):
        raise RuntimeError("render-smoke did not emit a final `runs` summary record")

    run_summary = final_report["runs"][0]
    if not run_summary.get("ok"):
        raise RuntimeError(f"render-smoke run reported failure: {run_summary}")

    if len(variant_starts) != EXPECTED_TOTAL_VARIANTS or len(variant_results) != EXPECTED_TOTAL_VARIANTS:
        raise RuntimeError(
            f"expected {EXPECTED_TOTAL_VARIANTS} variant-start/result records, "
            f"got {len(variant_starts)} / {len(variant_results)}"
        )

    rejected = [v for v in variant_results if not v.get("accepted") or v.get("cached") or v.get("shaders") != 2 or v.get("links") != 1]
    if rejected:
        raise RuntimeError(f"render-smoke had rejected or cached variants: {rejected[:5]}")

    # Compare the shader manifests with the native counts for each family and subfamily.
    native_by_family = {f["family"]: f for f in family_results}
    comparison_summary: dict[str, dict] = {}
    print("=== Shader Manifest Cross-Check (manifest.json vs native render-smoke) ===")
    for family in EXPECTED_FAMILY_ORDER:
        if family not in shader_manifests or family not in native_by_family:
            raise RuntimeError(f"missing shader family '{family}' in cross-check")
        e_keys = shader_manifests[family]
        n_entry = native_by_family[family]
        n_keys = [v["key"] for v in n_entry["variants"]]
        expected_count = EXPECTED_FAMILY_COUNTS[family]
        if len(e_keys) != expected_count or len(n_keys) != expected_count or e_keys != n_keys:
            raise RuntimeError(
                f"family '{family}' mismatch: manifest={len(e_keys)}, native={len(n_keys)}, expected={expected_count}"
            )

        e_subs: dict[str, int] = {}
        for key in e_keys:
            sub = sub_family_of(key)
            e_subs[sub] = e_subs.get(sub, 0) + 1
        n_subs = dict(n_entry.get("subFamilies", {}))
        expected_subs = EXPECTED_SUB_FAMILIES[family]
        if e_subs != expected_subs or n_subs != expected_subs:
            raise RuntimeError(
                f"sub-family mismatch in '{family}': manifest={e_subs}, native={n_subs}, expected={expected_subs}"
            )

        subs_formatted = ", ".join(f"{k}:{v}" for k, v in sorted(n_subs.items()))
        print(
            f"  {family:<10} manifest={len(e_keys):>3}  native={len(n_keys):>3}  "
            f"compileMs={n_entry['compileMs']:>7.2f}  subFamilies=[{subs_formatted}]"
        )
        comparison_summary[family] = {
            "manifest": len(e_keys),
            "native": len(n_keys),
            "compileMs": n_entry["compileMs"],
            "subFamilies": n_subs,
        }
    print(
        f"  {'TOTAL':<10} manifest={manifest_total:>3}  native={len(variant_results):>3}  "
        f"compileMs={run_summary['compileMs']:>7.2f}"
    )

    # Verify all 6 representative family draws.
    if len(family_draws) != len(EXPECTED_FAMILY_ORDER):
        raise RuntimeError(f"expected {len(EXPECTED_FAMILY_ORDER)} family-draw records, got {len(family_draws)}")
    draws_by_family = {d["family"]: d for d in family_draws}
    for family in EXPECTED_FAMILY_ORDER:
        draw = draws_by_family.get(family)
        if not draw or not draw.get("ok"):
            raise RuntimeError(f"family draw failed for '{family}': {draw}")
        if draw.get("nonClearPixels", 0) <= 0 or draw.get("uniqueColors", 0) < 2:
            raise RuntimeError(f"family '{family}' produced blank output: {draw}")
        if draw.get("glError", 0) != 0 or draw.get("fault") is not None:
            raise RuntimeError(f"family '{family}' reported GL error or renderer fault: {draw}")
        family_png = families_dir / f"family-{family}.png"
        verify_png_file(family_png, width, height)

    sheet_meta = verify_png_file(families_png, width * 2, height * 3)
    # What the driver draws into and takes, and that it gave every target a battle asks for.
    limits = driver_limits_row(events, "")
    records.append({
        "step": "driver-limits",
        "ok": True,
        "limits": limits["line"],
        "targets": [{"asked": t["asked"], "given": t["given"]} for t in limits["targets"]],
        "temporalUpscaler": limits["temporalUpscaler"],
        "imagesStored": limits["imagesStored"],
        "levelsGivenAlone": limits["levelsGivenAlone"],
    })
    # A unit body shows its own game's white light (and the 2004 game's program stays black under
    # the 2005 game's, the mistake that drew the 2005 droidekas black).
    unit_light = next((e for e in events if e.get("stage") == "unit-light"), None)
    if unit_light is None:
        raise RuntimeError("render-smoke did not draw the unit bodies under each game's white light")
    if not unit_light.get("ok"):
        raise RuntimeError(f"a unit body does not show its game's white light: {json.dumps(unit_light)}")
    records.append({"step": "unit-light", "ok": True, "cases": unit_light["cases"]})
    # The compiler and the linker of the software driver have nothing to say about any program:
    # what one driver warns of (a global read before main sets it, say) another refuses.
    said = driver_messages(variant_results)
    if said["programsWithDriverMessages"]:
        shown = "; ".join(f"{entry['count']}x {entry['message']}" for entry in said["driverMessages"][:5])
        raise RuntimeError(f"the driver has messages about {said['programsWithDriverMessages']} programs it accepted: {shown}")
    records.append(
        {
            "step": "manifest-crosscheck",
            "ok": True,
            "totalVariants": EXPECTED_TOTAL_VARIANTS,
            "families": comparison_summary,
        }
    )
    records.append(
        {
            "step": "render-smoke",
            "ok": True,
            **driver_messages(variant_results),
            "renderer": run_summary["renderer"],
            "vendor": run_summary["vendor"],
            "version": run_summary["version"],
            "totalVariants": run_summary["totalVariants"],
            "acceptedVariants": run_summary["acceptedVariants"],
            "compiledShaders": run_summary["compiledShaders"],
            "linkedPrograms": run_summary["linkedPrograms"],
            "familiesDrawn": run_summary["familiesDrawn"],
            "compileMs": run_summary["compileMs"],
            "drawMs": run_summary["drawMs"],
            "familyDraws": [
                {
                    "family": d["family"],
                    "ms": d["ms"],
                    "draws": d["draws"],
                    "nonClearPixels": d["nonClearPixels"],
                    "uniqueColors": d["uniqueColors"],
                    "digest": d["digest"],
                }
                for d in family_draws
            ],
            "contactSheetPng": sheet_meta,
            "elapsedMs": round((time.monotonic() - t0) * 1000.0, 1),
        }
    )
    return {d["family"]: d["digest"] for d in family_draws}


def unit_battles(library: Path) -> list[tuple[str, str]]:
    """Every battle a prepared game library holds, as (battle, side): each 2004 map once for each
    war its missions field (both teams are in the field whichever side the eye is on), and each
    Battlefront II mission the library plays."""
    battles: list[tuple[str, str]] = []
    for map_json in sorted((library / "maps").glob("*/map.json")):
        missions = json.loads(map_json.read_text(encoding="utf-8")).get("missions", {})
        sides = {
            str(entry[0]).split("_", 1)[0]
            for mission in missions.values()
            for team in mission.get("mission", {}).get("teams", {}).values()
            for entry in team.get("classes", [])
        }
        if sides & {"rep", "cis"}:
            battles.append((map_json.parent.name, "rep"))
        if sides & {"all", "imp"}:
            battles.append((map_json.parent.name, "all"))
    listed = library / "swbf2" / ".content" / "missions.json"
    if listed.is_file():
        for mission in json.loads(listed.read_text(encoding="utf-8")).get("missions", []):
            if mission.get("plays"):
                battles.append((mission["id"], ""))
    return battles


def run_unit_parade(
    client_bin: Path,
    library: Path,
    battles: list[tuple[str, str]],
    tick: int,
    jobs: int,
    work_dir: Path,
    kept_dir: Path,
    env: dict[str, str],
    records: list[dict],
) -> None:
    """No unit of either game draws black under a white light, on a real game library.

    The client opens each battle without a player (`fixed_battle` with `parade` in BFE_BENCH),
    steps it to `tick`, and draws one living unit of every class in the field (soldiers, walkers,
    vehicles) twice: under its game's plain white light and under no light. A class whose
    picture is the same in both is drawn by a program that reads none of its game's light, or
    without its texture. A shader that will not compile stops a battle at once; a unit that is
    silently black does not, and nothing else looks for it. A black class fails the smoke with
    its white frame kept in `kept_dir`."""
    t0 = time.monotonic()
    from concurrent.futures import ThreadPoolExecutor

    def one(battle: tuple[str, str]):
        name, side = battle
        tag = "".join(c if c.isalnum() else "-" for c in name) + (f"-{side}" if side else "")
        out = work_dir / "parade" / tag
        private = {key: out / folder for key, folder in (
            ("BFE_USER_DATA_DIR", "user"), ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"))}
        for folder in private.values():
            folder.mkdir(parents=True, exist_ok=True)
        query = f"fixed_battle={name}&parade=1&tick={tick}&view={out / 'view.json'}"
        if side:
            query += f"&side={side}"
        try:
            proc = subprocess.run(
                [str(client_bin), "--content-dir", str(library), "--no-audio", "--skip-update-check",
                 "--width", "640", "--height", "360", "--shots-dir", str(out)],
                env={**env, **{key: str(folder) for key, folder in private.items()}, "BFE_BENCH": query,
                     "BFE_MASTER_URL": "http://127.0.0.1:9"},
                text=True, encoding="utf-8", errors="replace", capture_output=True, timeout=1800)
            code, said = proc.returncode, proc.stderr
        except subprocess.TimeoutExpired as late:
            code, said = -1, f"{late.stderr or ''}\nthe client did not finish in 1800 s"
        report = out / "parade.json"
        return tag, name, side, code, said, json.loads(report.read_text(encoding="utf-8")) if report.is_file() else None, out

    with ThreadPoolExecutor(max_workers=max(1, jobs)) as pool:
        done = list(pool.map(one, battles))
    failed, classes = [], {False: set(), True: set()}
    for tag, name, side, code, said, report, out in done:
        if report is None:
            failed.append(f"{name}{' ' + side if side else ''}: no report (exit {code}): {said.strip()[-600:]}")
            continue
        seen = [row["class"] for row in report["classes"]]
        classes[bool(report["swbf2"])].update(seen)
        records.append({"step": "unit-parade-battle", "ok": not report["black"], "battle": name, "side": side,
                        "tick": report["tick"], "classes": len(seen), "black": report["black"],
                        "least": min((row["share"] for row in report["classes"]), default=None)})
        if report["black"] or code != 0:
            kept = kept_dir / tag
            kept.mkdir(parents=True, exist_ok=True)
            for file in [*out.glob("parade*.png"), out / "parade.json"]:
                shutil.copyfile(file, kept / file.name)
            failed.append(f"{name}{' ' + side if side else ''}: " + (
                f"black under the game's white light: {', '.join(report['black'])}" if report["black"]
                else f"exit {code}: {said.strip()[-600:]}"))
    if failed:
        raise RuntimeError(f"unit parade: {len(failed)} of {len(done)} battles failed (frames kept in {kept_dir}): "
                           + " | ".join(failed))
    records.append({"step": "unit-parade", "ok": True, "battles": len(done), "tick": tick,
                    "classes2004": sorted(classes[False]), "classes2005": sorted(classes[True]),
                    "elapsedMs": round((time.monotonic() - t0) * 1000.0, 1)})


def run_strict_shader_checks(
    render_smoke_bin: Path,
    work_dir: Path,
    records: list[dict],
    glslang: str | None,
    require_glslang: bool,
) -> None:
    """Every program's two stages (the catalog's and the few built outside it), as a driver's
    compiler gets them in each form a context can ask for, read the strict way
    (tools/shader_lint.py) and by the reference compiler.

    Software OpenGL compiles what several Windows drivers refuse (a name that is not defined in
    `#if`; a function of ours named as a built-in of desktop GLSL), so compiling under Mesa alone
    proves nothing about them. This step needs no display. The reference compiler is used when it
    is installed, and must be with `--require-glslang` (CI): it compiles each stage as written and
    GLSL ES text once more as desktop GLSL, warnings counted as errors."""
    import shader_lint

    t0 = time.monotonic()
    dump = work_dir / "shaders"
    proc = subprocess.run([str(render_smoke_bin), "--dump-shaders", str(dump)], capture_output=True, text=True,
                          encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(f"render-smoke --dump-shaders failed (exit {proc.returncode}): {proc.stderr.strip()}")
    stages, texts, findings = shader_lint.lint_dump(dump)
    others = sum(1 for path in dump.rglob("other__*") if path.suffix in (".vert", ".frag"))
    if stages - others != 12 * EXPECTED_TOTAL_VARIANTS or others != EXPECTED_OTHER_STAGES:
        raise RuntimeError(f"the shader dump holds {stages - others} catalog stages and {others} others, not two of "
                           f"each of {EXPECTED_TOTAL_VARIANTS} programs in six forms and {EXPECTED_OTHER_STAGES} "
                           "stages of the programs outside the catalog")
    if findings:
        shown = "; ".join(f"{path.relative_to(dump)}:{line}: {message}" for path, line, message, _ in findings[:5])
        raise RuntimeError(f"{len(findings)} shader texts a strict compiler refuses, e.g. {shown}")
    found = glslang or shutil.which("glslangValidator")
    if found is None and require_glslang:
        raise RuntimeError("glslangValidator is not installed (the glslang-tools package)")
    refused = 0
    if found is not None:
        _, complaints = shader_lint.validate_dump(dump, found, jobs=os.cpu_count() or 2)
        if complaints:
            shown = "; ".join(f"{path.relative_to(dump)}: {said}" for path, said, _ in complaints[:5])
            raise RuntimeError(f"the reference compiler refuses {len(complaints)} shader texts, e.g. {shown}")
        refused = len(complaints)
    records.append({
        "step": "strict-shaders",
        "ok": True,
        "stages": stages,
        "otherStages": others,
        "distinctTexts": texts,
        "strictFindings": len(findings),
        "referenceCompiler": found,
        "referenceRefused": refused,
        "elapsedMs": round((time.monotonic() - t0) * 1000.0, 1),
    })


def resolve_binary(explicit: str | None, candidates: list[Path]) -> Path | None:
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise FileNotFoundError(f"specified binary does not exist: {path}")
        return path
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--render-smoke-bin", help="Path to render-smoke executable")
    parser.add_argument(
        "--backend",
        default=os.environ.get("BFE_SMOKE_BACKEND", "llvmpipe"),
        help="Backend tag recorded in JSONL output (default: llvmpipe)",
    )
    parser.add_argument(
        "--hardware-gl",
        action="store_true",
        help="Do not force LIBGL_ALWAYS_SOFTWARE=1 (for hardware GPU comparison runs)",
    )
    parser.add_argument(
        "--output",
        "--report",
        dest="output",
        default=os.environ.get("BFE_SMOKE_OUTPUT", "renderer-smoke-native.jsonl"),
        help="Path to write JSON-lines smoke report",
    )
    parser.add_argument(
        "--png-out",
        "--png",
        dest="png_out",
        default=os.environ.get("BFE_SMOKE_PNG", "renderer-smoke-native.png"),
        help="Path to write rendered PNG artifact",
    )
    parser.add_argument("--width", type=int, default=320, help="Viewport width per component")
    parser.add_argument("--height", type=int, default=180, help="Viewport height per component")
    parser.add_argument("--glslang", default=os.environ.get("BFE_GLSLANG"),
                        help="glslangValidator for the strict shader check (default: the one on PATH)")
    parser.add_argument("--require-glslang", action="store_true",
                        help="Fail when glslangValidator is not installed (CI)")
    parser.add_argument("--shaders-only", action="store_true",
                        help="Run only the strict shader check (needs no display)")
    parser.add_argument("--no-driver-cases", action="store_true",
                        help="Leave out the runs under the developer switch that withholds a driver feature "
                             f"({DRIVER_SWITCH}: {', '.join(DRIVER_CASES)})")
    parser.add_argument("--unit-library",
                        help="A prepared game library (the client's --content-dir): also draw one unit of every "
                             "class in its battles under a white light and under none (no unit draws black)")
    parser.add_argument("--client-bin", help="Path to the bfe-client executable for --unit-library "
                                             "(default: beside render-smoke)")
    parser.add_argument("--unit-battles",
                        help="Comma list of the battles to walk, each MAP or MAP/SIDE for the 2004 game and "
                             "swbf2/MAP:ERA:MODE for Battlefront II (default: every battle of the library)")
    parser.add_argument("--unit-tick", type=int, default=900, help="The tick the units are drawn at (default 900)")
    parser.add_argument("--unit-jobs", type=int, default=1, help="Battles walked at a time (default 1)")
    parser.add_argument("--units-only", action="store_true",
                        help="With --unit-library: walk the battles and nothing else")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    target_dirs = [
        repo_root / "rust" / "target" / "debug",
        repo_root / "rust" / "target" / "release",
    ]
    render_smoke_bin = resolve_binary(args.render_smoke_bin, [d / "render-smoke" for d in target_dirs])
    if not render_smoke_bin:
        raise SystemExit(
            "missing render-smoke binary; build with: "
            "cargo build --manifest-path rust/Cargo.toml -p bfe-client --bin render-smoke"
        )

    # Unoptimized debug builds of bfe-client place SceneDriver (Scene + Bridge)
    # on the main thread stack before entering winit. Raise RLIMIT_STACK to at
    # least 64 MiB so child processes do not overflow the default 8 MiB stack.
    if resource is not None:
        try:
            soft, hard = resource.getrlimit(resource.RLIMIT_STACK)
            wanted = 64 * 1024 * 1024
            if soft != resource.RLIM_INFINITY and soft < wanted:
                target = wanted if hard == resource.RLIM_INFINITY else min(wanted, hard)
                resource.setrlimit(resource.RLIMIT_STACK, (target, hard))
        except (ValueError, OSError):
            pass

    env = dict(os.environ)
    # The main run is of the driver as it is; the switch is set for each of its own runs.
    env.pop(DRIVER_SWITCH, None)
    if not args.hardware_gl:
        env["LIBGL_ALWAYS_SOFTWARE"] = "1"
        env["GALLIUM_DRIVER"] = env.get("GALLIUM_DRIVER", "llvmpipe")

    stream_lines: list[str] = []
    records: list[dict] = []
    output_path = Path(args.output)
    png_path = Path(args.png_out)

    try:
        with tempfile.TemporaryDirectory(prefix="bfe-native-smoke-") as tmp:
            tmp_path = Path(tmp)
            content_dir = tmp_path / "content"
            work_dir = tmp_path / "work"
            work_dir.mkdir(parents=True, exist_ok=True)
            # The strict shader check needs no display and reads its own dump: it runs beside the
            # drawing below (which compiles on software OpenGL), and its record still comes first.
            strict_records: list[dict] = []
            strict_error: list[BaseException] = []
            strict = None
            drawing_error = None
            if not args.units_only:
                def strict_check() -> None:
                    try:
                        run_strict_shader_checks(render_smoke_bin, work_dir, strict_records, args.glslang,
                                                 args.require_glslang)
                    except BaseException as error:  # raised below, after the drawing ends
                        strict_error.append(error)
                strict = threading.Thread(target=strict_check)
                strict.start()
            try:
                if args.unit_library and not args.shaders_only:
                    library = Path(args.unit_library)
                    client_bin = resolve_binary(args.client_bin, [render_smoke_bin.parent / "bfe-client"])
                    if not client_bin:
                        raise RuntimeError("missing bfe-client binary for --unit-library; name it with --client-bin")
                    battles = unit_battles(library)
                    if args.unit_battles:
                        battles = [(name, side) for name, _, side in
                                   (entry.partition("/") if not entry.startswith("swbf2/") else (entry, "", "")
                                    for entry in args.unit_battles.split(",") if entry)]
                    if not battles:
                        raise RuntimeError(f"{library} holds no battle to walk")
                    run_unit_parade(client_bin, library, battles, args.unit_tick, args.unit_jobs, work_dir,
                                    output_path.parent / "unit-parade", env, records)
                if not args.shaders_only and not args.units_only:
                    write_synthetic_content(content_dir)
                    digests = run_render_smoke(
                        repo_root,
                        render_smoke_bin,
                        content_dir,
                        work_dir,
                        args.width,
                        args.height,
                        args.backend,
                        env,
                        stream_lines,
                        records,
                    )
                    if not args.no_driver_cases:
                        run_driver_cases(render_smoke_bin, content_dir, work_dir, args.width, args.height,
                                         args.backend, env, records, digests)
                    png_path.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(work_dir / "render-smoke-families.png", png_path)
            except Exception as error:  # the strict check's failure, when there is one, is told first
                drawing_error = error
            if strict is not None:
                strict.join()
                records[:0] = strict_records
            if strict_error:
                raise strict_error[0]
            if drawing_error is not None:
                raise drawing_error
    except Exception as exc:
        records.append({"step": "error", "ok": False, "error": str(exc)})
        all_lines = stream_lines + [json.dumps(r) for r in records]
        output_path.parent.mkdir(parents=True, exist_ok=True)
        output_path.write_text("\n".join(all_lines) + "\n", encoding="utf-8")
        for record in records:
            print(json.dumps(record), file=sys.stderr)
        return 1

    all_lines = stream_lines + [json.dumps(r) for r in records]
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text("\n".join(all_lines) + "\n", encoding="utf-8")
    for record in records:
        print(json.dumps(record))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
