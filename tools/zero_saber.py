"""Hilt bindings and visible blade edges from ordered 2005 weapon properties."""

from struct import iter_unpack
import sys

from zero_hash import crc


def attachment(name, actor, animation):
    key = f"{crc(name):08x}"
    for i, bone in enumerate((actor or {}).get("names", ())):
        if bone.lower() == name.lower():
            parent = actor["parents"][i]
            return {"name": name, "boneCrc": key, "parentCrc": f"{crc(parent):08x}" if parent and parent != bone else None,
                    "local": actor["local"][i]}
    for joint in (animation or {}).get("joints", ()):
        if joint["boneCrc"] == key:
            return {"name": name, "skeleton": animation["name"], **joint}
    raise ValueError(f"missing actor attachment {name}")


def texture_color(image):
    """A representative RGBA8 texel for a swatch of the blade image."""
    _, _, rgba = image
    pixels = iter_unpack("4B", rgba)
    def visibility(pixel):
        r, g, b, a = pixel
        return a * (max(r, g, b) - min(r, g, b)), a, r + g + b
    return max(pixels, key=visibility)


def _fire_points(props):
    """Each fire point of ordered melee weapon properties with the blade
    properties that follow it: (model, mount, socket, blade). A model hangs
    from the character's `hp_weapons` (GeometryName) or left hand
    (OffhandGeometryName) unless a fire point names another bone."""
    model, hand, socket = "", "hp_weapons", "hp_fire"
    blade = {}
    for key, value in props:
        if key in ("GeometryName", "OffhandGeometryName"):
            yield model, hand, socket, blade
            blade = {}
            model = value.lower().removesuffix(".msh")
            hand = "hp_weapons" if key == "GeometryName" else "bone_l_hand"
            socket = "hp_fire"
        elif key in ("FirePointName", "OffhandFirePointName", "AttachedFirePoint"):
            yield model, hand, socket, blade
            blade = {}
            if key != "AttachedFirePoint":
                names = value.lower().split()
                if len(names) not in (1, 2):
                    raise ValueError(f"invalid {key} {value!r}")
                socket = names[0]
                if len(names) == 2:
                    hand = names[1]
            else:
                socket = ""
        elif key in ("LightSaberLength", "LightSaberWidth"):
            blade["length" if key == "LightSaberLength" else "width"] = float(value)
        elif key == "LightSaberTexture":
            blade["texture"] = value
        elif key == "LightSaberTrailColor":
            # Vibroblades can explicitly disable an inherited light trail.
            if value.strip().lower() == "clear":
                blade["trailColor"] = [0, 0, 0, 0]
                continue
            # A colour byte each: a mod's "0 0 256 18" means full blue.
            blade["trailColor"] = [min(max(int(c), 0), 255) for c in value.split()]
    yield model, hand, socket, blade


def _socket(skeletons, model, socket):
    rig = skeletons.get(model)
    return next((m for n, m in zip(rig["names"], rig["model"]) if n.lower() == socket), None) if rig else None


def _blade_socket(skeletons, model, socket):
    """Prefer the named point in the hilt's own rig. The legacy hilt-origin
    placement is an unresolved point, never an alias to a different muzzle."""
    found = _socket(skeletons, model, socket)
    if found is not None:
        return found
    rig = skeletons.get(model)
    if not rig or not rig.get("model"):
        return None
    # Older synthetic and prepared rigs omit the parent table.
    parents = rig.get("parents")
    if parents is None:
        return rig["model"][0]
    roots = [i for i, parent in enumerate(parents) if not parent]
    return rig["model"][roots[0]] if len(roots) == 1 else None


def saber_hilts(weapon, actor, animation, models, skeletons, textures):
    props = weapon["properties"]
    if not any(k == "LightSaberTexture" for k, _ in props):
        return []
    hilts = {}
    try:
        for model, hand, socket, blade in _fire_points(props):
            if "texture" not in blade:
                continue
            tex = blade["texture"].lower()
            if tex not in textures:
                # Some melee weapons (vibroswords, staffs) set a placeholder
                # LightSaberTexture name not present in the archive so they use
                # lightsaber hit detection without drawing a glowing blade.
                continue
            if model not in models or model not in skeletons:
                raise ValueError(f"missing hilt model or skeleton {model!r}")
            transform = _blade_socket(skeletons, model, socket)
            if transform is None:
                if skeletons[model].get("model"):
                    print(f"{weapon['class']}: skipping blade with missing socket {model}/{socket} "
                          "and no unique hilt root", file=sys.stderr)
                    continue
                raise ValueError(f"missing hilt socket {model}/{socket}")
            if _socket(skeletons, model, socket) is None:
                print(f"{weapon['class']}: missing hilt socket {model}/{socket}, keeping the hilt origin",
                      file=sys.stderr)
                blade["unresolvedSocket"] = socket
            if (model, hand) not in hilts:
                hilts[model, hand] = {"model": model, "attachment": attachment(hand, actor, animation), "blades": []}
            hilts[model, hand]["blades"].append({"socket": socket, "transform": transform,
                                                 "color": texture_color(textures[tex]), **blade})
    except ValueError as error:
        raise ValueError(f"{weapon['class']}: {error}") from error
    return list(hilts.values())


def bladeless_edges(weapon, actor, animation, skeletons, textures=None):
    """The damage edges of a melee weapon that draw no blade: each fire point
    given a LightSaberLength or LightSaberWidth and either no LightSaberTexture
    or a placeholder texture not in the archive (a creature's claws, an axe, a
    vibrosword), in property order. An edge is its socket's transform in its
    model and the bone or hard point the model hangs from, with the blade
    numbers given. A fire point whose model, socket or bone the archive lacks
    gives none."""
    if weapon.get("base") not in ("melee", "meleethrow"):
        return []
    edges = []
    try:
        for model, hand, socket, blade in _fire_points(weapon["properties"]):
            has_visible_blade = (
                "texture" in blade
                and (textures is None or blade["texture"].lower() in textures)
            )
            if has_visible_blade or not ("length" in blade or "width" in blade):
                continue
            transform = _socket(skeletons, model, socket)
            if transform is None:
                continue
            try:
                mount = attachment(hand, actor, animation)
            except ValueError:
                continue
            edge_blade = {k: v for k, v in blade.items() if k != "texture"}
            edges.append({"model": model, "attachment": mount, "socket": socket, "transform": transform, **edge_blade})
    except ValueError:
        return []
    return edges
