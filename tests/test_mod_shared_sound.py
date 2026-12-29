"""A sound bank that several of a mod's maps write (#382): it holds the sounds of all their units,
byte for byte the same whichever map finishes first, in one run or a resumed one. Nothing retail:
every name, sample and mission is made up here."""
import contextlib
import hashlib
import itertools
import json
import os
import shutil
import struct
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_addon  # noqa: E402
import zero_mod2  # noqa: E402
import zero_mod_options  # noqa: E402
import zero_mod_resume  # noqa: E402
import zero_mod_sound  # noqa: E402
import zero_sound  # noqa: E402
from prepare import Ran  # noqa: E402

BANK = "isle1cw"
SCRIPTS = {"qq1": "qq1c_con", "qq2": "qq2c_con", "qq3": "qq3c_con"}


def touch(path, data=b"x"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def tone(value, frames=3):
    return struct.pack(f"<{frames}h", *[value] * frames)


def recording(map_id, sounds, streams=(), bank=BANK, shared_gain=1.0, parent_last=False):
    """A mission's sound record and bank: the bank every map opens, and `sounds` {name: sample} of its own."""
    pcm, samples = bytearray(), {}
    for ident, value in {"0xcommon": 1, **sounds}.items():
        samples[ident] = [len(pcm), 3, 22050]
        pcm += tone(value) + bytes(2)
    objects = [{"type": "Bus", "Name": "effects"},
               {"type": "SoundProperties", "Name": "template", "Gain": shared_gain}]
    objects += [{"type": "SoundProperties", "Name": f"fire_{ident}", "Inherit": "template",
                 "SampleList": [[ident, 1.0]]} for ident in samples]
    if parent_last:
        objects.append(objects.pop(1))
    return {"sublevel": bank, "map": map_id, "sides": [f"{map_id}side"], "objects": objects, "samples": samples,
            "streams": sorted(["era_music", *streams]), "mission": {"streams": [["a.lvl", s] for s in streams]},
            "classes": {"trooper": {"FireSound": "fire_0xcommon"},
                        **{f"{map_id}_unit": {"FireSound": f"fire_{ident}"} for ident in sounds}},
            "world": {"emitters": [map_id]}, "names": {f"0x{map_id}": map_id}}, bytes(pcm)


RECORDINGS = {
    "qq1": recording("qq1", {"0xa": 10}, ["qq1_vo"]),
    "qq2": recording("qq2", {}),
    # Two maps give one name different content, and bring the same new sound.
    "qq3": recording("qq3", {"0xc": 30, "0xa": 11}, ["qq3_vo"], shared_gain=0.5),
}


def write_products(work, map_id, bank=BANK):
    """What a map's step writes for its sound."""
    record, pcm = RECORDINGS[map_id]
    record, script = {**record, "sublevel": bank}, SCRIPTS[map_id]
    touch(work / f"audio/{bank}/bank.bin", pcm)
    touch(work / f"audio/{bank}/sound.json", json.dumps(record).encode())
    touch(work / f"audio/{bank}/{script}.json", json.dumps({k: record[k] for k in zero_sound.OWN_PARTS}).encode())
    touch(work / "audio/streams/era_music.bin", map_id.encode())
    touch(work / "audio/streams/era_music.json", json.dumps({"name": "era_music", "from": map_id}).encode())
    touch(work / f"audio/{map_id}cw/sound.json", json.dumps({**record, "sublevel": f"{map_id}cw"}).encode())
    touch(work / f"audio/{map_id}cw/bank.bin", pcm)
    touch(work / "audio/index.json", json.dumps({"maps": {map_id: bank}, "missions": {script: bank}}).encode())


def contents(root):
    return {p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob("*") if p.is_file() and not p.name.startswith(".") and ".locks" not in p.parts}


class SharedSoundCase(unittest.TestCase):
    def assert_complete(self, root, maps=RECORDINGS, bank=BANK):
        """Every sound any of the maps' units play is there with its samples."""
        record = json.loads((root / f"audio/{bank}/sound.json").read_bytes())
        pcm = (root / f"audio/{bank}/bank.bin").read_bytes()
        objects = {item["Name"]: item for item in record["objects"]}
        for map_id in maps:
            theirs, _ = RECORDINGS[map_id]
            self.assertLessEqual(set(theirs["streams"]), set(record["streams"]))
            for unit, sounds in theirs["classes"].items():
                self.assertEqual(record["classes"][unit], sounds)
            for item in theirs["objects"]:
                self.assertIn(item["Name"], objects)
                for ident, _ in item.get("SampleList", ()):
                    offset, frames, _ = record["samples"][ident]
                    data = pcm[offset:offset + frames * 2]
                    held = [p[r["samples"][ident][0]:][:6] for r, p in RECORDINGS.values() if ident in r["samples"]]
                    self.assertIn(data, held)
        return record


class CombineTests(SharedSoundCase):
    def test_any_order_of_any_maps_gives_the_same_bytes(self):
        extra = {**RECORDINGS, "qq4": recording("qq4", {"0xa": 11, "0xc": 30}, shared_gain=2.0, parent_last=True)}
        for count in range(1, len(extra) + 1):
            for chosen in itertools.combinations(extra, count):
                results = set()
                for order in itertools.permutations(chosen):
                    record, pcm = extra[order[0]]
                    for map_id in order[1:]:
                        record, pcm = zero_mod_sound.combine(record, pcm, *extra[map_id])
                    results.add((json.dumps(record), pcm))
                    # A step whose products are there already adds nothing.
                    again = zero_mod_sound.combine(record, pcm, *extra[order[0]])
                    self.assertEqual((json.dumps(again[0]), again[1]), (json.dumps(record), pcm))
                self.assertEqual(len(results), 1, chosen)

    def test_two_records_that_differ_only_in_the_order_of_their_fields(self):
        one, pcm = recording("qq1", {})
        other = json.loads(json.dumps(one))
        other["objects"][1] = dict(reversed(other["objects"][1].items()))
        other["classes"] = {"b": {}, "trooper": one["classes"]["trooper"]}
        one["classes"] = {"trooper": one["classes"]["trooper"], "b": {}}
        first, second = zero_mod_sound.combine(one, pcm, other, pcm), zero_mod_sound.combine(other, pcm, one, pcm)
        self.assertEqual((json.dumps(first[0]), first[1]), (json.dumps(second[0]), second[1]))

    def test_what_a_sound_inherits_comes_before_it(self):
        record, _ = zero_mod_sound.combine(*recording("qq1", {"0xa": 1}, parent_last=True), *recording("qq2", {"0xb": 2}))
        names = [item["Name"] for item in record["objects"]]
        for item in record["objects"]:
            if "Inherit" in item:
                self.assertLess(names.index(item["Inherit"]), names.index(item["Name"]))

    def test_a_ring_of_inherited_sounds_ends(self):
        one, pcm = recording("qq1", {})
        one["objects"] += [{"type": "SoundProperties", "Name": "x", "Inherit": "y"},
                           {"type": "SoundProperties", "Name": "y", "Inherit": "x"}]
        record, _ = zero_mod_sound.combine(one, pcm, *RECORDINGS["qq1"])
        self.assertLessEqual({"x", "y"}, {item["Name"] for item in record["objects"]})

    def test_maps_that_open_the_same_bank_leave_its_samples_and_objects_as_the_library_has_them(self):
        one, pcm = recording("qq1", {}, ["qq1_vo"])
        other, _ = recording("qq2", {}, ["qq2_vo"])
        record, bank = zero_mod_sound.combine(one, pcm, other, pcm)
        self.assertEqual((bank, record["samples"], record["objects"]), (pcm, one["samples"], one["objects"]))
        self.assertEqual(record["streams"], ["era_music", "qq1_vo", "qq2_vo"])
        # What describes one battle is one map's, never a mix.
        self.assertEqual((record["map"], record["world"], record["mission"]), ("qq2", other["world"], other["mission"]))


class InstallTests(SharedSoundCase):
    def install(self, order, root, spelling=None):
        products = []
        for map_id in order:
            work = root.parent / f"work-{map_id}"
            write_products(work, map_id, (spelling or {}).get(map_id, BANK))
            products.append([f"map:{map_id}", zero_mod2.install(work, root, f"map:{map_id}", products)])
            shutil.rmtree(work)
            self.assertEqual(zero_mod_resume.mismatch(root, products), "")
            # The receipt a resumed run reads.
            products = json.loads(json.dumps(products))
        return products

    def test_every_order_the_maps_can_finish_in_installs_the_same_files(self):
        found = []
        with tempfile.TemporaryDirectory() as tmp:
            for number, order in enumerate(itertools.permutations(RECORDINGS)):
                root = Path(tmp) / str(number) / "out"
                root.mkdir(parents=True)
                self.install(order, root)
                self.assert_complete(root)
                self.assertEqual((root / "audio/streams/era_music.bin").read_bytes(), b"qq3")
                self.assertEqual(json.loads((root / "audio/streams/era_music.json").read_bytes())["from"], "qq3")
                for map_id, script in SCRIPTS.items():
                    own = json.loads((root / f"audio/{BANK}/{script}.json").read_bytes())
                    self.assertEqual((own["map"], own["world"]), (map_id, {"emitters": [map_id]}))
                    # A bank only one map writes is that map's as it was written.
                    record, pcm = RECORDINGS[map_id]
                    self.assertEqual((root / f"audio/{map_id}cw/bank.bin").read_bytes(), pcm)
                    self.assertEqual((root / f"audio/{map_id}cw/sound.json").read_bytes(),
                                     json.dumps({**record, "sublevel": f"{map_id}cw"}).encode())
                found.append(contents(root))
        self.assertTrue(all(files == found[0] for files in found))

    def test_one_bank_in_two_letter_cases_has_every_sound_and_one_name(self):
        spelling = {"qq1": "Isle1CW", "qq2": "isle1cw", "qq3": "ISLE1cw"}
        found = []
        with tempfile.TemporaryDirectory() as tmp:
            touch(Path(tmp) / "probe")
            if not (Path(tmp) / "PROBE").exists():
                self.skipTest("this disk keeps a folder for each spelling")
            for number, order in enumerate(itertools.permutations(RECORDINGS)):
                root = Path(tmp) / str(number) / "out"
                root.mkdir(parents=True)
                self.install(order, root, spelling)
                self.assert_complete(root)
                found.append(contents(root))
        self.assertTrue(all(files == found[0] for files in found))
        self.assertIn("audio/isle1cw/sound.json", found[0])

    def test_spellings_a_disk_keeps_apart_are_not_taken_for_one_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "out"
            root.mkdir()
            products = self.install(["qq3"], root, {"qq3": "ISLE1cw"})
            if (root / "audio/isle1cw").exists():
                self.skipTest("this disk keeps one of them")
            work = Path(tmp) / "work"
            write_products(work, "qq1")
            zero_mod2.install(work, root, "map:qq1", products)
            self.assertEqual((root / f"audio/{BANK}/bank.bin").read_bytes(), RECORDINGS["qq1"][1])


class PreparationTests(SharedSoundCase):
    """The whole of `prepare.py --mod`, its sound steps ending in the order a test names."""

    def prepare(self, root, order, *, stop_at=None, jobs=3):
        base, game, out = root / "base", root / "game/GameData/data/_lvl_pc", root / "work"
        touch(game / "mission.lvl")
        touch(base / "audio/index.json", json.dumps({"maps": {m: BANK for m in SCRIPTS}, "missions": {}}).encode())
        replaces = {"sound/common.bnk": touch(root / "common.bnk", b"mod")}
        listed = [{"map": m, "script": s, "era": "c", "mode": "con"} for m, s in SCRIPTS.items()]
        ran = []

        def produce(tool, map_id, *args, env):
            self.assertEqual((tool, args[:2]), ("extract.py", ("--only", "audio")))
            ran.append(map_id)
            before = order[:order.index(map_id)]
            until = time.monotonic() + 20
            while not all((out / f"audio/{BANK}/{SCRIPTS[m]}.json").is_file() for m in before):
                self.assertLess(time.monotonic(), until, f"{map_id} waited for {before}")
                time.sleep(0.002)
            if map_id == stop_at:
                return Ran(False, ["stopped"])
            write_products(Path(env["BFE_CONTENT_DIR"]), map_id)
            return Ran(True)

        env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(base), zero_addon.MOD_ADDONS: ""}
        with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod2, "GAME", game), \
                mock.patch.object(zero_mod2, "PUBLIC", out), mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                mock.patch("zero_mod2.load_replaces", return_value=replaces), \
                mock.patch("zero_addon.localization", return_value={}), \
                mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                mock.patch("zero_mod2.listed_missions", return_value=listed), \
                mock.patch("zero_mod2.read_mission_manifest",
                           side_effect=lambda archive, script, **_: {"script": script, "calls": []}), \
                mock.patch("prepare.run_tool", side_effect=produce), \
                mock.patch("prepare.extraction_workers", return_value=3):
            code = zero_mod2.prepare_mod(SimpleNamespace(jobs=jobs, no_enhanced_sound=True))
        return code, ran, out

    def test_parallel_maps_that_finish_in_opposite_orders_prepare_the_same_mod(self):
        found = []
        with tempfile.TemporaryDirectory() as tmp:
            for order in (["qq1", "qq2", "qq3"], ["qq3", "qq2", "qq1"], ["qq2", "qq3", "qq1"]):
                code, _, out = self.prepare(Path(tmp) / "-".join(order), order)
                self.assertEqual(code, 0)
                self.assert_complete(out)
                receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
                self.assertTrue(receipt["complete"])
                found.append((contents(out), receipt["overlayFiles"], receipt["replacedBanks"]))
        self.assertTrue(all(files == found[0] for files in found))

    def test_a_resumed_preparation_keeps_what_the_finished_maps_wrote(self):
        with tempfile.TemporaryDirectory() as tmp:
            _, _, whole = self.prepare(Path(tmp) / "whole", ["qq1", "qq2", "qq3"])
            for last in SCRIPTS:
                with self.subTest(last=last):
                    root = Path(tmp) / last
                    order = [m for m in reversed(SCRIPTS) if m != last] + [last]
                    code, _, _ = self.prepare(root, order, stop_at=last)
                    self.assertEqual(code, 1)
                    code, ran, out = self.prepare(root, order)
                    self.assertEqual((code, ran), (0, [last]))
                    self.assertEqual(contents(out), contents(whole))


class OptionSoundTests(SharedSoundCase):
    def test_the_banks_of_a_sound_choice_hold_every_map_s_sounds_in_any_order(self):
        found = []
        listed = {m: [{"script": s}] for m, s in SCRIPTS.items()}
        with tempfile.TemporaryDirectory() as tmp:
            for order in (["qq1", "qq2", "qq3"], ["qq3", "qq2", "qq1"]):
                public = Path(tmp) / order[0]
                dest = public / ".options/sound-effects/original"

                def extract(tool, map_id, *args, env):
                    before = order[:order.index(map_id)]
                    until = time.monotonic() + 20
                    while not all((dest / f"audio/{BANK}/{SCRIPTS[m]}.json").is_file() for m in before):
                        self.assertLess(time.monotonic(), until)
                        time.sleep(0.002)
                    write_products(Path(env["BFE_CONTENT_DIR"]), map_id)
                    return True

                with mock.patch("prepare.run_tool", extract), \
                        mock.patch("zero_family.read_mission_manifest", side_effect=lambda _, script: {"script": script}), \
                        mock.patch.object(zero_mod_options, "build_virtual_game", return_value=(Path(tmp) / "game", None)):
                    self.assertTrue(zero_mod_options._prepare_audio_subset(
                        set(SCRIPTS), {}, dest, public, Path(tmp) / "game", Path(tmp) / "base", None, listed, None, {}, 3))
                self.assert_complete(dest)
                found.append(contents(dest))
        self.assertEqual(found[0], found[1])


class MissionTests(unittest.TestCase):
    """Two missions of one map that name one bank and add different banks to it."""

    def write(self, out, combine):
        sample = lambda value: {"id": value, "rate": 22050, "offset": 0, "size": 6}
        bank = lambda value: {"head": {}, "items": [sample(value)], "data": (0, 6)}
        archives = {"core": b"", "common.bnk": b"", "main": tone(1), "first": tone(2), "second": tone(3)}
        levels = {tone(1): 1, tone(2): 2, tone(3): 3}

        def level(data, *_):
            return {"banks": [bank(levels[data])], "configs": [], "streams": [], "sublevels": {}} if data in levels else \
                {"banks": [], "configs": [], "streams": [], "sublevels": {}}

        def write(mission, extra):
            zero_sound.write_audio(
                "qq1", mission, [], [], b"", [], b"", out_root=out,
                mission_reader=lambda _: {"banks": ["sound\\main", f"dc:sound\\{extra}"], "streams": []},
                config_reader=lambda data, _: [{"type": "SoundProperties", "Name": f"0x{levels[data]:08x}"}]
                if data in levels else [],
                class_reader=lambda *_: {}, own_record=True, combine=combine)
        with mock.patch.object(zero_sound, "sound_file", side_effect=lambda path, root: Path(path.split("\\")[-1])), \
                mock.patch.object(zero_sound, "readable_archive", return_value=True), \
                mock.patch.object(zero_sound, "sound_archive", side_effect=Path), \
                mock.patch.object(zero_sound, "resolve", return_value=Path("core")), \
                mock.patch.object(zero_sound, "read_archive", side_effect=lambda path: archives[path.name]), \
                mock.patch.object(zero_sound, "archive_contents", side_effect=level), \
                mock.patch.object(zero_sound, "archive_contents_flat", return_value=[]), \
                mock.patch.object(zero_sound, "iter_archives", return_value=[]), \
                mock.patch.object(zero_sound, "class_geometry", return_value={}), \
                mock.patch.object(zero_sound, "material_classes", return_value={}), \
                mock.patch.object(zero_sound, "map_sound_world",
                                  return_value={"emitters": [], "posts": {}, "regions": []}), \
                mock.patch.object(zero_sound, "shared_lock", return_value=contextlib.nullcontext()):
            write("qq1c_con", "first")
            write("qq1c_ctf", "second")
        folder = next(p.parent for p in out.glob("*/sound.json"))
        return json.loads((folder / "sound.json").read_bytes()), (folder / "bank.bin").read_bytes()

    def test_a_mod_s_map_keeps_the_sounds_each_of_its_missions_adds(self):
        with tempfile.TemporaryDirectory() as tmp:
            record, pcm = self.write(Path(tmp), zero_mod_sound.combine_with)
            self.assertEqual([item["Name"] for item in record["objects"]], [f"0x{n:08x}" for n in (1, 2, 3)])
            self.assertEqual({ident: pcm[at:at + 2 * frames] for ident, (at, frames, _) in record["samples"].items()},
                             {f"0x{n:08x}": tone(n) for n in (1, 2, 3)})

    def test_the_library_s_own_missions_are_written_as_before(self):
        with tempfile.TemporaryDirectory() as tmp:
            record, _ = self.write(Path(tmp), None)
            self.assertEqual(sorted(record["samples"]), ["0x00000001", "0x00000003"])

    def test_only_a_mod_s_missions_are_combined(self):
        import extract_swbf2
        world = {"base": {"worlds": [], "range": (0, 0)}, "layers": {}}
        for base, wanted in (("", None), ("library", zero_mod_sound.combine_with)):
            with self.subTest(base=base), mock.patch.dict(os.environ, {"BFE_BASE_CONTENT": base}), \
                    mock.patch("zero_sound.write_audio") as write, \
                    mock.patch.object(extract_swbf2, "read_archive", return_value=b""), \
                    mock.patch.object(extract_swbf2, "resolve", return_value=Path("ingame.lvl")), \
                    mock.patch.object(extract_swbf2, "iter_all_archives", return_value=[]), \
                    mock.patch.object(extract_swbf2, "mission_assets",
                                      return_value={"layers": [], "sides": {}, "sound": []}), \
                    mock.patch.object(extract_swbf2.zero_swbf2, "world_sections", return_value=world), \
                    mock.patch.object(extract_swbf2.zero_swbf2, "requested_layers", return_value=[]), \
                    mock.patch.object(extract_swbf2.zero_addon, "mod_world", return_value=None), \
                    mock.patch.object(extract_swbf2.zero_addon, "mod_add_ons", return_value=[]), \
                    mock.patch("extract.map_archive", return_value=Path("qq1.lvl")):
                extract_swbf2.write_mission_audio("qq1", {"script": "qq1c_con", "calls": []}, [])
            self.assertIs(write.call_args.kwargs["combine"], wanted)


if __name__ == "__main__":
    unittest.main()
