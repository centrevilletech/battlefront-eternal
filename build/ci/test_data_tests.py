#!/usr/bin/env python3
"""Tests for build/ci/data-tests.py: which ignored tests a set of variables selects."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("data_tests", HERE / "data-tests.py")
data_tests = importlib.util.module_from_spec(spec)
spec.loader.exec_module(data_tests)


class DataTestsTest(unittest.TestCase):
    def test_the_tests_are_found_with_their_variables(self):
        tests = data_tests.found()
        self.assertIn(("rust/sim", "prepared_2005_regions_resolve_by_name", ["BFE_SWBF2_CONTENT"]), tests)
        self.assertIn(("rust/sim", "registry_and_welcome_match_external_packet_reference",
                       ["BFE_CONTENT_DIR", "BFE_SESSION_REFERENCE"]), tests)

    def test_a_test_runs_only_when_all_its_variables_are_set(self):
        tests = [("rust/a", "one", ["BFE_CONTENT_DIR"]), ("rust/a", "two", ["BFE_CONTENT_DIR", "BFE_CENSUS"])]
        selected, given = data_tests.chosen(tests, {"BFE_CONTENT_DIR": "/data", "BFE_CENSUS": ""})
        self.assertEqual(([name for _, name, _ in selected], given), (["one"], {"BFE_CONTENT_DIR"}))


# A workspace of two packages, a and b, and the source tests each test case gives.
METADATA = json.dumps({"packages": [
    {"name": name, "manifest_path": str(data_tests.ROOT / "rust" / name / "Cargo.toml")} for name in ("a", "b")]})


class MainTest(unittest.TestCase):
    def run_main(self, tests, environment, arguments=(), listing="t::one: test\n", output="test t::one ... ok\n"):
        def cargo(*words, capture=True):
            return (0, listing) if "--list" in words else (0, output)
        with mock.patch.object(data_tests, "found", return_value=tests), \
                mock.patch.object(data_tests.subprocess, "check_output", return_value=METADATA), \
                mock.patch.object(data_tests, "cargo", side_effect=cargo), \
                mock.patch.dict(data_tests.os.environ, environment, clear=True), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            try:
                return data_tests.main(list(arguments))
            except SystemExit as stop:
                return stop.code

    def test_a_named_test_that_ran_passes(self):
        self.assertEqual(self.run_main([("rust/a", "one", ["BFE_X"])], {"BFE_X": "1"}), 0)

    def test_a_listed_test_that_gave_no_result_fails(self):
        self.assertEqual(self.run_main([("rust/a", "one", ["BFE_X"])], {"BFE_X": "1"}, output=""), 1)

    def test_an_unknown_package_or_one_without_eligible_tests_is_an_error(self):
        tests = [("rust/a", "one", ["BFE_X"]), ("rust/b", "two", ["BFE_Y"])]
        self.assertEqual(self.run_main(tests, {"BFE_X": "1"}, ["--package", "smi"]), 2)
        self.assertEqual(self.run_main(tests, {"BFE_X": "1"}, ["--package", "b"]), 2)

    def test_a_package_keeps_the_evidence_of_a_missing_second_variable(self):
        tests = [("rust/a", "one", ["BFE_X", "BFE_Y"]), ("rust/b", "two", ["BFE_X"])]
        # b's test runs, but a's needs BFE_Y too: nothing ran for BFE_X in a.
        self.assertEqual(self.run_main(tests, {"BFE_X": "1"}, ["--package", "a"]), 2)

    def test_two_source_tests_of_one_name_are_refused(self):
        tests = [("rust/a", "one", ["BFE_X"]), ("rust/a", "one", ["BFE_X"])]
        self.assertEqual(self.run_main(tests, {"BFE_X": "1"}, listing="t::one: test\nu::one: test\n"), 1)


if __name__ == "__main__":
    unittest.main()
