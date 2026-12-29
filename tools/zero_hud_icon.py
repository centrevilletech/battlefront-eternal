"""Project small, stationary HUD models onto transparent equipment and marker icons."""
import math
import struct

from portable_math import cos, sin
from ucfb import child, chunks, iter_all_archives
from zero_hud_chunks2 import ConfigError, checked_chunks
from zero_model import _inside, model_bounds, model_box, parse_segment, parse_skeleton, pose_part


class _CoverageLimit(ConfigError):
    """The projection would visit too many triangle bounding-box samples."""


def parts(data, fields, budget):
    bounds = next(((b, e) for tag, b, e in fields if tag == b"INFO"), None)
    if bounds is None:
        return []
    if bounds[1] - bounds[0] < 28:
        raise ConfigError("short icon bounds")
    box = model_box(data, *bounds)
    output = []
    for tag, start, end in fields:
        if tag != b"segm":
            continue
        if len(output) >= 64:
            raise ConfigError("too many icon parts")
        for prop, b, e in checked_chunks(data, start, end, budget):
            if prop in (b"IBUF", b"VBUF"):
                if e - b < 4:
                    raise ConfigError("short icon buffer")
                count = struct.unpack_from("<I", data, b)[0]
                if prop == b"IBUF":
                    if count > 32768 or e - b - 4 < 2 * count:
                        raise ConfigError("oversized icon index buffer")
                else:
                    if e - b < 12:
                        raise ConfigError("short icon vertex header")
                    stride = struct.unpack_from("<I", data, b + 4)[0]
                    if count > 8192 or not 8 <= stride <= 256 or e - b - 12 < count * stride:
                        raise ConfigError("oversized icon vertex buffer")
        part = parse_segment(data, start, end, box)
        if part:
            output.append(part)
    return output


def hard_skin(part):
    return part.get("skin") and part.get("bmap") and not part.get("softSkin")


def pose_weapon(data, body, end, name, model):
    """Place hard-skinned equipment in model space before projecting its picture and bounds.

    Soft skins already use model space. Some hard skins do too, so use the placed
    box from INFO to require evidence that the bone transforms improve the fit.
    """
    hard = [p for p in model if hard_skin(p)]
    if not hard:
        return False
    box = model_bounds(data, body, end, swbf2=True).get("box")
    if not box:
        return False
    # Skeletons belong to the model's package, including in nested archives.
    section = max(((a, z) for a, z in iter_all_archives(data) if a <= body and end <= z), default=None)
    if section is None:
        return False
    key = name.encode("latin1") + b"\0"
    for tag, start, stop in chunks(data, *section):
        if tag != b"skel":
            continue
        info = child(data, start, stop, b"INFO")
        if not info or info[1] - info[0] < len(key) + 2:
            continue
        if data[info[0]:info[0] + len(key)].lower() != key:
            continue
        count = struct.unpack_from("<H", data, info[0] + len(key))[0]
        if not 1 <= count <= 256:
            return False
        rig = parse_skeleton(data, start, stop)
        if not rig:
            return False
        changed = False
        for part in hard:
            trial = dict(part)
            pose_part(trial, rig)
            if _inside(trial["positions"], box) > _inside(part["positions"], box):
                part.update(trial)
                changed = True
        return changed
    return False


def extent(parts, rotation=None):
    """The model's extent on the two axes its icon shows, as [left, bottom, right, top] in model
    units (the icon's vertical axis points up), matching raster() or raster_oriented()."""
    if rotation is None:
        points = [p for part in parts for p in part["positions"]]
    else:
        terms = _rotation_terms(rotation)
        points = [_rotate_xyz(p, terms) for part in parts for p in part["positions"]]
    if not points or any(len(p) != 3 or any(not math.isfinite(c) for c in p) for p in points):
        return None
    low = list(map(min, zip(*points)))
    high = list(map(max, zip(*points)))
    if rotation is None:
        spans = [hi - lo for hi, lo in zip(high, low)]
        x, y = sorted(sorted(range(3), key=lambda a: -spans[a])[:2])
    else:
        x, y = 0, 1
    return [low[x], low[y], high[x], high[y]]


def depth(parts, rotation):
    """Where a rotated model's visible centre stands along the axis its icon
    does not show, in model units from its origin: the centre of its
    triangles along that axis, each weighted by the area it covers in the
    picture, so a thin part far along the axis does not pull it. The HUD
    camera projects a model at this depth, so a model whose visible centre
    stands above its origin (and, once turned, away from the camera) is
    drawn nearer the picture's centre than a flat projection puts it. Only
    a rotated model has a shown frame to measure this in."""
    terms = _rotation_terms(rotation)
    total = weighted = 0.
    zs = []
    for part in parts:
        raw = part["positions"]
        if any(len(p) != 3 or any(not math.isfinite(c) for c in p) for p in raw):
            return None
        points = [_rotate_xyz(p, terms) for p in raw]
        zs.extend(p[2] for p in points)
        ids = part.get("indices") or ()
        for a, b, c in zip(ids[::3], ids[1::3], ids[2::3]):
            pa, pb, pc = points[a], points[b], points[c]
            area = abs((pb[0] - pa[0]) * (pc[1] - pa[1]) - (pc[0] - pa[0]) * (pb[1] - pa[1]))
            total += area
            weighted += area * (pa[2] + pb[2] + pc[2]) / 3
    if not zs:
        return None
    if total > 0:
        return weighted / total
    return (min(zs) + max(zs)) / 2


def raster(parts, texture, limit=128):
    """Preserve the visible plane, silhouette, diffuse sample and vertex alpha."""
    points = [p for part in parts for p in part["positions"]]
    if not points:
        return None
    if any(len(p) != 3 or any(not math.isfinite(c) for c in p) for p in points):
        raise ConfigError("invalid icon vertex")
    low = list(map(min, zip(*points)))
    spans = [hi - lo for hi, lo in zip(map(max, zip(*points)), low)]
    axes = sorted(sorted(range(3), key=lambda a: -spans[a])[:2])
    x, y = axes
    if min(spans[x], spans[y]) <= 0:
        return None
    scale = (limit - 2) / max(spans[x], spans[y])
    width, height = [max(2, math.ceil(spans[a] * scale) + 2) for a in axes]
    out = bytearray(4 * width * height)
    remaining = 4 << 20
    for part in parts:
        xy = [(1 + (p[x] - low[x]) * scale, height - 1 - (p[y] - low[y]) * scale) for p in part["positions"]]
        uv = [v if all(math.isfinite(n) for n in v) else (0., 0.) for v in part["uvs"]]
        colors = part.get("colors")
        tex = texture(part["texture"].lower())
        ids = part["indices"]
        for a, b, c in zip(ids[::3], ids[1::3], ids[2::3]):
            (ax, ay), (bx, by), (cx, cy) = xy[a], xy[b], xy[c]
            det = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy)
            if abs(det) < 1e-9:
                continue
            xx = range(max(0, int(min(ax, bx, cx))), min(width, math.ceil(max(ax, bx, cx)) + 1))
            yy = range(max(0, int(min(ay, by, cy))), min(height, math.ceil(max(ay, by, cy)) + 1))
            remaining -= len(xx) * len(yy)
            if remaining < 0:
                raise _CoverageLimit("excessive icon coverage")
            for j in yy:
                for i in xx:
                    u = ((by-cy)*(i+.5-cx)+(cx-bx)*(j+.5-cy))/det
                    v = ((cy-ay)*(i+.5-cx)+(ax-cx)*(j+.5-cy))/det
                    w = 1-u-v
                    if min(u,v,w) < -1e-8:
                        continue
                    rgba = (255,255,255,255)
                    if tex:
                        tw, th, pixels = tex
                        ix = int((uv[a][0]*u+uv[b][0]*v+uv[c][0]*w)*tw) % tw
                        iy = int((uv[a][1]*u+uv[b][1]*v+uv[c][1]*w)*th) % th
                        k = (iy*tw+ix)*4
                        rgba = pixels[k:k+4]
                    if colors:
                        rgba = bytes(max(0,min(255,round(channel*(colors[a][k]*u+colors[b][k]*v+colors[c][k]*w)))) for k,channel in enumerate(rgba))
                    offset = 4*(width*j+i)
                    if rgba[3] >= out[offset+3]:
                        out[offset:offset+4] = bytes(rgba)
    return width,height,out


def outlines(parts, limit=128):
    """The model's triangles in raster()'s pixel frame, for drawing it as outlines at any size: (width,
    height, [[ax, ay, bx, by, cx, cy], ...]), every triangle turning the same way. The frame is raster()'s
    to the bit (the same plane, scale and one pixel margin), so the outlines lie exactly on its picture."""
    points = [p for part in parts for p in part["positions"]]
    if not points:
        return None
    if any(len(p) != 3 or any(not math.isfinite(c) for c in p) for p in points):
        raise ConfigError("invalid icon vertex")
    low = list(map(min, zip(*points)))
    spans = [hi - lo for hi, lo in zip(map(max, zip(*points)), low)]
    axes = sorted(sorted(range(3), key=lambda a: -spans[a])[:2])
    x, y = axes
    if min(spans[x], spans[y]) <= 0:
        return None
    scale = (limit - 2) / max(spans[x], spans[y])
    width, height = [max(2, math.ceil(spans[a] * scale) + 2) for a in axes]
    triangles = []
    for part in parts:
        xy = [(1 + (p[x] - low[x]) * scale, height - 1 - (p[y] - low[y]) * scale) for p in part["positions"]]
        ids = part["indices"]
        for a, b, c in zip(ids[::3], ids[1::3], ids[2::3]):
            (ax, ay), (bx, by), (cx, cy) = xy[a], xy[b], xy[c]
            det = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy)
            if abs(det) < 1e-9:
                continue
            if det < 0:
                (bx, by), (cx, cy) = (cx, cy), (bx, by)
            if len(triangles) >= 4096:
                raise ConfigError("too many outline triangles")
            triangles.append([round(v, 4) for v in (ax, ay, bx, by, cx, cy)])
    return width, height, triangles


def _rotation_terms(degrees):
    rx, ry, rz = (math.radians(a) for a in degrees)
    return (cos(rx), sin(rx), cos(ry), sin(ry), cos(rz), sin(rz))


def _rotate_xyz(point, terms):
    x, y, z = point
    cx, sx, cy, sy, cz, sz = terms
    y, z = y * cx - z * sx, y * sx + z * cx
    x, z = x * cy + z * sy, -x * sy + z * cy
    x, y = x * cz - y * sz, x * sz + y * cz
    return (x, y, z)


def raster_oriented(parts, texture, rotation, limit=128):
    """Project an opaque 3D weapon model at its authored 1playerhud rotation with Z-buffering."""
    terms = _rotation_terms(rotation)
    transformed = []
    points = []
    for part in parts:
        raw = part["positions"]
        if any(len(p) != 3 or any(not math.isfinite(c) for c in p) for p in raw):
            raise ConfigError("invalid icon vertex")
        rot = [_rotate_xyz(p, terms) for p in raw]
        transformed.append((part, rot))
        points.extend(rot)
    if not points:
        return None
    low = [min(p[i] for p in points) for i in range(3)]
    spans = [max(p[i] for p in points) - low[i] for i in range(3)]
    if min(spans[0], spans[1]) <= 0:
        return None
    scale = (limit - 2) / max(spans[0], spans[1])
    width = max(2, math.ceil(spans[0] * scale) + 2)
    height = max(2, math.ceil(spans[1] * scale) + 2)
    out = bytearray(4 * width * height)
    zbuf = [-math.inf] * (width * height)
    remaining = 4 << 20
    for part, rot in transformed:
        xy = [(1 + (p[0] - low[0]) * scale, height - 1 - (p[1] - low[1]) * scale, p[2]) for p in rot]
        uv = [v if all(math.isfinite(n) for n in v) else (0., 0.) for v in part["uvs"]]
        tex = texture(part["texture"].lower())
        ids = part["indices"]
        for a, b, c in zip(ids[::3], ids[1::3], ids[2::3]):
            (ax, ay, az), (bx, by, bz), (cx, cy, cz) = xy[a], xy[b], xy[c]
            det = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy)
            if abs(det) < 1e-9:
                continue
            p0, p1, p2 = rot[a], rot[b], rot[c]
            ux, uy, uz = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
            vx, vy, vz = p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]
            nx, ny, nz = uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx
            nl = math.sqrt(nx * nx + ny * ny + nz * nz) or 1.0
            shade = 0.88 + 0.52 * abs((-0.25 * nx + 0.45 * ny + 0.85 * nz) / nl)
            xx = range(max(0, int(min(ax, bx, cx))), min(width, math.ceil(max(ax, bx, cx)) + 1))
            yy = range(max(0, int(min(ay, by, cy))), min(height, math.ceil(max(ay, by, cy)) + 1))
            remaining -= len(xx) * len(yy)
            if remaining < 0:
                raise _CoverageLimit("excessive icon coverage")
            for j in yy:
                for i in xx:
                    u = ((by - cy) * (i + .5 - cx) + (cx - bx) * (j + .5 - cy)) / det
                    v = ((cy - ay) * (i + .5 - cx) + (ax - cx) * (j + .5 - cy)) / det
                    w = 1.0 - u - v
                    if min(u, v, w) < -1e-8:
                        continue
                    z = az * u + bz * v + cz * w
                    idx = width * j + i
                    if z <= zbuf[idx]:
                        continue
                    zbuf[idx] = z
                    rgb = (220, 220, 220)
                    if tex:
                        tw, th, pixels = tex
                        ix = int((uv[a][0] * u + uv[b][0] * v + uv[c][0] * w) * tw) % tw
                        iy = int((uv[a][1] * u + uv[b][1] * v + uv[c][1] * w) * th) % th
                        k = (iy * tw + ix) * 4
                        rgb = (pixels[k], pixels[k + 1], pixels[k + 2])
                    offset = 4 * idx
                    out[offset] = min(255, int(rgb[0] * shade))
                    out[offset + 1] = min(255, int(rgb[1] * shade))
                    out[offset + 2] = min(255, int(rgb[2] * shade))
                    out[offset + 3] = 255
    return width, height, out


def _resolve_equipment(width, height, src):
    """Resolve 2x2 samples in premultiplied alpha, returning the HUD's straight RGBA.

    Both the rasterizer and the HUD use a *one* texel border. Start inside it,
    pairing an odd last sample with the far transparent border if necessary.
    """
    w, h = (width - 1) // 2 + 2, (height - 1) // 2 + 2
    out = bytearray(4 * w * h)
    stride = 4 * width
    for y in range(1, h - 1):
        for x in range(1, w - 1):
            i = (2 * y - 1) * stride + 4 * (2 * x - 1)
            j = i + stride
            a, b, c, d = src[i + 3], src[i + 7], src[j + 3], src[j + 7]
            total = a + b + c + d
            if not total:
                continue
            k = 4 * (w * y + x)
            out[k + 3] = (total + 2) // 4
            for channel in range(3):
                value = (src[i + channel] * a + src[i + 4 + channel] * b
                         + src[j + channel] * c + src[j + 4 + channel] * d)
                out[k + channel] = (value + total // 2) // total
    # The HUD filters straight RGBA. Extend edge colour into clear neighbours
    # so even a perfectly horizontal or vertical edge won't fade to black.
    row = 4 * w
    neighbours = (-row - 4, -row + 4, row - 4, row + 4, -row, row, -4, 4)
    for k in range(0, len(out), 4):
        if out[k + 3]:
            for offset in neighbours:
                p = k + offset
                if not out[p + 3]:
                    out[p:p + 3] = out[k:k + 3]
    return w, h, out


def equipment(parts, texture, bounds, rotation=None, *, available=None):
    """Render a weapon once, in the same plane and pose as its original icon."""
    def project(limit):
        if rotation is None:
            return raster(parts, texture, limit)
        return raster_oriented(parts, texture, rotation, limit)

    if bounds and (available is None or available > 0):
        left, bottom, right, top = bounds
        major, minor = sorted((right - left, top - bottom), reverse=True)
        if minor > 0:
            # Spend about the same number of texels on a long rifle and a
            # round grenade. Cap the longest side even for very thin models.
            side = min(512, round(192 * math.sqrt(major / minor)))
            try:
                samples = project(2 * (side - 2) + 2)
            except _CoverageLimit:
                # A dense mod mesh may fit only at the original resolution.
                samples = None
            if samples:
                icon = _resolve_equipment(*samples)
                if (available is None or icon[0] * icon[1] <= available) and any(icon[2][3::4]):
                    return icon
    return project(128)
