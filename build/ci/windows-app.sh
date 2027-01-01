#!/usr/bin/env bash
# The release build of the Windows app job (ci.yml windows-app): the client and the server without
# any test dependency's features.
#
#   bash build/ci/windows-app.sh pr|main|pr-deps
#
# main builds the programs as they ship. A pull request's build has the release profile's
# optimisation without its link-time optimisation, which takes three times as long, and links with
# the toolchain's own linker. pr-deps compiles only the outside crates of a pull request's build,
# as it compiles them (build/ci/deps_only.py): the job that saves them for pull requests on main.
set -euo pipefail
cd "$(dirname "$0")/../.."

target=x86_64-pc-windows-msvc
build=(build --manifest-path rust/Cargo.toml --locked --release --target "${target}"
  -p bfe-client -p bfe-server --bin bfe-client --bin bfeserver)
case "${1:-}" in
  pr | pr-deps)
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    # As build/ci/windows.sh: the pinned toolchain's rust-lld, and no program databases (rustc asks
    # the linker for one even without debug information, and the last /DEBUG option wins).
    sysroot="$(rustc --print sysroot)"
    if command -v cygpath >/dev/null 2>&1; then
      sysroot="$(cygpath -m "${sysroot}")"
    fi
    rust_lld="${sysroot}/lib/rustlib/${target}/bin/rust-lld.exe"
    if [[ -f "${rust_lld}" ]]; then
      export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="${rust_lld}"
    fi
    export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C link-arg=/DEBUG:NONE"
    ;;
  main) ;;
  *) echo "usage: $0 pr|main|pr-deps" >&2; exit 2 ;;
esac

if [[ "$1" == pr-deps ]]; then
  exec "${BFE_CI_PYTHON:-python}" build/ci/deps_only.py -- "${build[@]}"
fi
cargo "${build[@]}"
version="$("rust/target/${target}/release/bfeserver.exe" --version)"
echo "bfeserver version: ${version}"
[[ "${version}" == bfeserver* ]]
