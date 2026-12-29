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

import ucfb
import zero_addon
import zero_language
from zero_family import SWBF1, SWBF2
from zero_hash import fnv1a
from zero_locl import languages as locl_languages
from zero_locl import localization as locl_table
from zero_paths import child, write_text_lf
from zero_retry import replace

STOCK_ROOT_ARCHIVES = frozenset({
    "common.lvl",
    "core.lvl",
    "ingame.lvl",
    "shell.lvl",
    "inshell.lvl",
    "mission.lvl",
    "custom_gc_10.lvl",
})

SWBF2_NO_EFFECT_TARGETS = frozenset({
    "inshell.lvl",
    "custom_gc_10.lvl",
})

SWBF1_NO_EFFECT_TARGETS = frozenset({
    "inshell.lvl",
})

# A 2004 run's copy of the game's tree with the mod's files over it, made in the folder it prepares.
SCRATCH = "replace-"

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


def is_interface_addon_dir(folder):
    """True when `folder` contains companion interface add-on content (controller
    scripts, aspect-ratio HUD archives, or companion battle fix archives),
    regardless of what the folder is named."""
    folder = Path(folder)
    if not folder.is_dir():
        return False
    scripts_dir = child(folder, "scripts")
    if scripts_dir is not None and scripts_dir.is_dir():
        if (child(scripts_dir, "ingame_controller.lvl") is not None
                or child(scripts_dir, "interface_controller.lvl") is not None):
            return True
    hud_dir = child(folder, "HUD")
    if hud_dir is not None and hud_dir.is_dir():
        try:
            if any(p.is_file() and p.suffix.lower() == ".lvl" for p in hud_dir.iterdir()):
                return True
        except OSError:
            pass
    prem = child(folder, "_LVL_PREMUNGE")
    if prem is not None and prem.is_dir():
        if (child(prem, "NoAwardWeapons.lvl") is not None
                or child(prem, "TatMusicFix.lvl") is not None):
            return True
    return False


def _scan_dir_for_interface_addon(root):
    """Search `root/addon/*` and direct subdirectories of `root` for an interface add-on."""
    addon_dir = child(root, "addon")
    if addon_dir is not None and addon_dir.is_dir():
        try:
            entries = sorted(addon_dir.iterdir(), key=lambda p: p.name.lower())
        except OSError:
            entries = []
        for entry in entries:
            if entry.is_dir() and is_interface_addon_dir(entry):
                return entry
    if is_interface_addon_dir(root):
        return root
    return None


def _mod_source_boundary(path):
    """Return the enclosing mod `source/` directory for `path`, or the mod's own
    data root above `_lvl_pc` when invoked outside an installed `source/` layout."""
    resolved = Path(path).resolve()
    cur = resolved if resolved.is_dir() else resolved.parent
    ancestors = [cur, *cur.parents]
    for anc in ancestors:
        if anc.name == "source":
            return anc
    for anc in ancestors:
        if anc.name.lower() == "_lvl_pc":
            parent = anc.parent
            if parent.name.lower() == "data" and parent.parent != parent:
                return parent.parent
            return parent
    return cur.parent if cur.parent != cur else cur


def find_interface_addon_dir(replaces, extra_paths=()):
    """Locate a companion interface add-on folder strictly inside the mod's own
    `source/` tree (or from explicit `BFE_INTERFACE_ADDON_DIR`), matching by its
    scripts and HUD files regardless of folder name. Never reads the game's
    install folder."""
    env = os.environ.get("BFE_INTERFACE_ADDON_DIR", "").strip()
    if env:
        candidate = Path(env)
        if candidate.is_dir():
            return candidate
    seen_roots = set()
    source_roots = []
    all_paths = list(replaces.values()) + list(extra_paths)
    for src in all_paths:
        resolved = Path(src).resolve()
        cur = resolved if resolved.is_dir() else resolved.parent
        boundary = _mod_source_boundary(resolved)
        if boundary not in source_roots:
            source_roots.append(boundary)
        while True:
            if cur not in seen_roots:
                seen_roots.add(cur)
                found = _scan_dir_for_interface_addon(cur)
                if found is not None:
                    return found
            if cur == boundary or cur.parent == cur:
                break
            cur = cur.parent
    # Also check direct child folders inside each mod `source/` boundary (for multi-part
    # layouts where the interface add-on sits in a sibling subfolder under `source/`).
    for boundary in source_roots:
        if not boundary.is_dir():
            continue
        try:
            children = sorted(boundary.iterdir(), key=lambda p: p.name.lower())
        except OSError:
            continue
        for entry in children:
            if not entry.is_dir() or entry in seen_roots:
                continue
            seen_roots.add(entry)
            found = _scan_dir_for_interface_addon(entry)
            if found is not None:
                return found
    return None


def is_user_script_target(target):
    """True for a 2005 root user script slot archive (`user_script_<N>.lvl`)."""
    norm = target.strip().lower().replace("\\", "/").lstrip("/")
    if "/" in norm or not (norm.startswith("user_script_") and norm.endswith(".lvl")):
        return False
    slot = norm[len("user_script_"):-len(".lvl")]
    return slot.isdigit()


def user_script_chunk_names(path):
    """Names of non-empty compiled Lua script (`scr_`) chunks inside a
    `user_script_<N>.lvl` archive."""
    try:
        data = Path(path).read_bytes()
    except OSError:
        return []
    if len(data) < 8 or data[:4] != b"ucfb":
        return []
    names = []
    for body, end in ucfb.iter_archives(data):
        for tag, b, e in ucfb.chunks(data, body, end):
            if tag != b"scr_":
                continue
            body_span = ucfb.child(data, b, e, b"BODY")
            if body_span is None or b"\x1bLua" not in data[body_span[0]:body_span[1]]:
                continue
            name_span = ucfb.child(data, b, e, b"NAME")
            name = ucfb.cstr_at(data, name_span[0], name_span[1]) if name_span else ""
            names.append(name or "script")
    return names


def user_script_has_effect(path):
    """True when a `user_script_<N>.lvl` archive carries at least one non-empty
    compiled Lua script chunk (or localization table) rather than an empty stub."""
    if user_script_chunk_names(path):
        return True
    try:
        data = Path(path).read_bytes()
    except OSError:
        return False
    return len(data) >= 8 and data[:4] == b"ucfb" and bool(locl_languages(data))


def write_user_scripts(replaces, public_dir):
    """Preserve effective `user_script_<N>.lvl` archives (including slot 10 when
    its script has an effect) under `common/user_scripts/` with a manifest."""
    entries = []
    out_dir = Path(public_dir) / "common" / "user_scripts"
    for target, src in sorted(replaces.items()):
        if not is_user_script_target(target):
            continue
        src_path = Path(src)
        if not user_script_has_effect(src_path):
            continue
        out_dir.mkdir(parents=True, exist_ok=True)
        dest = out_dir / target
        tmp = dest.with_name(dest.name + ".tmp")
        shutil.copy2(src_path, tmp)
        replace(tmp, dest)
        slot = int(target[len("user_script_"):-len(".lvl")])
        entries.append({
            "slot": slot,
            "file": target,
            "scripts": user_script_chunk_names(src_path),
        })
    if not entries:
        return None
    entries.sort(key=lambda e: e["slot"])
    doc = {"version": 1, "scripts": entries}
    _write_json(out_dir / "manifest.json", doc)
    return doc


def build_virtual_game(game_lvl_pc, replaces, prof, scratch, *, interface_addon=None):
    """Build a temporary `GameData` tree overlaying `replaces` onto `game_lvl_pc`.
    Returns `(virt_root, virt_lvl_pc)` where `BFE_GAME_DIR` can point to `virt_root`."""
    virt_root = Path(scratch) / "virtual-game"
    virt_game_data = virt_root / "GameData"
    virt_lvl_pc = virt_game_data.joinpath(*prof.data_subpath)
    _mirror_tree(Path(game_lvl_pc), virt_lvl_pc)

    exe = prof.program_path(game_lvl_pc)
    if exe and exe.is_file():
        _link_or_copy(exe, virt_game_data / exe.name)

    if interface_addon is not None and Path(interface_addon).is_dir():
        addon_path = Path(interface_addon)
        _mirror_tree(addon_path, virt_game_data / "addon" / addon_path.name)

    ignored = SWBF2_NO_EFFECT_TARGETS if prof.id == SWBF2 else SWBF1_NO_EFFECT_TARGETS
    for target, src in sorted(replaces.items()):
        if target in ignored or (prof.id == SWBF2 and target.startswith("movies/")):
            continue
        if prof.id == SWBF2 and is_user_script_target(target) and not user_script_has_effect(src):
            continue
        parts = _target_parts(target, Path(game_lvl_pc), prof)
        if not parts:
            continue
        dest = _resolve_overlay_destination(virt_lvl_pc, parts)
        _link_or_copy(src, dest)

    return virt_root, virt_lvl_pc


def extra_string_archives(replaces, interface_addon=None):
    """Top-level replacement `.lvl` files outside the stock root archives
    (such as patch localization archives) plus any companion interface localization archive."""
    found = []
    for target, path in sorted(replaces.items()):
        if (
            "/" not in target
            and target.endswith(".lvl")
            and target not in STOCK_ROOT_ARCHIVES
            and not is_user_script_target(target)
        ):
            found.append((target, path))
    if interface_addon is not None:
        addon_path = Path(interface_addon)
        loc = child(addon_path, "localize_main.lvl")
        if loc is not None and loc.is_file():
            found.append((f"addon/{addon_path.name.lower()}/localize_main.lvl", loc))
    return found


def write_interface_scripts_config(interface_addon, public_dir, options_spec=None):
    """Record battle-relevant defaults and companion assets from an interface add-on
    into `common/interface_scripts.json` so battles honor them without running menu scripts."""
    if interface_addon is None:
        return None
    addon = Path(interface_addon)
    hud_dir = child(addon, "HUD")
    hud_variants = sorted(
        p.stem.lower()
        for p in (hud_dir.iterdir() if hud_dir and hud_dir.is_dir() else ())
        if p.is_file() and p.suffix.lower() == ".lvl"
    )
    prem = child(addon, "_LVL_PREMUNGE")
    has_no_award_weapons = bool(prem and child(prem, "NoAwardWeapons.lvl"))
    has_tat_music_fix = bool(prem and child(prem, "TatMusicFix.lvl"))
    scripts_dir = child(addon, "scripts")
    has_ingame_controller = bool(scripts_dir and child(scripts_dir, "ingame_controller.lvl"))
    # The desktop reader already decoded load_save. A HUD or fix archive
    # alone makes no declarations about the battle.
    fields = {
        "ai-heroes": "aiHero",
        "hero-voice-over": "heroVo",
        "custom-map-color": "customColor",
        "award-effects": "awardEffects",
        "award-weapons": "awardWeapons",
    }
    defaults = {
        fields[group["id"]]: group["default"] == "on"
        for group in (options_spec or {}).get("options", [])
        if group.get("id") in fields and group.get("default") in ("on", "off")
    }
    if not (defaults or hud_variants or has_no_award_weapons or has_tat_music_fix or has_ingame_controller):
        return None
    wanted_hud = os.environ.get("BFE_INTERFACE_HUD", "").strip().lower().removesuffix(".lvl")
    active_hud = (
        wanted_hud if wanted_hud and wanted_hud in hud_variants
        else next((h for h in ("hud_16x09", "hud_16x10", "hud_04x03") if h in hud_variants),
                  hud_variants[0] if hud_variants else None)
    )
    doc = {
        "version": 1,
        "defaults": defaults,
        "hasIngameController": has_ingame_controller,
        "hasNoAwardWeapons": has_no_award_weapons,
        "hasTatMusicFix": has_tat_music_fix,
        "hudVariants": hud_variants,
        "activeHud": active_hud,
    }
    _write_json(Path(public_dir) / "common/interface_scripts.json", doc)
    return doc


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


def extra_languages(replaces, interface_addon, extra_archives, *, first=True):
    """Separate intentional patches from add-on cores, which can include an
    entire inherited PC or controller table. Only new keys travel globally."""
    by_lang = {}
    used = []
    patches = extra_string_archives(replaces, interface_addon=interface_addon)
    for index, (target, path) in enumerate([*patches, *extra_archives]):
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
                overrides, additions = by_lang.setdefault(lang, ({}, {}))
                for key, text in entries.items():
                    if not first or index < len(patches):
                        overrides[key] = text
                    elif text.strip():
                        additions.setdefault(key, text)
        if contributed:
            used.append(target)
    return by_lang, used


def localized_table(table, extra):
    """Merge one locale of hashed keys. Within an archive the PC wording wins."""
    if not extra:
        return table
    overrides, additions = extra
    return {**additions, **table, **overrides}


def merge_extra_strings(replaces, public_dir, base_dir, family, *, interface_addon=None, extra_archives=(),
                        full_merge=False, title_aliases=None, resolved=None):
    """Apply the same language precedence to common strings and the HUD."""
    by_lang, used = resolved if resolved is not None else extra_languages(
        replaces, interface_addon, extra_archives, first=family == SWBF2)
    aliases = [(f"{fnv1a('mapname.name.' + key):08x}", f"{fnv1a('mapname.name.' + source):08x}")
               for key, source in (title_aliases or {}).items()]

    def changes(extra, original):
        overrides, additions = extra or ({}, {})
        fresh = {f"{k:08x}": v for k, v in additions.items() if f"{k:08x}" not in original}
        fresh.update({f"{k:08x}": v for k, v in overrides.items()})
        for key, source in aliases:
            title = fresh.get(source, original.get(source))
            if key not in original and key not in fresh and isinstance(title, str) and title.strip():
                fresh[key] = title
        return fresh

    if not by_lang and not aliases:
        return []

    base_common = _read_json(base_dir / "common/common.json") or {}
    pub_common_path = public_dir / "common/common.json"
    pub_common = _read_json(pub_common_path)
    active_lang = ((pub_common or base_common).get("language") or "english").lower()
    active_extra = by_lang.get(active_lang)
    if family != SWBF2 and not active_extra:
        active_extra = by_lang.get("english")
    if active_extra or aliases:
        existing = {**(base_common.get("strings") or {}), **((pub_common or {}).get("strings") or {})}
        active_extra = changes(active_extra, existing)
        if pub_common is not None:
            strings = dict(pub_common.get("strings") or {})
            strings.update(active_extra)
            pub_common["strings"] = strings
            _write_json(pub_common_path, pub_common)
        elif full_merge and base_common:
            merged_common = dict(base_common)
            strings = dict(merged_common.get("strings") or {})
            strings.update(active_extra)
            merged_common["strings"] = strings
            _write_json(pub_common_path, merged_common)
        elif active_extra:
            _write_json(pub_common_path, {"strings": dict(active_extra)})

    if family == SWBF2:
        pub_pres_path = public_dir / "common/hud/presentation.json"
        pub_pres = _read_json(pub_pres_path)
        base_pres = _read_json(base_dir / "common/hud/presentation.json") or {}
        if pub_pres is not None or base_pres:
            updated_langs = {}
            if aliases:
                by_lang = dict(by_lang)
                for index in (pub_pres, base_pres):
                    for lang in (index or {}).get("languages", {}):
                        by_lang.setdefault(lang, ({}, {}))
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
                merged = {**current, **changes(additions, current)}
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
                elif full_merge and base_pres:
                    merged_pres = dict(base_pres)
                    langs_map = dict(merged_pres.get("languages") or {})
                    langs_map.update(updated_langs)
                    merged_pres["languages"] = langs_map
                    _write_json(pub_pres_path, merged_pres)
                else:
                    _write_json(pub_pres_path, {"languages": updated_langs})

    return used


def extract_replaced_streams(replaces, base_dir, public_dir, *, only=None):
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
            if only is not None and name not in only:
                continue
            out_streams.mkdir(parents=True, exist_ok=True)
            zero_sound.write_stream(data, stream, out_streams, name)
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


def _keep_prepared(entry, base_entry):
    """The menu entry of a map, prepared where the library has it prepared: the mod's own folder
    holds only the maps it brings, so the catalog written there calls every other map unprepared."""
    if not isinstance(base_entry, dict):
        return entry
    entry = json.loads(json.dumps(entry))
    pairs = [(entry, base_entry)]
    base_eras = base_entry.get("eras") if isinstance(base_entry.get("eras"), dict) else {}
    for era, battle in (entry.get("eras") if isinstance(entry.get("eras"), dict) else {}).items():
        known = base_eras.get(era)
        if isinstance(known, dict) and isinstance(battle, dict) and known.get("mission") and known["mission"] == battle.get("mission"):
            pairs.append((battle, known))
    for ours, known in pairs:
        if ours.get("extracted") is False and "extracted" in known:
            ours["extracted"] = known["extracted"]
    return entry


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
            e for e in (_keep_prepared(e, base_by_id.get(e.get("id"))) for e in mod["maps"] if isinstance(e, dict))
            if base_by_id.get(e.get("id")) != e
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
        if rel in RECEIPT_FILES or rel == ".prepare-mod-options.json" or top in (".locks", ".options") or top.startswith(SCRATCH):
            continue
        files.append(rel)
        parts = rel.split("/")
        if len(parts) == 3 and parts[0] == "audio" and parts[2] in ("sound.json", "bank.bin") and parts[1] not in ("streams", "enhanced"):
            banks.add(parts[1])
    return files, sorted(banks)


BAD_ARCHIVES = {
    "empty": "is empty",
    "damaged": "is not a Star Wars Battlefront archive",
    "cut": "is cut short",
    "unreadable": "cannot be read",
}


def bad_archives(replaces, game, family):
    """{target: what is wrong with it} for the mod's archives that are not whole: empty, cut short (an
    unfinished download or unpacking) or no archive at all. What a cut one still holds is prepared."""
    from prepare_check import archive_problem
    found = {}
    for target, path in sorted(replaces.items()):
        problem = archive_problem(path, game) if target.endswith(".lvl") else None
        if problem:
            # BFII mods can leave a numbered script slot empty. no_effect_notes
            # already explains why the virtual game skips that placeholder.
            if family == SWBF2 and problem["code"] == "empty" and is_user_script_target(target):
                continue
            found[target] = (f"The mod's file {target} {BAD_ARCHIVES.get(problem['code'], 'is missing')}. "
                             "Download the mod again and add it again.")
    return found


def step_error(step, bad, reason):
    """Why a step failed. A mod's archive that is not whole comes before the tool's reason (the step's
    own army first): map and effects steps read the armies too, and the first failure is the one shown."""
    kind, _, name = step.partition(":")
    archive = bad.get(f"side/{name}.lvl") if kind == "side" else None
    archive = archive or next(iter(bad.values()), None)
    return f"{archive} ({reason})" if archive else reason


def no_effect_notes(replaces, family, contributed_strings=(), handled_targets=()):
    """Human-readable notes for replacement targets that do not take effect here
    (excluding `shell.lvl`/`inshell.lvl`, which detection already notes)."""
    notes = []
    ignored = SWBF2_NO_EFFECT_TARGETS if family == SWBF2 else SWBF1_NO_EFFECT_TARGETS
    contributed = set(contributed_strings)
    handled = set(handled_targets)
    for target, path in sorted(replaces.items()):
        if target in ("shell.lvl", "inshell.lvl") or target in handled:
            continue
        if target in ignored:
            notes.append(f"{target}: not used by Battlefront Eternal.")
        elif family == SWBF2 and is_user_script_target(target):
            src = Path(path)
            if src.is_file() and not user_script_has_effect(src):
                notes.append(f"{target}: empty script slot (no effect).")
        elif family == SWBF2 and target.startswith("movies/"):
            notes.append(f"{target}: menu movies are not played for Battlefront II.")
        elif "/" not in target and target.endswith(".lvl") and target not in STOCK_ROOT_ARCHIVES and target not in contributed:
            notes.append(f"{target}: extra root archive contained no localization tables to merge.")
    return notes
