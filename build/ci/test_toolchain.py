#!/usr/bin/env python3
"""The root rust-toolchain.toml pins what rust/rust-toolchain.toml pins."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]


class ToolchainTest(unittest.TestCase):
    def test_the_two_toolchain_files_agree(self):
        def settings(file):
            lines = (ROOT / file).read_text(encoding="utf-8").splitlines()
            return [line.strip() for line in lines if line.strip() and not line.lstrip().startswith("#")]

        self.assertEqual(settings("rust-toolchain.toml"), settings("rust/rust-toolchain.toml"))


if __name__ == "__main__":
    unittest.main()
