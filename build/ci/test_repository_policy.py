"""Planted violations for the repository policy: each must fail, the clean cases pass."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import budgets
import repository_policy as policy

LAYOUT = {"contract": {"simulation": "bfe-sim-7"}}
TABLE = {m: {str(t): hashlib.sha256(f"{m}{t:016x}".encode()).hexdigest() for t in policy.TICKS}
         for m in policy.MAPS}


class Repo:
    def __init__(self, root):
        self.root = Path(root)
        self.git("init", "-q")
        self.write(policy.POLICY, json.dumps({
            "lua_source_dirs": ["fixtures/lua"],
            "legacy": ["art/old.png", "docs/huge.txt"],
        }))
        self.write("art/old.png", b"\x89PNG\r\n\x1a\n old project icon")
        self.write("docs/huge.txt", b"x" * (policy.MAX_BYTES + 10))
        self.write("src/main.rs", "fn main() {}\n")
        self.write(policy.LAYOUT, json.dumps(LAYOUT))
        self.write(policy.TABLE, json.dumps(TABLE))
        self.commit()

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.root), *args], check=True,
                              capture_output=True).stdout

    def write(self, name, data):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data.encode() if isinstance(data, str) else data)
        self.git("add", "--", name)

    def commit(self):
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                 "commit", "-qm", "change")
        return self.git("rev-parse", "HEAD").decode().strip()


class RepositoryPolicyTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        patcher = patch.object(budgets, "ROOT", Path(self.tmp.name))
        patcher.start()
        self.addCleanup(patcher.stop)
        self.repo = Repo(self.tmp.name)
        self.base = self.repo.git("rev-parse", "HEAD").decode().strip()

    def rejects(self, pattern):
        with self.assertRaisesRegex(ValueError, pattern):
            policy.check_files(self.base)

    def test_clean_text_and_lua_fixture_source_pass(self):
        self.repo.write("src/lib.rs", "pub fn answer() -> u32 { 42 }\n")
        self.repo.write("fixtures/lua/invented.lua", "local x = 1\nreturn x\n")
        self.repo.write("art/old.png", b"\x89PNG\r\n\x1a\n edited old icon")
        policy.check_files(self.base)

    def test_planted_violations_fail(self):
        cases = {
            "game, media or archive extension": ("maps/arena.lvl", "plain text in a game archive name"),
            "signature": ("notes/readme.txt", b"ucfb\x10\x00\x00\x00renamed archive"),
            "prepared or original game folder": ("swbf2/.content/side.json", "{}"),
            "larger than": ("docs/table.txt", b"y" * (policy.MAX_BYTES + 1)),
            "binary data": ("data.dat", b"abc\0def"),
            "not UTF-8": ("latin.txt", b"caf\xe9 au lait"),
            "LFS": ("big.txt", b"version https://git-lfs.github.com/spec/v1\noid sha256:00\n"),
        }
        for label, (name, data) in cases.items():
            with self.subTest(label=label):
                self.repo.git("reset", "-q", "--hard", self.base)
                self.repo.write(name, data)
                self.rejects(label if label != "LFS" else "LFS file signature")

    def test_lua_outside_fixture_folders_and_compiled_lua_fail(self):
        self.repo.write("tools/mission.lua", "ScriptInit = function() end\n")
        self.rejects("tools/mission.lua: game, media or archive extension")
        self.repo.git("reset", "-q", "--hard", self.base)
        self.repo.write("fixtures/lua/compiled.lua", b"\x1bLuaP\x01\x04")
        self.rejects("signature")

    def test_renamed_asset_is_judged_by_its_new_name(self):
        self.repo.git("mv", "src/main.rs", "src/main.bnk")
        self.rejects("src/main.bnk: game, media or archive extension")

    def test_symbolic_link_is_never_followed(self):
        # The policy inspects the staged Git mode. Build that exact entry even
        # on Windows hosts where creating a filesystem symlink needs a privilege.
        self.repo.write("link.txt", "src/main.rs")
        blob = self.repo.git("rev-parse", ":link.txt").decode().strip()
        self.repo.git("update-index", "--cacheinfo", f"120000,{blob},link.txt")
        self.rejects("link.txt: Git mode 120000")

    def test_legacy_list_only_shrinks_and_retires_deleted_files(self):
        self.repo.write(policy.POLICY, json.dumps({
            "lua_source_dirs": ["fixtures/lua"], "legacy": ["art/new.png", "art/old.png", "docs/huge.txt"]}))
        self.repo.write("art/new.png", b"\x89PNG new")
        self.rejects("art/new.png: the legacy list may only shrink")
        self.repo.git("reset", "-q", "--hard", self.base)
        self.repo.git("rm", "-q", "art/old.png")
        self.rejects("art/old.png: listed as legacy but no longer tracked")
        self.repo.write(policy.POLICY, json.dumps({"lua_source_dirs": ["fixtures/lua"],
                                                   "legacy": ["docs/huge.txt"]}))
        policy.check_files(self.base)

    def test_reviewed_file_needs_its_blob_and_reason(self):
        icon = b"\x89PNG project icon drawn for this project"
        self.repo.write("art/icon.png", icon)
        blob = self.repo.git("hash-object", "art/icon.png").decode().strip()
        def review(entry):
            self.repo.write(policy.POLICY, json.dumps({
                "lua_source_dirs": ["fixtures/lua"], "legacy": ["art/old.png", "docs/huge.txt"],
                "reviewed": {"art/icon.png": entry}}))
        review({"blob": blob, "reason": "application icon drawn for the project"})
        policy.check_files(self.base)
        review({"blob": blob, "reason": ""})
        self.rejects("needs a reason")
        review({"blob": "0" * 40, "reason": "stale"})
        self.rejects("changed since its review")

    def test_legacy_list_must_be_sorted(self):
        self.repo.write(policy.POLICY, json.dumps({"lua_source_dirs": [],
                                                   "legacy": ["docs/huge.txt", "art/old.png"]}))
        self.rejects("sorted")

    def test_show_lists_exactly_the_rejected_tracked_files(self):
        self.repo.write("src/extra.ogg", b"OggS")
        self.assertEqual(policy.flagged(), ["art/old.png", "docs/huge.txt", "src/extra.ogg"])


class ReleasedBattleTableTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        patcher = patch.object(budgets, "ROOT", Path(self.tmp.name))
        patcher.start()
        self.addCleanup(patcher.stop)
        self.repo = Repo(self.tmp.name)
        self.base = self.repo.git("rev-parse", "HEAD").decode().strip()

    def change(self, table, simulation):
        self.repo.write(policy.TABLE, json.dumps(table))
        self.repo.write(policy.LAYOUT, json.dumps({"contract": {"simulation": simulation}}))

    def test_unchanged_table_passes_and_a_moved_digest_needs_a_higher_revision(self):
        self.assertEqual(policy.check_table(self.base), TABLE)
        moved = json.loads(json.dumps(TABLE))
        moved["nab1"]["1200"] = hashlib.sha256(b"different").hexdigest()
        for simulation, ok in (("bfe-sim-7", False), ("bfe-sim-6", False), ("bfe-sim-8", True)):
            with self.subTest(simulation=simulation):
                self.change(moved, simulation)
                if ok:
                    policy.check_table(self.base)
                else:
                    with self.assertRaisesRegex(ValueError, "without increasing"):
                        policy.check_table(self.base)

    def test_missing_extra_and_malformed_rows_fail(self):
        missing = json.loads(json.dumps(TABLE)); del missing["kas2"]["2400"]
        extra = json.loads(json.dumps(TABLE)); extra["end1"] = TABLE["geo1"]
        malformed = json.loads(json.dumps(TABLE)); malformed["geo1"]["600"] = "0123456789abcdef"
        for name, table, pattern in (("missing", missing, "all 24"), ("extra", extra, "all 24"),
                                     ("malformed", malformed, "invalid")):
            with self.subTest(name):
                self.change(table, "bfe-sim-9")
                with self.assertRaisesRegex(ValueError, pattern):
                    policy.check_table(self.base)

    def test_a_run_must_reproduce_every_recorded_digest(self):
        rows = [f"digest {m} tick {t} {f'{m}{t:016x}'[-16:]}" for m in policy.MAPS for t in policy.TICKS]
        table = {m: {str(t): hashlib.sha256(f"{m}{t:016x}"[-16:].encode()).hexdigest() for t in policy.TICKS}
                 for m in policy.MAPS}
        policy.verify_run(table, "noise\n" + "\n".join(rows))
        altered = rows.copy(); altered[5] = altered[5][:-1] + ("0" if altered[5][-1] != "0" else "1")
        dropped = rows[:-1]
        doubled = rows + rows[:1]
        for name, run, pattern in (("altered", altered, "unexpected"), ("dropped", dropped, "all 24"),
                                   ("doubled", doubled, "unexpected"),
                                   ("malformed", rows + ["digest geo1 tick 600 XYZ"], "malformed")):
            with self.subTest(name):
                with self.assertRaisesRegex(ValueError, pattern):
                    policy.verify_run(table, "\n".join(run))


if __name__ == "__main__":
    unittest.main()
