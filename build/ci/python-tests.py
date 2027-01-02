#!/usr/bin/env python3
"""Run the Python tests of the preparation and packaging tools (tests/test_*.py).

Three test modules need optional packages that only the optional tools use (see
tools/requirements-audio.txt, the vector HUD tool and Pillow for raster HUD
upscaling). They are skipped, by name, when their package is not installed;
every other module must load and pass. Nothing here reads original game files.

The modules run side by side, each in a process of its own (--jobs, default the number of
cores); the counts at the end are those of all of them, each test once.

On Windows (CI runs this with the Python the installer ships, the one that prepares a
player's game) the tests written for POSIX alone are skipped by name, each with its reason
(POSIX_ONLY below): everything else must pass there too."""
import argparse
from concurrent.futures import ProcessPoolExecutor
import importlib.util
import io
import multiprocessing
import os
import sys
import time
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
    "test_ci_run_tests": "its stand-ins for cargo and the test programs are shebang scripts, which Windows"
                         " does not run as programs",
    "test_distribution": "the release publisher runs on the release host only (it locks with fcntl)",
    "test_macos_packaging": "the macOS packaging tools run on macOS only",
    "test_family_profile.FamilyProfileTests.test_a_program_that_records_behind_an_argument_is_run_with_it": SCRIPT_AS_PROGRAM,
    "test_family_profile.FamilyProfileTests.test_read_mission_manifest_calls_script_tool": SCRIPT_AS_PROGRAM,
    "test_language.Check.test_a_common_folder_spelled_otherwise_passes_and_records_canonically":
        "it expects the spelling on disk of a folder asked for by another spelling; Windows answers to both",
    "test_outputs2.InventoryTests.test_an_owned_tree_with_an_unreadable_product_reports_a_competing_writer":
        "it makes a file unreadable with POSIX permission bits",
    "test_extract_swbf2.ExtractSwbf2Tests.test_a_placed_object_whose_class_no_loaded_package_defines_is_not_made": MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_a_mods_melee_weapon_plays_moves_from_the_banks_it_names": MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_extract_map_base_layers_lights_paths_portals_bounds": MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_extract_map_loads_the_other_worlds_a_mods_missions_read_beside_its_own":
        MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_extract_side_resolves_2005_inheritance_and_manifest": MAPPED_INPUT,
    "test_extract_swbf2.ExtractSwbf2Tests.test_navigation_records_keep_their_world_layer_and_source_order": MAPPED_INPUT,
    "test_outputs2.InventoryTests.test_a_reused_stream_is_read_from_its_2005_archive": MAPPED_INPUT,
    "test_zero_fp2.ZeroFp2Tests.test_requested_roster_distinguishes_geometry_from_an_absent_class": MAPPED_INPUT,
    "test_mission_export.VehicleTests.test_mod_vehicle_pack_skips_unknown_and_unmodelled_choices": MAPPED_INPUT,
}


# The slowest modules, in seconds alone on a Linux build machine: they start first, so that the
# others fill the cores beside them. This sets only the order.
SLOW = {"test_distribution": 80, "test_class_art2": 32, "test_textures2": 21, "test_scripts2": 19,
        "test_ffmpeg_invocations": 13, "test_battle_ui2": 11}


def posix_only(name):
    """Why the test or module `name` is not run on Windows, or None."""
    return next((reason for start, reason in POSIX_ONLY.items() if name.startswith(start)), None)


def each_test(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from each_test(item)
        else:
            yield item


def load(stem, windows):
    """The module's suite, with its tests that cannot pass on Windows marked skipped there, and
    how many tests were so marked."""
    suite = unittest.defaultTestLoader.loadTestsFromName(stem)
    left_out = 0
    if windows:
        for test in each_test(suite):
            reason = posix_only(test.id())
            method = getattr(test, "_testMethodName", None)
            if reason and method:
                setattr(test, method, unittest.skip(f"not on Windows: {reason}")(getattr(test, method)))
                left_out += 1
    return suite, left_out


def run_module(stem, windows):
    """Run one module in this process: (stem, left out, run, failures and errors as (id, text),
    skipped, expected failures, unexpected successes, its report)."""
    sys.path.insert(0, str(TESTS))
    stream = io.StringIO()
    started = time.monotonic()
    try:
        suite, left_out = load(stem, windows)
        result = unittest.TextTestRunner(stream=stream, verbosity=1).run(suite)
    except BaseException as error:  # a module that does not import is a failure, not a lost count
        return stem, 0, 0, [(stem, f"{type(error).__name__}: {error}")], 0, 0, 0, stream.getvalue(), 0.0
    failed = [(test.id(), text) for test, text in result.failures + result.errors]
    failed += [(test.id(), "unexpected success") for test in result.unexpectedSuccesses]
    return (stem, left_out, result.testsRun, failed, len(result.skipped), len(result.expectedFailures),
            len(result.unexpectedSuccesses), stream.getvalue(), time.monotonic() - started)


def main() -> int:
    windows = os.name == "nt"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jobs", type=int, default=int(os.environ.get("BFE_PYTHON_TEST_JOBS", 0)) or os.cpu_count() or 1,
                        help="modules run side by side, each in a process of its own (default: the cores)")
    args = parser.parse_args()
    stems = []
    for path in sorted(TESTS.glob("test_*.py")):
        package = OPTIONAL.get(path.stem)
        if package and importlib.util.find_spec(package) is None:
            print(f"skipping {path.stem}: the optional package {package} is not installed")
            continue
        if windows and POSIX_ONLY.get(path.stem):
            print(f"skipping {path.stem} on Windows: {POSIX_ONLY[path.stem]}")
            continue
        stems.append(path.stem)
    # The ffmpeg every module's tests use, when the job names one (a hosted Mac has none of its own):
    # set here, since no module sees what another sets.
    if os.environ.get("BFE_FFMPEG_DIR"):
        os.environ["PATH"] = os.environ["BFE_FFMPEG_DIR"] + os.pathsep + os.environ.get("PATH", "")
    started = time.monotonic()
    # Each module in a process of its own, never one an earlier module ran in, so that no module sees
    # another's imports or changes (such as the game family a test selects). The slowest start first
    # (recorded in SLOW), so that the cores stay busy to the end.
    order = sorted(stems, key=lambda stem: -SLOW.get(stem, 0))
    with ProcessPoolExecutor(max_workers=max(1, args.jobs), max_tasks_per_child=1,
                             mp_context=multiprocessing.get_context("spawn")) as pool:
        results = {found[0]: found for found in pool.map(run_module, order, [windows] * len(order))}
    total = left_out = skipped = expected = unexpected = 0
    failed = []
    for stem in stems:
        _, out, run, failures, skips, expects, surprises, report, seconds = results[stem]
        total, left_out, skipped = total + run, left_out + out, skipped + skips
        expected, unexpected = expected + expects, unexpected + surprises
        failed += failures
        if failures:
            print(f"==> {stem}: {run} tests, {len(failures)} failed\n{report}")
    if windows:
        print(f"{left_out} tests are left out on Windows as written for POSIX (POSIX_ONLY in {Path(__file__).name})")
    slowest = sorted(results.values(), key=lambda found: -found[-1])[:8]
    print("slowest modules: " + ", ".join(f"{found[0]} {found[-1]:.1f}s" for found in slowest))
    print("-" * 70)
    print(f"Ran {total} tests in {time.monotonic() - started:.3f}s ({len(stems)} modules, {args.jobs} at a time)")
    print()
    counts = [f"skipped={skipped}"] if skipped else []
    counts += [f"expected failures={expected}"] if expected else []
    if failed:
        for test_id, text in failed:
            print(f"FAIL: {test_id}\n{text}")
        print(f"FAILED ({', '.join([f'failures={len(failed)}'] + counts)})")
        return 1
    print("OK" + (f" ({', '.join(counts)})" if counts else ""))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
