#!/usr/bin/env bash
# Only the final Linux ARM64 client needs this. LLVM's machine outliner holds
# the whole program's machine code in memory under LTO, exhausting the runner.
# Cargo sets CARGO_BIN_NAME for the executable, leaving libraries and build
# scripts alone. The server keeps the normal release flags.
set -eu
if [[ "${CARGO_BIN_NAME:-}" == bfe-client ]]; then
  set -- "$@" -Cllvm-args=-enable-machine-outliner=never
fi
exec "$@"
