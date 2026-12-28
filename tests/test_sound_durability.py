"""The start-up sound step's files survive a power cut, and a manifest damaged under its size and time is seen."""
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parents[1] / "tools"
sys.path.insert(0, str(TOOLS))
import zero_paths  # noqa: E402


def flushes(write):
    """Run write() and return, in order, what it flushed ("file" or "folder") and its renames ("rename")."""
    events = []
    real_fsync, real_replace = os.fsync, Path.replace

    def fsync(descriptor):
        events.append("folder" if stat.S_ISDIR(os.fstat(descriptor).st_mode) else "file")
        return real_fsync(descriptor)

    def replace(self, target):
        events.append("rename")
        return real_replace(self, target)

    with patch("os.fsync", fsync), patch.object(Path, "replace", replace):
        write()
    return events


FLUSHED = ["file", "rename", "folder"] if os.name == "posix" else ["file", "rename"]


class FlushTest(unittest.TestCase):
    def test_a_synced_write_flushes_the_file_before_its_rename_and_the_folder_after(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "manifest.json"
            self.assertEqual(flushes(lambda: zero_paths.atomic_write(path, b'{"x":1}', "manifest", sync=True)), FLUSHED)
            self.assertEqual(path.read_bytes(), b'{"x":1}')

    def test_a_file_written_under_a_temporary_name_is_flushed_before_its_rename(self):
        with tempfile.TemporaryDirectory() as directory:
            part, path = Path(directory) / "index.json.part", Path(directory) / "index.json"
            part.write_bytes(b'{"maps":{}}')
            self.assertEqual(flushes(lambda: zero_paths.replace_durably(part, path)), FLUSHED)
            self.assertEqual(path.read_bytes(), b'{"maps":{}}')
            self.assertFalse(part.exists())

    def test_the_sound_step_writes_its_manifests_and_its_record_flushed(self):
        import zero_sound
        import zero_sound_health as health
        with tempfile.TemporaryDirectory() as directory:
            manifest = Path(directory) / "sound.json"
            self.assertEqual(flushes(lambda: zero_sound.write_manifest(manifest, {"sublevel": "quilt", "objects": []})),
                             FLUSHED)
            with patch.dict(os.environ, {"XDG_CACHE_HOME": directory}):
                self.assertEqual(flushes(lambda: health.save(Path(directory), {"version": health.VERSION})), FLUSHED)

    def test_addon_sound_notes_are_durable(self):
        import zero_sound
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "maps/abc").mkdir(parents=True)
            def fail_bank():
                with zero_sound.addon_audio(root, "abc", "abca", True):
                    raise ValueError("invalid bank")
            self.assertEqual(flushes(fail_bank), FLUSHED)

    def test_the_sound_tools_publish_no_file_by_a_bare_rename(self):
        # Every file the sound step writes reaches its name through atomic_write(..., sync=True) or replace_durably.
        rename = re.compile(r"""(?<!["'\w])([A-Za-z_][\w.]*)\.replace\((?!["'])""")
        for name in ("zero_sound.py", "zero_sound_health.py", "zero_sound_index.py", "zero_sound_upgrade.py"):
            source = (TOOLS / name).read_text(encoding="utf-8")
            bare = [line.strip() for line in source.splitlines() if rename.search(line)]
            self.assertEqual(bare, [], name)
            unsynced = [call for call in re.findall(r"atomic_write\(.*", source) if "sync=True" not in call]
            self.assertEqual(unsynced, [], name)


class ContentCheckTest(unittest.TestCase):
    def folder(self, directory):
        root = Path(directory) / "prepared"
        audio = root / "audio"
        (audio / "quilt").mkdir(parents=True)
        (audio / "index.json").write_text(json.dumps({"missions": {"hill": "quilt"}}))
        manifest = audio / "quilt" / "sound.json"
        manifest.write_text(json.dumps({"sublevel": "quilt", "objects": [], "mission": {"lowReinforcementsVo": []}}))
        game = Path(directory) / "game"
        game.mkdir()
        return root, manifest, game

    @staticmethod
    def zeros(path):
        """The file's bytes turned to zeros, its size and modification time kept: what a power cut can leave of a
        write the file system had not flushed."""
        info = path.stat()
        path.write_bytes(b"\0" * info.st_size)
        os.utime(path, ns=(info.st_atime_ns, info.st_mtime_ns))

    def test_a_manifest_turned_to_zeros_under_its_size_and_time_runs_the_step_again(self):
        import prepare
        import zero_sound_upgrade as upgrade
        with tempfile.TemporaryDirectory() as directory:
            root, manifest, game = self.folder(directory)
            with (patch.object(prepare, "PUBLIC", root), patch.object(upgrade, "PUBLIC", root),
                  patch.object(upgrade, "GAME", game), patch.object(upgrade, "refresh_prepared") as refresh,
                  patch.dict(os.environ, {"XDG_CACHE_HOME": directory, "BFE_FAMILY": "swbf1"})):
                options = SimpleNamespace(no_enhanced_sound=True)
                prepare.maintain_sound(options)
                prepare.maintain_sound(options)
                self.assertEqual(refresh.call_count, 1)  # recorded: the next start only checks
                self.zeros(manifest)
                prepare.maintain_sound(options)
                self.assertEqual(refresh.call_count, 2)  # the damage under the same size and time is seen

    def test_a_record_of_sizes_and_times_takes_digests_without_the_step_but_not_over_a_damaged_manifest(self):
        import prepare
        import zero_sound_health as health
        import zero_sound_upgrade as upgrade
        with tempfile.TemporaryDirectory() as directory:
            root, manifest, game = self.folder(directory)
            audio = root / "audio"

            def as_before_digests():
                """The record as a step before content digests wrote it: sizes and times for the manifests."""
                saved = health.load(root)
                saved["manifests"] = {key: health.stamp(audio / key) if key.rsplit("/", 1)[-1] in health.MANIFESTS
                                      else value for key, value in saved["manifests"].items()}
                health.save(root, saved)

            with (patch.object(prepare, "PUBLIC", root), patch.object(upgrade, "PUBLIC", root),
                  patch.object(upgrade, "GAME", game), patch.object(upgrade, "refresh_prepared") as refresh,
                  patch.dict(os.environ, {"XDG_CACHE_HOME": directory, "BFE_FAMILY": "swbf1"})):
                options = SimpleNamespace(no_enhanced_sound=True)
                prepare.maintain_sound(options)
                self.assertEqual(refresh.call_count, 1)
                as_before_digests()
                prepare.maintain_sound(options)
                self.assertEqual(refresh.call_count, 1)  # nothing changed and every manifest reads: no step
                self.assertEqual(health.load(root)["manifests"]["quilt/sound.json"][0], "sha256")
                as_before_digests()
                self.zeros(manifest)
                prepare.maintain_sound(options)
                self.assertEqual(refresh.call_count, 2)  # a manifest that no longer reads: the step repairs it


class PlannedUpkeepTests(unittest.TestCase):
    """The sound upkeep a preparation ends with is in its plan from the start. It used to appear as a step
    only when it began, after the last planned one: an update's time left did not count the Enhanced sound's
    verification, which then ran for minutes."""

    AUDIO = ("audio:quilt", "extra", "Enhancing sound: quilt", 6, True)
    NO_TOOLS = ("audio:quilt", "extra", "Enhancing sound: quilt", 6, False)

    @staticmethod
    def options(**given):
        return SimpleNamespace(**{"core_only": False, "no_enhanced_sound": False, **given})

    def test_a_whole_preparation_plans_its_sound_upkeep(self):
        import prepare
        keys = lambda rows: [row["key"] for row in rows]  # noqa: E731
        with tempfile.TemporaryDirectory() as directory, patch.object(prepare, "PUBLIC", Path(directory)):
            with patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
                self.assertEqual(keys(prepare.planned_sound_upkeep(self.options(), [self.AUDIO])), ["sound:enhanced"])
                # No Enhanced sound yet and no tools to make any, the sound left out, or a run of the core
                # alone (a later run does the upkeep): nothing is planned.
                self.assertEqual(prepare.planned_sound_upkeep(self.options(), [self.NO_TOOLS]), [])
                self.assertEqual(prepare.planned_sound_upkeep(self.options(no_enhanced_sound=True), [self.AUDIO]), [])
                self.assertEqual(prepare.planned_sound_upkeep(self.options(core_only=True), [self.AUDIO]), [])
                # Enhanced sound an earlier run made is verified whatever this run can make.
                (Path(directory) / "audio/enhanced").mkdir(parents=True)
                rows = prepare.planned_sound_upkeep(self.options(), [self.NO_TOOLS])
                self.assertEqual(rows, [dict(key="sound:enhanced", phase="extra", label="Verifying Enhanced Sound",
                                             weight=3, available=True)])
            with patch.dict(os.environ, {"BFE_FAMILY": "swbf1"}):
                self.assertEqual(keys(prepare.planned_sound_upkeep(self.options(), [self.AUDIO])),
                                 ["sound:manifests", "sound:enhanced"])
                self.assertEqual(keys(prepare.planned_sound_upkeep(self.options(no_enhanced_sound=True), [])),
                                 ["sound:manifests"])

    def test_a_planned_step_with_nothing_to_do_is_told_done_as_kept(self):
        import prepare
        rows = [dict(key="sound:enhanced", phase="extra", label="Verifying Enhanced Sound", weight=3, available=True)]
        with (tempfile.TemporaryDirectory() as directory, patch.object(prepare, "PUBLIC", Path(directory)),
              patch.object(prepare, "emit") as emit, patch.dict(os.environ, {"BFE_FAMILY": "swbf2"})):
            # No sound folder at all: the upkeep has nothing to do, and the plan's row is not left waiting.
            prepare.maintain_sound(self.options(), locked=True, planned=rows)
            emit.assert_called_once_with("step", key="sound:enhanced", label="Verifying Enhanced Sound", phase="extra",
                                         weight=3, status="done", cached=True)
            emit.reset_mock()
            # Outside a plan (the check at each start) nothing is said.
            prepare.maintain_sound(self.options())
            emit.assert_not_called()


if __name__ == "__main__":
    unittest.main()
