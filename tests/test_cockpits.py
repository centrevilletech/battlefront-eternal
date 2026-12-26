"""The 2004 seats' cockpits and gun sights (tools/zero_cockpits.py), on made-up classes. Nothing retail."""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import zero_cockpits  # noqa: E402

TENSION = zero_cockpits.TENSION
CLASSES = {
    "Big_Fighter": {"base": "flyer", "props": [
        ("FirstPerson", "ALL\\Fighter;Cockpit_One"), (TENSION, "12"),
        ("ControlSection", "BODY"), (TENSION, "20"),
        ("ControlSection", "TAIL"), ("FirstPerson", "ALL\\fighter;cockpit_two"), (TENSION, "nonsense")]},
    "Truck": {"base": "hover", "props": [
        ("FirstPerson", "ALL\\truck;driver"), (TENSION, "5"),
        ("ControlSection", "TURRET1"), ("FirstPerson", "ALL\\truck;gun"), (TENSION, "7"),
        ("CHUNKSECTION", "CHUNK1"), (TENSION, "99")]},
    "Dish": {"base": "armedbuilding", "props": [
        ("ControlSection", "BODY"), ("FirstPerson", "COM\\sight;sight_model"), (TENSION, "9")]},
    "Trooper": {"base": "soldier", "props": [("FirstPerson", "REP\\trooper;arms")]},
}


class Cockpits(unittest.TestCase):
    def test_a_section_has_its_own_view_and_tension_and_the_first_repeats_the_hulls(self):
        turrets, tensions = zero_cockpits.views(CLASSES)
        self.assertEqual(turrets, {"dish": "com/sight;sight_model"})
        self.assertEqual(tensions, {"big_fighter": {"all/fighter;cockpit_one": 20.0},
                                    "truck": {"all/truck;driver": 5.0, "all/truck;gun": 7.0}, "dish": {"com/sight;sight_model": 9.0}})

    def write(self, public, game, held):
        """write_cockpits over a copy with one archive of the classes and view archives holding `held`."""
        part = {"texture": None, "bone": "root"}

        def collect(data, found, _skeletons):
            found.update({name: [dict(part)] for name in held.get(data.decode(), [])})

        def meshes(models, names, folder, stem):
            (folder / f"{stem}.bin").write_bytes(b"mesh")
            return {name: [{"bone": p["bone"]} for p in models[name]] for name in names}

        def archive(name, held_by):
            self.assertEqual(held_by, game)
            path = game / f"{name.split('/')[-1]}.view"
            if name.split("/")[-1] in held:
                path.write_bytes(name.split("/")[-1].encode())
            return path

        with mock.patch.multiple(
            zero_cockpits, archives=lambda _game: ["one"], read_archive=lambda _path: b"", entity_classes=lambda _data: CLASSES,
            first_person_archive=archive, collect_models=collect, collect_textures=lambda *_: None, write_meshes=meshes,
            write_textures=lambda *_: {}, print=lambda *_, **__: None, create=True,
        ):
            zero_cockpits.write_cockpits(game, public)
        return json.loads((public / zero_cockpits.FILE).read_text(encoding="utf-8"))

    def test_the_views_the_copy_has_are_written_and_nothing_of_the_work_stays(self):
        with tempfile.TemporaryDirectory() as tmp:
            game, public = Path(tmp) / "game", Path(tmp) / "content"
            game.mkdir()
            written = self.write(public, game, {"fighter": ["Cockpit_One", "Cockpit_Two"], "trooper": ["arms"]})
            # The dish's archive is missing, and a soldier's arms are not a seat's view.
            self.assertEqual(sorted(written["models"]), ["all/fighter;cockpit_one", "all/fighter;cockpit_two"])
            self.assertEqual(written["models"]["all/fighter;cockpit_one"], [{"bone": None}])
            self.assertEqual(sorted(path.name for path in (public / "common").iterdir()), ["cockpits"])
            again = self.write(public, game, {"fighter": ["cockpit_one"]})
            self.assertEqual(list(again["models"]), ["all/fighter;cockpit_one"], "a second run replaces the list")


if __name__ == "__main__":
    unittest.main()
