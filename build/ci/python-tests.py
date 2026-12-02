#!/usr/bin/env python3
"""Run the Python tests of the preparation and packaging tools (tests/test_*.py).

Three test modules need optional packages that only the optional tools use (see
tools/requirements-audio.txt, the vector HUD tool and Pillow for raster HUD
upscaling). They are skipped, by name, when their package is not installed;
every other module must load and pass. Nothing here reads original game files.

On Windows (CI runs this with the Python the installer ships, the one that prepares a
player's game) the tests written for POSIX alone are skipped by name, each with its reason
(POSIX_ONLY below): everything else must pass there too."""
import importlib.util
import os
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TESTS = ROOT / "tests"
OPTIONAL = {
    "test_audio_cache": "soundfile",
    "test_raster_hud": "PIL",
    "test_vector_hud": "vtracer",
}

SCRIPT_AS_PROGRAM = "its stand-in for the script recorder is a shebang script, which Windows does not run as a program"
MAPPED_INPUT = "it removes a made-up game folder while one of its archives is still mapped, which Windows refuses"
# Tests (a module, a class or one test, by the start of its id) that cannot pass on Windows as
# they are written. A reason here is about the test, never about the tools: a fault of the tools
# on Windows is fixed, not listed.
POSIX_ONLY = {
    "test_distribution": "the release publisher runs on the release host only (it locks with fcntl)",
    "test_macos_packaging": "the macOS packaging tools run on macOS only",
    "test_family_profile.FamilyProfileTests.test_a_program_that_records_behind_an_argument_is_run_with_it": SCRIPT_AS_PROGRAM,
    "test_family_profile.FamilyProfileTests.test_read_mission_manifest_calls_script_tool": SCRIPT_AS_PROGRAM,
    "test_family_profile.FamilyProfileTests.test_swbf2_check_": SCRIPT_AS_PROGRAM,
    "test_family_profile.FamilyProfileTests.test_swbf2_language_and_check_without_language_folders": SCRIPT_AS_PROGRAM,
    "test_family_profile.FamilyProfileTests.test_swbf2_mounted_disc_direct_data_folder_passes": SCRIPT_AS_PROGRAM,
    "test_localized_2005.LocalizedCopies.test_each_language_passes_with_its_own_movies": SCRIPT_AS_PROGRAM,
    "test_localized_2005.LocalizedCopies.test_a_copy_without_movies_prepares_with_a_note": SCRIPT_AS_PROGRAM,
    "test_localized_2005.LocalizedCopies.test_a_damaged_movie_is_a_note_not_a_failure": SCRIPT_AS_PROGRAM,
    "test_localized_2005.LocalizedCopies.test_the_steam_layout_still_reads_shell_mvs": SCRIPT_AS_PROGRAM,
    "test_language.Check.test_a_common_folder_spelled_otherwise_passes_and_records_canonically":
        "it expects the spelling on disk of a folder asked for by another spelling; Windows answers to both",
    "test_outputs2.InventoryTests.test_an_owned_tree_with_an_unreadable_product_reports_a_competing_writer":
        "it makes a file unreadable with POSIX permission bits",
    "test_extract_swbf2.ExtractSwbf2Tests.test_extract_map_base_layers_lights_paths_portals_bounds": MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_extract_side_resolves_2005_inheritance_and_manifest": MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_navigation_records_keep_their_world_layer_and_source_order": MAPPED_INPUT,
    "test_outputs2.InventoryTests.test_a_reused_stream_is_read_from_its_2005_archive": MAPPED_INPUT,
    "test_zero_fp2.ZeroFp2Tests.test_requested_roster_distinguishes_geometry_from_an_absent_class": MAPPED_INPUT,
}


def posix_only(name):
    """Why the test or module `name` is not run on Windows, or None."""
    return next((reason for start, reason in POSIX_ONLY.items() if name.startswith(start)), None)


def each_test(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from each_test(item)
        else:
            yield item


def main() -> int:
    windows = os.name == "nt"
    sys.path.insert(0, str(TESTS))
    loader = unittest.TestLoader()
    suite = unittest.TestSuite()
    left_out = 0
    for path in sorted(TESTS.glob("test_*.py")):
        package = OPTIONAL.get(path.stem)
        if package and importlib.util.find_spec(package) is None:
            print(f"skipping {path.stem}: the optional package {package} is not installed")
            continue
        if windows and POSIX_ONLY.get(path.stem):
            print(f"skipping {path.stem} on Windows: {POSIX_ONLY[path.stem]}")
            continue
        suite.addTests(loader.loadTestsFromName(path.stem))
    if windows:
        for test in each_test(suite):
            reason = posix_only(test.id())
            method = getattr(test, "_testMethodName", None)
            if reason and method:
                setattr(test, method, unittest.skip(f"not on Windows: {reason}")(getattr(test, method)))
                left_out += 1
        print(f"{left_out} tests are left out on Windows as written for POSIX (POSIX_ONLY in {Path(__file__).name})")
    result = unittest.TextTestRunner(verbosity=1).run(suite)
    return 0 if result.wasSuccessful() else 1


if __name__ == "__main__":
    raise SystemExit(main())
