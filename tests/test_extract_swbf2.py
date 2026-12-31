"""Synthetic unit tests for 2005 map/side/common extraction (tools/extract_swbf2.py)
and CLI dispatch through tools/extract.py with BFE_FAMILY=swbf2. Nothing retail."""

import json
import math
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
from test_addon_import import chunk, ucfb, write  # noqa: E402
from test_language import text as locl_archive  # noqa: E402
from test_swbf2_readers import cfg_data, cfg_scop, lvl  # noqa: E402
from zero_hash import fnv1a  # noqa: E402
import zero_model  # noqa: E402
import zero_swbf2  # noqa: E402


def _make_tex(name):
    # 1x1 A8R8G8B8 texture
    fmt_info = struct.pack("<IHHHHI", 21, 1, 1, 1, 1, 1)
    lvl0 = chunk(b"LVL_", chunk(b"INFO", struct.pack("<II", 0, 4)) + chunk(b"BODY", bytes([255, 128, 64, 255])))
    fmt = chunk(b"FMT_", chunk(b"INFO", fmt_info) + chunk(b"FACE", lvl0))
    return chunk(b"tex_", chunk(b"NAME", name.encode() + b"\x00") + chunk(b"INFO", struct.pack("<II", 1, 21)) + fmt)


def _make_modl_swbf2(name, tex_name, verts=None, attachment=None, sphere=None):
    verts = verts or [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (0.0, 2.0, 0.0)]
    info72 = struct.pack("<4i6f6f2i", 1, 1, 1, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 2, 2, 0, 0, 1)
    mtrl = struct.pack("<6I", zero_model.SWBF2_NORMAL, 0xFFFFFFFF, 0xFFFFFFFF, 0, 0, 0) + b"\x00"
    # VBUF: flags = POS | NORMAL | UV = 0x222, stride = 32 bytes (3f pos, 3f nrm, 2f uv)
    extra = zero_model.TANGENTS | zero_model.STATIC_LIT | zero_model.COLOR if attachment else 0
    vbuf_body = bytearray(struct.pack("<III", len(verts), 64 if attachment else 32, 0x222 | extra))
    for x, y, z in verts:
        vbuf_body.extend(struct.pack("<6f", x, y, z, 0.0, 1.0, 0.0))
        if attachment:
            vbuf_body.extend(struct.pack("<6fII", 1, 0, 0, 0, 0, 1, 0xFFFF0000, 0xFF00FF00))
        vbuf_body.extend(struct.pack("<2f", 0.0, 0.0))
    ibuf_body = struct.pack("<I3H", 3, 0, 1, 2)
    segm = chunk(
        b"segm",
        chunk(b"INFO", struct.pack("<III", zero_model.TRI_LIST, len(verts), 1))
        + chunk(b"MTRL", mtrl)
        + chunk(b"RTYP", b"Normal\x00")
        + (chunk(b"BNAM", attachment.encode() + b"\0") if attachment else b"")
        + chunk(b"TNAM", struct.pack("<I", 0) + tex_name.encode() + b"\x00")
        + chunk(b"VBUF", bytes(vbuf_body))
        + chunk(b"IBUF", ibuf_body),
    )
    sphr = chunk(b"SPHR", struct.pack("<4f", *sphere)) if sphere else b""
    return chunk(b"modl", chunk(b"NAME", name.encode() + b"\x00") + chunk(b"INFO", info72) + sphr + segm)


def _make_entc(cname, base, props):
    body = chunk(b"TYPE", cname.encode() + b"\x00") + chunk(b"BASE", base.encode() + b"\x00")
    for k, v in props:
        body += chunk(b"PROP", struct.pack("<I", fnv1a(k)) + v.encode() + b"\x00")
    return chunk(b"entc", body)


def _make_wpnc(cname, base, props):
    body = chunk(b"TYPE", cname.encode() + b"\x00") + chunk(b"BASE", base.encode() + b"\x00")
    for k, v in props:
        body += chunk(b"PROP", struct.pack("<I", fnv1a(k)) + v.encode() + b"\x00")
    return chunk(b"wpnc", body)


def _make_inst(cname, iname, pos, props=()):
    xfrm = struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, pos[0], pos[1], pos[2])
    info = chunk(b"INFO", chunk(b"TYPE", cname.encode() + b"\x00") + chunk(b"NAME", iname.encode() + b"\x00") + chunk(b"XFRM", xfrm))
    body = info
    for k, v in props:
        body += chunk(b"PROP", struct.pack("<I", fnv1a(k)) + v.encode() + b"\x00")
    return chunk(b"inst", body)


def _make_regn(rtype, rname, pos, size):
    xfrm = struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, pos[0], pos[1], pos[2])
    info = chunk(
        b"INFO",
        chunk(b"TYPE", rtype.encode() + b"\x00")
        + chunk(b"NAME", rname.encode() + b"\x00")
        + chunk(b"XFRM", xfrm)
        + chunk(b"SIZE", struct.pack("<3f", *size)),
    )
    return chunk(b"regn", info)


class PlanningChoiceTests(unittest.TestCase):
    def test_the_last_plan_holds_with_the_groups_loaded_after_it(self):
        import extract_swbf2
        body = b"".join([chunk(b"plan", b"A" * 4), chunk(b"plnp", b"a" * 4), chunk(b"tex_", b"t" * 4),
                         chunk(b"plan", b"B" * 8), chunk(b"plnp", b"b" * 8), chunk(b"plan", b"C" * 12),
                         chunk(b"plnp", b"c" * 12)])
        data = ucfb(body)
        def parse(data, b, e):
            return bytes(data[b:e])
        with mock.patch.object(zero_swbf2, "parse_plan_v2", side_effect=parse):
            plan, groups = extract_swbf2.planning(data, 8, len(data))
            self.assertEqual((plan, bytes(data[slice(*groups)])), (b"C" * 12, b"c" * 12))
            # A graph loaded after the last groups has none; a world without a plan has neither.
            tail = ucfb(body + chunk(b"plan", b"D" * 4))
            self.assertEqual(extract_swbf2.planning(tail, 8, len(tail)), (b"D" * 4, None))
            empty = ucfb(chunk(b"plnp", b"x" * 4))
            self.assertEqual(extract_swbf2.planning(empty, 8, len(empty)), (None, None))


class ExtractSwbf2Tests(unittest.TestCase):
    def test_class_properties_fold_names_and_keep_ordered_weapon_slots(self):
        from extract_swbf2 import _loadout_swbf2, _prop, _prop_dict

        pairs = [("OrdnanceName", "old_round"), ("ORDNANCENAME", "new_round"),
                 ("weaponNAME2", "invented_launcher"), ("WEAPONCHANNEL2", "1")]
        self.assertEqual(_prop({"props": pairs}, "ordnancename"), "new_round")
        self.assertEqual(_prop_dict({"props": pairs})["OrdnanceName"], "new_round")
        slots = _loadout_swbf2(pairs, soldier=True)
        self.assertEqual([(slot["weapon"], slot["channel"]) for slot in slots], [("invented_launcher", 1)])

    def test_a_post_bleeds_ten_for_each_army_unless_its_class_or_itself_says_otherwise(self):
        from extract_swbf2 import _post_bleed
        from zero_hash import fnv1a
        self.assertEqual(_post_bleed([], []), [0, 10, 10, 10, 10, 0, 10, 10])
        # The class's keys first, the placed post's after; an unnamed key arrives as its hash.
        cls = [("ValueBleed", "4"), ("ValueBleed_Cis", "7")]
        own = [(f"{fnv1a('ValueBleed_Empire'):08x}", "2 points"), ("ValueBleed_Neutral", "x")]
        self.assertEqual(_post_bleed(cls, own), [4, 4, 2, 4, 7, 4, 4, 4])
        self.assertEqual(_post_bleed(cls, [("ValueBleed", "0")]), [0] * 8)
        self.assertEqual(_post_bleed([], [(f"{fnv1a('ValueBleed_Locals'):08x}", "3")]), [0, 10, 10, 10, 10, 3, 10, 10])

    def test_navigation_records_keep_their_world_layer_and_source_order(self):
        import extract
        import extract_swbf2

        pose = [0, 0, -1, 0, 1, 0, 1, 0, 0, -7.25, 3.5, 11.75]
        name = chunk(b"NAME", b"reed\0")
        xfrm = chunk(b"XFRM", struct.pack("<12f", *pose))

        def prop(key, value):
            return chunk(b"PROP", struct.pack("<I", key) + value + b"\0")

        def hint(kind, *properties):
            info = chunk(b"TYPE", kind + b"\0") + name + xfrm
            return chunk(b"Hint", chunk(b"INFO", info) + b"".join(properties))

        def barrier(flags):
            info = name + xfrm + chunk(b"SIZE", struct.pack("<3f", 2.5, 6, 0.75))
            info += chunk(b"FLAG", struct.pack("<I", flags))
            return chunk(b"BARR", prop(fnv1a("Layer"), b"raffia") + chunk(b"INFO", info))

        def world(label, *records):
            return chunk(b"wrld", chunk(b"NAME", label.encode() + b"\0") + b"".join(records))

        radius = fnv1a("Radius")
        repeated = hint(b"7", prop(radius, b" 02.50"), prop(0xCAFEBABE, b"MiXeD"),
                        prop(radius, b"0.750"))
        archive = ucfb(world("loom", hint(b"unfamiliar"), barrier(0x80000020)),
                       world("loom_east", repeated),
                       lvl("loom_reeds", world("loom_reeds", barrier(1), hint(b"8"), barrier(0))),
                       lvl("loom_yard", world("loom_yard")))
        with tempfile.TemporaryDirectory() as directory:
            game = Path(directory)
            output = game / "prepared"
            path = game / "loom.lvl"
            path.write_bytes(archive)
            with (mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}),
                  mock.patch.object(extract, "map_archive", return_value=path),
                  mock.patch.object(extract_swbf2, "GAME", game),
                  mock.patch.object(extract_swbf2, "PUBLIC", output)):
                extract_swbf2.extract_map_swbf2("loom", [])
            prepared = json.loads((output / "maps/loom/map.json").read_bytes())

        common = {"name": "reed", "xfrm": pose}
        fence = {**common, "size": [2.5, 6, 0.75], "enabled": True,
                 "properties": [[f"{fnv1a('Layer'):08x}", "Layer", "raffia"]]}
        self.assertEqual(prepared["barriers"], [{**fence, "sourceIndex": 0, "flags": 0x80000020}])
        self.assertEqual(prepared["hints"], [
            {**common, "sourceIndex": 0, "type": "unfamiliar", "properties": []},
            {**common, "sourceIndex": 1, "type": "7", "properties": [
                [f"{radius:08x}", "Radius", " 02.50"], ["cafebabe", None, "MiXeD"],
                [f"{radius:08x}", "Radius", "0.750"]]}])
        reeds = prepared["layers"]["loom_reeds"]
        self.assertEqual(reeds["barriers"], [{**fence, "sourceIndex": 0, "flags": 1},
                                             {**fence, "sourceIndex": 1, "flags": 0}])
        self.assertEqual(reeds["hints"], [{**common, "sourceIndex": 0, "type": "8", "properties": []}])
        yard = prepared["layers"]["loom_yard"]
        self.assertEqual((yard["barriers"], yard["hints"]), ([], []))

    def test_sky_lookup_names_available_hashes_from_install_folders(self):
        import extract_swbf2
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(extract_swbf2, "GAME", Path(tmp)):
            (Path(tmp) / "volcanic").mkdir()
            write(Path(tmp) / "spa/spa_sky.lvl", ucfb(lvl("volcanic"), lvl("second")))
            _, _, source = extract_swbf2._load_sky_subarchive("spa9", "SECOND")
            self.assertEqual(source, "spa/spa_sky.lvl;second")
            with self.assertRaisesRegex(ValueError, f"{fnv1a('absent'):08x}.*volcanic"):
                extract_swbf2._load_sky_subarchive("spa9", "absent")

    def test_mod_posts_distinguish_disabled_capture_from_real_regions_and_truncated_names(self):
        from extract_swbf2 import _mod_capture_regions

        def post(region):
            return {"name": "gate", "captureRegion": region, "properties": [["CaptureRegion", region]]}

        posts = [post("gate_xxx"), post("xxx"), post("GateCaptur"), post("Missing"), post("wild_xxx")]
        layer = {"regions": [{"name": "wild_XXX"}, {"name": "hillCapture"}],
                 "commandPosts": [post("xxxx"), post("hillcaptur"), post("gate_capturxxxxx")]}
        regions = [{"name": "XXX"}, {"name": "GateCapture"}]
        with mock.patch("builtins.print") as log:
            _mod_capture_regions("test", posts, regions, [layer])
        self.assertEqual([p["captureRegion"] for p in posts], [None, "xxx", "GateCapture", None, "wild_xxx"])
        self.assertEqual([p["captureRegion"] for p in layer["commandPosts"]], [None, "hillCapture", None])
        self.assertEqual(posts[0]["properties"], [["CaptureRegion", "gate_xxx"]])
        self.assertEqual(log.call_count, 6)

    def test_mod_animation_keeps_valid_bindings_and_reports_a_broken_duplicate(self):
        from extract_swbf2 import _omit_unresolved_duplicate_bindings

        def binding(clip, obj="dish"):
            return {"clip": clip, "object": obj}

        base = {"clips": {"Turn": {}}, "groups": {
            "scan": {"bindings": [binding("turn"), binding("trun", "DISH"), binding("raise"),
                                  binding("absent", "tower")]},
            "other": {"bindings": [binding("absent")]},
        }}
        layer = {"clips": {"Raise": {}}, "groups": {
            "lift": {"bindings": [binding("turn"), binding("raise")]},
        }}
        with mock.patch("builtins.print") as log:
            _omit_unresolved_duplicate_bindings("test", [base, layer])
        self.assertEqual(base["groups"]["scan"]["bindings"],
                         [binding("turn"), binding("raise"), binding("absent", "tower")])
        self.assertEqual(base["groups"]["other"]["bindings"], [binding("absent")])
        self.assertEqual(layer["groups"]["lift"]["bindings"], [binding("turn"), binding("raise")])
        log.assert_called_once()
        self.assertIn("trun", log.call_args.args[0])

    def test_block_animation_blend_spelling_uses_the_standard_clip_transition(self):
        self.assertEqual(zero_swbf2.COMBO_KEYS[0x30abef46], "BlendTimeTo")
        self.assertEqual(zero_swbf2.COMBO_KEYS[fnv1a("BlendTimeTo")], "BlendTimeTo")

    def test_combo_state_timing_uses_this_hero_and_lists_missing_animations(self):
        from extract_swbf2 import _combo_bindings
        from zero_hash import crc
        def clip(name, frames):
            return {"crc": f"{crc(name):08x}", "frames": frames}
        common = {"clips": [clip("human_sabre_fall_full", 5), clip("human_sabre_parry", 2)]}
        weapon = {"properties": [("ComboAnimationBank", "human_sabre melee example")]}
        tree = {"animations": [{"values": ["fall_upper"]}], "offhandAnimations": [], "throwAnimations": [],
                "states": [{"name": "AIR", "children": [
                    {"key": "Animation", "values": ["fall"], "children": [{"key": "Loop", "values": ["FinalFrame"]}]},
                    {"key": "Deflect", "children": [{"key": "DeflectAnimation", "values": ["parry", "Forward"]}]},
                    {"key": "Animation", "values": ["unavailable"], "children": [{"key": "Loop"}]}]}]}
        for hero, frames in (("first", 9), ("second", 21)):
            banks = {"human_sabre": common, hero: {"clips": [clip(hero + "_sabre_fall_full", frames)]}}
            b, = _combo_bindings(weapon, {f"{fnv1a('example'):08x}": tree}, banks, 24, hero)
            self.assertEqual([m["bank"] for m in b["clips"]["fall_upper"]], ["human_sabre", hero])
            self.assertEqual(b["clipTiming"]["fall"], {**b["clips"]["fall"][1], "frames": frames, "fps": 24})
            self.assertEqual(b["clipTiming"]["parry"]["bank"], "human_sabre")
            self.assertEqual([(r["name"], r["playback"]) for r in b["stateAnimations"]["AIR"]],
                             [("fall", "holdFinalFrame"), ("parry", "once"), ("unavailable", "loop")])
            self.assertIsNone(b["clipTiming"]["unavailable"])
            self.assertEqual(b["unresolvedAnimations"], [{"machine": "example", "state": "AIR", "name": "unavailable"}])

    def test_an_action_a_bank_holds_only_as_its_upper_body_clip_plays_that_clip(self):
        from extract_swbf2 import _combo_bindings
        from zero_hash import crc
        def clip(name, frames):
            return {"crc": f"{crc(name):08x}", "frames": frames}
        weapon = {"properties": [("ComboAnimationBank", "human_sabre melee example")]}
        tree = {"animations": [], "offhandAnimations": [], "throwAnimations": [],
                "states": [{"name": "HOLD", "children": [{"key": "Animation", "values": ["guard"]},
                                                          {"key": "Animation", "values": ["swing"]}]}]}
        banks = {"human_sabre": {"clips": [clip("human_sabre_guard_upper", 2), clip("human_sabre_swing_full", 7),
                                           clip("human_sabre_swing_upper", 3)]}}
        b, = _combo_bindings(weapon, {f"{fnv1a('example'):08x}": tree}, banks, 30)
        self.assertEqual(b["clipTiming"]["guard"], {**clip("human_sabre_guard_upper", 2), "bank": "human_sabre",
                                                    "fps": 30, "part": "upper"})
        self.assertEqual(b["clipTiming"]["swing"], {**clip("human_sabre_swing_full", 7), "bank": "human_sabre", "fps": 30})
        self.assertEqual(b["unresolvedAnimations"], [])

    def test_a_mods_melee_weapon_plays_moves_from_the_banks_it_names(self):
        from extract_swbf2 import _combo_bindings, borrowed_banks, shared_combo_banks
        from zero_hash import crc
        def clip(name, frames):
            return {"crc": f"{crc(name):08x}", "frames": frames}
        def bank(name):
            return chunk(b"zaa_", chunk(b"NAME", name + b"\0"))
        # A staff's stance is built on the saber's: its own bank first, then its parent stance's.
        weapon = {"properties": [("ComboAnimationBank", "human_staff sabre example")]}
        tree = {"animations": [], "offhandAnimations": [], "throwAnimations": [],
                "states": [{"name": "GO", "children": [{"key": "Animation", "values": [name]}
                                                       for name in ("spin", "throw", "own", "lost")]}]}
        army = {"human_staff": {"clips": [clip("human_staff_spin_full", 4)]},
                "human_sabre": {"clips": [clip("human_sabre_spin_full", 5), clip("human_sabre_throw_full", 6),
                                          clip("human_sabre_own_full", 8)]},
                "other": {"clips": [clip("other_sabre_lost_full", 9)]}}
        with mock.patch("zero_addon.is_mod_run", return_value=False):
            self.assertEqual(shared_combo_banks(weapon, army), {})
        with mock.patch("zero_addon.is_mod_run", return_value=True):
            shared = shared_combo_banks(weapon, army)
        self.assertEqual(set(shared), {"human_staff", "human_sabre"})
        hero = {"hero": {"clips": [clip("hero_sabre_own_full", 7)]}}
        b, = _combo_bindings(weapon, {f"{fnv1a('example'):08x}": tree}, {**hero, **shared}, 30, "hero")
        self.assertEqual({name: b["clipTiming"][name] and (b["clipTiming"][name]["bank"], b["clipTiming"][name]["frames"])
                          for name in ("spin", "throw", "own", "lost")},
                         {"spin": ("human_staff", 4), "throw": ("human_sabre", 6), "own": ("hero", 7), "lost": None})
        # Only another army of the same battle holds the bank: it is read from there.
        def record(tag, name, base, *props):
            return chunk(tag, chunk(b"BASE", base + b"\0") + chunk(b"TYPE", name + b"\0") + b"".join(
                chunk(b"PROP", struct.pack("<I", fnv1a(key)) + value.encode() + b"\0") for key, value in props))
        own = ucfb(record(b"entc", b"reed_hero", b"soldier", ("WeaponName1", "reed_blade")),
                   record(b"wpnc", b"reed_blade", b"melee", ("ComboAnimationBank", "human_sabre melee example")))
        sections = [(8, len(own))]
        classes = zero_swbf2.class_catalog([(own, sections)])
        with tempfile.TemporaryDirectory() as directory:
            parent = Path(directory) / "blue.lvl"
            parent.write_bytes(ucfb(bank(b"human_sabre") + bank(b"unasked")))
            with mock.patch.dict(os.environ, {"BFE_MOD_PARENTS": str(parent)}):
                (data, spans), = borrowed_banks(own, sections, ["reed_hero"], classes)
            self.assertEqual(len(spans), 1)
            self.assertIn(b"human_sabre", bytes(data[slice(*spans[0])]))
            del data

    def test_hilts_keep_each_mount_and_socket_with_its_own_visible_blades(self):
        from zero_hash import crc
        from zero_saber import saber_hilts
        from xform import IDENTITY, mat4
        turn = mat4([0, 1, 0, 0, 0, 1, 1, 0, 0, 2, 3, 4])
        rigs = {"bar": {"names": ["A", "B"], "model": [turn, IDENTITY]},
                "cup": {"names": ["C"], "model": [turn]}}
        hand = {"names": ["palm"], "parents": ["wrist"], "local": [turn]}
        joint = {"boneCrc": f"{crc('thumb'):08x}", "parentCrc": f"{crc('palm'):08x}",
                 "position": [0, 3, 1], "rotation": [0, 0, 1, 0]}
        animation = {"name": "hand", "joints": [joint]}
        images = {"mint": (2, 1, bytes([255, 0, 0, 0, 9, 52, 14, 252]))}
        weapon = {"class": "foil", "properties": [
            ("GeometryName", "BAR"), ("FirePointName", "A palm"), ("LightSaberTexture", "Mint"),
            ("LightSaberTrailColor", "9 18 32 71"), ("LightSaberLength", "0.23"),
            ("FirePointName", "B"), ("LightSaberTexture", "Mint"), ("LightSaberLength", "0.34"),
            ("LightSaberTrailColor", "256 0 -1 18"),
            ("OffhandGeometryName", "cup"), ("OffhandFirePointName", "C thumb"), ("LightSaberWidth", "0.031"),
            ("LightSaberTexture", "Mint"), ("AttachedFirePoint", "shin 0 1 0 3 4 5")]}
        a, b = saber_hilts(weapon, hand, animation, rigs, rigs, images)
        self.assertEqual((a["model"], a["attachment"]["local"]), ("bar", turn))
        self.assertEqual([e["transform"] for e in a["blades"]], [turn, IDENTITY])
        self.assertEqual([e["length"] for e in a["blades"]], [0.23, 0.34])
        self.assertEqual(a["blades"][0]["color"], (9, 52, 14, 252))
        self.assertEqual(a["blades"][0]["trailColor"], [9, 18, 32, 71])
        self.assertEqual(a["blades"][1]["trailColor"], [255, 0, 0, 18])
        self.assertEqual(b["attachment"], {"name": "thumb", "skeleton": "hand", **joint})
        self.assertEqual([(e["socket"], e["texture"], e["width"]) for e in b["blades"]], [("c", "Mint", 0.031)])
        # A hilt without the named point (a mod's model) sends its blade from the hilt's own root.
        _, moved = saber_hilts(weapon, hand, animation, rigs, {**rigs, "cup": rigs["bar"]}, images)
        self.assertEqual([e["transform"] for e in moved["blades"]], [turn])
        self.assertEqual(moved["blades"][0]["unresolvedSocket"], "c")
        self.assertNotIn("unresolvedSocket", b["blades"][0])
        # A different hilt's hp_fire is not evidence that it replaces point C.
        replacement = {"names": ["hp_fire", "root"], "model": [turn, IDENTITY], "parents": ["root", ""]}
        _, moved = saber_hilts(weapon, hand, animation, rigs, {**rigs, "cup": replacement}, images)
        self.assertEqual(moved["blades"][0]["transform"], IDENTITY)
        ambiguous = {**replacement, "parents": ["", ""]}
        kept, = saber_hilts(weapon, hand, animation, rigs, {**rigs, "cup": ambiguous}, images)
        self.assertEqual(kept, a)
        with self.assertRaisesRegex(ValueError, "foil: missing hilt socket cup/c"):
            saber_hilts(weapon, hand, animation, rigs, {**rigs, "cup": {"names": [], "model": []}}, images)

    def test_a_saber_can_mount_on_the_rig_named_only_by_the_animation_bank(self):
        from extract_swbf2 import _attachment_rig
        from zero_hash import crc
        from zero_saber import saber_hilts
        from xform import IDENTITY

        mount = {"boneCrc": f"{crc('hp_weapons'):08x}", "parentCrc": f"{crc('bone_r_hand'):08x}",
                 "position": [0, 1, 0], "rotation": [0, 0, 0, 1]}
        rigs = {"duelist": {"name": "duelist", "joints": [mount]}, "other": {"name": "other", "joints": []}}
        mesh = {"names": ["bone_r_hand"], "parents": ["wrist"], "local": [IDENTITY]}
        hilts = {"foil": {"names": ["hp_fire"], "model": [IDENTITY]}}
        weapon = {"class": "blade", "properties": [("GeometryName", "foil"), ("LightSaberTexture", "green")]}
        images = {"green": (1, 1, bytes([0, 255, 0, 255]))}
        rig = _attachment_rig({"AnimationName": "Duelist"}, rigs)
        hilt, = saber_hilts(weapon, mesh, rig, hilts, hilts, images)
        self.assertEqual(hilt["attachment"], {"name": "hp_weapons", "skeleton": "duelist", **mount})
        explicit = _attachment_rig({"SkeletonName": "Other", "AnimationName": "Duelist"}, rigs)
        with self.assertRaisesRegex(ValueError, "missing actor attachment hp_weapons"):
            saber_hilts(weapon, mesh, explicit, hilts, hilts, images)

    def test_melee_weapon_can_clear_an_inherited_trail_color(self):
        from zero_saber import _fire_points
        props = [("LightSaberTrailColor", "0 0 255 80"), ("LightSaberTrailColor", "clear")]
        (_, _, _, blade), = _fire_points(props)
        self.assertEqual(blade["trailColor"], [0, 0, 0, 0])

    def test_fire_points_without_a_blade_texture_are_damage_edges_of_their_own(self):
        from zero_hash import crc
        from zero_saber import bladeless_edges
        from xform import IDENTITY, mat4
        shift = mat4([1, 0, 0, 0, 1, 0, 0, 0, 1, 0.5, 0, 0.25])
        rigs = {"vexa": {"names": ["P", "R"], "model": [shift, IDENTITY]}, "orlo": {"names": ["Q"], "model": [IDENTITY]}}
        body = {"names": ["spur", "stem"], "parents": ["wrist", ""], "local": [shift, IDENTITY]}
        joint = {"boneCrc": f"{crc('lobe'):08x}", "parentCrc": f"{crc('stem'):08x}", "position": [0, 1, 0], "rotation": [0, 0, 0, 1]}
        animation = {"name": "hold_t", "joints": [joint]}
        weapon = {"class": "grip", "base": "melee", "properties": [
            ("GeometryName", "VEXA"), ("OffhandFirePointName", "P spur"), ("LightSaberLength", "0.0"),
            ("LightSaberWidth", "0.05"), ("FirePointName", "R"), ("LightSaberTexture", "glow"),
            ("FirePointName", "R"), ("OffhandGeometryName", "orlo"), ("OffhandFirePointName", "Q lobe"),
            ("LightSaberWidth", "0.2"), ("OffhandFirePointName", "missing lobe"), ("LightSaberLength", "1")]}
        first, second = bladeless_edges(weapon, body, animation, rigs)
        self.assertEqual((first["model"], first["socket"], first["transform"], first["attachment"]["name"]),
                         ("vexa", "p", shift, "spur"))
        self.assertEqual((first["length"], first["width"]), (0.0, 0.05))
        self.assertEqual((second["model"], second["attachment"], second["width"]), ("orlo", {"name": "lobe", "skeleton": "hold_t", **joint}, 0.2))
        self.assertNotIn("length", second)
        self.assertEqual(bladeless_edges({**weapon, "base": "cannon"}, body, animation, rigs), [])

    def test_an_object_whose_class_clears_vehicle_collision_keeps_it_from_vehicles_and_flyers(self):
        import extract_swbf2
        from extract import new_polys
        from xform import IDENTITY
        veil = {"props": [("GeometryName", "veil"), ("vehiclecollision", " Clear "), ("UseVCollForFlyers", "1")]}
        gate = {"props": [("VehicleCollision", "none")]}
        wall = {"props": [("VehicleCollision", "p_body"), ("UseVCollForFlyers", "1")]}
        self.assertEqual(extract_swbf2.collision_cleared(veil), 0x22)
        self.assertEqual(extract_swbf2.collision_cleared(gate), 0x02)
        self.assertEqual((extract_swbf2.collision_cleared(wall), extract_swbf2.collision_cleared(None)), (0, 0))
        meshes = {"veil": [([(0, 0, 0), (4, 0, 0), (0, 4, 0)], [(0, 1, 2)], 0), ([(0, 0, 1), (4, 0, 1), (0, 4, 1)], [(0, 1, 2)], 0x11)]}
        polys = new_polys()
        extract_swbf2._place_collision("veil", IDENTITY, meshes, {}, None, polys, veil)
        extract_swbf2._place_collision("veil", IDENTITY, meshes, {}, None, polys)
        self.assertEqual(bytes(polys["masks"]), bytes([0x1D, 0x11, 0, 0x11]))

    def test_soldiers_meet_only_the_pieces_their_class_names_and_not_vehicle_only_pieces(self):
        import extract_swbf2
        from extract import new_polys
        from xform import IDENTITY
        box = lambda name: {"name": name, "kind": 4, "size": [1.0, 1.0, 1.0], "matrix": IDENTITY, "mask": 0}
        meshes = {"street": [([(0, 0, 0), (4, 0, 0), (0, 4, 0)], [(0, 1, 2)], 0)]}
        shapes = {"street": [box("p_cube"), box("p_cube1")], "planter": [box("p_vehicle_1"), box("p_rim")]}
        # A building whose street boxes stop vehicles only; soldiers and shots meet its mesh.
        street = {"props": [("VehicleCollision", "p_cube"), ("VehicleCollision", "p_cube1"),
                            ("SoldierCollision", "collisionmesh"), ("OrdnanceCollision", "CollisionMesh")]}
        polys = new_polys()
        extract_swbf2._place_collision("street", IDENTITY, meshes, shapes, None, polys, street)
        masks = bytes(polys["masks"])
        self.assertEqual(masks[0], 0x3F & ~0x02)
        self.assertEqual(set(masks[1:]), {0x3F & ~0x11})
        # A planter whose vehicle box is for vehicles only: soldiers and shots meet the rest, vehicles that box alone.
        planter = {"props": [("VehicleCollisionOnly", "p_vehicle_1"), ("VehicleCollisionOnly", "p_missing")]}
        polys = new_polys()
        extract_swbf2._place_collision("planter", IDENTITY, {}, shapes, None, polys, planter)
        per_box = len(polys["masks"]) // 2
        self.assertEqual(set(polys["masks"][:per_box]), {0x3F & ~0x11})
        self.assertEqual(set(polys["masks"][per_box:]), {0x3F & ~0x02})
        # A class without collision lists keeps every piece as the archive has it.
        polys = new_polys()
        extract_swbf2._place_collision("planter", IDENTITY, {}, shapes, None, polys, {"props": [("GeometryName", "planter")]})
        self.assertEqual(set(polys["masks"]), {0})

    def test_prop_joint_streams_use_matching_indices_and_weights(self):
        from extract_swbf2 import _write_prop_attributes
        with tempfile.TemporaryDirectory() as tmp:
            records = {"mesh": [{}, {}]}
            parts = [{"joints": [1, 0]}, {"skinJoints": [1, 0, 2], "skinWeights": [0.5, 0.25, 0.25]}]
            from xform import IDENTITY
            rig = {"names": ["a", "b", "c"], "parents": ["", "a", "a"], "local": [IDENTITY] * 3}
            data = _write_prop_attributes({"mesh": parts}, records, {"mesh": rig}, Path(tmp))
            buf = (Path(tmp) / data["attributesFile"]).read_bytes()
            a, b = records["mesh"]
            self.assertEqual([r["influencesPerVertex"] for r in (a, b)], [1, 3])
            self.assertEqual(struct.unpack_from("<2I", buf, a["vertexStreams"]["joints"]), (1, 0))
            self.assertEqual(struct.unpack_from("<3I", buf, b["vertexStreams"]["joints"]), (1, 0, 2))
            self.assertEqual(struct.unpack_from("<3f", buf, b["vertexStreams"]["weights"]), (0.5, 0.25, 0.25))

    def test_untextured_marker_resolves_after_real_texture_lookup(self):
        from extract_swbf2 import _fix_material_textures
        def part(name):
            return {"texture": name, "material": {}}
        parts = [part("noIcon"), part("unavailable"), part(""), part("panel.tga")]
        self.assertEqual(_fix_material_textures(({"shell": parts},), {"Panel": object()}), {"unavailable"})
        self.assertEqual(parts[0], {"texture": "", "material": {"textureMode": "none", "sourceTexture": "noIcon"}})
        self.assertEqual(parts[1]["material"], {"textureMode": "missing", "missingTexture": "unavailable"})
        self.assertEqual(parts[2]["material"], {"textureMode": "none"})
        self.assertEqual(parts[3], {"texture": "Panel", "material": {"textureMode": "image"}})
        supplied = part("noIcon")
        _fix_material_textures(({"shell": [supplied]},), {"NOICON": object()})
        self.assertEqual(supplied, {"texture": "noIcon", "material": {"textureMode": "image"}})

    def test_linear_yaw_bounds_a_forward_semicircle(self):
        from extract_swbf2 import _motion_radius
        def key(t, v):
            return {"time": t, "type": 1, "value": v}
        clip = {"localTranslation": True, "positions": [key(0, [0, 0, 0]), key(1, [0, 0, math.pi])],
                "rotations": [key(0, [0, 0, 0]), key(1, [0, math.pi, 0])]}
        reach, planar = _motion_radius(clip)
        self.assertTrue(planar)
        self.assertAlmostEqual(reach, 2)

    def test_extract_map_base_layers_lights_paths_portals_bounds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "SWBF2"
            game = root / "GameData" / "data" / "_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={"entity.all.hero_test": "Test Hero"}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            # Synthetic space map archive with void tern, static hull prop, ship system armedbuilding,
            # gameplay mapbounds region, ambient soundstream sphere (excluded from wireBounds),
            # lights, paths, portals, and a mode layer spa9_obj with a command post.
            hull_cls = _make_entc("spa_hull", "prop", [("GeometryName", "spa_hull")])
            sys_cls = _make_entc("spa_sys", "armedbuilding", [("GeometryName", "spa_HULL"), ("MaxHealth", "5000")])
            cp_cls = _make_entc("com_cp", "commandpost", [("GeometryName", "spa_hull")])
            base_wrld = chunk(
                b"wrld",
                chunk(b"NAME", b"spa9\x00")
                + chunk(b"TNAM", b"spa9\x00")
                + _make_inst("spa_hull", "hull_1", (1000.0, 20.0, -1500.0))
                + _make_inst("spa_sys", "engine_1", (-800.0, 50.0, 900.0))
                + _make_regn("box", "mapbounds", (0.0, 0.0, 0.0), (1200.0, 100.0, 1600.0))
                + _make_regn("sphere", "soundstream amb_space 1.0", (0.0, 0.0, 0.0), (9000.0, 9000.0, 9000.0))
                # A kill floor wider than any battle: it bounds nothing across.
                + _make_regn("box", "damageregion damagerate=20", (0.0, 0.0, 0.0), (90000.0, 100.0, 90000.0)),
            )
            layer_wrld = chunk(
                b"wrld",
                chunk(b"NAME", b"spa9_obj_spawn\x00")
                + _make_inst("com_cp", "cp1", (10.0, 0.0, 20.0), [("Team", "1"), ("SpawnPath", "cp1_spawn")]),
            )
            lght_chunk = chunk(
                b"lght",
                chunk(b"NAME", struct.pack("<I", fnv1a("spa9")))
                + cfg_data("Light", "sun")
                + cfg_scop(cfg_data("Type", 1.0), cfg_data("Color", 1.0, 1.0, 0.9), cfg_data("Rotation", 1.0, 0.0, 0.0, 0.0))
                + cfg_data("GlobalLights")
                + cfg_scop(cfg_data("Light1", "sun"), cfg_data("Top", 64.0, 64.0, 64.0)),
            )
            path_chunk = chunk(
                b"path",
                cfg_data("Version", 10.0)
                + cfg_data("PathCount", 1.0)
                + cfg_data("Path", "cp1_spawn")
                + cfg_scop(
                    cfg_data("Nodes", 1.0),
                    cfg_scop(cfg_data("Node"), cfg_scop(cfg_data("Position", 10.0, 0.0, 20.0), cfg_data("Rotation", 1.0, 0.0, 0.0, 0.0))),
                ),
            )
            port_chunk = chunk(
                b"port",
                cfg_data("Sector", "hangar")
                + cfg_scop(cfg_data("Base", -5.0), cfg_data("Height", 20.0), cfg_data("Point", 0.0, 0.0), cfg_data("Object", "cp1")),
            )
            bone_xfrm = lambda x: struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, x, 0, 0)
            rig = chunk(b"skel", chunk(b"INFO", b"SPA_HULL\0" + struct.pack("<H", 2))
                        + chunk(b"NAME", b"root\0panel\0") + chunk(b"PRNT", b"\0root\0")
                        + chunk(b"XFRM", bone_xfrm(3) + bone_xfrm(5)))
            map_lvl = ucfb(
                _make_tex("hull_tex"),
                rig, _make_modl_swbf2("spa_hull", "hull_tex", attachment="panel"),
                chunk(b"tern", chunk(b"NAME", b"spa9\x00")),
                hull_cls,
                sys_cls,
                cp_cls,
                base_wrld,
                lght_chunk,
                path_chunk,
                port_chunk,
                lvl("spa9_obj", layer_wrld),
            )
            write(game / "spa" / "spa9.lvl", map_lvl)

            flight_manifest = {
                "calls": [
                    {"function": "SetMinFlyHeight", "args": [-450.0]},
                    {"function": "SetMaxFlyHeight", "args": [650.0]},
                ]
            }

            import extract_swbf2
            import extract as extract_mod
            with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
                with mock.patch.object(extract_swbf2, "GAME", game), \
                     mock.patch.object(extract_swbf2, "PUBLIC", out), \
                     mock.patch.object(extract_mod, "GAME", game), \
                     mock.patch.object(extract_mod, "PUBLIC", out):
                    extract_swbf2.extract_map_swbf2("spa9", [], manifest=flight_manifest)

            mj = json.loads((out / "maps" / "spa9" / "map.json").read_text())
            self.assertEqual(mj["family"], "swbf2")
            self.assertEqual(mj["name"], "spa9")
            self.assertEqual(len(mj["lights"]), 1)
            self.assertIn("cp1_spawn", mj["spawns"])
            self.assertIn("portals", mj)
            self.assertEqual(len(mj["portals"]["sectors"]), 1)
            self.assertEqual(mj["wireBounds"], mj["bounds"])
            # Encloses mapbounds corners (±1200, ±1600) and manifest flight heights (-450..650),
            # while ignoring the 9000 m ambient soundstream sphere.
            self.assertEqual(mj["wireBounds"]["min"], [-1200.0, -450.0, -1600.0])
            self.assertEqual(mj["wireBounds"]["max"], [1200.0, 650.0, 1600.0])
            self.assertEqual(mj["layerIndex"][f"{fnv1a('spa9_obj'):08x}"], "spa9_obj")
            self.assertEqual(mj["layerErrors"], [])
            self.assertIn("spa9_obj", mj["layers"])
            self.assertEqual(len(mj["layers"]["spa9_obj"]["commandPosts"]), 1)
            self.assertIn("cp1_spawn", mj["layers"]["spa9_obj"]["spawns"])
            self.assertIn("spa_sys", mj["classes"])
            pack = json.loads((out / "maps/spa9/props.json").read_text())
            self.assertEqual(pack["instances"][0]["model"], "spa_hull")
            self.assertIn(pack["instances"][0]["model"], pack["models"])
            self.assertEqual(dict(mj["classes"]["spa_sys"]["properties"])["GeometryName"], "spa_HULL")
            bones = pack["skeletons"]["spa_hull"]
            self.assertEqual([(b["name"], b["parent"], b["local"][12]) for b in bones],
                             [("root", -1, 3), ("panel", 0, 5)])
            part, = pack["models"]["spa_hull"]
            self.assertEqual(part["bindBone"], 1)
            folder = out / "maps/spa9"
            self.assertEqual(struct.unpack_from("<3f", (folder / "props.bin").read_bytes(), part["vertexOffset"]), (8, 0, 0))
            self.assertEqual((folder / "props.bin").stat().st_size, 3 * 32)
            attrs = (folder / pack["attributesFile"]).read_bytes()
            for key, expected in (("tint", (1, 0, 0, 1)), ("lit", (0, 1, 0, 1)),
                                  ("tangent", (1, 0, 0)), ("binormal", (0, 0, 1))):
                self.assertEqual(struct.unpack_from(f"<{len(expected)}f", attrs, part["vertexStreams"][key]), expected)

    def test_a_placed_object_whose_class_no_loaded_package_defines_is_not_made(self):
        # A gun placed under a class only another map defines: its model is in
        # the map (named for the class, as stock models are), but no loaded
        # package defines the class, so nothing of it is baked or listed; the
        # defined prop beside it, sharing the model, still is.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "SWBF2"
            game = root / "GameData" / "data" / "_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())
            prop_cls = _make_entc("spa_prop", "prop", [("GeometryName", "ghost_gun")])
            wrld = chunk(
                b"wrld",
                chunk(b"NAME", b"spa9\x00")
                + chunk(b"TNAM", b"spa9\x00")
                + _make_inst("spa_prop", "prop_1", (0.0, 0.0, 0.0))
                + _make_inst("ghost_gun", "", (500.0, 0.0, 0.0), [("Team", "0")]),
            )
            map_lvl = ucfb(
                _make_tex("hull_tex"),
                _make_modl_swbf2("ghost_gun", "hull_tex"),
                chunk(b"tern", chunk(b"NAME", b"spa9\x00")),
                prop_cls,
                wrld,
            )
            write(game / "spa" / "spa9.lvl", map_lvl)
            import extract_swbf2
            import extract as extract_mod
            with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
                with mock.patch.object(extract_swbf2, "GAME", game), \
                     mock.patch.object(extract_swbf2, "PUBLIC", out), \
                     mock.patch.object(extract_mod, "GAME", game), \
                     mock.patch.object(extract_mod, "PUBLIC", out):
                    extract_swbf2.extract_map_swbf2("spa9", [])
            mj = json.loads((out / "maps" / "spa9" / "map.json").read_text())
            self.assertEqual([i["class"] for i in mj["instances"]], ["spa_prop"])
            self.assertEqual(mj.get("missingClasses"), ["ghost_gun"])
            self.assertLess(mj["bounds"]["max"][0], 100.0, "the undefined gun at x=500 left no mark on the world")
            # One baked triangle (the prop's), not two.
            baked = sum(m["indexCount"] for m in mj["meshes"] if m.get("texture") == "hull_tex")
            self.assertEqual(baked, 3)

    def test_extract_map_loads_the_other_worlds_a_mods_missions_read_beside_its_own(self):
        """A mod's "qq12" fought in the game's QQQ\\qq8.lvl, its missions also reading their add-on's
        QQ9\\extra.lvl, whose layer shares a name with one of qq8's and whose other layer nobody asks for."""
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            own = Path(tmp) / "mods/pack/QQ9/data/_LVL_PC"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={"entity.all.hero_test": "Test Hero"}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())
            import zlib
            from test_scripts2 import body, script
            write(own / "mission.lvl", ucfb(script("qq12g_ass", body("loom")), script("qq12g_ctf", body("weft"))))

            def graph(label):
                def hub(x):
                    return struct.pack("<16s4f8B5x", label, x, 0, 0, 2, 0, *([255] * 7))

                nodes = chunk(b"NODE", hub(0) + hub(1))
                arc = chunk(b"ARCS", struct.pack("<16sBBII", label, 0, 1, 1, 0))
                plan = chunk(b"plan", chunk(b"INFO", struct.pack("<HHH", 2, 1, 5)) + nodes + arc)
                packed = zlib.compress(label)
                groups = struct.pack("<BBBI2I", 1, 1, 1, fnv1a(label.decode()), len(label), len(packed))
                return plan + chunk(b"plnp", groups + packed)

            hull = _make_entc("qq_hull", "prop", [("GeometryName", "qq_hull")])
            post = _make_entc("qq_cp", "commandpost", [("GeometryName", "qq_hull")])

            def world(name, *items):
                return chunk(b"wrld", chunk(b"NAME", name.encode() + b"\x00") + b"".join(items))
            write(game / "qqq/qq8.lvl", ucfb(
                _make_tex("hull_tex"), _make_modl_swbf2("qq_hull", "hull_tex"), hull, post,
                world("qq8", _make_inst("qq_hull", "near_hull", (10.0, 0.0, 0.0))),
                graph(b"base"),
                lvl("qq8_ass", graph(b"primary"), world("qq8_ass", _make_inst("qq_cp", "cp1", (0.0, 0.0, 5.0)))),
            ))
            write(own / "QQ9/extra.lvl", ucfb(
                world("extra", _make_inst("qq_hull", "far_hull", (400.0, 0.0, 0.0))),
                graph(b"other"),
                lvl("qq8_ass", graph(b"secondary"), world("qq8_ass", _make_inst("qq_cp", "cp2", (400.0, 0.0, 5.0)))),
                lvl("nobody_asks", world("unrelated", _make_inst("qq_hull", "odd_hull", (0.0, 90.0, 0.0)))),
            ))
            plan = {"qq12": {"worlds": [{"read": "qqq/qq8.lvl", "path": str(game / "qqq/qq8.lvl"), "key": None},
                                        {"read": "dc:qq9/extra.lvl", "path": str(own / "QQ9/extra.lvl"),
                                         "key": "world.qq9.extra"}],
                             "sky": None, "mission": str(own / "mission.lvl")}}
            write(Path(tmp) / "worlds.json", json.dumps(plan).encode())
            manifest = {"script": "qq12g_ass", "calls": [
                {"name": "ReadDataFile", "args": ["QQQ\\qq8.lvl", "qq8_ass"]},
                {"name": "ReadDataFile", "args": ["dc:QQ9\\extra.lvl", "qq8_ass", "extra_gone"]},
            ]}

            reverse = {"script": "qq12g_ctf", "calls": list(reversed(manifest["calls"]))}
            import extract_swbf2
            import extract as extract_mod
            import zero_addon
            env = {"BFE_FAMILY": "swbf2", zero_addon.MOD_WORLDS: str(Path(tmp) / "worlds.json")}
            try:
                with mock.patch.dict(os.environ, env), \
                     mock.patch.object(extract_swbf2, "GAME", game), \
                     mock.patch.object(extract_swbf2, "PUBLIC", out), \
                     mock.patch.object(extract_mod, "GAME", game), \
                     mock.patch.object(extract_mod, "PUBLIC", out):
                    extract_swbf2.extract_map_swbf2("qq12", [], manifests=[manifest, reverse])
            finally:
                zero_addon._MOD_WORLDS.clear()

            mj = json.loads((out / "maps/qq12/map.json").read_text())
            layers = mj["layers"]
            self.assertEqual(sorted(layers), ["qq8_ass", "world.qq9.extra", "world.qq9.extra.qq8_ass"])
            self.assertEqual([i["name"] for i in layers["world.qq9.extra"]["instances"]], ["far_hull"])
            self.assertEqual([p["name"] for p in layers["world.qq9.extra.qq8_ass"]["commandPosts"]], ["cp2"])
            self.assertEqual([p["name"] for p in layers["qq8_ass"]["commandPosts"]], ["cp1"])
            self.assertEqual(mj["layerIndex"], {f"{fnv1a('qq8_ass'):08x}": "qq8_ass"})
            self.assertEqual(mj["missions"]["qq12g_ass"]["layers"],
                             ["qq8_ass", "world.qq9.extra", "world.qq9.extra.qq8_ass"])


            self.assertEqual(mj["missions"]["qq12g_ass"]["planningOrder"],
                             [None, "qq8_ass", "world.qq9.extra", "world.qq9.extra.qq8_ass"])
            self.assertEqual(mj["missions"]["qq12g_ctf"]["planningOrder"],
                             ["world.qq9.extra", "world.qq9.extra.qq8_ass", None, "qq8_ass"])
            paths = set()
            for name, scope in [("base", mj), ("primary", layers["qq8_ass"]), ("other", layers["world.qq9.extra"]),
                                ("secondary", layers["world.qq9.extra.qq8_ass"])]:
                self.assertEqual(scope["plan"]["arcs"][0]["name"], name)
                groups = scope["planningGroups"]
                self.assertEqual(groups["connectionHashes"], [f"{fnv1a(name):08x}"])
                paths.add(groups["data"])
                self.assertEqual(zlib.decompress((out / "maps/qq12" / groups["data"]).read_bytes()), name.encode())
            self.assertEqual(len(paths), 4)

    def test_extract_side_resolves_2005_inheritance_and_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "SWBF2"
            game = root / "GameData" / "data" / "_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={"entity.crew.runner": "Relay Runner"}))

            # A shared loadout on a unit whose parent is in another package.
            parent_cls = _make_entc("relay_member", "soldier", [("EnergyRestore", "27.1"), ("MaxSpeed", "3.78")])
            child_cls = _make_entc(
                "crew_runner",
                "relay_member",
                [("GeometryName", "Relay_Mesh"), ("MaxSpeed", "6.23"), ("WeaponName1", "wick")],
            )
            wpn_child = _make_wpnc("wick", "torch_mount", [("LightSaberTrailColor", "12 49 101 19"), ("GeometryName", "RELAY_MESH")])

            wpn_parent = _make_wpnc("torch_mount", "melee", [
                ("LightSaberLength", "1.4"), ("OrdnanceName", "spark"), ("SecondaryOrdnanceName", "loose_pin")])
            spark = _make_entc("spark", "prop", [("ExplosionImpact", "glimmer")])
            ingame = ucfb(wpn_parent, spark)
            side = ucfb(lvl("crew_runner", _make_tex("brass"), _make_modl_swbf2("relay_mesh", "brass", sphere=(1.0, 1.0, 0.0, 1.375)), child_cls, wpn_child, _make_entc("orphan", "missing_parent", [])),
                        lvl("other_package", parent_cls, _make_entc("loose_pin", "prop", [])))
            write(game / "ingame.lvl", ingame)
            write(game / "side" / "crew.lvl", side)

            manifest = {
                "calls": [
                    {"function": "ReadDataFile", "args": ["SIDE\\crew.lvl", "crew_runner", "orphan"]},
                ]
            }
            import extract_swbf2
            import extract as extract_mod
            with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
                with mock.patch.object(extract_swbf2, "GAME", game), \
                     mock.patch.object(extract_swbf2, "PUBLIC", out), \
                     mock.patch.object(extract_mod, "GAME", game), \
                     mock.patch.object(extract_mod, "PUBLIC", out):
                    extract_swbf2.extract_side_swbf2("crew", [], [ingame], manifest=manifest)

            uj = json.loads((out / "sides" / "crew" / "units.json").read_text())
            self.assertIsNone(uj["units"]["orphan"]["base"])
            self.assertEqual(uj["unresolvedReferences"], [
                {"weapon": "wick", "class": "spark", "property": "ExplosionImpact", "name": "glimmer"},
                {"weapon": "wick", "class": "wick", "property": "SecondaryOrdnanceName", "name": "loose_pin"}])
            self.assertEqual(uj["unresolvedParents"], [{"kind": "entc", "class": "orphan",
                                                        "parent": "missing_parent", "reason": "missing"}])
            catalog = json.loads((out / "sides/crew/classes.json").read_text())
            self.assertEqual(catalog["entc"]["relay_member"]["base"], "soldier")
            self.assertIn("crew_runner", uj["units"])
            runner = uj["units"]["crew_runner"]
            self.assertEqual(runner["base"], "soldier")
            self.assertEqual(runner["bounds"], [[0, 0, 0], [2, 2, 0]])
            self.assertEqual(runner["sphere"], [1, 1, 0, 1.375])
            self.assertEqual(runner["parents"], ["relay_member"])
            props = dict(runner["properties"])
            self.assertEqual(props["EnergyRestore"], "27.1")
            self.assertEqual(props["MaxSpeed"], "6.23")
            self.assertEqual(len(runner["weapons"]), 1)
            self.assertEqual(runner["weapons"][0]["base"], "melee")
            self.assertEqual(runner["weapons"][0]["LightSaberLength"], "1.4")
            model = runner["weapons"][0]["GeometryName"]
            self.assertEqual(runner["model"], model)
            self.assertEqual(props["GeometryName"], "Relay_Mesh")
            self.assertIn(model, json.loads((out / "sides/crew/weapons.json").read_text())["models"])

    def test_whole_army_and_named_package_missions_share_one_side_index(self):
        import extract_swbf2
        from test_swbf2_asteroids import _make_skel

        def soldier(name):
            return _make_entc(name, "soldier", [("GeometryName", "body")])

        data = ucfb(lvl("platoon", soldier("Rifleman"), soldier("Medic"),
                        _make_entc("Pilot", "soldier", [("GeometryName", "other_body")]),
                        _make_skel("body", [("DummyRoot", "", (0, 0, 0))]),
                        _make_modl_swbf2("body", "coat", attachment="DummyRoot"), _make_tex("coat")),
                    lvl("crew", soldier("Pilot")))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "side/bay__guard.lvl", data)
            write(root / "core.lvl", locl_archive(english={}))
            with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2", "BFE_MOD_SIDE_DIR": str(root / "side")}), \
                    mock.patch("zero_addon.is_mod_run", return_value=True), \
                    mock.patch.object(extract_swbf2, "GAME", root), \
                    mock.patch.object(extract_swbf2, "PUBLIC", root), \
                    mock.patch.object(extract_swbf2, "read_archive", Path.read_bytes):
                extract_swbf2.extract_side_swbf2("bay__guard", ["crew"], [], whole=True)
            out = root / "sides/bay__guard"
            units = json.loads((out / "units.json").read_bytes())["units"]
            self.assertEqual(set(units), {"pilot", "rifleman", "medic"})
            self.assertEqual(units["pilot"]["package"], "crew")
            self.assertEqual(units["pilot"]["model"], "body")
            self.assertNotIn("package", units["rifleman"])
            self.assertTrue((out / units["rifleman"]["actor"]).is_file())

    def test_a_class_asked_for_by_name_and_by_its_package_stays_the_packages(self):
        from extract_swbf2 import selected_side_classes
        pack = _make_entc("reed_scout", "soldier", []) + _make_entc("reed_elder", "soldier", [])
        data = ucfb(chunk(b"lvl_", struct.pack("<II", fnv1a("reed_pack"), 0) + pack))
        sections = zero_swbf2.package_sections(data, ["reed_pack"])
        catalog = zero_swbf2.class_catalog([(data, sections)])
        for asked in (["reed_pack"], ["reed_scout", "reed_pack", "reed_elder"], ["reed_pack", "reed_scout"]):
            names, packages = selected_side_classes(data, sections, asked, catalog)
            self.assertEqual(set(names), {"reed_pack", "reed_scout", "reed_elder"})
            self.assertEqual(packages, {"reed_scout": "reed_pack", "reed_elder": "reed_pack"})

    def test_a_soldier_class_that_names_a_slot_again_replaces_its_parents_weapon(self):
        from extract_swbf2 import _loadout_swbf2

        parent = [("WeaponSection", "1"), ("WeaponName", "inv_carbine"), ("WeaponAmmo", "4"),
                  ("WeaponSection", "2"), ("WeaponName", "inv_satchel"), ("WeaponAmmo", "2"), ("WeaponChannel", "1"),
                  ("WeaponSection", "3"), ("WeaponName", "inv_mortar")]
        slots = lambda own: [(s["slot"], s["weapon"], s["ammo"], s["channel"])  # noqa: E731
                             for s in _loadout_swbf2(parent + own, soldier=True)]
        # The slot keeps what the class does not name again: its rounds and its trigger.
        self.assertEqual(slots([("WeaponSection", "1"), ("WeaponName", "inv_wristgun"), ("WeaponSection", "2"),
                                ("WeaponName", "inv_flare"), ("WeaponSection", "4"), ("WeaponName", "inv_tool")]),
                         [(1, "inv_wristgun", 4, 0), (2, "inv_flare", 2, 1), (3, "inv_mortar", 0, 0), (4, "inv_tool", 0, 0)])
        # The numbered names fill the same slots, and an empty name empties one.
        self.assertEqual(slots([("WeaponName1", "inv_blade"), ("WeaponAmmo1", "0"), ("WeaponSection", "3"), ("WeaponName", "")]),
                         [(1, "inv_blade", 0, 0), (2, "inv_satchel", 2, 1)])

    def test_soldier_loadout_channels_default_to_primary_and_clamp_above_one(self):
        from extract_swbf2 import _loadout_swbf2

        props = [
            ("WeaponSection", "1"),
            ("WeaponName", "inv_carbine"),
            ("WeaponAmmo", "4"),
            ("WeaponSection", "2"),
            ("WeaponName", "inv_launcher"),
            ("WeaponAmmo", "3"),
            ("WeaponSection", "3"),
            ("WeaponName", "inv_satchel"),
            ("WeaponAmmo", "2"),
            ("WeaponChannel", "1"),
            ("WeaponSection", "4"),
            ("WeaponName", "inv_award_carbine"),
            ("WeaponAmmo", "5"),
            ("WeaponChannel", "3"),
        ]
        soldier_slots = _loadout_swbf2(props, soldier=True)
        self.assertEqual(
            [(s["weapon"], s["channel"]) for s in soldier_slots],
            [
                ("inv_carbine", 0),
                ("inv_launcher", 0),
                ("inv_satchel", 1),
                ("inv_award_carbine", 0),
            ],
        )

        # Non-soldier classes (vehicles, turrets, walker droids) default each section to its index.
        walker_props = [
            ("WeaponSection", "1"),
            ("WeaponName", "inv_twin_blaster"),
            ("WeaponSection", "2"),
            ("WeaponName", "inv_personal_shield"),
            ("WeaponSection", "3"),
            ("WeaponName", "inv_aux_pod"),
        ]
        walker_slots = _loadout_swbf2(walker_props, soldier=False)
        self.assertEqual(
            [(s["weapon"], s["channel"]) for s in walker_slots],
            [
                ("inv_twin_blaster", 0),
                ("inv_personal_shield", 1),
                ("inv_aux_pod", 2),
            ],
        )

    def test_large_cylinder_collision_stays_within_three_centimetres_of_its_radius(self):
        from extract import new_polys
        from extract_swbf2 import _place_collision
        from xform import IDENTITY
        from zero_world import CYLINDER

        # Small cylinders keep 16 sides so small pillars do not inflate triangle counts.
        small = new_polys()
        _place_collision("post", IDENTITY, {}, {"post": [{"name": "p_post", "kind": CYLINDER, "size": (1.5, 4.0, 0.0), "matrix": IDENTITY, "mask": 19}]}, None, small)
        small_verts = [(small["pos"][i], small["pos"][i + 1], small["pos"][i + 2]) for i in range(0, len(small["pos"]), 3)]
        small_ring = {(round(x, 4), round(z, 4)) for x, y, z in small_verts if abs(y - 2.0) < 1e-3}
        self.assertEqual(len(small_ring), 16)

        # Large platform cylinders refine so inscribed chords stay within 3 cm of the authored radius.
        polys = new_polys()
        shapes = {"big_plat": [{"name": "p_disc", "kind": CYLINDER, "size": (90.0, 4.0, 0.0), "matrix": IDENTITY, "mask": 19}]}
        _place_collision("big_plat", IDENTITY, {}, shapes, None, polys)

        verts = [(polys["pos"][i], polys["pos"][i + 1], polys["pos"][i + 2]) for i in range(0, len(polys["pos"]), 3)]
        top_ring = sorted(
            {(round(x, 4), round(z, 4)) for x, y, z in verts if abs(y - 2.0) < 1e-3},
            key=lambda p: math.atan2(p[1], p[0]),
        )
        min_apothem = min(
            math.hypot(0.5 * (top_ring[i][0] + top_ring[(i + 1) % len(top_ring)][0]),
                       0.5 * (top_ring[i][1] + top_ring[(i + 1) % len(top_ring)][1]))
            for i in range(len(top_ring))
        )
        self.assertGreater(min_apothem, 89.95, f"chord apothem {min_apothem:.3f}m leaves a gap at a 90 m seam")

    def test_border_props_keep_their_transformed_soldier_collision(self):
        from extract_swbf2 import _build_geometry_and_collision, _empty_bounds
        classes = {"hedge": {"base": "prop", "props": [("GeometryName", "screen")]}}
        meshes = {"screen": [([(0, 0, 0), (2, 0, 0), (2, 4, 0)], [[0, 1, 2]], 0x11)]}
        border = [("hedge", [0, 0, 1, 0, 1, 0, -1, 0, 0, 12, 1, -4])]
        bounds = _empty_bounds()
        _, _, polys, _, _ = _build_geometry_and_collision(
            [], classes, {}, {}, {}, meshes, {}, bounds, set(), border)
        self.assertEqual(list(polys["pos"]), [12, 1, -4, 12, 1, -2, 12, 5, -2])
        self.assertEqual(list(polys["masks"]), [0x11])
        self.assertEqual(bounds, [[12, 1, -4], [12, 5, -2]])


if __name__ == "__main__":
    unittest.main()
