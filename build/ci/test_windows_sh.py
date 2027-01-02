#!/usr/bin/env python3
"""Unit tests for build/ci/windows.sh (its test selections, rust-lld, /DEBUG:NONE)."""
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
WINDOWS_SH = ROOT / "build" / "ci" / "windows.sh"


def write_executable(path, content):
    path.write_text(content, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


class WindowsShTest(unittest.TestCase):
    def run_windows_sh(self, part, *, with_lld=True, extra_env=None):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            fake_bin = tmp_path / "bin"
            fake_bin.mkdir()
            sysroot = tmp_path / "sysroot"
            lld_dir = sysroot / "lib" / "rustlib" / "x86_64-pc-windows-msvc" / "bin"
            lld_dir.mkdir(parents=True)
            lld_exe = lld_dir / "rust-lld.exe"
            if with_lld:
                write_executable(lld_exe, "#!/usr/bin/env bash\nexit 0\n")

            log_path = tmp_path / "cargo_calls.jsonl"
            write_executable(
                fake_bin / "rustc",
                f"""#!/usr/bin/env bash
if [[ "$1" == "--print" && "$2" == "sysroot" ]]; then
  echo "{sysroot}"
  exit 0
fi
exit 0
""",
            )
            write_executable(
                fake_bin / "cargo",
                f"""#!{sys.executable}
import json, os, sys
record = {{
    "argv": sys.argv[1:],
    "linker": os.environ.get("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER"),
    "rustflags": os.environ.get("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS"),
    "dev_debug": os.environ.get("CARGO_PROFILE_DEV_DEBUG"),
    "test_debug": os.environ.get("CARGO_PROFILE_TEST_DEBUG"),
    "temp": os.environ.get("TEMP"),
    "tmp": os.environ.get("TMP"),
}}
with open({str(log_path)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(record) + "\\n")
""",
            )

            env = dict(os.environ)
            env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
            env["BFE_CI_SCRIPT_RELEASE"] = "0"
            env.pop("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", None)
            env.pop("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS", None)
            env.pop("CARGO_PROFILE_DEV_DEBUG", None)
            env.pop("CARGO_PROFILE_TEST_DEBUG", None)
            env.pop("BFE_CI_WINDOWS_PDB", None)
            for name in ("RUNNER_TEMP", "BFE_CI_WINDOWS_TEMP", "TEMP", "TMP"):
                env.pop(name, None)

            # Stands in for python: the test runner's call is noted like cargo's.
            fake_py = tmp_path / "fake_python.sh"
            write_executable(
                fake_py,
                f"""#!/usr/bin/env bash
case "$1" in
  build/ci/run-tests.py) exec "{fake_bin / 'cargo'}" "$@" ;;
esac
echo "unexpected python call: $*" >&2
exit 99
""",
            )
            env["BFE_CI_PYTHON"] = str(fake_py)

            if extra_env:
                env.update(extra_env)

            proc = subprocess.run(
                ["bash", str(WINDOWS_SH), part],
                cwd=ROOT,
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            calls = []
            if log_path.exists():
                for line in log_path.read_text(encoding="utf-8").splitlines():
                    if line.strip():
                        calls.append(json.loads(line))
            return proc, calls, lld_exe

    def test_each_part_runs_its_tests_and_programs_the_doc_tests(self):
        for part, expected in {"units": ["--lib"], "programs": ["--doc", "--bins", "--test"]}.items():
            _, calls, _ = self.run_windows_sh(part)
            runner = calls[0]["argv"]
            self.assertEqual(runner[0], "build/ci/run-tests.py")
            self.assertEqual([flag for flag in runner if flag in ("--doc", "--lib", "--bins", "--test")], expected)

    def test_temporary_files_go_to_the_runners_work_area_when_there_is_one(self):
        with tempfile.TemporaryDirectory() as work:
            proc, calls, _ = self.run_windows_sh("units", extra_env={"RUNNER_TEMP": work})
            self.assertEqual(proc.returncode, 0, proc.stderr)
            folder = Path(work) / "bfe-ci"
            self.assertTrue(folder.is_dir())
            self.assertEqual([Path(calls[0]["temp"]), Path(calls[0]["tmp"])], [folder, folder])

            proc, calls, _ = self.run_windows_sh("units", extra_env={"RUNNER_TEMP": work, "BFE_CI_WINDOWS_TEMP": "0",
                                                                      "TEMP": "kept"})
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual([calls[0]["temp"], calls[0]["tmp"]], ["kept", None])

        proc, calls, _ = self.run_windows_sh("units", extra_env={"TMP": "kept"})
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual([calls[0]["temp"], calls[0]["tmp"]], [None, "kept"])

    def test_uses_bundled_rust_lld_and_debug_none_by_default(self):
        proc, calls, lld_exe = self.run_windows_sh("units", with_lld=True)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(calls[0]["linker"], str(lld_exe))
        self.assertIn("-C link-arg=/DEBUG:NONE", calls[0]["rustflags"] or "")

    def test_falls_back_when_rust_lld_missing(self):
        proc, calls, _ = self.run_windows_sh("units", with_lld=False)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIsNone(calls[0]["linker"])
        self.assertIn("-C link-arg=/DEBUG:NONE", calls[0]["rustflags"] or "")

    def test_respects_linker_and_pdb_overrides(self):
        proc, calls, _ = self.run_windows_sh(
            "units",
            with_lld=True,
            extra_env={
                "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER": "custom-link.exe",
                "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS": "-C target-cpu=native",
            },
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(calls[0]["linker"], "custom-link.exe")
        self.assertEqual(calls[0]["rustflags"], "-C target-cpu=native -C link-arg=/DEBUG:NONE")

        proc2, calls2, _ = self.run_windows_sh("units", extra_env={"BFE_CI_WINDOWS_PDB": "1"})
        self.assertEqual(proc2.returncode, 0, proc2.stderr)
        self.assertIsNone(calls2[0]["rustflags"])

        proc3, calls3, _ = self.run_windows_sh("units", extra_env={"CARGO_PROFILE_TEST_DEBUG": "2"})
        self.assertEqual(proc3.returncode, 0, proc3.stderr)
        self.assertIsNone(calls3[0]["rustflags"])


if __name__ == "__main__":
    unittest.main()
