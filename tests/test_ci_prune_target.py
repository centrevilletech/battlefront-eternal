"""build/ci/prune_target.py keeps a build folder's compiled dependencies and nothing else."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "build" / "ci"))
import prune_target  # noqa: E402

HASH = "0123456789abcdef"


class PruneTargetTest(unittest.TestCase):
    def test_only_dependencies_stay_in_every_build_folder(self):
        metadata = {"packages": [
            {"name": "libc", "source": "registry", "targets": [{"name": "libc"}, {"name": "build-script-build"}]},
            {"name": "serde-json", "source": "registry", "targets": [{"name": "serde-json"}]},
            {"name": "own-crate", "source": None, "targets": [{"name": "own-crate"}, {"name": "audio"}]},
        ]}
        kept = [f"deps/libc-{HASH}.d", f"deps/liblibc-{HASH}.rlib", f"deps/libserde_json-{HASH}.rmeta",
                f"deps/serde_json-{HASH}.dll", f"build/libc-{HASH}/out/made", f".fingerprint/serde-json-{HASH}/hash"]
        removed = [f"deps/libown_crate-{HASH}.rlib", f"deps/audio-{HASH}", f"deps/audio-{HASH}.pdb",
                   f"build/own-crate-{HASH}/out/made", f".fingerprint/own-crate-{HASH}/hash",
                   "deps/unhashed.exe", "own-crate", "incremental/own-crate/state", "examples/shown"]
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory)
            folders = ("debug", "x86_64-pc-windows-msvc/release")
            for folder in folders:
                for name in kept + removed:
                    path = target / folder / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(b"x")
            (target / "CACHEDIR.TAG").write_bytes(b"x")
            prune_target.prune(target, prune_target.dependency_names(metadata))
            left = sorted(p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file())
            self.assertEqual(left, sorted(["CACHEDIR.TAG"] + [f"{f}/{n}" for f in folders for n in kept]))


if __name__ == "__main__":
    unittest.main()
