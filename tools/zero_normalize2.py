"""In-library canonical normalizer for Battlefront II (2005) prepared trees.

Unifies the three generation-14 prepared variants (27-Nov pre-393 soldier
channels, preview-393 lowercased ODF spellings, and preview-394/395 canonical
spellings) onto one canonical generation-15 representation without needing the
original game copy or re-extracting archives.

Every rewrite writes a sibling temporary file and atomically replaces the
destination via ``os.replace`` so hard links from imported packs are never
mutated in place. Files that are already canonical are never rewritten.
"""

import hashlib
import json
import os
from pathlib import Path
import tempfile

from extract_swbf2 import _loadout_swbf2
from zero_retry import replace

# The four ODF property names whose casing changed from lowercase (preview 393
# and earlier) to TitleCase (preview 394/395 swbf2-property-names.txt) without
# changing byte length.
LEGACY_ODF_RENAMES = {
    "acceleration": "Acceleration",
    "attachedmesh": "AttachedMesh",
    "priority": "Priority",
    "transparent": "Transparent",
}


def _rename_properties_list(props):
    """Rename legacy lowercased ODF property keys in a ``[[k, v], ...]`` list."""
    if not isinstance(props, list):
        return False
    changed = False
    for pair in props:
        if isinstance(pair, list) and len(pair) == 2 and isinstance(pair[0], str):
            replacement = LEGACY_ODF_RENAMES.get(pair[0])
            if replacement is not None:
                pair[0] = replacement
                changed = True
    return changed


def _rename_odf_dict_keys(obj):
    """Rename legacy lowercased string-valued ODF keys on a weapon/ordnance dict.

    Preserves dict order and never touches non-string schema fields such as
    mesh material ``transparent`` booleans.
    """
    if not isinstance(obj, dict):
        return False
    needs = any(k in LEGACY_ODF_RENAMES and isinstance(v, str) for k, v in obj.items())
    if not needs:
        return False
    rebuilt = {}
    for k, v in obj.items():
        if k in LEGACY_ODF_RENAMES and isinstance(v, str):
            rebuilt[LEGACY_ODF_RENAMES[k]] = v
        else:
            rebuilt[k] = v
    obj.clear()
    obj.update(rebuilt)
    return True


def _normalize_weapon_record(weapon):
    """Normalize ODF property keys inside a weapon and its nested ordnances."""
    if not isinstance(weapon, dict):
        return False
    changed = _rename_odf_dict_keys(weapon)
    changed |= _rename_properties_list(weapon.get("properties"))
    for sub_key in ("ordnance", "secondaryOrdnance", "explosion"):
        sub = weapon.get(sub_key)
        if isinstance(sub, dict):
            changed |= _rename_odf_dict_keys(sub)
            changed |= _rename_properties_list(sub.get("properties"))
            exp = sub.get("explosion")
            if isinstance(exp, dict):
                changed |= _rename_odf_dict_keys(exp)
                changed |= _rename_properties_list(exp.get("properties"))
    charges = weapon.get("charges")
    if isinstance(charges, list):
        for ch in charges:
            changed |= _normalize_weapon_record(ch)
    return changed


def normalize_units_object(data):
    """Normalize a parsed ``sides/<side>/units.json`` dict in place.

    Fixes both the four legacy ODF property spellings and soldier weapon
    channels derived from each unit's stored ``properties``. Returns True if
    any field changed.
    """
    if not isinstance(data, dict):
        return False
    units = data.get("units")
    if not isinstance(units, dict):
        return False
    changed = False
    for unit in units.values():
        if not isinstance(unit, dict):
            continue
        props = unit.get("properties")
        changed |= _rename_properties_list(props)
        exp = unit.get("explosion")
        if isinstance(exp, dict):
            changed |= _rename_properties_list(exp.get("properties"))
        sections = unit.get("vehicleSections")
        if isinstance(sections, list):
            for sec in sections:
                if isinstance(sec, dict):
                    changed |= _rename_properties_list(sec.get("properties"))
        weapons = unit.get("weapons")
        if isinstance(weapons, list):
            for weapon in weapons:
                changed |= _normalize_weapon_record(weapon)
            if isinstance(props, list):
                base = (unit.get("base") or "").lower()
                expected = _loadout_swbf2(props, soldier=(base == "soldier"))
                used = [False] * len(expected)
                for weapon in weapons:
                    if not isinstance(weapon, dict):
                        continue
                    wname = (weapon.get("weapon") or weapon.get("class") or "").lower()
                    wsec = weapon.get("weaponSection")
                    wslot = weapon.get("slot")
                    matched = None
                    for idx, exp_slot in enumerate(expected):
                        if used[idx]:
                            continue
                        if (exp_slot.get("weapon") or "").lower() != wname:
                            continue
                        if wsec is not None and exp_slot.get("weaponSection") != wsec:
                            continue
                        if wsec is None and wslot is not None and exp_slot.get("slot") != wslot:
                            continue
                        matched = idx
                        break
                    if matched is None:
                        for idx, exp_slot in enumerate(expected):
                            if not used[idx] and (exp_slot.get("weapon") or "").lower() == wname:
                                matched = idx
                                break
                    if matched is not None:
                        used[matched] = True
                        want_ch = expected[matched]["channel"]
                        if weapon.get("channel") != want_ch:
                            weapon["channel"] = want_ch
                            changed = True
    return changed


def _normalize_class_entries(node):
    """Recursively rename legacy ODF property pairs inside ``properties`` arrays."""
    changed = False
    if isinstance(node, dict):
        if "properties" in node:
            changed |= _rename_properties_list(node["properties"])
        for k, v in node.items():
            if k != "properties":
                changed |= _normalize_class_entries(v)
    elif isinstance(node, list):
        for item in node:
            changed |= _normalize_class_entries(item)
    return changed


def normalize_classes_object(data):
    """Normalize a parsed ``classes.json`` or ``vehicles/vehicles.json`` dict."""
    if not isinstance(data, dict):
        return False
    return _normalize_class_entries(data)


def _atomic_write_bytes(path, encoded):
    """Write ``encoded`` bytes beside ``path`` and atomically rename over."""
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(encoded)
        replace(tmp_name, path)
    except Exception:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def _atomic_write_json(path, data, compact=False):
    """Write ``data`` as UTF-8 JSON beside ``path`` and rename over."""
    encoded = (
        json.dumps(data, separators=(",", ":")).encode("utf-8")
        if compact
        else json.dumps(data).encode("utf-8")
    )
    _atomic_write_bytes(path, encoded)
    return encoded


def _target_files(content_dir):
    """Yield ``(path, kind)`` for every 2005 file covered by canonical normalization."""
    root = Path(content_dir)
    sides_dir = root / "sides"
    if sides_dir.is_dir():
        for entry in sorted(sides_dir.iterdir()):
            if not entry.is_dir():
                continue
            units_file = entry / "units.json"
            if units_file.is_file():
                yield units_file, "units"
            classes_file = entry / "classes.json"
            if classes_file.is_file():
                yield classes_file, "classes"
    maps_dir = root / "maps"
    if maps_dir.is_dir():
        for entry in sorted(maps_dir.iterdir()):
            if not entry.is_dir():
                continue
            classes_file = entry / "classes.json"
            if classes_file.is_file():
                yield classes_file, "classes"
            vehicles_file = entry / "vehicles" / "vehicles.json"
            if vehicles_file.is_file():
                yield vehicles_file, "vehicles"


def normalize_swbf2_tree(content_dir, check_only=False):
    """Normalize all generation-14 2005 gameplay JSONs under ``content_dir``.

    Returns a summary dict ``{"checked": int, "changed": [rel_paths...]}``.
    When ``check_only`` is True, writes nothing. Updating a map's
    ``vehicles/vehicles.json`` also updates ``vehiclePackSha256`` in its
    sibling ``map.json`` (same 64-byte hex length, atomic rename).
    """
    root = Path(content_dir)
    checked = 0
    changed_paths = []
    for path, kind in _target_files(root):
        checked += 1
        try:
            raw = path.read_bytes()
            data = json.loads(raw)
        except (OSError, ValueError):
            continue
        changed = (
            normalize_units_object(data)
            if kind == "units"
            else normalize_classes_object(data)
        )
        if changed:
            rel = path.relative_to(root).as_posix()
            changed_paths.append(rel)
            if not check_only:
                encoded = _atomic_write_json(path, data, compact=(kind == "vehicles"))
                if kind == "vehicles":
                    map_json = path.parent.parent / "map.json"
                    if map_json.is_file():
                        try:
                            map_data = json.loads(map_json.read_bytes())
                        except (OSError, ValueError):
                            map_data = None
                        if isinstance(map_data, dict) and "vehiclePackSha256" in map_data:
                            new_sha = hashlib.sha256(encoded).hexdigest()
                            if map_data.get("vehiclePackSha256") != new_sha:
                                map_data["vehiclePackSha256"] = new_sha
                                _atomic_write_json(map_json, map_data, compact=False)
                                changed_paths.append(map_json.relative_to(root).as_posix())
    return {"checked": checked, "changed": changed_paths}


def side_products_current(side_dir):
    """Return True when a prepared 2005 side has readable, canonical units/classes."""
    side_dir = Path(side_dir)
    units_path = side_dir / "units.json"
    if not units_path.is_file() or units_path.stat().st_size == 0:
        return False
    try:
        units_data = json.loads(units_path.read_bytes())
    except (OSError, ValueError):
        return False
    if not isinstance(units_data, dict) or not isinstance(units_data.get("units"), dict):
        return False
    if normalize_units_object(units_data):
        return False
    classes_path = side_dir / "classes.json"
    if classes_path.is_file():
        try:
            classes_data = json.loads(classes_path.read_bytes())
        except (OSError, ValueError):
            return False
        if normalize_classes_object(classes_data):
            return False
    return True
