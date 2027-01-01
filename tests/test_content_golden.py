"""Golden regression tests pinning extractor outputs to tools/content-version.json.

Every input here is invented (no retail game files or names). If a change to the
2004 or 2005 preparation tools alters any fingerprinted output without bumping
the matching generation in tools/content-version.json, this suite fails.
"""

import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
sys.path.insert(0, str(TOOLS))

import extract_swbf2
import zero_normalize2
import zero_odf
import zero_swbf2
import zero_weapons
from zero_swbf2 import fnv1a


def _content_version():
    return json.loads((TOOLS / "content-version.json").read_bytes())


def _canonical_sha(obj):
    raw = json.dumps(obj, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


def _swbf1_invented_snapshot():
    """Fixed invented 2004 ODF property and soldier loadout extraction."""
    odf_names = {
        key: zero_odf.property_name(fnv1a(key))
        for key in ("GeometryName", "MaxHealth", "WeaponSection", "CaptureRegion")
    }
    weapon_names = {
        key: zero_weapons.NAMES.get(fnv1a(key), f"{fnv1a(key):08x}")
        for key in ("WeaponName1", "WeaponAmmo1", "WeaponChannel1", "ShotDelay")
    }
    soldier_props = [
        ("WeaponName1", "qq_weap_carbine"),
        ("WeaponAmmo1", "5"),
        ("WeaponChannel1", "0"),
        ("WeaponName2", "qq_weap_satchel"),
        ("WeaponAmmo2", "3"),
        ("WeaponChannel2", "1"),
    ]
    loadout = zero_weapons.loadout(soldier_props)
    return {"odfNames": odf_names, "weaponNames": weapon_names, "soldierLoadout": loadout}


def _swbf2_invented_snapshot():
    """Fixed invented 2005 ODF property, loadout, vehicle, and texture extraction."""
    # Covers the exact four keys whose capitalization changed in 12225c824
    # (acceleration, attachedmesh, priority, transparent) and WeaponChannel.
    prop_names = {
        key: zero_swbf2.property_name(fnv1a(key))
        for key in (
            "acceleration",
            "attachedmesh",
            "priority",
            "transparent",
            "WeaponSection",
            "WeaponName",
            "WeaponAmmo",
            "WeaponChannel",
            "WeaponChannel2",
        )
    }
    cls = {
        "props": [
            ("acceleration", "70.0"),
            ("attachedmesh", "qq_cape"),
            ("priority", "1.0"),
            ("transparent", "1"),
            ("WeaponSection", "1"),
            ("WeaponName", "qq_weap_primary"),
            ("WeaponAmmo", "6"),
            ("WeaponSection", "2"),
            ("WeaponName", "qq_weap_launcher"),
            ("WeaponAmmo", "4"),
            ("WeaponSection", "3"),
            ("weaponname", "qq_weap_mine"),
            ("weaponammo", "3"),
            ("weaponchannel", "1"),
            ("WeaponSection", "4"),
            ("WeaponName", "qq_weap_medal"),
            ("WeaponAmmo", "1"),
            ("WeaponChannel", "3"),
        ]
    }
    prop_dict = extract_swbf2._prop_dict(cls)
    # Covers omitted soldier WeaponChannel -> 0 (26a957a8e) and case-insensitive
    # weaponchannel -> 1 (12225c824), plus non-soldier section default -> sidx.
    soldier_slots = extract_swbf2._loadout_swbf2(cls["props"], soldier=True)
    vehicle_slots = extract_swbf2._loadout_swbf2(cls["props"], soldier=False)
    tex_order = list(
        extract_swbf2._write_textures_once(
            lambda _t, wanted, _o: {n: f"textures/{n}.png" for n in wanted},
            {},
            {"zz_zeta", "zz_alpha", "zz_Mid", "zz_mid"},
            Path("."),
        ).items()
    )
    return {
        "propNames": prop_names,
        "propDict": prop_dict,
        "soldierSlots": soldier_slots,
        "vehicleSlots": vehicle_slots,
        "texOrder": tex_order,
    }


# Pinned (generation, canonical_sha256). Updating an extractor in a way that
# changes these hashes MUST also bump tools/content-version.json!
GOLDEN_SWBF1_SIDES = (3, "8ba3a6f8f9460fb6170bcba97ef6a1fcc559914615659196e64c45fcca09b02d")
GOLDEN_SWBF2 = (27, "c89bc8451a9cf4e8b4224daf5fdcad38164159ce9c6a830c6b0739eb14455c55")


class ContentGoldenTests(unittest.TestCase):
    def test_swbf1_map_generation_keeps_turret_charge_steps(self):
        archive = {
            b"wpnc": {"gun": {"base": "cannon", "props": [("OrdnanceName", "shot")]}},
            b"ordc": {"shot": {"base": "bolt", "props": [
                ("Damage", "12"), ("NextCharge", "0.5"), ("Damage", "24")]}},
            b"expc": {},
        }
        with patch.object(zero_weapons, "classes", lambda data, tag: data[tag]):
            bolt = zero_weapons.weapon_chain([archive], "gun", turret=True)["ordnance"]
        levels = [(step["at"], step["Damage"]) for step in bolt["chargeLevels"]]
        self.assertEqual((_content_version()["maps"], levels), (21, [(0, 12), (0.5, 24)]))

    def test_swbf1_extractor_golden_matches_content_version(self):
        ver = _content_version()
        snap = _swbf1_invented_snapshot()
        got = (ver["sides"], _canonical_sha(snap))
        self.assertEqual(
            got,
            GOLDEN_SWBF1_SIDES,
            "2004 extractor output changed without bumping sides in tools/content-version.json",
        )

    def test_swbf2_extractor_golden_matches_content_version(self):
        ver = _content_version()
        snap = _swbf2_invented_snapshot()
        # Direct behavioral assertions for both historical unbumped regressions:
        # 1. Omitted soldier WeaponChannel defaults to 0 (not section index 1), and >1 clamps to 0.
        self.assertEqual([s["channel"] for s in snap["soldierSlots"]], [0, 0, 1, 0])
        # 2. Vehicle sections still default to section index when omitted.
        self.assertEqual([s["channel"] for s in snap["vehicleSlots"]], [0, 1, 1, 3])
        # 3. The four canonical property spellings stay TitleCase.
        self.assertEqual(snap["propNames"]["acceleration"], "Acceleration")
        self.assertEqual(snap["propNames"]["attachedmesh"], "AttachedMesh")
        self.assertEqual(snap["propNames"]["priority"], "Priority")
        self.assertEqual(snap["propNames"]["transparent"], "Transparent")
        # 4. Texture map keys are deterministic and sorted regardless of set hash seed.
        self.assertEqual([k for k, _ in snap["texOrder"]], ["zz_Mid", "zz_alpha", "zz_mid", "zz_zeta"])

        got = (ver["swbf2"], _canonical_sha(snap))
        self.assertEqual(
            got,
            GOLDEN_SWBF2,
            "2005 extractor output changed without bumping swbf2 in tools/content-version.json",
        )

    def test_in_library_normalizer_unifies_all_three_gen14_variants(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def write_variant(name, channel, legacy_case):
                base = root / name
                (base / "sides" / "qq").mkdir(parents=True)
                (base / "maps" / "zz2" / "vehicles").mkdir(parents=True)
                k_acc = "acceleration" if legacy_case else "Acceleration"
                k_att = "attachedmesh" if legacy_case else "AttachedMesh"
                k_pri = "priority" if legacy_case else "Priority"
                k_trn = "transparent" if legacy_case else "Transparent"
                units = {
                    "family": "swbf2",
                    "side": "qq",
                    "units": {
                        "qq_hero_one": {
                            "class": "qq_hero_one",
                            "base": "soldier",
                            "properties": [
                                [k_acc, "70.0"],
                                ["WeaponSection", "1"],
                                ["WeaponName", "qq_weap_rifle"],
                                ["WeaponSection", "2"],
                                ["WeaponName", "qq_weap_launcher"],
                                ["WeaponSection", "3"],
                                ["WeaponName", "qq_weap_bomb"],
                                ["WeaponChannel", "1"],
                            ],
                            "weapons": [
                                {"slot": 1, "weaponSection": "1", "weapon": "qq_weap_rifle", "channel": 0},
                                {
                                    "slot": 2,
                                    "weaponSection": "2",
                                    "weapon": "qq_weap_launcher",
                                    "channel": channel,
                                    "ordnance": {k_acc: "80.0", "properties": [[k_acc, "80.0"]]},
                                },
                                {"slot": 3, "weaponSection": "3", "weapon": "qq_weap_bomb", "channel": 1},
                            ],
                        }
                    },
                }
                classes = {
                    "entc": {
                        "qq_prop": {
                            "properties": [
                                [k_acc, "10.0"],
                                [k_att, "qq_mesh"],
                                [k_pri, "1.0"],
                                [k_trn, "1"],
                            ]
                        }
                    }
                }
                vehicles = {
                    "family": "swbf2",
                    "classes": {"qq_droid": {"properties": [[k_acc, "5.0"]]}},
                }
                v_bytes = json.dumps(vehicles, separators=(",", ":")).encode("utf-8")
                map_doc = {
                    "family": "swbf2",
                    "vehicles": "vehicles/vehicles.json",
                    "vehiclePackSha256": hashlib.sha256(v_bytes).hexdigest(),
                }
                # Mesh material boolean "transparent": true must never be touched.
                props_doc = {"models": {"qq_mesh": [{"transparent": True}]}}
                (base / "sides" / "qq" / "units.json").write_text(json.dumps(units))
                (base / "sides" / "qq" / "classes.json").write_text(json.dumps(classes))
                (base / "maps" / "zz2" / "classes.json").write_text(json.dumps(classes))
                (base / "maps" / "zz2" / "vehicles" / "vehicles.json").write_bytes(v_bytes)
                (base / "maps" / "zz2" / "map.json").write_text(json.dumps(map_doc))
                (base / "maps" / "zz2" / "props.json").write_text(json.dumps(props_doc))
                return base

            nov27 = write_variant("nov27", channel=1, legacy_case=True)
            p393 = write_variant("p393", channel=0, legacy_case=True)
            p395 = write_variant("p395", channel=0, legacy_case=False)

            # Hardlink beside nov27 units.json must stay untouched after atomic rename.
            probe = root / "hardlink-probe.json"
            orig_bytes = (nov27 / "sides" / "qq" / "units.json").read_bytes()
            os.link(nov27 / "sides" / "qq" / "units.json", probe)

            self.assertFalse(zero_normalize2.side_products_current(nov27 / "sides" / "qq"))
            self.assertFalse(zero_normalize2.side_products_current(p393 / "sides" / "qq"))
            self.assertTrue(zero_normalize2.side_products_current(p395 / "sides" / "qq"))

            # Already canonical p395 rewrites nothing.
            self.assertEqual(zero_normalize2.normalize_swbf2_tree(p395)["changed"], [])
            # Legacy variants rewrite cleanly and preserve exact byte sizes.
            res_nov27 = zero_normalize2.normalize_swbf2_tree(nov27)
            res_p393 = zero_normalize2.normalize_swbf2_tree(p393)
            self.assertTrue(res_nov27["changed"])
            self.assertTrue(res_p393["changed"])
            self.assertEqual(probe.read_bytes(), orig_bytes)
            # Second pass is a no-op.
            self.assertEqual(zero_normalize2.normalize_swbf2_tree(nov27)["changed"], [])
            self.assertEqual(zero_normalize2.normalize_swbf2_tree(p393)["changed"], [])
            self.assertTrue(zero_normalize2.side_products_current(nov27 / "sides" / "qq"))
            self.assertTrue(zero_normalize2.side_products_current(p393 / "sides" / "qq"))

            # All three variants now match byte-for-byte on every normalized file,
            # and props.json mesh boolean "transparent" is untouched!
            for rel in (
                "sides/qq/units.json",
                "sides/qq/classes.json",
                "maps/zz2/classes.json",
                "maps/zz2/vehicles/vehicles.json",
                "maps/zz2/map.json",
                "maps/zz2/props.json",
            ):
                self.assertEqual((nov27 / rel).read_bytes(), (p395 / rel).read_bytes(), rel)
                self.assertEqual((p393 / rel).read_bytes(), (p395 / rel).read_bytes(), rel)


if __name__ == "__main__":
    unittest.main()
