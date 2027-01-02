#!/usr/bin/env python3
"""Tests for build/ci/data-tests.py: which ignored tests a set of variables selects."""
import importlib.util
from pathlib import Path
import unittest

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


if __name__ == "__main__":
    unittest.main()
