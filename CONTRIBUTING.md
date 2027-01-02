# Contributing to Battlefront Eternal

Bug reports, fidelity comparisons, tests, documentation and code changes are all welcome.

This guide is written so a capable newcomer can clone the repository, run the same checks CI runs, test against their own copy of either game and open a focused pull request.

**Where the commands come from.** Every command in this guide is either copied from CI's own files (`.github/workflows/ci.yml` and the scripts under `build/ci/`), or read from the usage text of the script or program it runs. The ones marked *(checked)* were also run, as written, on a clean Linux x86_64 checkout with Rust 1.99.0 and Python 3.13 when this guide was last updated. If a command here and a CI script ever disagree, the CI script is right: please open an issue or a pull request for this guide.

## What this project is and is not

Battlefront Eternal is a fan-made native Rust engine that plays *Star Wars: Battlefront* (2004) and *Star Wars: Battlefront II* (2005) from your own Steam, GOG, EA app/Origin, Amazon or retail PC copies, with Instant Action against bots and online multiplayer on dedicated servers.

- **It is an engine and preparation tools only.** No original game files are included in this repository or distributed with the app. Players bring their own copies, and the app prepares game data on the player's own computer.
- **It is not affiliated with or endorsed by** Lucasfilm, Disney, Electronic Arts, Aspyr, Valve, GOG or the developers and publishers of the original games.
- **What this means for every contributor:**
  - **Never commit original game files or anything derived from them.** Do not commit ISOs, `.lvl` archives, textures, models, sounds, movies, localized text, mission scripts, prepared content or dumps of any of these. Game files stay in `data/game/`; prepared and extracted data stays in `extract/`, `public/maps/`, `public/sides/`, `public/common/` and `public/audio/`. Git ignores all of these folders, and CI enforces the rule ([policy and budget checks](#policy-and-budget-checks-in-detail)).
  - **Never copy values into source tables.** Gameplay numbers (damage, speeds, timings, weapon properties) are read from the player's own files at preparation, never hardcoded as tables copied from the games.
  - **Never commit decompiled or disassembled code, or research notes about the original games' executables.** Do not include executable addresses, struct or vtable offsets, disassembler labels, or code taken from any software whose license does not allow GPL-3.0-only reuse. Describe observed game behaviour in plain words (for example: "a forward roll ends 0.8 s after the press, counted on a 60 fps capture") and write the code yourself.

## Read these two pages before changing code

- [docs/crate-map.md](docs/crate-map.md): what each Rust crate, Python tool and packaging script owns, the dependency layers and a "Where do I change X" table.
- [docs/invariants.md](docs/invariants.md): the ten rules no change may break, why each exists and the exact test or lint that enforces it.

If a pull request has to break one of those invariants, state that at the top of the description; that is always the maintainer's decision.

## Setting up a working environment

### Toolchains (pinned to match CI)

- **Rust `1.99.0` with Clippy and rustfmt**, pinned in `rust/rust-toolchain.toml` and in the identical `rust-toolchain.toml` at the root, so every `cargo` command in this checkout uses the pin, wherever it runs and whatever your default toolchain is. Install [rustup](https://rustup.rs). After cloning, run `bash build/ci/install-rust.sh` from the repository root: it installs `1.99.0` with `clippy` and `rustfmt` and leaves your default toolchain as it is (only on CI does it make the pin the default). `--minimal` skips the two components, as CI does on ARM64 and Windows; `cargo` alone would install the pin without them on first use.
- **Python 3.** The scripts under `build/ci/` need only Python 3.9 (the system Python of macOS; the tests of the quick check, the toolchain pin and the data tests pass on it, with its bash 3.2), except two: the Python tests, `build/ci/python-tests.py`, and CI's cache digest, `build/ci/cache_key.py`, need Python 3.11 or later. The preparation tools under `tools/` need 3.10 or later. A current Ubuntu, WSL2 or Homebrew Python has all of them. CI runs the system Python 3 of Ubuntu 24.04 on Linux, the hosted runner's Python on Windows, and on macOS the pinned standalone CPython 3.13.16 that `build/native/fetch-toolchain.py` downloads. The standard library is enough for the policy scripts and most tool tests. The Linux job also installs `python3-numpy`, `python3-fonttools` and `python3-pil`; `build/ci/python-tests.py` skips, by name, the three test modules whose optional package (`soundfile`, `PIL`, `vtracer`) is missing. The Enhanced Sound tests (`tests/test_enhance_same.py`, `tests/test_enhanced_streams.py`) skip themselves without `numpy`, `scipy`, `soundfile` and `soxr`; when you change the sound tools, run them with those installed: `python3 -m venv .venv-audio && .venv-audio/bin/pip install -r tools/requirements-audio.txt`, then `.venv-audio/bin/python build/ci/python-tests.py` (see [docs/audio.md](docs/audio.md)).
- **The preparation toolchain (optional for development).** The packages players install carry their own standalone Python 3.13, the project's own LGPL build of `ffmpeg` (FFmpeg, libopus and libsoxr, pinned in `build/toolchain/ffmpeg.json` and published as the `toolchain-N` GitHub release) and KTX-Software's `ktx`. Fetch the same files into the gitignored `toolchain/<os>-<arch>/` with `python3 build/native/fetch-toolchain.py <linux|win|mac> <x64|arm64>` (the command CI's macOS job runs). In a plain checkout the tools run with your system `python3` and the `ffmpeg` on your `PATH`, and a preparation step whose tool is missing is skipped and reported, not failed. To test the tools' ffmpeg commands against the pinned build, CI sets `BFE_FFMPEG_DIR=<toolchain>/bin` and `BFE_TOOLCHAIN_FFMPEG=1` for `tests/test_ffmpeg_invocations.py`. How the toolchain is built and how a pin changes: [docs/desktop.md](docs/desktop.md#the-toolchain).

### Platform prerequisites

Commands below match `.github/workflows/ci.yml` and [docs/development.md](docs/development.md).

- **Linux (Debian / Ubuntu, x86_64 and ARM64):**
  ```bash
  sudo apt-get update
  sudo apt-get install -y --no-install-recommends \
    build-essential pkg-config libfontconfig1-dev libasound2-dev alsa-utils \
    python3-numpy python3-fonttools python3-pil
  ```
  To build and test the workspace, a clean Ubuntu 24.04 needs only `build-essential`, `pkg-config`, `libfontconfig1-dev` and `libasound2-dev` (with `git`, `python3` and `curl` for rustup); no `cmake` and no X11 or Wayland headers, since the window libraries load them when the game starts. `alsa-utils` is for the audio test on a null sound device, and the `python3-*` packages are for the optional Python tests. CI's Linux job installs every package after `pkg-config`, since the hosted runner's image already has the first two. The quick check names any of these that is missing before it compiles anything. For software-OpenGL renderer smoke checks (`tools/renderer-smoke-native.py`), also install the Mesa, X11/Wayland and `xvfb` packages listed in the `renderer-smoke-native` job of `.github/workflows/ci.yml`. Controllers need no extra library: the client finds them through `/dev/input` (the workspace patches out `libudev`, see `rust/libudev-none`), so your user must be able to read the pad's `/dev/input/event*` device, as on any desktop distribution.
- **Windows:** use **WSL2** with Ubuntu and follow the Linux steps above: the quick check and the policy checks' own tests need a Linux shell, and are not yet known to work in Git Bash or PowerShell. To build and run the Windows game itself, install Visual Studio Build Tools with the "Desktop development with C++" workload (for the `x86_64-pc-windows-msvc` target), Git for Windows (its Git Bash runs `build/ci/windows.sh`), `rustup` and Python 3. The Windows build also needs `cmake` on `PATH` (the OpenXR loader is built from source there): the Build Tools' C++ workload installs it but does not put it on `PATH`, so add `Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin` under the Build Tools folder to `PATH`, or run `winget install Kitware.CMake`.
- **macOS (Apple silicon, `aarch64-apple-darwin`):**
  Install Xcode Command Line Tools (`xcode-select --install`), `rustup` and Python 3. The window uses the system OpenGL 4.1 core profile and sound uses CoreAudio; no extra system libraries are required.

### Clone, check and build (no game files needed)

```bash
git clone https://github.com/centrevilletech/battlefront-eternal.git
cd battlefront-eternal
bash build/ci/install-rust.sh

# Optional: the client and the dedicated server as the release workflow builds them
cargo build --manifest-path rust/Cargo.toml --release --locked --bin bfe-client --bin bfeserver
```

> **Tip for faster local release builds:** The workspace release profile enables full LTO (`lto = true`, `codegen-units = 1`), which needs roughly 7 GB of RAM at link time. During local iteration you can trade a bit of runtime speed for much faster links and lower memory:
>
> ```bash
> CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
>   cargo build --manifest-path rust/Cargo.toml --release --locked --bin bfe-client --bin bfeserver
> ```

### The fast loop while you work

The quick check tests what your branch changes, so on a fresh clone it has nothing to do and says so. Make your edit first, then run it.

1. **While editing:** run the one test you care about with `build/ci/focus.py` ([docs/development.md](docs/development.md)).
   ```bash
   python3 build/ci/focus.py --lib sim configured_limits_override_provisional_defaults
   ```
2. **Before pushing,** after an edit: `bash build/ci/quick.sh`. It compares with where your branch left `origin/main` (fetch it first), or with a commit you name (`bash build/ci/quick.sh <commit>`), and sees files you have not added to Git yet. It runs the repository policy, the generated files, Clippy and the two budgets over the crates you edited, the tests of the crates you changed and of the crates known to read a file you changed, and the Python tests when a Python file changed. A change to the menus or a language also runs the layout and translation tests. A file it cannot place (or a `Cargo.toml`) makes it test every crate, and it says which file; an edited Rust file that names a file outside its crate that it does not know stops it. It fails if a crate it tests ran no test. It cannot see a file a build script or test finds through a path worked out at run time: if your change feeds one, run that crate's tests too. Each step prints its time as it runs, and the last lines say what it left to CI. It shares its build with `focus.py` and plain `cargo`, so the second run is fast. On a machine with many cores and plenty of memory, `bash build/ci/quick.sh --parallel` builds the budgets beside the tests in a target folder of their own, if you have room for two builds at once. The budgets of the crates that only build with your change are left to CI, and the check names them; `--all-budgets` measures those too, as CI does, which can take several minutes more.
3. **Optional, the full suite:** the same tests as `cargo test --workspace`, several programs at a time. Code pull requests get it on Linux in CI.
   ```bash
   python3 build/ci/run-tests.py --doc -- --workspace --locked --manifest-path rust/Cargo.toml
   ```
4. **Optional, release builds:** only when you need the release program itself, for example to measure speed.

**What CI runs on a pull request.** You do not need to run the full suite yourself or repeat it each time `main` moves.

| Where | On a pull request |
| --- | --- |
| Linux x86_64 | On a code change, the tests of every crate, Clippy, the budgets and the determinism checks |
| Windows x86_64 | The tests of 26 of the 42 crates (the simulation's run on Linux) |
| macOS (Apple silicon) | The tests of 39 of the 42 crates, on pull requests from forks; the project's own branches are checked on a project Mac |
| Linux ARM64 | The cross-architecture determinism gate and a start of the client; the full suite after a merge to `main` |
| A change of documentation only | The repository policy, and the two page tests when `docs/MODS.md` or `docs/parity.md` changes |

Update your branch from `main` when there is a conflict or a reviewer asks, not each time `main` moves.

**On WSL2,** keep the repository in the Linux file system (for example `~/battlefront-eternal`), not under `/mnt/c`: builds there are many times slower. WSL2 gets half of the computer's memory by default, so raise `memory` in `.wslconfig` if the compiler is killed.

### Repository layout

See [docs/crate-map.md](docs/crate-map.md) for the complete crate list and dependency graph. At a glance:

- `rust/`: one Cargo workspace (`rust/Cargo.toml`, 41 crates). Key crates: `bfe-client` (desktop game client), `bfe-server` (`bfeserver` dedicated server), `sim` (`bfe_sim`, 60 Hz world simulation), `bfe-family` (`swbf1`/`swbf2` dispatch), `bfe-script` (deterministic Lua 5.0 runtime for 2005 mission scripts), `bfe-render` / `bfe-presentation` / `bfe-environment` / `bfe-pose` (rendering and animation), `audio` / `audio-control` / `audio-decode` (sound engine), `bfe-shell` / `bfe-interface` / `bfe-battle-ui` / `bfe-ui` (menus and HUD), `bfe-transport` / `bfe-online` (UDP transport and server browser), `bfe-desktop` (discovery, preparation and updates), `bfe-parity` (parity harness), `bfe-vectorize` and `xtask` (code generation and checks).
- `tools/`: Python scripts that read the player's own game files and write prepared data ([docs/formats.md](docs/formats.md)).
- `tests/`: Python unit tests for `tools/` (no game files needed).
- `build/`: CI scripts (`build/ci/`), packaging scripts (`build/native/`) and the parity regeneration script (`build/parity.sh`).
- `docs/`: design, format, invariant, parity and operational documentation.

### Preparing your own game copy for testing

Unit tests (`cargo test --locked` and `python3 build/ci/python-tests.py`) run with zero game files. Playing battles, testing visuals or running `#[ignore]` integration tests requires prepared data from your own Steam or GOG copy of Battlefront (2004), Battlefront II (2005) or both:

1. **Through the client (recommended for playtesting):** Start `bfe-client`. On startup it scans Steam, GOG Galaxy, Heroic, EA/Origin and Amazon locations (or lets you select any folder holding `GameData`) and prepares the game into `<userData>/game-data`:
   - Linux: `~/.config/Battlefront Eternal/game-data`
   - Windows: `%APPDATA%\Battlefront Eternal\game-data`
   - macOS: `~/Library/Application Support/Battlefront Eternal/game-data`
   2004 prepared files live directly under that folder (`maps/`, `sides/`, `common/`, `audio/`, `.prepare.json`); 2005 prepared files live under `<content>/swbf2/.content/` (`.prepare-swbf2.json`, `.bfe-family.json`).
2. **From the command line (faster for testing one map or a dedicated server):**
   - Full 2004 preparation:
     ```bash
     BFE_GAME_DIR="/path/to/Star Wars Battlefront (Classic 2004)" \
     BFE_CONTENT_DIR="/path/to/prepared" \
       python3 tools/prepare.py --no-enhanced-sound
     ```
   - Full 2005 preparation:
     ```bash
     BFE_FAMILY=swbf2 \
     BFE_GAME_DIR="/path/to/Star Wars Battlefront II" \
     BFE_CONTENT_DIR="/path/to/prepared/swbf2/.content" \
       python3 tools/prepare.py --no-enhanced-sound
     ```
   - Single 2004 map into the gitignored `public/` folder:
     ```bash
     BFE_GAME_DIR="/path/to/Star Wars Battlefront (Classic 2004)" python3 tools/extract.py nab2
     BFE_GAME_DIR="/path/to/Star Wars Battlefront (Classic 2004)" python3 tools/zero_shell.py --catalog
     ```
   - Dedicated server library (either game or a parent directory holding both):
     ```bash
     python3 tools/prepare_server.py prepare --game "/path/to/game" --data "/path/to/server-data"
     ```

See [docs/development.md](docs/development.md) and [docs/desktop.md](docs/desktop.md) for all preparation options and `.bfepack` export/import.

### Running the client and dedicated server

- **Client (`bfe-client`):**
  ```bash
  # Uses the managed user-data folder
  rust/target/release/bfe-client --skip-update-check

  # Or point directly at a prepared content directory
  rust/target/release/bfe-client --content-dir /path/to/prepared --skip-update-check
  ```
- **Dedicated server (`bfeserver`):**
  ```bash
  # Interactive setup and administration menu
  rust/target/release/bfeserver --dir /path/to/server-state

  # Run headless (point BFE_MASTER_URL at an unreachable loopback port while testing
  # so a local test server never registers on the public server browser)
  BFE_MASTER_URL=http://127.0.0.1:9 \
  BFE_DATA_DIR=/path/to/prepared \
    rust/target/release/bfeserver --dir /path/to/server-state --serve

  # Query status or network contract from another terminal
  rust/target/release/bfeserver --dir /path/to/server-state --admin '{"action":"status"}'
  rust/target/release/bfeserver --contract
  ```
  `bfeserver --help` lists every command and environment variable (checked, with `--version` and `--contract`, on a debug build); `build/ci/linux.sh` starts `--serve` and queries `--admin` the same way on every pull request.
  On Windows, use `rust\target\x86_64-pc-windows-msvc\release\bfe-client.exe` and `bfeserver.exe` (or `rust\target\release\...` when built without `--target`).

### Controllers and field of view

- **Controllers.** Xbox, PlayStation, Switch Pro and Steam Deck controls work in menus and battles, with per-game default layouts drawn in [docs/controllers.md](docs/controllers.md) and the settings described in [docs/desktop.md](docs/desktop.md#controllers). The code lives in `rust/bfe-client/src/input/controller.rs` (reading pads, aim assist) and `rust/bfe-client/src/app/gamepad.rs` (menus and the button layout page). So far it has been played with a virtual Xbox controller on Linux only: reports from real pads on Windows, macOS and the Steam Deck are very welcome.
- **Field of view.** Wide windows show more at the sides of the original 4:3 picture, and **Options > Video** has field of view settings for on foot, vehicles and starfighters ([docs/desktop.md](docs/desktop.md#field-of-view); camera code in `rust/bfe-presentation/src/cameras/lens.rs`). A profile that never changes them stores nothing new, which is how every new setting must behave (see "Frictionless upgrades" below).

### Developer switches and diagnostics

All switches below come directly from `bfe-client --help`, `bfeserver --help`, [docs/native-client.md](docs/native-client.md), [docs/native-server.md](docs/native-server.md) and [docs/development.md](docs/development.md):

| Switch or variable | Binary | Purpose |
| --- | --- | --- |
| `--content-dir <DIR>` / `BFE_CONTENT_DIR` | `bfe-client` | Override the prepared content root |
| `--no-audio` | `bfe-client` | Skip audio device initialization |
| `--desktop-gl` | `bfe-client` | Request desktop OpenGL 3.3 instead of OpenGL ES 3.0 |
| `--width <PX>`, `--height <PX>`, `--fullscreen` | `bfe-client` | Initial window size (default 1280x720) or borderless fullscreen (`F11` toggles) |
| `--skip-update-check` | `bfe-client` | Skip the startup release check |
| `--record` / `--replay <FILE>` | `bfe-client` | Record battles to `<userData>/replays/` or play back a saved battle |
| `--script ia:<MAP>` / `--script platform-smoke` | `bfe-client` | Automated Instant Action battle or CI software-GL smoke (with `--shots-dir <DIR>`, optional `BFE_GATE_BATTLE_SECONDS`) |
| `--server <HOST:PORT>` | `bfe-client` | Remote `bfeserver` for scripted online runs |
| `BFE_USER_DATA_DIR` | `bfe-client` | Isolate settings, profile and logs in a custom folder |
| `BFE_MASTER_URL=http://127.0.0.1:9` | both | Prevent local test builds from contacting the public server list |
| `BFE_BENCH="world=<MAP>&view=<CAMERA>"` | `bfe-client` | Render a fixed-camera still (`world.png`) of a prepared map and exit ([docs/development.md](docs/development.md)) |
| `BFE_FRAME_UNPACED=1` | `bfe-client` | Draw without frame pacing |
| `BFE_AI_TRACE=1` | `bfe-client` | Print a bot census to stderr every 10 seconds |
| `BFE_HUD_TRACE=1`, `BFE_CLOTH_TRACE=1\|2`, `BFE_MENU_INPUT_TRACE=1` | `bfe-client` | Per-frame HUD, cloth or menu-input diagnostics |
| `--dir <DIR>` / `BFE_STATE_DIR` | `bfeserver` | Server state folder (`config.json`, `identity.json`, `operator.sqlite`) |
| `BFE_DATA_DIR`, `BFE_GAME_PORT`, `BFE_BIND`, `BFE_DISCOVERY_PORT`, `BFE_RELAY_POLICY`, `PORT` | `bfeserver` | Override server content path, UDP/TCP game port (default 18451), bind address, LAN discovery port (18452), relay policy and loopback admin port (18450) |
| `--check-content`, `--contract`, `--admin [JSON]` | `bfeserver` | Validate playlist data, print the network contract JSON or send an admin command |

## Running the exact CI checks

CI lives in `.github/workflows/ci.yml` and delegates to scripts under `build/ci/`. Every check below runs without original game files unless marked otherwise.

### Platform CI gates

- **Generated code check (run before everything else):**
  ```bash
  bash build/ci/check-generated.sh
  ```
  Runs `cargo xtask check` in `rust/`. If you edited a schema under `rust/sim/schema/` or shaders under `rust/bfe-render/shaders/`, regenerate with the matching `cargo xtask` subcommand ([docs/development.md](docs/development.md), "Code generation and schema checks") and commit the updated generated files.
- **Linux x86_64 (full gate):**
  ```bash
  bash build/ci/linux.sh
  ```
  Runs formatting check (`cargo fmt --check`, currently advisory until `BFE_CI_STRICT_FMT=1` flips), `build/ci/policy.sh`, strict Clippy (`-D warnings`) on the strict crate list, the Battlefront II infantry determinism lint, the Clippy budget check, the determinism budget check, workspace unit and integration tests, `bfe-script` tests in `--release`, the ALSA null-device audio test, the `bfeserver` CLI/`--serve` smoke, `build/ci/check-release-gate.sh` and `python3 build/ci/python-tests.py`. CI runs it as three jobs side by side: `linux.sh clippy` (formatting, policy, Clippy and its budget), `linux.sh determinism` (the determinism budget, the release script tests, the server checks, and the Python tests in the background) and `linux.sh tests`; `linux.sh lint` runs the first two.
- **Linux ARM64:**
  ```bash
  bash build/ci/linux-arm64.sh
  ```
  Runs the cross-architecture published-bytes determinism gate (`cargo test -p sim --test arm64_determinism`) and the full workspace test suite plus `bfe-script` in `--release`. On a pull request CI runs only the gate (`linux-arm64.sh gate`) and a release build smoke test; the full suite runs on `main`.
- **Windows x86_64 MSVC (run in Git Bash):**
  ```bash
  bash build/ci/windows.sh
  ```
  Builds `bfe-client`, `bfe-online`, `bfe-server` and `bfe-desktop` for `x86_64-pc-windows-msvc`, runs device-independent crate tests (plus `bfe-script` in `--release`) and checks `bfeserver.exe --version`.
- **macOS Apple silicon:**
  ```bash
  bash build/ci/macos.sh
  ```
  Mirrors `build/ci/linux.sh` on Apple silicon (excluding the Linux-only ALSA null-device step).
- **Software-OpenGL renderer smoke (Linux with Mesa `llvmpipe` and `xvfb`):**
  ```bash
  cargo build --manifest-path rust/Cargo.toml --locked -p bfe-client --bin render-smoke
  python3 tools/renderer-smoke-native.py --output renderer-smoke-native.jsonl --png-out renderer-smoke-native.png
  ```
- **Release app smoke (ARM64 Linux, Windows and macOS jobs):** CI builds the release client and starts it on a software OpenGL driver, saving screenshots and logs:
  ```bash
  cargo build --manifest-path rust/Cargo.toml --locked --release -p bfe-client --bin bfe-client
  python3 tools/platform-smoke-native.py --client-bin rust/target/release/bfe-client --output-dir platform-smoke-linux-arm64
  ```
- **Formatting rehearsal (not a required check):**
  ```bash
  bash build/ci/format.sh
  ```
  The workspace has not had its one formatting commit yet, so `cargo fmt --check` only warns in `build/ci/linux.sh`. This job rehearses that commit on every change (rustfmt, generated files left as generated, the same tokens in every formatted file). Do not reformat files you are not otherwise changing.

### Policy and budget checks in detail

All budget and policy scripts compare your tree against a base commit computed by `build/ci/policy-base.sh` (on a pull request, the PR base commit; locally, `HEAD^`, or pass `BFE_POLICY_BASE=origin/main` to compare your whole branch against `origin/main`). Budgets can only stay equal or shrink; CI fails on any increase, and removing a legacy site also requires running `--lower` so the budget file stays exact.

1. **Fast policy suite (no Rust test run needed):**
   ```bash
   BFE_POLICY_BASE=origin/main bash build/ci/policy.sh
   ```
   This runs:
   - The policy scripts' own unit tests (`python3 -m unittest discover --start-directory build/ci --pattern 'test_*.py'`).
   - **No `unsafe` and no new 64-bit integers** (`python3 build/ci/source-policy.py --base <base>` against `build/ci/source-budget.json`, counting via `cargo xtask source-counts`). Any crate whose `src/` has zero `unsafe` must carry `#![forbid(unsafe_code)]` (`#![deny(unsafe_code)]` in `rust/bfe-ui/src/lib.rs`). If you remove legacy `unsafe` or 64-bit integer uses, run `python3 build/ci/source-policy.py --lower` and commit the smaller `build/ci/source-budget.json`.
   - **Repository policy on game files and digests** (`python3 build/ci/repository_policy.py --base <base>` against `build/ci/repository-policy.json` and `build/ci/released-battles.json`).
2. **Repository policy on game files and digests:**
   Every added or modified tracked blob is inspected directly from Git (without following symlinks). A change is rejected if it touches any game or prepared folder (`data/game/`, `extract/`, `public/{maps,sides,common,audio}/`, `.content`, `.prepare.json`), has a game/media/archive/executable extension or magic header, exceeds 1 MiB, or is not UTF-8 text. Pre-existing exceptions are frozen in `build/ci/repository-policy.json` under `legacy` (which can only shrink). A new project-owned binary file (such as an icon) must be listed under `reviewed` with its exact Git blob id and a reason. Lua test source files are allowed only inside the `lua_source_dirs` directories named in `build/ci/repository-policy.json`.
3. **Clippy strict list and Clippy budget:**
   - The 25 crates listed in `strict_clippy_crates` + `wave_crates` in `build/ci/linux.sh` must pass `cargo clippy --manifest-path rust/Cargo.toml --locked --all-targets --no-deps ... -- -D warnings` cleanly.
   - The 8 remaining pre-hygiene crates (`sim`, `bfe-render`, `bfe-presentation`, `content`, `audio`, `audio-control`, `bfe-client`, `bfe-content-native`) have their existing lint counts frozen in `build/ci/clippy-budget.json` and checked by `build/ci/clippy_budget.py`. If you fix warnings in one of them, run `python3 build/ci/clippy_budget.py --lower <crates>` to lower the budget; when a crate hits zero, move it to the strict list in `build/ci/linux.sh`.
   - `sim` also runs the Battlefront II infantry determinism lint (`cargo clippy --manifest-path rust/Cargo.toml --locked -p sim --all-targets --no-deps -- -D warnings -A clippy::all -A unused -A private_interfaces`).
4. **Determinism budget:**
   `python3 build/ci/determinism.py --base <base>` checks `build/ci/determinism-budget.json` across the simulation and every crate or module whose results reach it. It enforces `build/ci/determinism/clippy.toml` (disallowing platform `f64`/`f32` transcendentals, `min`/`max`/`round`, `mul_add`, wall-clock calls and hash-order iteration) and inspects compiler MIR for `HashMap`/`HashSet` iteration in whole-measured simulation and content crates. Lower the budget with `--lower` when you remove legacy sites.
5. **Release gate check:**
   `bash build/ci/check-release-gate.sh <binary>` verifies that `bfe-test-gate` is only ever a dev-dependency and that its marker string never appears in shipped binaries.
6. **Python tests:**
   `python3 build/ci/python-tests.py` runs `tests/test_*.py` (skipping the three modules whose optional Python packages are absent).
7. **Released-battle digests (requires prepared 2004 content):**
   `build/ci/released-battles.json` commits SHA-256 hashes of 24 checkpoints (ticks 600, 1200, 1800 and 2400) across six 2004 battles (`geo1`, `kas2`, `kam1`, `nab1`, `rhn2`, `yav2`, seed 1, `classic,medium`). Run it locally with:
   ```bash
   BFE_CONTENT_DIR=/path/to/prepared bash build/ci/released-battles.sh origin/main
   ```
   Any change that alters how a 2004 battle simulates moves one or more of these digests. `repository_policy.py` rejects any change to `build/ci/released-battles.json` unless `contract.simulation` (`bfe-sim-N`) in `rust/sim/schema/transport-layout.json` is also increased.

## Rules that often surprise newcomers

Every one of these is enforced by CI or review (see [docs/invariants.md](docs/invariants.md) for the full list):

- **Fixed 60 Hz simulation and bit-identical 2004 gameplay.** Every battle steps at 1/60 s independently of frame rate and video/audio settings. Work on Battlefront II must leave Battlefront (2004) bit-identical: same digests, wire bytes, content fingerprint and saved files. Where a released 2004 function exists, keep it intact and put 2005 behaviour beside it via `GameFamily` (`rust/bfe-family`). If a change legitimately fixes a 2004 bug and moves a digest, it needs maintainer approval, a `bfe-sim-N` bump in `rust/sim/schema/transport-layout.json`, `cargo xtask transport-schema`, a revision note in [docs/network-contract.md](docs/network-contract.md) and updated commitments in `build/ci/released-battles.json`.
- **Cross-platform determinism.** Inside the simulation and everything feeding it (`content`, `bfe-pose`, `bfe-script`, `three`, `jsrt`, `v8math`, `bfe-content-admission`, `bfe-content-native`, `tools/`), use `v8math` for transcendentals and rounding, `jsrt::js_min` / `jsrt::js_max` for min/max, `tools/portable_math.py` in Python tools, `Vec`/`BTreeMap`/`BTreeSet` for any iterated collection, and seeded streams for randomness. Never depend on `HashMap` iteration order, `f64::sin`/`cos`/`atan2`/`min`/`max`/`round`, `mul_add` or wall-clock time.
- **Classic vs Enhanced.** Classic matches the original game's behaviour and look, quirks included. Enhanced (sound, picture options, Enhanced AI) is always an opt-in choice beside Classic and never alters gameplay rules (damage, weapon values, physics, scoring or the 60 Hz step).
- **No `unsafe` and no new 64-bit integers.** New Rust code may not add `unsafe` blocks/functions/impls or new `u64`, `i64`, `u128`, `i128`, `AtomicU64` or `AtomicI64` types (`f64` is fine). Use 32-bit types for ticks, counters and ids; use `bfe_wide::Wide` and `bfe_wide::Fnv` whenever 64-bit arithmetic or hashing is required.
- **Zero allocation on hot paths.** After admission and warm-up, per-tick simulation, snapshot encoding/decoding, prediction, presentation and per-frame UI must not allocate on the heap. Measure with `bfe-test-alloc` (`measure_thread`).
- **Frictionless upgrades.** No release may require a manual step from players or server operators. If preparation output changes, raise the matching generation in `tools/content-version.json` so installs rebuild automatically on next start. Saved files (`player-settings.json`, `controller-settings.json`, `desktop-settings.json`, `config.json`) must stay byte-identical until the player edits a setting and must keep reading keys written by older builds.
- **Public-facing copy rules.** In docs, UI text, commit messages and PR descriptions:
  - Distinguish implemented features from planned roadmap items.
  - Do not use em dashes.
  - Describe Battlefront Eternal plainly as a fan-made engine for the player's own copies of the 2004 and 2005 games, not as an updated re-release, sequel or legal development methodology, and do not make superlative claims or compare it against other Battlefront releases.
  - Preserve the coding-assistants disclosure and non-affiliation notice in the README.
  - Do not add coding-assistant or co-author trailers to commits or pull requests.

## How to propose a change

1. **Open an issue before starting large work.** Bug fixes, small cleanups, documentation fixes and standalone tests can go straight to a pull request. New subsystems, wire/schema changes, content-generation bumps or anything touching an invariant in [docs/invariants.md](docs/invariants.md) should start as an issue so the design is agreed before you invest hours.
2. **Keep pull requests small and focused.** One logical change per PR. Do not mix mechanical formatting changes into functional PRs (see `rust/rustfmt.toml` and `build/ci/format.sh`).
3. **Write tests on invented synthetic data.** Any new behaviour or bug fix should come with a unit or integration test that runs in CI without game files. Tests that must read prepared game data belong behind `#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]` (name the variable) and stop with `.expect("set BFE_CONTENT_DIR to run this test")` when it is missing. Setting the variable alone does not run them in a plain `cargo test`: `python3 build/ci/data-tests.py --list` shows the tests the variables you have set select, and `python3 build/ci/data-tests.py` runs them, and fails if one that was selected did not run.
4. **Write a clear PR description.** State:
   - what changed and why;
   - at the top, whether any invariant in [docs/invariants.md](docs/invariants.md) or any 2004 digest is affected;
   - the exact commands you ran and which maps/modes you tested;
   - before/after screenshots or short video captures for visual, HUD, audio or feel changes, placed beside a capture from your own copy of the original game when fixing Classic fidelity.

## How fidelity is checked

We verify fidelity against the player's own running copies of Battlefront (2004) and Battlefront II (2005), using repeatable measurements that anyone with their own copy can reproduce:

- **Captures and timing against the original game.** For visuals, HUD layout, movement feel, animations, weapon spread or sound, record screenshots or 60 fps clips in both the original game and Battlefront Eternal under the same map, class and camera, then compare positions, frame counts (for example roll duration, jump airtime, reload timing, grenade throw delay) or pixel alignment.
- **The parity harness and [docs/parity.md](docs/parity.md).** `rust/bfe-parity` loads battles headless from prepared data and compares every live simulation parameter (weapons, rounds, blasts, melee, movement, vehicles, turrets, command posts, mode rules) against the values in the player's game data, alongside scripted soldier behaviour tests (`rust/bfe-client/tests/client_suite/swbf2_parity_behaviour.rs`). See [docs/parity-harness.md](docs/parity-harness.md) for the verdict rules and `Source:` comment conventions.
  - Regenerate `docs/parity.md` with your own prepared copies:
    ```bash
    BFE_CONTENT_DIR=/path/to/prepared \
    BFE_SWBF2_CONTENT=/path/to/prepared/swbf2/.content \
      bash build/parity.sh
    ```
  - Check that `docs/parity.md` matches the harness version (runs in CI without game files):
    ```bash
    cargo test --manifest-path rust/Cargo.toml --locked -p bfe-parity
    ```
  - Audit inline numbers, `Source:` comments and `PROVISIONAL_` constants across the workspace:
    ```bash
    (cd rust && cargo run --locked -p bfe-parity -- --constants .)
    ```
- **Headless mission matrices.**
  - **2004 standing admission matrix (`tools/world-hash-matrix.txt`):**
    ```bash
    BFE_CONTENT_DIR=/path/to/prepared \
      cargo test --manifest-path rust/Cargo.toml --release --locked -p sim --test sim_suite -- --ignored --exact admit_fleet::extracted_corpus_fleet_content_has_complete_packs_and_collider_shapes --nocapture
    ```
  - **2004 released-battle digests (24 checkpoints across 6 maps):**
    ```bash
    BFE_CONTENT_DIR=/path/to/prepared bash build/ci/released-battles.sh origin/main
    ```
  - **2005 headless mission runner (`rust/bfe-client/tests/client_suite/swbf2_missions.rs`):** runs any prepared 2005 mission through the Instant Action pipeline and reports admission, ticks, spawns, kills, deaths, posts, tickets, vehicles, flags and stuck bots:
    ```bash
    BFE_SWBF2_PREPARED=/path/to/prepared/swbf2/.content \
    BFE_MISSION=tat2:gcw:eli \
      cargo test --manifest-path rust/Cargo.toml --release --locked -p bfe-client --test client_suite -- swbf2_missions:: --ignored --nocapture
    ```
    Optional environment variables: `BFE_MISSION_SEED`, `BFE_MISSION_TICKS` (default 3600), `BFE_MISSION_BOTS`, `BFE_MISSION_HEROES=1`, `BFE_MISSION_HERO_SECONDS`, `BFE_AI_TRACE=1`, `BFE_BOT_STATES=1`.

## Use of AI coding assistants

As noted in the [README](README.md), much of Battlefront Eternal's code and documentation was written with AI coding assistants, directed and play-tested by its maintainer. Contributors who use coding assistants are welcome under the same standard as any other contribution:

- You are responsible for reading, understanding and testing every line you submit.
- All repository rules still apply (no original game files, no copied or decompiled code, no new `unsafe` or 64-bit integers, real verification).
- Do not add coding-assistant or co-author trailers to commit messages or pull requests; the README note is the project's disclosure.

## Reporting bugs and fidelity differences

During a battle, open **Pause → Submit Bug Report**. To be thanked in a public issue or release notes, enable **Credit me publicly** and check the nickname before sending. You can edit the suggested in-game name for this report without changing your profile. Leave the switch off to omit the nickname. Keep contact details out of the message. The game includes a small screenshot of the battle when available.

When triaging these submissions, use the separate `public_credit` field for attribution. The reporter keeps this field out of the attached logs. A multiplayer roster alone cannot identify who sent the report.

Use the issue templates under `.github/ISSUE_TEMPLATE/`:

- **Bug report:** include the version line from the bottom right of the main menu, your OS and architecture, GPU and driver, which game you were playing and where your copy comes from (Steam, GOG, Heroic, EA/Origin, Amazon or retail install/disc), the map and mode, steps to reproduce and relevant logs:
  - Preparation log: `~/.config/Battlefront Eternal/logs/prepare.log` (Linux), `%APPDATA%\Battlefront Eternal\logs\prepare.log` (Windows), `~/Library/Logs/Battlefront Eternal/prepare.log` (macOS).
  - Self-updater log: `~/.local/share/battlefront-eternal/update.log` (Linux), `%LOCALAPPDATA%\Battlefront Eternal\update.log` (Windows), `~/Library/Application Support/Battlefront Eternal/updates/update.log` (macOS).
  - Local hosted server log: `<userData>/server/hosting.log`.
- **Fidelity report:** describe what the original game does vs what Battlefront Eternal does, on which game, map and mode, with screenshots, clips or timing measurements from your own copy. Never attach original game files.
- **Security issues:** do not open a public issue; follow [SECURITY.md](SECURITY.md).

## License of contributions

This repository is licensed under the GNU General Public License, version 3 only (`GPL-3.0-only`; see [LICENSE](LICENSE)). Inbound equals outbound: by opening a pull request or submitting a patch, you agree to license your contribution under `GPL-3.0-only` and confirm that you have the right to do so. There is no contributor license agreement.

You may add a [Developer Certificate of Origin](https://developercertificate.org/) sign-off to your commits (`git commit -s`, which appends a `Signed-off-by: Your Name <you@example.com>` line). It is optional today and nothing checks for it; if the project ever requires it, this guide will say so first.

## Code of Conduct

Be respectful, direct and constructive; critique code and behaviour, not people; keep the project welcoming while maintaining high technical standards. See [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
