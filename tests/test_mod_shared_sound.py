"""Sound banks that several of a mod's maps name alike (#382): each mission plays the sounds of the
archives it opens, the prepared files are the same whichever map finishes first, in one run or a
resumed one, and what the mod did not change stays the library's. Nothing retail: every archive,
name, sample and mission is made up here."""
import contextlib
import hashlib
import itertools
import json
import os
import shutil
import struct
import sys
import tempfile
import threading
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
import zero_sound2  # noqa: E402
from prepare import Ran  # noqa: E402
from test_zero_sound import chunk, info  # noqa: E402
from zero_hash import fnv1a  # noqa: E402

STOCK = "sound\\nab.lvl;isle1cw"
EMPTY = chunk(b"ucfb", b"")


def touch(path, data=b"x"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def tone(value):
    return struct.pack("<4h", *[value] * 4)


def bank(samples):
    """A sample bank {id: value}. A value of None is a sample common.bnk holds."""
    own = all(value is not None for value in samples.values())
    items = [[("Id", ident), ("Frequency", 22050), ("Size", 8), (0x1D48FEEF, 4)] for ident in samples]
    data = chunk("Data", b"".join(tone(v) for v in samples.values())) if own else b""
    return chunk("SoundBankList", chunk("SampleBank", info([("Name", fnv1a("bank"))], items) + data))


def config(name, ident):
    def data(key, *words):
        return chunk(b"DATA", struct.pack("<IB", fnv1a(key), len(words)) + b"".join(words))
    sample = data("Sample", struct.pack("<I", ident), struct.pack("<f", 1.0))
    return data("SoundProperties") + chunk(b"SCOP", data("Name", struct.pack("<I", fnv1a(name)))
                                           + data("SampleList") + chunk(b"SCOP", sample))


def archive(sub, sounds, samples):
    """A sound archive with one sub-level: sounds {name: sample id}, samples {id: value}."""
    body = chunk(b"snd_", b"".join(config(*sound) for sound in sounds.items())) + bank(samples)
    return chunk(b"ucfb", chunk(b"lvl_", struct.pack("<II", fnv1a(sub), len(body)) + body))


def stream_archive(name, data):
    segment = [[("Id", 1), ("Frequency", 22050), ("Size", len(data)), (0x1D48FEEF, 64)]]
    head = [("Name", fnv1a(name)), ("Format", 5), ("NumChannels", 1)]
    return chunk(b"ucfb", chunk("StreamList", chunk("Stream", info(head, segment, "SegmentInfo") + chunk("Data", data))))


# Each mission: its map, the add-on whose files it opens, its bank requests, and what its unit's gun plays.
MISSIONS = {
    "qq1c_con": ("qq1", "alpha", [STOCK], 7),
    # Two add-ons bring another sound under the game's own name and sample number.
    "qq2c_con": ("qq2", "alpha", [STOCK, "dc:sound\\own.lvl;extra"], 22),
    "qq3c_con": ("qq3", "beta", [STOCK, "dc:sound\\own.lvl;extra"], 33),
    # The same archives as qq2's.
    "qq4c_con": ("qq4", "alpha", [STOCK, "dc:sound\\own.lvl;extra"], 22),
    # A copy of the game's sub-level, and another sub-level of the same name.
    "qq5c_con": ("qq5", "alpha", ["dc:sound\\nab.lvl;isle1cw"], 7),
    "qq6c_con": ("qq6", "beta", ["dc:sound\\nab.lvl;isle1cw"], 66),
    # Two missions of one map.
    "qq2c_ctf": ("qq2", "alpha", [STOCK], 7),
}
MAPS = sorted({row[0] for row in MISSIONS.values()})


class World:
    """A game folder, two add-ons and the library made from the game."""

    def __init__(self, root):
        self.root, self.game, self.library = root, root / "game", root / "library"
        sounds = {"boom": 1, "step": 2}
        stock = archive("isle1cw", sounds, {1: None, 2: None})
        touch(self.game / "core.lvl", EMPTY)
        touch(self.game / "sound/common.bnk", chunk(b"ucfb", bank({1: 7, 2: 8})))
        touch(self.game / "sound/nab.lvl", stock)
        for addon, value in (("alpha", 22), ("beta", 33)):
            touch(root / addon / "sound/own.lvl", archive("extra", {"boom": 1, "tune": 9}, {1: value, 9: 90 + value}))
            touch(root / addon / "sound/tunes.lvl", stream_archive("era", bytes([value]) * 36))
        touch(root / "alpha/sound/nab.lvl", stock)
        touch(root / "beta/sound/nab.lvl", archive("isle1cw", sounds, {1: 66, 2: 67}))
        self.write("nab1c_con", self.library, mission=("nab1", "alpha", [STOCK], 7), library=None)

    @contextlib.contextmanager
    def tools(self, game=None):
        with open(os.devnull, "w") as quiet, mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}), \
                mock.patch.object(zero_sound, "GAME", game or self.game), \
                mock.patch.object(zero_sound, "read_archive", Path.read_bytes), \
                mock.patch("zero_paths.read_archive", Path.read_bytes), \
                mock.patch.object(zero_sound, "class_geometry", return_value={}), \
                mock.patch.object(zero_sound, "material_classes", return_value={}), \
                mock.patch.object(zero_sound, "map_sound_world", side_effect=lambda *_: {
                    "emitters": [], "posts": {}, "regions": [], "materials": []}), \
                mock.patch.object(zero_sound, "shared_lock", side_effect=lambda _: contextlib.nullcontext()), \
                contextlib.redirect_stdout(quiet):
            yield

    def write_one(self, script, out, mission=None, library=True):
        """What one mission's sound step writes (the tools patched by `tools`)."""
        map_id, addon, banks, _ = mission or MISSIONS[script]
        calls = [("ReadDataFile", [request]) for request in banks]
        calls.append(("OpenAudioStream", ["dc:sound\\tunes.lvl", "era"]))
        zero_sound.write_audio(
            map_id, script, calls, [], EMPTY, [], EMPTY, out_root=out / "audio", root=self.root / addon,
            mission_reader=zero_sound2.mission_audio, config_reader=zero_sound2.config_objects,
            class_reader=lambda *_: {f"{map_id}_unit": {"FireSound": "boom"}}, own_record=True,
            library=self.library / "audio" if library else None)

    def write(self, script, out, mission=None, library=True, game=None):
        with self.tools(game):
            self.write_one(script, out, mission, library)


def fire(layers, script, unit):
    """The sample a unit's gun plays in a mission: the composed folder read as the client does,
    `layers` from the one on top to the library."""
    def read(rel):
        path = next(layer / rel for layer in layers if (layer / rel).is_file())
        return path.read_bytes()
    index = {}
    for layer in reversed([layer for layer in layers if (layer / "audio/index.json").is_file()]):
        index.update(json.loads((layer / "audio/index.json").read_bytes())["missions"])
    level = index[script]
    record = {**json.loads(read(f"audio/{level}/sound.json")), **json.loads(read(f"audio/{level}/{script}.json"))}
    sound = zero_sound.hexname(fnv1a(record["classes"][unit]["FireSound"]))
    item = next(o for o in record["objects"] if o["type"] == "SoundProperties" and o["Name"] == sound)
    offset, frames, _ = record["samples"][item["SampleList"][0][0]]
    values = struct.unpack(f"<{frames}h", read(f"audio/{level}/bank.bin")[offset:offset + frames * 2])
    assert len(set(values)) == 1 and frames
    return values[0]


def contents(root):
    return {p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob("*") if p.is_file() and not p.name.startswith(".") and ".locks" not in p.parts}


class SharedSoundCase(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name)
        zero_mod_sound._library_requests.cache_clear()
        self.world = World(self.tmp)

    def work(self, map_id, work):
        for script in sorted(s for s, row in MISSIONS.items() if row[0] == map_id):
            self.world.write_one(script, work)

    def assert_heard(self, *layers, stock=7):
        for script, (map_id, _, _, value) in MISSIONS.items():
            self.assertEqual(fire(layers, script, f"{map_id}_unit"), stock if value == 7 else value, script)


class InstallTests(SharedSoundCase):
    def install(self, order, root):
        root.mkdir(parents=True)
        written = []
        with self.world.tools():
            for map_id in order:
                work = self.tmp / "step"
                self.work(map_id, work)
                written.append([f"map:{map_id}", zero_mod2.install(work, root, f"map:{map_id}", written)])
                shutil.rmtree(work)
                self.assertEqual(zero_mod_resume.mismatch(root, written), "")
                written = json.loads(json.dumps(written))  # as the receipt of a resumed run has them
        return root

    def orders(self):
        return [MAPS, MAPS[::-1], *itertools.islice(itertools.permutations(MAPS), 100, 720, 120)]

    def test_every_mission_plays_its_own_sounds_whichever_map_finishes_first(self):
        found = []
        for number, order in enumerate(self.orders()):
            root = self.install(order, self.tmp / f"out{number}")
            self.assert_heard(root, self.world.library)
            found.append(contents(root))
        self.assertTrue(all(files == found[0] for files in found))

    def test_maps_that_open_the_same_archives_share_one_bank(self):
        root = self.install(MAPS, self.tmp / "out")
        banks = json.loads((root / "audio/index.json").read_bytes())["missions"]
        self.assertEqual(banks["qq2c_con"], banks["qq4c_con"])
        for script in ("qq1c_con", "qq2c_ctf", "qq5c_con"):
            self.assertEqual(banks[script], "isle1cw")
        self.assertEqual(len(set(banks.values())), 4)

    def test_an_unchanged_bank_is_left_to_the_library_and_to_an_earlier_sound_mod(self):
        # A stream-only file contributes no samples or configs to the bank.
        mission = ("qq1", "alpha", [STOCK, "dc:sound\\tunes.lvl"], 7)
        with mock.patch.dict(MISSIONS, {"qq1c_con": mission}):
            root = self.install(MAPS, self.tmp / "out")
        self.assertTrue((root / "audio/isle1cw/bank.bin").is_file())
        zero_mod2.drop_library_copies(root, self.world.library)
        self.assertEqual(sorted(p.name for p in (root / "audio/isle1cw").iterdir()),
                         ["qq1c_con.json", "qq2c_ctf.json", "qq5c_con.json"])
        self.assertNotIn("isle1cw", zero_mod2.overlay_inventory(root)[1])
        self.assert_heard(root, self.world.library)

        # A mod below this one whose common.bnk replaces the game's samples.
        game, sound = self.tmp / "replaced", self.tmp / "sound-mod"
        shutil.copytree(self.world.game, game)
        touch(game / "sound/common.bnk", chunk(b"ucfb", bank({1: 70, 2: 80})))
        self.world.write("nab1c_con", sound, mission=("nab1", "alpha", [STOCK], 70), game=game)
        zero_mod2.drop_library_copies(sound, self.world.library)
        self.assertEqual(zero_mod2.overlay_inventory(sound)[1], ["isle1cw"])
        self.assertEqual(fire((root, sound, self.world.library), "nab1c_con", "nab1_unit"), 70)
        self.assert_heard(root, sound, self.world.library, stock=70)

    def test_only_a_resolved_level_brings_in_companion_music(self):
        addon = self.tmp / "interface"
        touch(addon / "_LVL_PREMUNGE/TatMusicFix.lvl", archive("tat_music_fix", {"tune": 2}, {2: None}))
        touch(self.world.game / "sound/tat.lvl", archive("present", {"step": 2}, {2: None}))
        mission = ("qq1", "alpha", [STOCK, "sound\\tat.lvl;missing"], 7)
        with mock.patch.dict(os.environ, {"BFE_INTERFACE_ADDON_DIR": str(addon)}), \
                mock.patch.dict(MISSIONS, {"qq1c_con": mission}):
            first = self.install(["qq1", "qq5"], self.tmp / "first")
            last = self.install(["qq5", "qq1"], self.tmp / "last")
            self.assertEqual(contents(first), contents(last))
            good = ("qq1", "alpha", [STOCK, "sound\\tat.lvl;present"], 7)
            self.world.write("qq1c_con", self.tmp / "good", mission=good)
        tune = zero_sound.hexname(fnv1a("tune"))
        for root, expected in [(last, False), (self.tmp / "good", True)]:
            bank = next((root / "audio").glob("*/sound.json"))
            self.assertEqual(any(o.get("Name") == tune for o in json.loads(bank.read_bytes())["objects"]), expected)

    def test_a_replaced_common_bank_keeps_every_bank_s_name(self):
        """A sound choice's banks (tools/zero_mod_options.py) are found under the default's index."""
        game = self.tmp / "choice"
        shutil.copytree(self.world.game, game)
        touch(game / "sound/common.bnk", chunk(b"ucfb", bank({1: 70, 2: 80})))
        for script in ("qq1c_con", "qq2c_con"):
            for name, folder in (("default", None), ("other", game)):
                self.world.write(script, self.tmp / name, game=folder)
        default, other = (json.loads((self.tmp / name / "audio/index.json").read_bytes()) for name in ("default", "other"))
        self.assertEqual(default, other)

    def test_the_library_s_own_records_are_written_as_before(self):
        record = json.loads((self.world.library / "audio/isle1cw/sound.json").read_bytes())
        self.assertEqual((record["map"], list(record["classes"]), record["streams"]), ("nab1", ["nab1_unit"], ["era"]))

    def test_an_archive_that_only_shares_a_name_never_takes_the_library_s_bank(self):
        touch(self.world.game / "sound/other.lvl", archive("isle1cw", {"boom": 1}, {1: 5}))
        self.world.write("qq9c_con", self.tmp / "out", mission=("qq9", "alpha", ["sound\\other.lvl;isle1cw"], 5))
        self.assertEqual(fire((self.tmp / "out", self.world.library), "qq9c_con", "qq9_unit"), 5)
        self.assertFalse((self.tmp / "out/audio/isle1cw").exists())


class StreamTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root, self.work = Path(folder.name) / "out", Path(folder.name) / "work"
        self.root.mkdir()

    def write(self, name, step, written):
        for suffix in ("bin", "json"):
            touch(self.work / f"audio/streams/{name}.{suffix}", step.encode())
        written.append([step, zero_mod2.install(self.work, self.root, step, written)])
        self.assertEqual(zero_mod_resume.mismatch(self.root, written), "")

    def test_the_same_step_s_stream_stays_in_every_order(self):
        steps = ["audio:qq1", "map:qq2", "map:qq3", "sound-streams"]
        for number, order in enumerate(itertools.permutations(steps)):
            self.root = self.root.with_name(f"out{number}")
            self.root.mkdir()
            written = []
            for step in order:
                self.write("era", step, written)
            self.assertEqual({p.read_bytes() for p in self.root.rglob("era.*")}, {b"sound-streams"})

    def test_a_spelling_that_is_another_file_s_on_this_disk_is_that_file(self):
        written = []
        self.write("Era", "map:qq2", written)
        self.write("era", "map:qq1", written)
        found = {p.read_bytes() for p in (self.root / "audio/streams").iterdir()}
        apart = len(list((self.root / "audio/streams").iterdir())) == 4
        self.assertEqual(found, {b"map:qq1", b"map:qq2"} if apart else {b"map:qq2"})

    def test_composed_and_decomposed_letters_follow_the_disk(self):
        composed, decomposed = "\u00e9ra", "e\u0301ra"
        self.assertNotEqual(composed.casefold(), decomposed.casefold())
        # A disk that has one file for both, as macOS's: asked for one, it answers with the other.
        def one_entry(root, rel):
            return rel.replace(decomposed, composed)
        written = []
        self.write(composed, "map:qq2", written)
        for suffix in ("bin", "json"):
            touch(self.work / f"audio/streams/{decomposed}.{suffix}", b"map:qq1")
        with mock.patch.object(zero_mod_resume, "_disk_name", side_effect=one_entry):
            zero_mod_sound.keep_streams(self.work, self.root, "map:qq1", written)
        self.assertEqual(list((self.work / "audio/streams").iterdir()), [])


class PreparationTests(SharedSoundCase):
    """The whole of `prepare.py --mod`, its sound steps ending in the order a test names."""

    def prepare(self, name, order, *, stop_at=None, tear=None):
        root, library = self.tmp / name, self.world.library
        game, out = root / "game/GameData/data/_lvl_pc", root / "work"
        touch(game / "mission.lvl")
        touch(library / "audio/index.json", json.dumps({"maps": {m: "isle1cw" for m in ["nab1", *MAPS]},
                                                        "missions": {"nab1c_con": "isle1cw"}}).encode())
        replaces = {"sound/common.bnk": touch(root / "common.bnk", b"mod")}
        listed = [{"map": row[0], "script": script, "era": "c", "mode": script[-3:]} for script, row in MISSIONS.items()]
        ran, works, torn, move = [], {}, threading.Event(), zero_mod2.replace

        def installed(map_id):
            return any((out / "audio").glob(f"*/{map_id}c_con.json"))

        def produce(tool, map_id, *args, env):
            self.assertEqual((tool, args[:2]), ("extract.py", ("--only", "audio")))
            before = order[:order.index(map_id)]
            until = time.monotonic() + 20
            while not all(installed(m) for m in before) and not torn.is_set():
                self.assertLess(time.monotonic(), until, f"{map_id} waited for {before}")
                time.sleep(0.002)
            ran.append(map_id)
            works[Path(env["BFE_CONTENT_DIR"])] = map_id
            if map_id == stop_at:
                return Ran(False, ["stopped"])
            self.work(map_id, Path(env["BFE_CONTENT_DIR"]))
            return Ran(True)

        def moved(source, target):
            step = next((works[folder] for folder in Path(source).parents if folder in works), None)
            if tear and step == tear[0] and Path(target).match(tear[1]):
                torn.set()
                raise OSError(28, "No space left on device")
            return move(source, target)

        env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(library), zero_addon.MOD_ADDONS: ""}
        with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod2, "GAME", game), \
                mock.patch.object(zero_mod2, "PUBLIC", out), mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                mock.patch("zero_mod2.load_replaces", return_value=replaces), \
                mock.patch("zero_addon.localization", return_value={}), \
                mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                mock.patch("zero_mod2.listed_missions", return_value=listed), \
                mock.patch("zero_mod2.read_mission_manifest",
                           side_effect=lambda archive, script, **_: {"script": script, "calls": []}), \
                mock.patch("prepare.run_tool", side_effect=produce), mock.patch("zero_mod2.replace", side_effect=moved), \
                mock.patch("prepare.extraction_workers", return_value=6), self.world.tools():
            code = zero_mod2.prepare_mod(SimpleNamespace(jobs=6, no_enhanced_sound=True))
        return code, ran, out, json.loads((out / zero_mod2.RECEIPT).read_bytes())

    def test_parallel_maps_that_finish_in_opposite_orders_prepare_the_same_mod(self):
        found = []
        for name, order in (("up", MAPS), ("down", MAPS[::-1])):
            code, _, out, receipt = self.prepare(name, order)
            self.assertEqual((code, receipt["complete"]), (0, True))
            self.assert_heard(out, self.world.library)
            found.append((contents(out), receipt["overlayFiles"], receipt["replacedBanks"]))
        self.assertEqual(found[0], found[1])

    def test_a_resumed_preparation_runs_only_what_is_left_and_ends_the_same(self):
        whole = contents(self.prepare("whole", MAPS)[2])
        for last in ("qq2", "qq5"):
            order = [m for m in reversed(MAPS) if m != last] + [last]
            self.assertEqual(self.prepare(last, order, stop_at=last)[0], 1)
            code, ran, out, _ = self.prepare(last, order)
            self.assertEqual((code, ran), (0, [last]))
            self.assertEqual(contents(out), whole)

    def test_a_step_whose_files_were_put_in_place_in_part_starts_the_folder_again(self):
        whole = contents(self.prepare("whole", MAPS)[2])
        for number, target in enumerate(("audio/*/sound.json", "audio/streams/era.json", "audio/isle1cw/*c_con.json")):
            with self.subTest(target=target):
                name = f"torn{number}"
                code, _, out, receipt = self.prepare(name, MAPS, tear=("qq2" if number < 2 else "qq5", target))
                self.assertEqual(code, 1)
                self.assertIsNone(receipt["products"])
                self.assertIn("No space left", receipt["failures"][0]["error"])
                # Nothing was added to the folder after it.
                self.assertFalse(any((out / "audio").glob("*/qq6c_con.json")))
                code, ran, out, _ = self.prepare(name, MAPS)
                self.assertEqual((code, sorted(ran)), (0, MAPS))
                self.assertEqual(contents(out), whole)


class EnhancedTests(SharedSoundCase):
    def test_the_enhanced_sound_covers_every_mission_s_streams_and_leaves_the_mod_s_files(self):
        public = self.tmp / "mod"
        with self.world.tools():
            for map_id in MAPS:
                self.work(map_id, public)
        own = public / "audio/isle1cw/qq1c_con.json"
        record = json.loads(own.read_bytes())
        record["mission"]["streamRequests"] += [["a.lvl", "march"], ["a.lvl", "absent"]]
        own.write_text(json.dumps(record))
        for suffix in ("bin", "json"):
            touch(public / f"audio/streams/march.{suffix}", b"{}")
        before = contents(public)
        work = self.tmp / "enhanced"
        zero_mod_sound.seed(public, self.world.library, work, zero_mod_sound.banks_to_make(public, self.world.library))
        seeded = json.loads((work / "audio/isle1cw/sound.json").read_bytes())
        self.assertEqual(seeded["streams"], ["era", "march"])
        self.assertTrue((work / "audio/streams/march.bin").is_file())
        self.assertEqual(sorted(name.split("/")[1] for name in seeded["classes"]),
                         ["nab1_unit", "qq1_unit", "qq2_unit", "qq5_unit"])
        self.assertEqual(contents(public), before)

    def test_a_mod_keeps_only_the_streams_its_library_does_not_play_the_same(self):
        """The mod's banks share one working folder of streams, and the mod keeps one of each the library does
        not play the same, whether the library has links per battle (as made before) or not."""
        made, library, out = self.tmp / "work", self.tmp / "library-enhanced", self.tmp / "out"
        report = {"files": {"1ch": "streams/era/a.opus"}}, {"files": {"1ch": "streams/era/b.opus"}}, {"files": {}}
        for bank in ("own", "other"):
            touch(made / bank / "manifest.json", json.dumps({"streams": {"era": dict(zip("abc", report))}}).encode())
        touch(made / "streams/era/a.opus", b"the mod's")
        touch(library / "streams/era/a.opus", b"the game's")
        touch(made / "streams/era/b.opus", b"as it was")
        touch(library / "streams/era/b.opus", b"as it was")
        # A battle's own file is what the library plays, whatever the shared one holds.
        touch(library / "other/streams/era/b.opus", b"an earlier one")
        zero_mod_sound.place_streams(made, library, ["own", "other"], out)
        self.assertEqual({p.relative_to(out).as_posix(): p.read_bytes() for p in out.rglob("*.opus")},
                         {"streams/era/a.opus": b"the mod's"})
        # The mod's shared one would go as a copy of the library's shared one: this bank has it itself.
        self.assertEqual([p.relative_to(made).as_posix() for bank in ("own", "other") for p in (made / bank).rglob("*.opus")],
                         ["other/streams/era/b.opus"])

    def test_a_bank_of_the_mod_s_own_leaves_the_game_s_streams_to_the_library(self):
        """The library has no such bank, and its shared streams are played by every bank."""
        made, library, out = self.tmp / "work", self.tmp / "library-enhanced", self.tmp / "out"
        touch(made / "annex/manifest.json", json.dumps({"streams": {"era": {
            key: {"files": {"1ch": f"streams/era/{key}.opus"}} for key in ("a", "b", "missing")}}}).encode())
        for key, theirs in (("a", b"as it was"), ("b", b"the game's")):
            touch(made / f"streams/era/{key}.opus", b"as it was")
            touch(library / f"streams/era/{key}.opus", theirs)
        zero_mod_sound.place_streams(made, library, ["annex"], out)
        self.assertEqual([(p.relative_to(out).as_posix(), p.read_bytes()) for p in out.rglob("*.opus")],
                         [("streams/era/b.opus", b"as it was")])
        self.assertFalse((made / "annex/streams").exists())

    def test_a_manifest_like_the_library_s_stays_with_a_stream_the_mod_changed(self):
        """A new encode can leave every name and setting as it was, and the stream is not in the bank's folder."""
        report = lambda key: {key: {"files": {"1ch": f"streams/era/{key}.opus"}, "playback_db": 1.5}}
        for prune in (zero_mod2.drop_library_copies, zero_mod_options._drop_identical):
            with tempfile.TemporaryDirectory(dir=self.tmp) as folder:
                work, library, root = (Path(folder) / name for name in ("work", "library", "root"))
                made, ready = work / "audio/enhanced", root / "audio/enhanced"
                for base in (made, library / "audio/enhanced"):
                    for name, key in (("changed", "a"), ("kept", "b")):
                        touch(base / name / "manifest.json", json.dumps({"samples": {}, "streams": {"era": report(key)}}).encode())
                    touch(base / "streams/era/a.opus", b"the mod's" if base == made else b"the game's")
                    touch(base / "streams/era/b.opus", b"as it was")
                zero_mod_sound.place_streams(made, library / "audio/enhanced", ["changed", "kept"], ready)
                for bank in ("changed", "kept"):
                    shutil.move(made / bank, ready / bank)
                prune(root, library)
                self.assertEqual(sorted(contents(root)), ["audio/enhanced/changed/manifest.json", "audio/enhanced/streams/era/a.opus"])
        for text in (b"{", b"[]", b"[1]", b"5", b'"x"', b"true", b'{"streams":5}', b'{"streams":{"a":[],"b":{"c":4,"d":{"files":[]},"e":{"files":{"f":7}}}}}'):
            self.assertEqual(list(zero_mod_sound.shared_files(touch(self.tmp / "odd/manifest.json", text))), [])

    def test_two_banks_copies_of_one_size_and_time_are_each_compared(self):
        """An old library can hold copies, not links: one battle's can differ from another's with the same size
        and time. What the mod keeps does not depend on which bank is looked at first."""
        for shared in (None, b"the mod's", b"different"):
            found = []
            for order in (["east", "west"], ["west", "east"]):
                with tempfile.TemporaryDirectory(dir=self.tmp) as folder:
                    made, library, out = (Path(folder) / name for name in ("work", "library", "out"))
                    touch(made / "streams/era/a.opus", b"the mod's")
                    files = {"east": b"the mod's", "west": b"the game1", "": shared}
                    for bank, data in files.items():
                        if bank:
                            touch(made / bank / "manifest.json",
                                  json.dumps({"streams": {"era": {"a": {"files": {"1ch": "streams/era/a.opus"}}}}}).encode())
                        if data is not None:
                            os.utime(touch(library / bank / "streams/era/a.opus", data), ns=(10**18, 10**18))
                    zero_mod_sound.place_streams(made, library, order, out)
                    # As a battle finds it: the mod's own folder, the mod's shared one, then the library's the
                    # same way, less a shared one the library has byte for byte (drop_library_copies).
                    kept = out / "streams/era/a.opus"
                    if kept.is_file() and shared == kept.read_bytes():
                        kept.unlink()
                    for bank in order:
                        places = [made / bank, out, library / bank, library]
                        played = next(p / "streams/era/a.opus" for p in places if (p / "streams/era/a.opus").is_file())
                        self.assertEqual(played.read_bytes(), b"the mod's", (shared, order, bank))
                    found.append((list(contents(out)), sorted(p.name for p in made.iterdir() if (p / "streams").exists())))
            self.assertEqual(found[0], found[1], shared)
            self.assertEqual(found[0], ([], ["west"]) if shared == b"the mod's" else (["streams/era/a.opus"], []))


class OptionTests(unittest.TestCase):
    def test_going_back_to_the_game_s_sounds_keeps_a_bank_only_the_mod_has(self):
        with tempfile.TemporaryDirectory() as tmp:
            base, game, mod = Path(tmp) / "base", Path(tmp) / "game", Path(tmp) / "mod"
            common = "sound/common.bnk"
            touch(game / common, b"game")
            for folder, names in ((base, ["isle1cw"]), (mod, ["isle1cw", "isle1cw_0123456789abcdef"])):
                for name in names:
                    touch(folder / f"audio/{name}/sound.json", b"{}")
                    touch(folder / f"audio/{name}/bank.bin", folder.name.encode())
            group = {"id": "sound-effects", "default": "mod", "choices": [
                {"id": "mod"}, {"id": "original", "files": [{"target": common, "action": {"kind": "use-stock"}}]}]}
            receipt = {}
            zero_mod_options._prepare_audio_groups([group], tmp, {common: touch(Path(tmp) / common, b"mod")}, base, game,
                                                   mod, None, {}, None, 1, receipt, print)
            self.assertEqual(receipt["sound-effects"]["original"],
                             {"omitPrepared": ["audio/isle1cw/"], "restoreStockBanks": ["isle1cw"]})


class ExtractionTests(unittest.TestCase):
    def test_only_a_mod_s_missions_name_their_banks_against_the_library(self):
        import extract_swbf2
        world = {"base": {"worlds": [], "range": (0, 0)}, "layers": {}}
        for base, library in (("", None), ("library", Path("library/audio"))):
            with self.subTest(base=base), mock.patch.dict(os.environ, {"BFE_BASE_CONTENT": base}), \
                    mock.patch("zero_sound.write_audio") as write, \
                    mock.patch.object(extract_swbf2, "read_archive", return_value=b""), \
                    mock.patch.object(extract_swbf2, "resolve", return_value=Path("ingame.lvl")), \
                    mock.patch.object(extract_swbf2, "iter_all_archives", return_value=[]), \
                    mock.patch.object(extract_swbf2, "mission_assets", return_value={"layers": [], "sides": {}, "sound": []}), \
                    mock.patch.object(extract_swbf2.zero_swbf2, "world_sections", return_value=world), \
                    mock.patch.object(extract_swbf2.zero_swbf2, "requested_layers", return_value=[]), \
                    mock.patch.object(extract_swbf2.zero_addon, "mod_world", return_value=None), \
                    mock.patch.object(extract_swbf2.zero_addon, "mod_add_ons", return_value=[]), \
                    mock.patch("extract.map_archive", return_value=Path("qq1.lvl")):
                extract_swbf2.write_mission_audio("qq1", {"script": "qq1c_con", "calls": []}, [])
            self.assertEqual(write.call_args.kwargs["library"], library)


if __name__ == "__main__":
    unittest.main()
