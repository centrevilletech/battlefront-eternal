"""Alternative asset preparation for configurable mod options (docs/mods-internals.md).

Invoked from tools/zero_mod2.py when BFE_MOD_OPTIONS names a JSON spec written
by the desktop mod manager. Prepares non-default HUD aspect layouts and audio
option combinations under `<prepared>/.options/` and writes
`<prepared>/.prepare-mod-options.json` describing the exact overlays, omissions,
stock bank restorations and cross-option combinations so switching any option in
the MODS screen is instant.
"""

from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import tempfile
from threading import Lock

from zero_hash import fnv1a
from zero_hud2 import ConfigError, _write_family_hud, config_chunks, read_archive, to_jsonable, write_json
from zero_mod_replace import (
    build_virtual_game,
    extract_replaced_streams,
    sound_affected_maps,
)
from zero_mod_sound import settle
from zero_paths import child, resolve
from zero_retry import replace, rmtree

OPTIONS_ENV = "BFE_MOD_OPTIONS"
OPTIONS_RECEIPT = ".prepare-mod-options.json"
OPTIONS_DIR = ".options"


def load_options_spec(env=None):
    """Read `{"sourceDir": ..., "options": [...]}` from BFE_MOD_OPTIONS, or None."""
    source = os.environ if env is None else env
    raw = (source.get(OPTIONS_ENV) or "").strip()
    if not raw:
        return None
    path = Path(raw)
    try:
        data = json.loads(path.read_bytes())
    except (OSError, ValueError) as error:
        raise ValueError(f"Could not read mod options spec {path}: {error}") from error
    if not isinstance(data, dict) or not isinstance(data.get("options"), list):
        raise ValueError(f"Invalid mod options spec {path}")
    return data


def _resolve_source(source_dir, rel):
    if not isinstance(rel, str) or not rel.strip():
        return None
    clean = rel.replace("\\", "/").lstrip("/")
    if not clean or ".." in Path(clean).parts:
        return None
    path = Path(source_dir) / clean
    return path if path.is_file() else None


def _norm_target(target):
    if not isinstance(target, str):
        return ""
    norm = target.strip().replace("\\", "/").lstrip("/").lower()
    if norm.startswith("data/_lvl_pc/"):
        return norm[len("data/_lvl_pc/"):]
    return norm


def options_stamp(spec):
    """Deterministic fingerprint of the options spec and referenced source files."""
    if not spec:
        return []
    from zero_mod_resume import digest
    src_dir = spec.get("sourceDir") or ""
    sources = {}
    for group in spec.get("options") or []:
        for choice in group.get("choices") or []:
            for sub in choice.get("files") or []:
                src = (sub.get("action") or {}).get("source")
                if src and src not in sources:
                    path = _resolve_source(src_dir, src)
                    sources[src] = digest(path) if path else None
    # Include flags, defaults and dependencies even for choices with no files.
    return [hashlib.sha256(json.dumps(spec, sort_keys=True).encode()).hexdigest(), sources]


def default_hud_archive(spec):
    """Path to the default HUD aspect archive if declared in `spec`, else None."""
    if not spec:
        return None
    src_dir = spec.get("sourceDir") or ""
    for group in spec.get("options") or []:
        default_id = group.get("default")
        for choice in group.get("choices") or []:
            if choice.get("id") != default_id:
                continue
            for sub in choice.get("files") or []:
                if _norm_target(sub.get("target")) != "ingame.lvl":
                    continue
                action = sub.get("action") or {}
                if action.get("kind") == "use-mod-file":
                    found = _resolve_source(src_dir, action.get("source"))
                    if found is not None:
                        return found
    return None


def option_owned_targets(spec):
    """Normalized replacement target keys owned by configurable options so
    preparation does not flag them as unused localization archives."""
    owned = set()
    if not spec:
        return owned
    for group in spec.get("options") or []:
        if group.get("section") == "Battle":
            owned.add("ingame_controller.lvl")
        for choice in group.get("choices") or []:
            for sub in choice.get("files") or []:
                target = _norm_target(sub.get("target"))
                if target:
                    owned.add(target)
                action = sub.get("action") or {}
                src = action.get("source")
                if isinstance(src, str) and src.strip():
                    base = src.replace("\\", "/").rsplit("/", 1)[-1].lower()
                    if base:
                        owned.add(base)
    return owned


def _hud_chunks_from_archive(path):
    data = read_archive(path)
    chunks = config_chunks(data, b"hud_")
    if not chunks:
        raise ConfigError(f"{path.name}: contains no HUD definitions")
    return {chunk["file"]: chunk for chunk in chunks}, data


def write_hud_with_fallback(active_lvl_pc, out_dir, spec):
    """Run `zero_hud2.write_hud_files`, falling back to the default HUD aspect
    archive in `spec` when the mod's `ingame.lvl` omits `hud_` chunks."""
    from zero_hud2 import write_hud_files
    try:
        return write_hud_files(active_lvl_pc, out_dir)
    except ConfigError:
        fallback = default_hud_archive(spec)
        if fallback is None:
            raise
        huds, _ = _hud_chunks_from_archive(fallback)
        return _write_family_hud(active_lvl_pc, out_dir, huds)


def _same_file(a, b):
    try:
        if not (a and b and a.is_file() and b.is_file()):
            return False
        if a.stat().st_size != b.stat().st_size:
            return False
        with a.open("rb") as x, b.open("rb") as y:
            while True:
                left, right = x.read(1 << 20), y.read(1 << 20)
                if left != right:
                    return False
                if not left:
                    return True
    except OSError:
        return False


def _drop_identical(root, base):
    from zero_mod_sound import keep_audio_pairs

    same = {p for p in root.rglob("*") if p.is_file() and _same_file(p, base / p.relative_to(root))}
    keep_audio_pairs(root, base, same)
    for path in same:
        path.unlink()
    for folder in sorted((p for p in root.rglob("*") if p.is_dir()), key=lambda p: len(p.parts), reverse=True):
        try:
            folder.rmdir()
        except OSError:
            pass


def _read_json(path):
    try:
        data = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def _save_json(path, payload):
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(path.name + ".tmp")
    temp.write_bytes((json.dumps(payload, indent=1, sort_keys=True) + "\n").encode("utf-8"))
    replace(temp, path)


def write_hud_fonts(companion, public_dir):
    """Keep the controller's three sets separate from each other and the shell.
    Pages from different sets can have identical texture names."""
    from zero_font import collect_fonts
    from zero_texture import write_png

    roles = ("tiny", "small", "medium", "large")
    for tier in ("default", "2k", "4k"):
        archive = child(companion, "fonts", f"arialblack_{tier}.lvl")
        if not archive or not archive.is_file():
            continue
        fonts, pages = collect_fonts(read_archive(archive))
        by_name = {name.lower(): font for name, font in fonts.items()}
        selected = {}
        for role in roles:
            key = "gamefont_" + role
            font = by_name.get(key if role == "tiny" else key + "_rema")
            if (font and font["glyphs"] and font["pages"]
                    and any(row[3] < row[4] and row[5] < row[6] for row in font["glyphs"])
                    and all(
                        0 <= row[1] < len(font["pages"]) and bool(font["pages"][row[1]])
                        for row in font["glyphs"]
                        if row[3] < row[4] and row[5] < row[6]
                    )):
                selected[key] = font
        if len(selected) != len(roles):
            continue
        names = sorted({name for font in selected.values() for name in font["pages"] if name})
        if len(names) > 32 or sum(pages[name][0] * pages[name][1] for name in names) > 16 << 20:
            raise ValueError("battle font pages exceed pixel budget")
        textures = {}
        directory = public_dir / "common/hud/fonts"
        directory.mkdir(parents=True, exist_ok=True)
        for index, name in enumerate(names):
            filename = f"{tier}-{index}.png"
            write_png(directory / filename, *pages[name])
            textures[name] = f"hud/fonts/{filename}"
        _save_json(directory / f"{tier}.json", {"fonts": selected, "textures": textures})


def _prepare_hud_group(group, source_dir, base, public_dir, choices_receipt):
    gid = group["id"]
    default_id = group.get("default")
    base_pres = _read_json(base / "common/hud/presentation.json") or {}
    base_trees = base_pres.get("trees") if isinstance(base_pres.get("trees"), dict) else {}
    default_hud_present = (public_dir / "common/hud/1playerhud.json").is_file()

    by_choice = choices_receipt.setdefault(gid, {})
    automatic = any(choice["id"] == "auto" for choice in group.get("choices") or [])
    auto_rel = f"{OPTIONS_DIR}/{gid}/auto"
    auto_trees = {}
    if automatic:
        rmtree(public_dir / auto_rel, ignore_errors=True)
    for choice in group.get("choices") or []:
        cid = choice["id"]
        sub = next(
            (s for s in (choice.get("files") or []) if _norm_target(s.get("target")) == "ingame.lvl"),
            None,
        )
        if sub is None:
            continue
        action = sub.get("action") or {}
        kind = action.get("kind")

        if kind == "use-mod-file":
            if not automatic and cid == default_id and default_hud_present:
                continue
            src = _resolve_source(source_dir, action.get("source"))
            if src is None:
                continue
            huds, raw = _hud_chunks_from_archive(src)
            digest = hashlib.sha256(raw).hexdigest()[:16]
            if automatic and cid in ("16x9", "16x10", "4x3") and {"1playerhud", "hudtransforms"} <= huds.keys():
                for name in ("1playerhud", "hudtransforms"):
                    rel = f"opt-hud/auto/{cid}/{digest}/{name}.json"
                    payload = {"file": name, "entries": to_jsonable(huds[name]["entries"])}
                    write_json(public_dir / auto_rel, Path("common/hud") / rel, payload)
                    auto_trees[f"{name}.{cid}"] = rel
            if cid == default_id and default_hud_present:
                continue
            rel_sub = f"{OPTIONS_DIR}/{gid}/{cid}"
            out_dir = public_dir / rel_sub
            rmtree(out_dir, ignore_errors=True)
            out_dir.mkdir(parents=True, exist_ok=True)
            trees = {}
            for name, chunk in sorted(huds.items()):
                payload = {"file": name, "entries": to_jsonable(chunk["entries"])}
                write_json(out_dir, Path("common/hud") / f"{name}.json", payload)
                tree_rel = f"opt-hud/{cid}/{digest}/{name}.json"
                write_json(out_dir, Path("common/hud") / tree_rel, payload)
                trees[name] = tree_rel
            write_json(out_dir, Path("common/hud/presentation.json"), {"trees": trees})
            by_choice[cid] = {"preparedOverlay": rel_sub}
        elif kind == "use-stock":
            if cid == default_id and not default_hud_present:
                continue
            tree_names = sorted(base_trees.keys()) or [
                "1playerhud", "2playerhud", "3playerhud", "4playerhud", "hudtransforms",
            ]
            omit = [f"common/hud/{name}.json" for name in tree_names]
            delta = {"omitPrepared": omit}
            if base_trees:
                rel_sub = f"{OPTIONS_DIR}/{gid}/{cid}"
                out_dir = public_dir / rel_sub
                rmtree(out_dir, ignore_errors=True)
                out_dir.mkdir(parents=True, exist_ok=True)
                write_json(out_dir, Path("common/hud/presentation.json"), {"trees": dict(base_trees)})
                delta["preparedOverlay"] = rel_sub
            by_choice[cid] = delta
    if auto_trees:
        write_json(public_dir / auto_rel, Path("common/hud/presentation.json"), {"trees": auto_trees})
        by_choice["auto"] = {"preparedOverlay": auto_rel}


def _stream_hash_to_name(base):
    streams_dir = base / "audio/streams"
    mapping = {}
    if streams_dir.is_dir():
        for entry in sorted(streams_dir.glob("*.json")):
            stem = entry.stem
            mapping[fnv1a(stem.lower())] = stem
            parsed = _read_json(entry)
            if parsed and isinstance(parsed.get("name"), str) and parsed["name"]:
                mapping[fnv1a(parsed["name"].lower())] = parsed["name"]
    return mapping


def _diff_sound_archive(mod_path, alt_path, stream_names):
    """Return `(changed_sublevel_hashes, changed_stream_names)` between two `.lvl` sound archives."""
    import zero_sound

    mod_data = mod_path.read_bytes()
    alt_data = alt_path.read_bytes()
    mod_c = zero_sound.archive_contents(mod_data)
    alt_c = zero_sound.archive_contents(alt_data)

    changed_sublevels = set()
    mod_subs = mod_c.get("sublevels") or {}
    alt_subs = alt_c.get("sublevels") or {}
    for h in set(mod_subs.keys()) | set(alt_subs.keys()):
        m_span = mod_subs.get(h)
        a_span = alt_subs.get(h)
        if m_span is None or a_span is None:
            changed_sublevels.add(h)
        elif memoryview(mod_data)[m_span[0]:m_span[1]] != memoryview(alt_data)[a_span[0]:a_span[1]]:
            changed_sublevels.add(h)

    def _stream_sig(data, s):
        d = s.get("data")
        raw = memoryview(data)[d[0]:d[1]] if d else b""
        return (s.get("head"), s.get("items"), hashlib.sha256(raw).digest())

    mod_streams = {
        (s.get("head") or {}).get("Name"): _stream_sig(mod_data, s)
        for s in mod_c.get("streams") or []
    }
    alt_streams = {
        (s.get("head") or {}).get("Name"): _stream_sig(alt_data, s)
        for s in alt_c.get("streams") or []
    }
    changed_streams = set()
    for h in set(mod_streams.keys()) | set(alt_streams.keys()):
        if mod_streams.get(h) != alt_streams.get(h):
            name = stream_names.get(h)
            if name:
                changed_streams.add(name)
    return changed_sublevels, changed_streams


def _banks_for_maps(base, map_ids):
    index = _read_json(base / "audio/index.json") or {}
    maps_map = index.get("maps") or {}
    missions_map = index.get("missions") or {}
    wanted = {m.lower() for m in map_ids}
    banks = set()
    for map_id, bank in maps_map.items():
        if map_id.lower() in wanted and isinstance(bank, str):
            banks.add(bank.lower())
    for script, bank in missions_map.items():
        if not isinstance(bank, str):
            continue
        s_low, b_low = script.lower(), bank.lower()
        if any(s_low.startswith(m) or b_low.startswith(m) for m in wanted):
            banks.add(b_low)
    return banks


def _default_mod_banks(public_dir):
    audio = public_dir / "audio"
    if not audio.is_dir():
        return set()
    return {
        entry.name.lower()
        for entry in audio.iterdir()
        if entry.is_dir() and entry.name.lower() not in ("streams", "enhanced")
        and ((entry / "sound.json").is_file() or (entry / "bank.bin").is_file())
    }


def _default_mod_streams(public_dir):
    streams = public_dir / "audio/streams"
    if not streams.is_dir():
        return set()
    return {entry.stem for entry in streams.iterdir() if entry.suffix in (".bin", ".json")}


def _prepare_audio_subset(
    map_ids,
    override_replaces,
    dest_dir,
    public_dir,
    game_lvl_pc,
    base,
    prof,
    stock_by_map,
    active_mission_lvl,
    manifest_cache,
    jobs,
):
    from prepare import run_tool
    from zero_family import read_mission_manifest

    if not map_ids:
        return False
    rmtree(dest_dir, ignore_errors=True)
    dest_dir.mkdir(parents=True, exist_ok=True)

    # The finished files are renamed into the mod's folder, so they are made on its drive: the system's
    # temporary folder is often another one.
    locks = public_dir / ".locks"
    locks.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="audio-", dir=locks) as tmp_raw:
        scratch = Path(tmp_raw)
        virt_root, _ = build_virtual_game(game_lvl_pc, override_replaces, prof, scratch)

        work_items = []
        for map_id in sorted(map_ids):
            if map_id not in manifest_cache:
                rows = stock_by_map.get(map_id) or []
                recs = []
                for row in rows:
                    try:
                        recs.append(read_mission_manifest(active_mission_lvl, row["script"]))
                    except (OSError, ValueError, RuntimeError):
                        pass
                manifest_cache[map_id] = recs
            recs = manifest_cache[map_id]
            if not recs:
                continue
            mpaths = []
            for rec in recs:
                p = scratch / f"{map_id}-{rec['script'].lower()}.json"
                p.write_text(json.dumps(rec, sort_keys=True), encoding="utf-8")
                mpaths.append(p)
            work_items.append((map_id, mpaths))

        written, install_lock = [], Lock()

        def run_one(item):
            map_id, mpaths = item
            work = scratch / f"work-{map_id}"
            work.mkdir(parents=True, exist_ok=True)
            flags = [v for p in mpaths for v in ("--manifest", p)]
            env = dict(os.environ, BFE_CONTENT_DIR=str(work), BFE_GAME_DIR=str(virt_root))
            res = run_tool("extract.py", map_id, "--only", "audio", *flags, env=env)
            if not res:
                return False
            with install_lock:
                settle(work, dest_dir, map_id, written)
                files = []
                for src in sorted(p for p in work.rglob("*") if p.is_file()):
                    rel = src.relative_to(work).as_posix()
                    # Skip shared index.json and streams (only per-bank sound.json/bank.bin needed).
                    if rel == "audio/index.json" or rel.startswith("audio/streams/"):
                        continue
                    target = dest_dir / rel
                    target.parent.mkdir(parents=True, exist_ok=True)
                    replace(src, target)
                    files.append(rel)
                written.append((map_id, files))
            return True

        workers = max(1, min(int(jobs or 1), len(work_items)))
        with ThreadPoolExecutor(max_workers=workers) as pool:
            results = list(pool.map(run_one, work_items))
        if not all(results):
            return False

    _drop_identical(dest_dir, base)
    return any(dest_dir.rglob("*"))


def _choice_sound_overrides(choice, source_dir, game_lvl_pc):
    """Map normalized `sound/*` target -> source Path for a choice's file substitutions."""
    overrides = {}
    all_stock = True
    for sub in choice.get("files") or []:
        norm = _norm_target(sub.get("target"))
        if not norm.startswith("sound/"):
            continue
        action = sub.get("action") or {}
        kind = action.get("kind")
        stock_path = resolve(game_lvl_pc, norm)
        if kind == "use-stock":
            if stock_path.is_file():
                overrides[norm] = stock_path
        elif kind == "use-mod-file":
            src = _resolve_source(source_dir, action.get("source"))
            if src is not None:
                overrides[norm] = src
                if not _same_file(src, stock_path):
                    all_stock = False
    return overrides, all_stock


def _prepare_audio_groups(
    groups,
    source_dir,
    replaces,
    base,
    game_lvl_pc,
    public_dir,
    prof,
    stock_by_map,
    active_mission_lvl,
    jobs,
    choices_receipt,
    say,
):
    sfx_group = None
    vo_group = None
    for g in groups:
        targets = {
            _norm_target(sub.get("target"))
            for c in g.get("choices") or []
            for sub in c.get("files") or []
        }
        if "sound/common.bnk" in targets and sfx_group is None:
            sfx_group = g
        elif any(t.startswith("sound/") and t.endswith(".lvl") for t in targets) and vo_group is None:
            vo_group = g

    if sfx_group is None and vo_group is None:
        return

    import zero_sound

    default_banks = _default_mod_banks(public_dir)
    default_streams = _default_mod_streams(public_dir)
    stream_names = _stream_hash_to_name(base)
    manifest_cache = {}

    vo_targets = set()
    if vo_group is not None:
        for c in vo_group.get("choices") or []:
            for sub in c.get("files") or []:
                t = _norm_target(sub.get("target"))
                if t.startswith("sound/") and t.endswith(".lvl"):
                    vo_targets.add(t)

    # Other mod sound archives not owned by SFX or VO options (e.g. hot/pol/tat).
    fixed_sound_replaces = {
        t: p for t, p in replaces.items()
        if t.startswith("sound/") and t != "sound/common.bnk" and t not in vo_targets
    }
    fixed_sublevels = set()
    for target, path in sorted(fixed_sound_replaces.items()):
        if target.endswith(".lvl"):
            try:
                fixed_sublevels.update(zero_sound.archive_contents(path.read_bytes()).get("sublevels", {}).keys())
            except (OSError, ValueError, KeyError):
                pass
    fixed_maps = set(sound_affected_maps(fixed_sound_replaces, base, fixed_sublevels)) if fixed_sound_replaces else set()

    stock_common = resolve(game_lvl_pc, "sound/common.bnk")
    default_common = replaces.get("sound/common.bnk")
    default_common_is_stock = _same_file(default_common, stock_common) if default_common else True

    # Track VO maps whose banks change between default VO and alt VO (e.g. myg1).
    vo_changed_maps = set()

    if vo_group is not None:
        vgid = vo_group["id"]
        vdef = vo_group.get("default")
        v_receipt = choices_receipt.setdefault(vgid, {})
        for choice in vo_group.get("choices") or []:
            cid = choice["id"]
            if cid == vdef:
                continue
            overrides, all_stock = _choice_sound_overrides(choice, source_dir, game_lvl_pc)
            if not overrides:
                continue
            changed_subs = set()
            changed_streams = set()
            for target, alt_path in sorted(overrides.items()):
                mod_path = replaces.get(target)
                if mod_path and mod_path.is_file() and alt_path.is_file():
                    subs, strms = _diff_sound_archive(mod_path, alt_path, stream_names)
                    changed_subs |= subs
                    changed_streams |= strms
            # The configurator archives also contain era music and map ambience.
            # Only their voice streams follow this choice. Keep the changed
            # sublevel objects paired with their segment lists (e.g. Mygeeto).
            if vgid == "clone-voice-over":
                changed_streams = {name for name in changed_streams
                                   if name.lower().endswith("_vo") or "_vo_" in name.lower()}
            maps_for_vo = set(sound_affected_maps({}, base, changed_subs)) if changed_subs else set()
            vo_changed_maps |= maps_for_vo
            banks_for_vo = _banks_for_maps(base, maps_for_vo) & default_banks

            if all_stock:
                omit = []
                for stem in sorted(changed_streams & default_streams):
                    omit.append(f"audio/streams/{stem}.bin")
                    omit.append(f"audio/streams/{stem}.json")
                for bank in sorted(banks_for_vo):
                    omit.append(f"audio/{bank}/")
                delta = {}
                if omit:
                    delta["omitPrepared"] = omit
                if banks_for_vo:
                    delta["restoreStockBanks"] = sorted(banks_for_vo)
                conds = []
                if sfx_group is not None and not default_common_is_stock and maps_for_vo:
                    rel_cross = f"{OPTIONS_DIR}/{sfx_group['id']}-{sfx_group['default']}+{vgid}-{cid}"
                    say(f"options: preparing {len(maps_for_vo)} map bank(s) for {sfx_group['default']} SFX + {cid} VO")
                    merged = {**replaces, **overrides}
                    if _prepare_audio_subset(
                        maps_for_vo,
                        merged,
                        public_dir / rel_cross,
                        public_dir,
                        game_lvl_pc,
                        base,
                        prof,
                        stock_by_map,
                        active_mission_lvl,
                        manifest_cache,
                        jobs,
                    ):
                        conds.append({
                            "when": {sfx_group["id"]: sfx_group["default"]},
                            "preparedOverlay": rel_cross,
                        })
                if conds:
                    delta["conditionalOverlays"] = conds
                v_receipt[cid] = delta
            else:
                rel_sub = f"{OPTIONS_DIR}/{vgid}/{cid}"
                out_dir = public_dir / rel_sub
                rmtree(out_dir, ignore_errors=True)
                out_dir.mkdir(parents=True, exist_ok=True)
                if maps_for_vo:
                    _prepare_audio_subset(
                        maps_for_vo,
                        {**replaces, **overrides},
                        out_dir,
                        public_dir,
                        game_lvl_pc,
                        base,
                        prof,
                        stock_by_map,
                        active_mission_lvl,
                        manifest_cache,
                        jobs,
                    )
                written, _ = extract_replaced_streams(
                    overrides, base, out_dir, only=changed_streams if vgid == "clone-voice-over" else None,
                )
                _drop_identical(out_dir, base)
                # A backup can restore stock voices while keeping other parts
                # of its archive modified. Pruned pairs still undo the default.
                restored = (set(written) & default_streams) - _default_mod_streams(out_dir)
                delta = {}
                if restored:
                    delta["omitPrepared"] = [f"audio/streams/{name}.{ext}"
                                             for name in sorted(restored) for ext in ("bin", "json")]
                if any(out_dir.rglob("*")):
                    delta["preparedOverlay"] = rel_sub
                if delta:
                    v_receipt[cid] = delta

    if sfx_group is not None:
        sgid = sfx_group["id"]
        sdef = sfx_group.get("default")
        s_receipt = choices_receipt.setdefault(sgid, {})
        for choice in sfx_group.get("choices") or []:
            cid = choice["id"]
            if cid == sdef:
                continue
            overrides, all_stock = _choice_sound_overrides(choice, source_dir, game_lvl_pc)
            if "sound/common.bnk" not in overrides:
                continue
            alt_common = overrides["sound/common.bnk"]
            if all_stock:
                omit = [f"audio/{b}/" for b in sorted(default_banks)]
                delta = {
                    "omitPrepared": omit,
                    "restoreStockBanks": sorted(default_banks),
                }
                if fixed_maps:
                    rel_sub = f"{OPTIONS_DIR}/{sgid}/{cid}"
                    say(f"options: preparing {len(fixed_maps)} map bank(s) for {cid} SFX")
                    if _prepare_audio_subset(
                        fixed_maps,
                        {**replaces, "sound/common.bnk": alt_common},
                        public_dir / rel_sub,
                        public_dir,
                        game_lvl_pc,
                        base,
                        prof,
                        stock_by_map,
                        active_mission_lvl,
                        manifest_cache,
                        jobs,
                    ):
                        delta["preparedOverlay"] = rel_sub
                conds = []
                cross_vo_maps = vo_changed_maps - fixed_maps
                if vo_group is not None and cross_vo_maps:
                    rel_cross = f"{OPTIONS_DIR}/{sgid}-{cid}+{vo_group['id']}-{vo_group['default']}"
                    say(f"options: preparing {len(cross_vo_maps)} map bank(s) for {cid} SFX + {vo_group['default']} VO")
                    if _prepare_audio_subset(
                        cross_vo_maps,
                        {**replaces, "sound/common.bnk": alt_common},
                        public_dir / rel_cross,
                        public_dir,
                        game_lvl_pc,
                        base,
                        prof,
                        stock_by_map,
                        active_mission_lvl,
                        manifest_cache,
                        jobs,
                    ):
                        conds.append({
                            "when": {vo_group["id"]: vo_group["default"]},
                            "preparedOverlay": rel_cross,
                        })
                if conds:
                    delta["conditionalOverlays"] = conds
                s_receipt[cid] = delta
            else:
                rel_sub = f"{OPTIONS_DIR}/{sgid}/{cid}"
                all_maps = set(sound_affected_maps({"sound/common.bnk": alt_common}, base, set()))
                say(f"options: preparing {len(all_maps)} map bank(s) for {cid} SFX")
                if _prepare_audio_subset(
                    all_maps,
                    {**replaces, "sound/common.bnk": alt_common},
                    public_dir / rel_sub,
                    public_dir,
                    game_lvl_pc,
                    base,
                    prof,
                    stock_by_map,
                    active_mission_lvl,
                    manifest_cache,
                    jobs,
                ):
                    s_receipt[cid] = {"preparedOverlay": rel_sub}


def prepare_mod_options(
    spec,
    replaces,
    base,
    game_lvl_pc,
    public_dir,
    prof,
    stock_by_map,
    active_mission_lvl,
    jobs,
    say,
):
    """Prepare all non-default mod option overlays into `public_dir/.options/`
    and write `public_dir/.prepare-mod-options.json`."""
    if not spec:
        return
    source_dir = spec.get("sourceDir") or ""
    groups = spec.get("options") or []
    if not groups:
        return

    choices_receipt = {}
    for group in groups:
        has_hud = any(
            _norm_target(sub.get("target")) == "ingame.lvl"
            for choice in group.get("choices") or []
            for sub in choice.get("files") or []
        )
        if has_hud:
            _prepare_hud_group(group, source_dir, base, public_dir, choices_receipt)

    _prepare_audio_groups(
        groups,
        source_dir,
        replaces,
        base,
        game_lvl_pc,
        public_dir,
        prof,
        stock_by_map,
        active_mission_lvl,
        jobs,
        choices_receipt,
        say,
    )

    _save_json(public_dir / OPTIONS_RECEIPT, {"schema": 1, "choices": choices_receipt})
