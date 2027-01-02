#!/usr/bin/env bash
# The final ARM64 executables need this. LLVM's machine outliner holds
# the whole program's machine code in memory under LTO, exhausting the runner.
# Cargo sets CARGO_BIN_NAME for each executable, leaving libraries and build
# scripts alone.
set -eu
case "${CARGO_BIN_NAME:-}" in
  bfe-client | bfeserver)
    set -- "$@" -Cllvm-args=-enable-machine-outliner=never
    ;;
esac
exec "$@"
