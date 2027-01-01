#!/usr/bin/env python3
"""The root rust-toolchain.toml pins what rust/rust-toolchain.toml pins."""
from pathlib import Path
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]


class ToolchainTest(unittest.TestCase):
    def test_the_two_toolchain_files_agree(self):
        root = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))
        rust = tomllib.loads((ROOT / "rust/rust-toolchain.toml").read_text(encoding="utf-8"))
        self.assertEqual(root, rust)


if __name__ == "__main__":
    unittest.main()
