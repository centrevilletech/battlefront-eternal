"""build/ci/prune_target.py keeps a build folder's compiled dependencies and nothing else."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "build" / "ci"))
import cache_key  # noqa: E402
import prune_target  # noqa: E402

HASH = "0123456789abcdef"


class PruneTargetTest(unittest.TestCase):
    def test_only_dependencies_stay_in_every_build_folder(self):
        def package(name, source, folder, *targets):
            return {"name": name, "source": source, "id": name, "manifest_path": f"/checkout/{folder}/Cargo.toml",
                    "targets": [{"name": t} for t in targets or (name,)]}

        metadata = {"packages": [
            package("libc", "registry", "registry/libc", "libc", "build-script-build"),
            package("serde-json", "registry", "registry/serde-json"),
            package("own-crate", None, "rust/own-crate", "own-crate", "audio"),
            # Patched in and checked (cache_key.py settled it), and a path package that is not.
            package("patched", None, "rust/patched"),
            package("other-path", None, "other"),
        ], "workspace_members": ["own-crate"]}
        kept = [f"deps/libc-{HASH}.d", f"deps/liblibc-{HASH}.rlib", f"deps/libserde_json-{HASH}.rmeta",
                f"deps/serde_json-{HASH}.dll", f"build/libc-{HASH}/out/made", f".fingerprint/serde-json-{HASH}/hash",
                f"deps/libpatched-{HASH}.rlib", f".fingerprint/patched-{HASH}/hash"]
        removed = [f"deps/libown_crate-{HASH}.rlib", f"deps/audio-{HASH}", f"deps/audio-{HASH}.pdb",
                   f"build/own-crate-{HASH}/out/made", f".fingerprint/own-crate-{HASH}/hash",
                   f"deps/libother_path-{HASH}.rlib", f".fingerprint/other-path-{HASH}/hash",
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
            prune_target.prune(target, prune_target.dependency_names(metadata, ["/checkout/rust/patched"]))
            left = sorted(p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file())
            self.assertEqual(left, sorted(["CACHEDIR.TAG"] + [f"{f}/{n}" for f in folders for n in kept]))


    @unittest.skipUnless(shutil.which("cargo"), "needs cargo")
    def test_a_patch_crate_is_reused_only_under_the_digest_of_its_files(self):
        """A crate rust/Cargo.toml patches in, built and cut into a cache keyed by the digest of
        its files: after a fresh checkout cargo reuses it, and a change of its files gives another
        digest, so that no cache is restored and the crate is built again."""
        root_before = prune_target.ROOT
        toolchain = cache_key.pin()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve() / "checkout"
            files = {
                "rust/rust-toolchain.toml": f'[toolchain]\nchannel = "{toolchain}"\n',
                # Patched in like the real ones; the app names it by path, so no registry is read.
                "rust/Cargo.toml": '[workspace]\nmembers = ["app"]\nresolver = "2"\n'
                                   '[patch.crates-io]\npatched = { path = "../patched" }\n',
                "rust/app/Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n'
                                       '[dependencies]\npatched = { path = "../../patched" }\n',
                "rust/app/src/main.rs": "fn main() { println!(\"{}\", patched::ANSWER); }\n",
                "patched/Cargo.toml": '[package]\nname = "patched"\nversion = "0.1.0"\nedition = "2021"\n',
                "patched/src/lib.rs": "pub const ANSWER: i32 = 1;\n",
            }
            for name, text in files.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            target = root / "rust" / "target"
            environment = {k: v for k, v in os.environ.items() if not k.startswith("CARGO_")}
            environment.update(CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0", RUSTUP_TOOLCHAIN=toolchain)

            def build():
                return subprocess.run(["cargo", "build", "-v", "--offline"], cwd=root / "rust", env=environment,
                                      check=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True).stdout

            def checkout():
                """What a fresh checkout does: every source file newer than the cache."""
                for path in root.rglob("*"):
                    if path.is_file() and target not in path.parents:
                        path.touch()

            try:
                prune_target.ROOT = root
                caches = {}
                digest = cache_key.settle(root, None, {})
                build()
                prune_target.main(["--patched"])
                caches[digest] = root.parent / "saved"
                shutil.copytree(target, caches[digest])
                for change in (False, True):
                    shutil.rmtree(target)
                    checkout()
                    if change:
                        (root / "patched/src/lib.rs").write_text("pub const ANSWER: i32 = 2;\n")
                    digest = cache_key.settle(root, None, {})
                    self.assertEqual(digest in caches, not change)
                    if digest in caches:
                        shutil.copytree(caches[digest], target)
                    log = build()
                    self.assertEqual("Compiling patched" in log, change, log)
                    self.assertEqual("Fresh patched" in log, not change, log)
            finally:
                prune_target.ROOT = root_before


if __name__ == "__main__":
    unittest.main()
