"""Replacement mod preparation helpers shared by 2004 and 2005 mod runs (docs/mods-internals.md).

A replacement mod overrides archives inside the game's `_lvl_pc` tree (armies,
sounds, interface, loading screens, loose worlds, scripts or extra localization
archives). Preparation never writes to the game's folder or the prepared library:
it builds a temporary virtual `GameData` tree overlaying the mod's files onto the
game's archives, runs the existing extractors into the mod's own prepared folder,
merges any extra `Locl` string archives, strips byte-identical copies of library
files, and prunes shared JSON manifests down to their changed entries so ordered
overlays compose cleanly.
"""

import hashlib
import json
import os
import shutil
from pathlib import Path

import zero_addon
import zero_language
from zero_family import SWBF1, SWBF2
from zero_hash import fnv1a
from zero_locl import languages as locl_languages
from zero_locl import localization as locl_table
from zero_paths import child, install_dir, write_text_lf
from zero_retry import replace

STOCK_ROOT_ARCHIVES = frozenset({
    "common.lvl",
    "core.lvl",
    "ingame.lvl",
    "shell.lvl",
    "inshell.lvl",
    "mission.lvl",
    "custom_gc_10.lvl",
    "user_script_10.lvl",
})

SWBF2_NO_EFFECT_TARGETS = frozenset({
    "shell.lvl",
    "inshell.lvl",
    "custom_gc_10.lvl",
    "user_script_10.lvl",
})

SWBF1_NO_EFFECT_TARGETS = frozenset({
    "inshell.lvl",
})

RECEIPT_FILES = frozenset({
    ".prepare-mod.json",
    ".prepare.lock",
    ".bfe-family.json",
})


def load_replaces(env=None):
    """Read `{target: source_path}` from the JSON file named by BFE_MOD_REPLACES."""
    source = os.environ if env is None else env
    raw = (source.get(zero_addon.MOD_REPLACES) or "").strip()
    if not raw:
        return {}
    path = Path(raw)
    try:
        data = json.loads(path.read_bytes())
    except (OSError, ValueError) as error:
        raise ValueError(f"Could not read replacement map {path}: {error}") from error
    if not isinstance(data, dict):
        raise ValueError(f"Replacement map {path} is not a JSON object")
    out = {}
    for key, value in data.items():
        if not isinstance(key, str) or not isinstance(value, str):
            raise ValueError(f"Invalid replacement entry in {path}")
        norm = key.strip().lower().replace("\\", "/").lstrip("/")
        src = Path(value)
        if not norm or not src.is_file():
            raise ValueError(f"Replacement source for {key!r} is missing: {src}")
        out[norm] = src
    return out


def _link_or_copy(src, dst):
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.exists() or dst.is_symlink():
        dst.unlink()
    if os.name == "posix":
        os.symlink(src.resolve(), dst)
        return
    try:
        os.link(src, dst)
    except OSError:
        shutil.copy2(src, dst)


def _mirror_tree(src_dir, dst_dir):
    dst_dir.mkdir(parents=True, exist_ok=True)
    for entry in sorted(src_dir.iterdir(), key=lambda p: p.name.lower()):
        target = dst_dir / entry.name
        if entry.is_dir():
            _mirror_tree(entry, target)
        elif entry.is_file():
            _link_or_copy(entry, target)


def _resolve_overlay_destination(virt_lvl_pc, parts):
    """Find or create a path under `virt_lvl_pc`, matching existing folder and
    file names without regard to case so Linux never holds duplicate siblings."""
    cur = virt_lvl_pc
    for part in parts[:-1]:
        existing = child(cur, part)
        if existing is not None and existing.is_dir():
            cur = existing
        else:
            cur = cur / part
            cur.mkdir(parents=True, exist_ok=True)
    leaf = parts[-1]
    existing_leaf = child(cur, leaf)
    if existing_leaf is not None and (existing_leaf.is_file() or existing_leaf.is_symlink()):
        return existing_leaf
    return cur / leaf


def _target_parts(target, game_lvl_pc, prof):
    parts = [p for p in target.replace("\\", "/").split("/") if p and p not in (".", "..")]
    if not parts:
        return []
    if prof.language_folders and len(parts) == 1 and parts[0].lower() in ("common.lvl", "shell.lvl"):
        if parts[0].lower() == "common.lvl":
            resolved = zero_language.common_archive(game_lvl_pc, family=prof.id)
        else:
            resolved = zero_language.shell_archive(game_lvl_pc, family=prof.id)
        try:
            return list(resolved.relative_to(game_lvl_pc).parts)
        except ValueError:
            folder = "Common" if parts[0].lower() == "common.lvl" else "Shell"
            return [folder, "ENG", parts[0].lower()]
    return parts


def build_virtual_game(game_lvl_pc, replaces, prof, scratch):
    """Build a temporary `GameData` tree overlaying `replaces` onto `game_lvl_pc`.
    Returns `(virt_root, virt_lvl_pc)` where `BFE_GAME_DIR` can point to `virt_root`."""
    virt_root = Path(scratch) / "virtual-game"
    virt_game_data = virt_root / "GameData"
    virt_lvl_pc = virt_game_data.joinpath(*prof.data_subpath)
    _mirror_tree(Path(game_lvl_pc), virt_lvl_pc)

    exe = prof.program_path(game_lvl_pc)
    if exe and exe.is_file():
        _link_or_copy(exe, virt_game_data / exe.name)

    ignored = SWBF2_NO_EFFECT_TARGETS if prof.id == SWBF2 else SWBF1_NO_EFFECT_TARGETS
    for target, src in sorted(replaces.items()):
        if target in ignored or (prof.id == SWBF2 and target.startswith("movies/")):
            continue
        parts = _target_parts(target, Path(game_lvl_pc), prof)
        if not parts:
            continue
        dest = _resolve_overlay_destination(virt_lvl_pc, parts)
        _link_or_copy(src, dest)

    return virt_root, virt_lvl_pc


def extra_string_archives(replaces):
    """Top-level replacement `.lvl` files outside the stock root archives
    (such as patch localization archives)."""
    found = []
    for target, path in sorted(replaces.items()):
        if "/" not in target and target.endswith(".lvl") and target not in STOCK_ROOT_ARCHIVES:
            found.append((target, path))
    return found


def _read_json(path):
    try:
        data = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def _write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(path.name + ".tmp")
    write_text_lf(temp, json.dumps(data, indent=1, sort_keys=True, ensure_ascii=False) + "\n")
    replace(temp, path)


def merge_extra_strings(replaces, public_dir, base_dir, family):
    """Merge `Locl` string tables from extra top-level `.lvl` archives into
    `common/common.json` and (for 2005) `common/hud/presentation.json` language
    tables. Returns the list of target names that contributed strings."""
    first = family == SWBF2
    by_lang = {}
    used = []
    for target, path in extra_string_archives(replaces):
        try:
            data = path.read_bytes()
        except OSError:
            continue
        if len(data) < 8 or data[:4] != b"ucfb":
            continue
        langs = locl_languages(data)
        if not langs:
            continue
        contributed = False
        for lang in langs:
            entries = locl_table(data, lang, first=first)
            if entries:
                contributed = True
                dest = by_lang.setdefault(lang, {})
                for key, text in entries.items():
                    dest[f"{key:08x}"] = text
        if contributed:
            used.append(target)

    if not by_lang:
        return []

    base_common = _read_json(base_dir / "common/common.json") or {}
    pub_common_path = public_dir / "common/common.json"
    pub_common = _read_json(pub_common_path)
    active_lang = ((pub_common or base_common).get("language") or "english").lower()
    active_extra = by_lang.get(active_lang) or by_lang.get("english")
    if active_extra:
        if pub_common is not None:
            strings = dict(pub_common.get("strings") or {})
            strings.update(active_extra)
            pub_common["strings"] = strings
            _write_json(pub_common_path, pub_common)
        else:
            _write_json(pub_common_path, {"strings": dict(active_extra)})

    if family == SWBF2:
        pub_pres_path = public_dir / "common/hud/presentation.json"
        pub_pres = _read_json(pub_pres_path)
        base_pres = _read_json(base_dir / "common/hud/presentation.json") or {}
        if pub_pres is not None or base_pres:
            updated_langs = {}
            for lang, additions in sorted(by_lang.items()):
                current = {}
                pub_rel = (pub_pres or {}).get("languages", {}).get(lang)
                base_rel = (base_pres.get("languages") or {}).get(lang)
                if isinstance(pub_rel, str):
                    loaded = _read_json(public_dir / "common/hud" / pub_rel)
                    if loaded is not None:
                        current = loaded
                elif isinstance(base_rel, str):
                    loaded = _read_json(base_dir / "common/hud" / base_rel)
                    if loaded is not None:
                        current = loaded
                merged = {**current, **additions}
                if merged == current and pub_rel is None:
                    continue
                payload = json.dumps(merged, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
                digest = hashlib.sha256(payload).hexdigest()
                rel = f"core/{digest}/{lang}.json"
                dest = public_dir / "common/hud" / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(payload)
                updated_langs[lang] = rel
            if updated_langs:
                if pub_pres is not None:
                    langs_map = dict(pub_pres.get("languages") or {})
                    langs_map.update(updated_langs)
                    pub_pres["languages"] = langs_map
                    _write_json(pub_pres_path, pub_pres)
                else:
                    _write_json(pub_pres_path, {"languages": updated_langs})

    return used


def extract_replaced_streams(replaces, base_dir, public_dir):
    """Extract streams directly from replaced `sound/*.lvl` archives into
    `public_dir/audio/streams/` for any stream name present in the base library.
    Returns `(written_streams, sublevel_hashes)` across replaced sound archives."""
    import zero_sound

    streams_dir = base_dir / "audio/streams"
    hash_to_name = {}
    if streams_dir.is_dir():
        for entry in sorted(streams_dir.glob("*.json")):
            stem = entry.stem
            hash_to_name[fnv1a(stem.lower())] = stem
            parsed = _read_json(entry)
            if parsed and isinstance(parsed.get("name"), str) and parsed["name"]:
                hash_to_name[fnv1a(parsed["name"].lower())] = parsed["name"]

    written = []
    sublevels = set()
    out_streams = public_dir / "audio/streams"
    for target, path in sorted(replaces.items()):
        if not (target.startswith("sound/") and target.endswith(".lvl")):
            continue
        try:
            data = path.read_bytes()
            contents = zero_sound.archive_contents(data)
        except (OSError, ValueError, KeyError):
            continue
        sublevels.update(contents.get("sublevels", {}).keys())
        for stream in contents.get("streams", []):
            head = stream.get("head") or {}
            name = hash_to_name.get(head.get("Name"))
            if not name or not stream.get("data"):
                continue
            start, end = stream["data"]
            out_streams.mkdir(parents=True, exist_ok=True)
            bin_path = out_streams / f"{name}.bin"
            bin_tmp = out_streams / f"{name}.bin.tmp"
            bin_tmp.write_bytes(memoryview(data)[start:end])
            replace(bin_tmp, bin_path)
            index = {
                "name": name,
                "format": head.get("Format"),
                "channels": head.get("NumChannels", 1),
                "substreams": head.get("NumSubstreams", 1),
                "substreamInterleave": head.get("SubstreamInterleave", 0),
                "segments": {
                    zero_sound.hexname(s["id"]): [s["offset"], s["size"], s["frames"], s["rate"]]
                    for s in stream.get("items", [])
                    if "offset" in s
                },
            }
            _write_json(out_streams / f"{name}.json", index)
            if name not in written:
                written.append(name)
    return written, sublevels


def sound_affected_maps(replaces, base_dir, sublevel_hashes):
    """Stock maps whose sound banks need re-extraction for the replaced sound archives."""
    index = _read_json(base_dir / "audio/index.json") or {}
    maps_map = index.get("maps") or {}
    missions_map = index.get("missions") or {}
    if "sound/common.bnk" in replaces or "core.lvl" in replaces:
        return sorted(maps_map.keys())
    if not sublevel_hashes:
        return []
    matched_subs = set()
    for sub in list(maps_map.values()) + list(missions_map.values()):
        if isinstance(sub, str) and fnv1a(sub.lower()) in sublevel_hashes:
            matched_subs.add(sub.lower())
    affected = set()
    for map_id, sub in maps_map.items():
        if isinstance(sub, str) and sub.lower() in matched_subs:
            affected.add(map_id.lower())
    for mission, sub in missions_map.items():
        if isinstance(sub, str) and sub.lower() in matched_subs:
            for map_id in maps_map:
                if mission.lower().startswith(map_id.lower()):
                    affected.add(map_id.lower())
    return sorted(affected)


def same_file(a, b):
    try:
        if a.stat().st_size != b.stat().st_size:
            return False
        with a.open("rb") as left, b.open("rb") as right:
            while True:
                x, y = left.read(1 << 20), right.read(1 << 20)
                if x != y:
                    return False
                if not x:
                    return True
    except OSError:
        return False


def _remove_empty_dirs(root):
    for folder in sorted((p for p in root.rglob("*") if p.is_dir()), key=lambda p: len(p.parts), reverse=True):
        try:
            folder.rmdir()
        except OSError:
            pass


def _diff_map(mod_map, base_map):
    if not isinstance(mod_map, dict):
        return {}
    base_map = base_map if isinstance(base_map, dict) else {}
    return {k: v for k, v in mod_map.items() if base_map.get(k) != v}


def _prune_audio_index(public_dir, base_dir):
    path = public_dir / "audio/index.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "audio/index.json")
    if mod is None or base is None:
        return
    delta = {}
    for key in ("maps", "missions"):
        changed = _diff_map(mod.get(key), base.get(key))
        if changed:
            delta[key] = changed
    if delta:
        _write_json(path, delta)
    else:
        path.unlink(missing_ok=True)


def _prune_firstperson(public_dir, base_dir):
    path = public_dir / "firstperson/manifest.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "firstperson/manifest.json")
    if mod is None or base is None:
        return
    delta = {}
    for key in ("rigs", "classes", "thirdPersonOnly", "cameraMotions"):
        changed = _diff_map(mod.get(key), base.get(key))
        if changed:
            delta[key] = changed
    mod_tex = mod.get("textures") if isinstance(mod.get("textures"), dict) else {}
    base_tex = base.get("textures") if isinstance(base.get("textures"), dict) else {}
    kept_tex = {}
    for key, rel in mod_tex.items():
        if base_tex.get(key) != rel or (isinstance(rel, str) and (public_dir / "firstperson" / rel).is_file()):
            kept_tex[key] = rel
    if kept_tex:
        delta["textures"] = kept_tex
    anims_kept = (public_dir / "firstperson/anims.bin").is_file()
    if anims_kept or mod.get("banks") != base.get("banks"):
        if isinstance(mod.get("banks"), dict):
            delta["banks"] = mod["banks"]
        if isinstance(mod.get("animsData"), str):
            delta["animsData"] = mod["animsData"]
    if delta:
        _write_json(path, delta)
    else:
        path.unlink(missing_ok=True)


def _prune_presentation(public_dir, base_dir):
    path = public_dir / "common/hud/presentation.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "common/hud/presentation.json")
    if mod is None or base is None:
        return
    hud_pub = public_dir / "common/hud"
    hud_base = base_dir / "common/hud"
    delta = {}
    kept_textures = {}
    for section in ("trees", "textures", "languages"):
        mod_map = mod.get(section)
        if not isinstance(mod_map, dict):
            continue
        base_map = base.get(section) if isinstance(base.get(section), dict) else {}
        kept = {}
        for key, mod_rel in mod_map.items():
            if not isinstance(mod_rel, str):
                continue
            mod_file = hud_pub / mod_rel
            base_rel = base_map.get(key)
            base_file = (hud_base / base_rel) if isinstance(base_rel, str) else None
            if base_file is not None and mod_file.is_file() and same_file(mod_file, base_file):
                mod_file.unlink(missing_ok=True)
                continue
            if base_rel == mod_rel and not mod_file.is_file():
                continue
            kept[key] = mod_rel
        if kept:
            delta[section] = kept
            if section == "textures":
                kept_textures = kept

    mod_meshes = mod.get("meshes")
    if isinstance(mod_meshes, dict):
        base_meshes = base.get("meshes") if isinstance(base.get("meshes"), dict) else {}
        kept_meshes = {
            k: v for k, v in mod_meshes.items()
            if base_meshes.get(k) != v or (isinstance(v, str) and v in kept_textures)
        }
        if kept_meshes:
            delta["meshes"] = kept_meshes

    changed_bounds = _diff_map(mod.get("bounds"), base.get("bounds"))
    if changed_bounds:
        delta["bounds"] = changed_bounds

    if delta:
        _write_json(path, delta)
    else:
        path.unlink(missing_ok=True)


def _picture_unchanged(pub_shell, base_shell, mod_rel, base_rel):
    if not isinstance(mod_rel, str) or not isinstance(base_rel, str):
        return False
    mod_file = pub_shell / mod_rel
    base_file = base_shell / base_rel
    if mod_rel == base_rel and not mod_file.is_file():
        return True
    return mod_file.is_file() and base_file.is_file() and same_file(mod_file, base_file)


def _prune_load2(public_dir, base_dir):
    path = public_dir / "common/shell/load2.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "common/shell/load2.json")
    if mod is None or base is None:
        return
    pub_shell = public_dir / "common/shell"
    base_shell = base_dir / "common/shell"
    delta = {}

    # Track PNGs still referenced by kept display/map entries before unlinking duplicates.
    kept_rels = set()
    maybe_drop = set()

    mod_maps = mod.get("maps")
    if isinstance(mod_maps, dict):
        base_maps = base.get("maps") if isinstance(base.get("maps"), dict) else {}
        kept_maps = {}
        for map_id, entry in mod_maps.items():
            if not isinstance(entry, dict):
                continue
            base_entry = base_maps.get(map_id) if isinstance(base_maps.get(map_id), dict) else None
            mod_pics = entry.get("pictures") if isinstance(entry.get("pictures"), list) else []
            base_pics = base_entry.get("pictures") if base_entry and isinstance(base_entry.get("pictures"), list) else []
            meta_same = (
                base_entry is not None
                and {k: v for k, v in entry.items() if k != "pictures"}
                == {k: v for k, v in base_entry.items() if k != "pictures"}
                and len(mod_pics) == len(base_pics)
            )
            pics_same = meta_same and all(
                _picture_unchanged(pub_shell, base_shell, m, b) for m, b in zip(mod_pics, base_pics)
            )
            if pics_same:
                maybe_drop.update(r for r in mod_pics if isinstance(r, str))
            else:
                kept_maps[map_id] = entry
                kept_rels.update(r for r in mod_pics if isinstance(r, str))
        if kept_maps:
            delta["maps"] = kept_maps

    mod_disp = mod.get("display")
    base_disp = base.get("display")
    if isinstance(mod_disp, dict) and isinstance(base_disp, dict):
        normalized = json.loads(json.dumps(mod_disp))
        disp_refs = [
            (("fallbackPicture",), mod_disp.get("fallbackPicture"), base_disp.get("fallbackPicture")),
            (("tipsBox", "texture"), (mod_disp.get("tipsBox") or {}).get("texture"),
             (base_disp.get("tipsBox") or {}).get("texture")),
            (("progressBar", "ledTexture"), (mod_disp.get("progressBar") or {}).get("ledTexture"),
             (base_disp.get("progressBar") or {}).get("ledTexture")),
        ]
        for keys, m_rel, b_rel in disp_refs:
            if _picture_unchanged(pub_shell, base_shell, m_rel, b_rel):
                maybe_drop.add(m_rel)
                target = normalized
                for k in keys[:-1]:
                    target = target[k]
                target[keys[-1]] = b_rel
            elif isinstance(m_rel, str):
                kept_rels.add(m_rel)
        if normalized != base_disp:
            delta["display"] = mod_disp
            for _, m_rel, _ in disp_refs:
                if isinstance(m_rel, str):
                    kept_rels.add(m_rel)
    elif isinstance(mod_disp, dict):
        delta["display"] = mod_disp

    mod_langs = mod.get("languages")
    if isinstance(mod_langs, dict):
        base_langs = base.get("languages") if isinstance(base.get("languages"), dict) else {}
        kept_langs = {}
        for lang, mod_l in mod_langs.items():
            if not isinstance(mod_l, dict):
                continue
            base_l = base_langs.get(lang) if isinstance(base_langs.get(lang), dict) else {}
            entry = {}
            for sub in ("tips", "titles"):
                changed = _diff_map(mod_l.get(sub), base_l.get(sub))
                if changed:
                    entry[sub] = changed
            if "label" in mod_l and mod_l.get("label") != base_l.get("label"):
                entry["label"] = mod_l["label"]
            if entry:
                kept_langs[lang] = entry
        if kept_langs:
            delta["languages"] = kept_langs

    if "language" in mod and mod.get("language") != base.get("language"):
        delta["language"] = mod["language"]

    for rel in maybe_drop - kept_rels:
        (pub_shell / rel).unlink(missing_ok=True)

    if delta:
        _write_json(path, delta)
    else:
        path.unlink(missing_ok=True)


def _prune_common_json(public_dir, base_dir):
    path = public_dir / "common/common.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "common/common.json")
    if mod is None or base is None:
        return
    delta = {}
    for key in ("fonts", "strings", "animBanks", "holograms", "cameraMotions"):
        changed = _diff_map(mod.get(key), base.get(key))
        if changed:
            delta[key] = changed
    mod_tex = mod.get("textures")
    if isinstance(mod_tex, dict):
        base_tex = base.get("textures") if isinstance(base.get("textures"), dict) else {}
        kept_tex = {
            k: v for k, v in mod_tex.items()
            if base_tex.get(k) != v or (isinstance(v, str) and (public_dir / "common" / v).is_file())
        }
        if kept_tex:
            delta["textures"] = kept_tex
    for key in ("animSkeletons", "rasterHud"):
        if isinstance(mod.get(key), list):
            base_items = base.get(key) if isinstance(base.get(key), list) else []
            added = [item for item in mod[key] if item not in base_items]
            if added:
                delta[key] = added
    if "language" in mod and mod.get("language") != base.get("language"):
        delta["language"] = mod["language"]
    if delta:
        _write_json(path, delta)
    else:
        path.unlink(missing_ok=True)


def _prune_shell_json(public_dir, base_dir):
    path = public_dir / "common/shell/shell.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "common/shell/shell.json")
    if mod is None or base is None:
        return
    delta = {}
    for key in ("movies", "music", "whooshes"):
        changed = _diff_map(mod.get(key), base.get(key))
        if changed:
            delta[key] = changed
    if isinstance(mod.get("load"), dict):
        base_load = base.get("load") if isinstance(base.get("load"), dict) else {}
        mod_load = mod["load"]
        load_pngs = list((public_dir / "common/shell/load").rglob("*.png")) if (public_dir / "common/shell/load").is_dir() else []
        if mod_load != base_load or load_pngs:
            delta["load"] = mod_load
    if isinstance(mod.get("maps"), list):
        base_by_id = {
            e["id"]: e for e in (base.get("maps") or []) if isinstance(e, dict) and isinstance(e.get("id"), str)
        }
        changed_maps = [
            e for e in mod["maps"]
            if isinstance(e, dict) and base_by_id.get(e.get("id")) != e
        ]
        if changed_maps:
            delta["maps"] = changed_maps
    if delta:
        _write_json(path, delta)
    else:
        path.unlink(missing_ok=True)


def _prune_missions_json(public_dir, base_dir):
    path = public_dir / "missions.json"
    mod = _read_json(path)
    base = _read_json(base_dir / "missions.json")
    if mod is None or base is None:
        return
    mod_rows = mod.get("missions")
    if not isinstance(mod_rows, list):
        return
    base_by_id = {
        e["id"]: e for e in (base.get("missions") or []) if isinstance(e, dict) and isinstance(e.get("id"), str)
    }
    changed = [e for e in mod_rows if isinstance(e, dict) and base_by_id.get(e.get("id")) != e]
    if changed:
        _write_json(path, {"missions": changed})
    else:
        path.unlink(missing_ok=True)


def prune_manifest_deltas(public_dir, base_dir, family):
    """Prune shared JSON manifests in a pure replacement mod's prepared folder
    down to only entries that differ from `base_dir`, removing duplicate
    hash-qualified art and empty directories."""
    _prune_audio_index(public_dir, base_dir)
    if family == SWBF2:
        _prune_firstperson(public_dir, base_dir)
        _prune_presentation(public_dir, base_dir)
        _prune_load2(public_dir, base_dir)
        _prune_missions_json(public_dir, base_dir)
    else:
        _prune_shell_json(public_dir, base_dir)
    _prune_common_json(public_dir, base_dir)
    _remove_empty_dirs(public_dir)


def overlay_inventory(public_dir):
    """Return `(overlay_files, replaced_banks)` for `.prepare-mod.json`."""
    files = []
    banks = set()
    for path in sorted(p for p in public_dir.rglob("*") if p.is_file()):
        rel = path.relative_to(public_dir).as_posix()
        top = rel.split("/", 1)[0]
        if rel in RECEIPT_FILES or top == ".locks":
            continue
        files.append(rel)
        parts = rel.split("/")
        if len(parts) == 3 and parts[0] == "audio" and parts[2] == "sound.json" and parts[1] not in ("streams", "enhanced"):
            banks.add(parts[1])
    return files, sorted(banks)


def no_effect_notes(replaces, family, contributed_strings=()):
    """Human-readable notes for replacement targets that do not take effect here
    (excluding `shell.lvl`/`inshell.lvl`, which detection already notes)."""
    notes = []
    ignored = SWBF2_NO_EFFECT_TARGETS if family == SWBF2 else SWBF1_NO_EFFECT_TARGETS
    contributed = set(contributed_strings)
    for target in sorted(replaces):
        if target in ("shell.lvl", "inshell.lvl"):
            continue
        if target in ignored:
            notes.append(f"{target}: not used by Battlefront Eternal.")
        elif family == SWBF2 and target.startswith("movies/"):
            notes.append(f"{target}: menu movies are not played for Battlefront II.")
        elif "/" not in target and target.endswith(".lvl") and target not in STOCK_ROOT_ARCHIVES and target not in contributed:
            notes.append(f"{target}: extra root archive contained no localization tables to merge.")
    return notes
