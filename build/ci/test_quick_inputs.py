#!/usr/bin/env python3
"""The quick check's table of files a crate reads from outside its own folder (build/ci/quick_select.py
INPUTS) against the Rust sources: every path a crate includes (include_str!, include_bytes!,
include!, #[path]) or names in a string (a test that reads ../../tools, a build script that reads
../bfe-client/src/app) and that is outside the crate's folder must be in the table with that crate
as a reader, or in NOT_INPUTS with the reason it is not one.

    python3 build/ci/test_quick_inputs.py          # the test
    python3 build/ci/test_quick_inputs.py --list   # every path found and its readers
"""
from pathlib import Path
import re
import sys
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RUST = ROOT / "rust"
sys.path.insert(0, str(HERE))
import quick_select  # noqa: E402

STRING = re.compile(r'"((?:[^"\\\n]|\\.)*)"')
INCLUDE = re.compile(r'(?:include(?:_str|_bytes)?!\s*\(\s*|#\[path\s*=\s*)"([^"]+)"')


def members():
    text = (RUST / "Cargo.toml").read_text(encoding="utf-8")
    block = re.search(r"^members\s*=\s*\[(.*?)\]", text, re.S | re.M)
    return re.findall(r'"([^"]+)"', block.group(1))


def code(text):
    """The text without its comments, roughly: the whole of every // comment line."""
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("//"))


def resolve(literal, bases):
    """The repository path a literal names from the first base where it exists, or None. A
    literal with a format argument ({code}) names every file that starts as it does: PREFIX*."""
    head, formatted = literal.split("{")[0], "{" in literal
    if head.startswith("/.."):
        head = head[1:]  # concat!(env!("CARGO_MANIFEST_DIR"), "/../...")
    if not head or head.startswith(("/", "http", "\\")) or len(head) > 200:
        return None
    for base in bases:
        try:
            path = (base / head).resolve()
            relative = path.relative_to(ROOT).as_posix()
        except (OSError, ValueError):
            continue
        if formatted and path.parent.is_dir() and any(path.parent.glob(glob_escape(path.name) + "*")):
            return relative + "*"
        if not formatted and path.exists():
            return relative + ("/" if path.is_dir() else "")
    return None


def glob_escape(name):
    return re.sub(r"([*?\[])", r"[\1]", name)


COVERAGE = RUST / "bfe-client/src/app/text_language/coverage.rs"


def reads(paths=None):
    """{(path, reader)} for every path outside the reader's folder its sources name (or only the
    Rust files among PATHS). The reader is the crate, or the client's translation test for what
    that test reads."""
    found = set()
    for member in members():
        crate = RUST / member
        own = f"rust/{member}/"
        sources = (crate.rglob("*.rs") if paths is None else
                   (ROOT / p for p in paths if p.startswith(own) and p.endswith(".rs") and (ROOT / p).is_file()))
        for source in sorted(sources):
            if "target" in source.relative_to(crate).parts:
                continue
            text = code(source.read_text(encoding="utf-8", errors="replace"))
            included = set(INCLUDE.findall(text))
            for literal in set(STRING.findall(text)):
                if literal not in included and ("/" not in literal or " " in literal or "\\n" in literal):
                    continue
                # include! paths are relative to the file; a path a program opens is relative to
                # the folder cargo runs it in (the crate), or a root a test works out (rust/ or
                # the repository).
                bases = [source.parent] if literal in included else [crate, source.parent, RUST, ROOT]
                path = resolve(literal, bases)
                if path is None or path.startswith(own) or path in ("rust/", "", "/"):
                    continue
                if ".git" in path.split("/") or path.startswith("rust/target/"):
                    continue
                found.add((path, quick_select.TRANSLATION if source == COVERAGE else member))
    return found


def covered(path, reader):
    if (path, reader) in quick_select.NOT_INPUTS or reader in quick_select.ALWAYS_CHECKED:
        return True
    return any(reader in owners and quick_select.matches(path.rstrip("*"), key)
               for key, owners in quick_select.INPUTS.items())


class InputsTableTest(unittest.TestCase):
    def test_every_path_a_crate_reads_from_outside_its_folder_is_in_the_table(self):
        missing = sorted(f"{path} read by {reader}" for path, reader in reads() if not covered(path, reader))
        self.assertEqual(missing, [], "add these to INPUTS in build/ci/quick_select.py (or to "
                         "NOT_INPUTS with the reason they are not inputs)")

    def test_the_table_names_paths_that_exist_and_crates_of_the_workspace(self):
        crates = set(members())
        for key, owners in quick_select.INPUTS.items():
            base = key.rstrip("*")
            exists = (ROOT / base).exists() if not key.endswith("*") else \
                any((ROOT / base).parent.glob(glob_escape(Path(base).name) + "*"))
            self.assertTrue(exists, key)
            for owner in owners:
                self.assertIn(owner, crates | {quick_select.TRANSLATION}, f"{key}: {owner}")

    def test_the_translation_tests_folders_are_in_the_table(self):
        for literal in set(STRING.findall(code(COVERAGE.read_text(encoding="utf-8")))):
            if re.fullmatch(r"[a-z0-9-]+/[a-z0-9_/]+", literal) and (RUST / literal).is_dir() \
                    and not literal.startswith("bfe-client/"):
                with self.subTest(folder=literal):
                    self.assertTrue(covered(f"rust/{literal}/", quick_select.TRANSLATION), literal)


if __name__ == "__main__":
    if sys.argv[1:] == ["--list"]:
        for path, reader in sorted(reads()):
            print(path, reader, "" if covered(path, reader) else "MISSING")
    else:
        unittest.main()
