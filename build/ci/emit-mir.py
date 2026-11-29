#!/usr/bin/env python3
"""Cargo workspace wrapper: compile as asked and also write the crate's MIR beside it.
Used by build/ci/lints.py. Cargo names a wrapped package's files apart from the
ordinary build's, so neither invalidates the other."""
import os
import sys

rustc, *args = sys.argv[1:]
args = [a + ",mir" if a.startswith("--emit=") and "link" in a else a for a in args]
os.execvp(rustc, [rustc, *args])
