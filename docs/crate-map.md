# Crate map

Read this page and [invariants.md](invariants.md) before you change code. This
page says what each part of the repository owns, what it may depend on and
where to make the most common changes. The invariants page lists the rules a
change must never break.

Everything here describes the code as it is. The dependency lists come from
each crate's `Cargo.toml`; when they change, update this page in the same pull
request.

## The two games

Battlefront Eternal plays two games: *Star Wars: Battlefront* (2004), the
released game, and *Star Wars: Battlefront II* (2005). The code calls them
families: `swbf1` and `swbf2` (`rust/bfe-family`). Each entry below says which
family a crate serves:

- **both**: the crate serves battles of either game.
- **2004**: written for the 2004 game; 2005 work must not change it.
- **2005**: only a 2005 battle reaches it.

Most crates serve both and choose by family inside. Where a released 2004
function exists, the 2005 behaviour is a separate function beside it (often
named `..._for_family` or `..._swbf2`), and the 2004 one stays as it was
([invariants.md](invariants.md), "The released 2004 game does not change").

## Dependency layers

The workspace is meant to be layered. A crate may depend on crates in its own
layer or the layers above it in this list, never on a layer below it:

```text
 Foundations  v8math  jsrt  three  bfe-wide  bfe-family  bfe-storage
              bfe-text  bfe-transport  basis-transcode  bfe-ui  sim-gen  bfe-vectorize
      |
 Data and     content  bfe-script  bfe-pose  audio  audio-decode
 kernels      audio-control  bfe-environment  bfe-render
      |
 Simulation   bfe-presentation  sim
      |
 Admission    bfe-content-admission  bfe-content-native
      |
 Front end    bfe-interface  bfe-battle-ui  bfe-online  bfe-video
 and services bfe-desktop  bfe-shell
      |
 Hosts        bfe-client (the game)        bfe-server (bfeserver)

 Build tools  xtask (uses sim-gen; sim's build script also uses sim-gen)
 Test only    bfe-test-alloc  bfe-test-gate  bfe-ui-test-support  (dev-dependencies only)
```

The workspace dependencies, as declared (normal dependencies only; test-only
links are listed in each crate's entry):

```text
three              -> jsrt, v8math
content            -> v8math, jsrt, bfe-family
bfe-script         -> bfe-wide, v8math
bfe-pose           -> jsrt, three, v8math, content
audio              -> v8math
audio-decode       -> v8math
audio-control      -> bfe-family, v8math
bfe-environment    -> jsrt, three, v8math
bfe-text           -> bfe-family
bfe-ui             -> bfe-family, bfe-text
bfe-render         -> bfe-family, bfe-text, three, v8math, jsrt
bfe-fsr            -> bfe-upscale
bfe-metalfx        -> bfe-upscale
bfe-xess           -> bfe-upscale
bfe-presentation   -> jsrt, audio-control, bfe-pose, three, v8math
sim                -> bfe-family, bfe-presentation, bfe-script, bfe-wide, bfe-pose,
                      audio-control, content, v8math, three, jsrt   (build: sim-gen)
bfe-content-admission -> bfe-family, content, jsrt, sim
bfe-content-native -> bfe-content-admission, bfe-family, content, bfe-render,
                      bfe-presentation, bfe-pose, basis-transcode, three, jsrt, sim
bfe-interface      -> bfe-family, bfe-storage, bfe-render
bfe-battle-ui      -> bfe-family, bfe-render, bfe-text
bfe-online         -> bfe-family, bfe-storage, content, bfe-transport
bfe-video          -> bfe-family, content
bfe-desktop        -> basis-transcode, bfe-family, bfe-storage, bfe-transport,
                      bfe-online, content
bfe-shell          -> bfe-battle-ui, bfe-family, audio, audio-control, audio-decode,
                      bfe-content-native, bfe-online, bfe-interface, bfe-render,
                      bfe-text, content, jsrt, bfe-video
bfe-client         -> every crate above except sim-gen
bfe-server         -> content, bfe-content-admission, bfe-family, bfe-online,
                      bfe-script, bfe-storage, sim, bfe-transport
xtask              -> sim-gen
bfe-test-gate      -> bfe-family
```

### Where the real graph breaks the intended layering

The intent is that the simulation never depends on anything that draws or
plays sound, and that the dedicated server links only what a headless battle
needs. The graph does not fully keep that yet:

- **`sim` depends on `bfe-presentation`.** The simulation uses data layouts
  defined there: the soldier camera definitions and generated camera layouts
  (`rust/sim/src/cameras.rs`), the network position width and bounds
  (`bfe_presentation::network::position`, used by `rust/sim/src/wire/`) and
  the cast-ray layout used by collision (`rust/sim/src/collision/mod.rs`).
  These are shared numbers, not drawing, but they make the presentation crate
  part of the simulation's build.
- **`sim` depends on `audio-control`.** The client's sound decision phase is
  held in the world's page state and borrows the simulation's collision world
  for its rays (`rust/sim/src/audio_control.rs`). It sends commands to the
  audio renderer and never writes simulation state, but the crate is linked
  into the simulation, and so into `bfeserver`.
- **`bfe-shell` depends on `bfe-content-native` and the audio crates.** The
  menu crate loads battle content for its loading timeline and plays the
  front end's music and sounds itself.
- **`bfe-pose` depends on `content`**, a data crate in the same layer, for
  clip and skeleton types.
- **`content` names `sim` as a dev-dependency** for a test file that is no
  longer in the crate. The link is test-only, so Cargo builds it without a
  cycle.

New code should not add to this list. When you need a type from a lower layer,
move the type up (usually into a foundation crate) rather than adding the
dependency.

## Rust crates

All crates live in `rust/` and are members of one Cargo workspace
(`rust/Cargo.toml`). Unit tests sit beside the code in `#[cfg(test)]`
modules; integration tests are in each crate's `tests/` folder. Tests marked
`#[ignore]` need prepared game data (`BFE_CONTENT_DIR`), a running server or
an audio device, and are run by hand (CI runs a few of them, such as the
audio null-device test); everything else runs in CI without game files.

### Foundations

**`v8math`** owns the transcendental functions the simulation uses (`sin`,
`cos`, `atan2`, `exp`, `log`, `pow`, `hypot` and the rest), computed bit for
bit the same on every platform, plus JavaScript-style number conversions
(`to_int32`, `to_uint32`, `round`). It depends on nothing. Entry points are
the free functions in `src/lib.rs`, `src/trig.rs`, `src/explog.rs` and
`src/pow.rs`. Tests are in `src/lib.rs`. Serves both games. Any code whose
result reaches a battle calls these functions instead of Rust's own
floating-point methods ([invariants.md](invariants.md), "Determinism").
`#![forbid(unsafe_code)]`.

**`jsrt`** owns the number, string, collection and random-number rules the
simulation keeps from its original JavaScript implementation: conversions,
rounding, stable sorting, ordered maps, number text and the game's random
streams (`jsrt::rng`), plus `js_min` and `js_max`, which keep NaN and signed
zero rules. It depends on nothing. Tests are in its source modules. Serves
both games. `#![forbid(unsafe_code)]`.

**`three`** owns the vector, quaternion and matrix math the simulation uses,
transliterated from three.js r170 operation by operation so results match to
the last bit. It depends only on `jsrt` and `v8math`. Serves both games.
`#![forbid(unsafe_code)]`.

**`bfe-wide`** owns `Wide`, a 64-bit value held as two 32-bit words, and
`Fnv`, the 64-bit FNV-1a hash the project's digests share. New code uses it
instead of a 64-bit integer type ([invariants.md](invariants.md), "No `unsafe`
and no new 64-bit integers"). It depends on nothing. Tests:
`rust/bfe-wide/tests/`, which compare every operation with values computed
outside Rust and the published FNV-1a and SplitMix vectors. Serves both games.
`#![forbid(unsafe_code)]`.

**`bfe-family`** owns `GameFamily` (`swbf1`, `swbf2`), family-qualified ids
(`swbf2/hot1`; a bare id means `swbf1`), the family's content folder
(`GameFamily::content_dir`), mode selection and the availability `Gate`. It
must not depend on any other workspace crate. Its `tests/fixtures/` hold the
outputs captured from the released 2004 build that other crates' golden tests
compare against (`corpus_2004_client_golden.json`,
`corpus_2004_server_golden.json`, `player_settings_2004_golden.json`). Serves
both games.

**`bfe-storage`** owns safe replacement of user files: it keeps a backup of an
existing file a writer cannot read (`preserve_unreadable`) and writes text
records. It depends on no workspace crate. Tests are in `src/`. Serves both
games.

**`bfe-transport`** owns the encrypted `BFE-UDP/1` protocol: handshake,
crypto, connection state, the `state`, `events` and `bulk` lanes, STUN and
relay support, and the generated network contract constants
(`src/layout.rs`, written by `cargo xtask transport-schema` from
`rust/sim/schema/transport-layout.json`). Sockets and server admission stay
outside it. It depends on no workspace crate. Tests: `src/` and
`tests/interop.rs`. Serves both games. See
[native-udp-transport.md](native-udp-transport.md).

**`basis-transcode`** owns KTX2 Basis Universal texture transcoding through
vendored C and C++ code (`vendor/`, built by `build.rs`). It is the one crate
whose purpose is a foreign-code boundary. It depends on no workspace crate.
Serves both games.

**`bfe-ui`** owns the Slint pages and components of the front end's own look
(`ui/screens/*.slint`, `ui/components/*.slint`, `ui/theme.slint`). It holds
no game state; screens bind their Rust models to it. It depends
only on `bfe-family` and `bfe-text`. Serves both games.

**`sim-gen`** owns the simulation store's code generator. `sim`'s build
script calls it to write the `gen` module from `rust/sim/schema/*.json` into
the build folder, and `xtask` uses it for the generated files that are
checked in. It depends on no workspace crate. Serves both games.

**`bfe-vectorize`** turns a small HUD picture (an aiming reticle, the hit ring,
a scope overlay) into resolution-independent outlines and draws them crisp at
any size. The client runs it on the player's own prepared pictures when a
battle loads, so nothing derived from game art is in the repository. Same
picture, same bytes on every platform (integer arithmetic and IEEE basic
operations only); `tests/golden.rs` holds that to digests of a test picture the
test draws itself. It depends on no workspace crate. Serves both games.

### Data and kernels

**`content`** (library name `bfe_content`) owns reading prepared game data
as the simulation reads it: every file a battle loads parsed, and every
number derived from the files at load (ODF values, weapon muzzles, item radii,
clip lengths, the terrain grid, regions) made the same way to the last bit.
Main entry points: `battle::Battle::load` (2004) and
`Battle::load_for_family` (2005 beside it), `map::MapAdmission` (2005 only),
`odf`, `defs`, `collision` and `prepare` (the content version table embedded
from `tools/content-version.json`). It must not depend on the simulation,
rendering or audio. Tests are in its source modules. Serves both games.

**`bfe-script`** owns a deterministic Lua 5.0 bytecode runtime for the 2005
game's compiled mission scripts: virtual machine (`vm`), chunk loader
(`load_chunk`), standard library (`stdlib/`) and the `bfe-script-tool`
binary for inspecting chunks. It depends only on `bfe-wide` and `v8math`. It
must not reach the operating system: no files, clocks or platform random
numbers from a script. Tests: `rust/bfe-script/tests/` (differential corpus,
hostile bounds, load bounds, allocation counts); CI runs them in release as
well as debug. Serves 2005. See [scripts.md](scripts.md).
`#![forbid(unsafe_code)]`.

**`bfe-pose`** owns animation sampling: blending clips into a pose and
applying it to a skeleton, bit for bit, because poses also feed the
simulation (a rider's hit shapes). It also holds rig construction
(`rig::construction`). It depends on `jsrt`, `three`, `v8math` and `content`.
Tests: `src/` and `tests/timeline.rs`. Serves both games.

**`audio`** owns the audio render phase: sample and stream playback,
placement, convolution, room sends, the master chain and output
(`audio::output::Output`). It depends only on `v8math`. It must not make
game decisions; it renders timed numeric commands. Tests: `src/` and
`rust/audio/tests/`. Serves both games. See [audio.md](audio.md).

**`audio-decode`** owns bounded asset decoding on a loading worker
(`Decoder`, `Pcm`): compressed parsing, PCM windows and sample-rate
conversion. Render threads never call a codec. It depends only on `v8math`.
Tests: `rust/audio-decode/tests/`. Serves both games.

**`audio-control`** owns the battle's sound decisions: which sound plays,
when, how loud and from where, by each game's sound rules (`director`,
`engine`, `scene`, `vehicles`, `feet`; the 2005 rules in `src/swbf2/`). The
main entry point is `runtime::Runtime`. It depends on `bfe-family` and
`v8math`. It must not render samples (that is `audio`) or write simulation
state. Tests: `rust/audio-control/tests/`. Serves both games.

**`bfe-environment`** owns the destruction and weather presentation phase:
pooled particles, arcs, atmosphere, snow, sky and water state advanced once
per drawn frame (`EnvironmentPhase`, `Destruction`, `Fx`), plus the
`surface-replay` binary. It depends on `jsrt`, `three` and `v8math`. It must
not change the battle. Tests: `src/` and `rust/bfe-environment/tests/`.
Serves both games.

**`bfe-render`** owns the OpenGL renderer: the battle frame schedule, shader
catalog (`shaders/`, tables that `cargo xtask shaders` writes), geometry
and materials, textures, shadows, water, post-processing, the HUD
(`hud.rs`, `hud_model/` for 2004, `hud_model2/` for 2005) and interface
geometry. Main entry point: `renderer::Renderer`. It depends on `three`,
`v8math` and `jsrt`, plus `glow` for OpenGL. It must not depend on the
simulation. Tests: `src/` and `rust/bfe-render/tests/`. Serves both games. See
[rendering.md](rendering.md).

**`bfe-upscale`** defines the desktop reconstruction interface, texture
requirements, projection and motion conventions, jitter and reset rules.

**`bfe-fsr`** runs the FidelityFX Super Resolution 3.1 compute passes in
wgpu. It owns the per-view resources and optional sharpening pass.

**`bfe-metalfx`** binds Apple's optional temporal scaler to the wgpu Metal
device, queue and textures on macOS.

**`bfe-xess`** negotiates optional Intel XeSS-SR support on Windows x64
and records Vulkan work on the renderer's device.

### Simulation

**`bfe-presentation`** owns what the player sees of a battle between
snapshots and frames: received snapshot timelines (`network::Session`),
displayed bodies, hulls, riders, props, projectiles, items, cameras and
effect state, independent of the window and the GL context. It depends on
`jsrt`, `audio-control`, `bfe-pose`, `three` and `v8math`. It must not write
simulation state. Tests: `src/` and `rust/bfe-presentation/tests/` (many of
them count allocations per frame). Serves both games.

**`sim`** (library name `bfe_sim`) owns the battle: the schema-driven entity
store (`store`, `gen`), the world tick (`world/step.rs`, coordinated by
`world/owner.rs`), collision, soldier movement (`movement/soldier.rs`, the
2005 rule in `movement/soldier/swbf2.rs`), vehicles and flight, Space
battles (`space`), combat and hero powers (`combat`, `combat/powers`),
ordnance, items, AI (`ai`), battle rules and mission script hosting
(`battle`, `battle/rules`, `battle/script`), own-player prediction
(`client`, `prediction`) and wire publication (`wire`). Main entry points:
`abi::context::Context` (`world_admit`, `world_admit_for_family`,
`world_tick`, `world_publish_into`). It must not depend on the renderer, the
window, the audio device, the network sockets or the settings files; see the
layering notes above for what it does depend on. Its `clippy.toml` lists the
floating-point methods the simulation may not call. Tests: `src/` (unit
tests in most modules) and `rust/sim/tests/`, including the cross-architecture
gate `arm64_determinism.rs`. Serves both games. See [sim-store.md](sim-store.md),
[runtime-architecture.md](runtime-architecture.md).

### Admission

**`bfe-content-admission`** owns the headless half of prepared battle
admission: content fingerprints (`fingerprint::hash`,
`fingerprint::hash_for_family`), mission selection (`missions`), mod play
checks (`mod_play`) and cold battle setup (`setup::admission`). It depends on
`bfe-family`, `content`, `jsrt` and `sim`, and never links `bfe-render`,
`bfe-text` or OpenGL bindings. Tests: `src/`. Serves both games.
`#![forbid(unsafe_code)]`.

**`bfe-content-native`** owns the visual half of the single admission boundary
for prepared assets and re-exports `bfe-content-admission`'s modules: it turns
files, JSON, binary geometry and encoded images into the simulation's admitted
world, the presentation's resources and GPU-ready records. Main entry points:
`loader::Loader` (`load`, and `load_for_family` for 2005),
`map::Loader::admit_map` (2005), plus the re-exported `fingerprint`,
`missions`, `mod_play` and `setup` modules. It depends on
`bfe-content-admission`, `content`, `sim`, `bfe-render`, `bfe-presentation`,
`bfe-pose`, `basis-transcode`, `three`, `jsrt` and `bfe-family`. Tests: `src/`
and `rust/bfe-content-native/tests/`. Serves both games.

### Front end and services

**`bfe-interface`** owns the interface kit and the Classic menus: the tilted
interface space, bitmap fonts, nine-slice shapes, the screen stack, widgets,
the Classic theme, the options schema (`options`: every setting, its page,
choices and when a change applies), default values and presets (`settings`),
the OPTIONS pages (`option_pages`) and key bindings (`hotkeys`). It depends on
`bfe-family`, `bfe-storage` and `bfe-render`. It must not depend on the
simulation. Tests are in `src/`. Serves both games. See [menus.md](menus.md).

**`bfe-text`** draws and measures text in every display language for the menus
and both games' battle HUDs: the typefaces beside Saira, one texture of glyphs
drawn when a text first needs them, upper and lower case by language, and line
breaks in Thai, Chinese and Japanese. It depends only on `bfe-family`. Tests:
`rust/bfe-text/tests/`. Serves both games. See [hud.md](hud.md).

**`bfe-battle-ui`** owns the screens over a battle: the spawn screen
(`spawn`), scoreboard (`scoreboard`), pause menu (`pause`), chat, HUD input
publishing (`hud_input`) and the 2005 battle screens (`battle2`). It depends
on `bfe-family`, `bfe-render` and `bfe-text`. It must not depend on the simulation; it
reads published state. Tests are in `src/`. Serves both games. See
[spawn-screen.md](spawn-screen.md), [scoreboard.md](scoreboard.md).

**`bfe-online`** owns the client side of online play outside a battle: the
player's identity, the signed server list client (`master`), LAN discovery,
ping, direct connect, rendezvous and the server browser model (`browser`),
including the compatibility check against this build's network contract. It
depends on `bfe-family`, `bfe-storage`, `content` and `bfe-transport`.
`#![deny(warnings, clippy::all)]`. Tests are in `src/`. Serves both games. See
[server-browser.md](server-browser.md).

**`bfe-video`** owns the front end's movies: Bink files read in place from the
player's game archives and decoded on a worker thread by the `bink-decoder`
crate (`MovieLibrary`, `Movie`). Nothing is converted or copied. It depends on
`bfe-family` and `content`. Tests: `src/` and `rust/bfe-video/tests/`. Serves
both games.

**`bfe-desktop`** owns the operating system services of the desktop app:
paths (`paths`), desktop settings (`settings`), finding installed games
(`discover`), running preparation (`prepare`, which starts the Python tools),
archive import and export (`archive`), signed self-updates (`update/`),
hosting a local server (`host`), Steam and Discord integration and Linux
desktop integration. It depends on `basis-transcode`, `bfe-family`,
`bfe-storage`, `bfe-transport`, `bfe-online` and `content`. It must not
depend on the simulation or the renderer. Tests: `src/` and
`rust/bfe-desktop/tests/` (`released_parity.rs` compares settings bytes with
the released build). Serves both games. See [desktop.md](desktop.md),
[desktop-updates.md](desktop-updates.md).

**`bfe-shell`** owns the front end's flow: the shell screens' models
(`screens/`), playlist and battle requests (`launch`), the loading timeline
(`loading.rs`; the 2005 loading presentation in `loading2.rs`), shell music and
sounds, screen transitions and the version line (`version`). It depends on
`bfe-battle-ui`, `bfe-interface`, `bfe-online`, `bfe-video`,
`bfe-content-native`, `bfe-render`, `bfe-text`, the three audio crates, `content`, `jsrt`
and `bfe-family`. Tests: `src/` and `rust/bfe-shell/tests/`. Serves both
games.

### Hosts

**`bfe-client`** is the game. It owns the window, OpenGL context, input and
audio device, the app's states (`app/`: startup, first run, shell, Instant
Action, online), the Slint bindings (`app/slint_*.rs`), the 60 Hz local world
thread for Instant Action (`local/`), the online session and its receiver and
replicas (`online/`), and the bridge from published state to the renderer.
Main entry points: `src/main.rs` (calls `bfe_client::app::run`) and the
`render-smoke` binary used by the renderer smoke check. It depends on every
library crate except `sim-gen`; its tests also link `bfe-server` and
`bfe-test-gate`. On Windows, `build.rs` uses `image` and `find-msvc-tools` to
embed the shortcut icon in `bfe-client.exe` with the Windows SDK.
Tests: `src/` and `rust/bfe-client/tests/` (including the
`world_digest` battle digest, the released-build golden tests
`family_golden.rs` and `released_discovery.rs`, and the allocation tests
`ui_zero_alloc.rs`, `menu_motion_alloc.rs`, `local_runtime.rs` and
`online.rs`). Serves both games. See [native-client.md](native-client.md).

**`bfe-server`** is `bfeserver`, the dedicated server. It owns the 60 Hz
authoritative world loop (`local_server`, `world_worker`), the UDP game port
and handshake admission (`udp_server`, `udp_peer`), per-player input limits
(`game_session`, `inbound`), the network contract check
(`network_contract`), configuration and playlists (`config`), the operator
store and admin endpoint (`operator`), server list registration
(`online_server`, `master_client`), LAN discovery and 2005 mission notices.
Main entry point: `src/main.rs` (binary `bfeserver`). It depends on `content`
and `sim` (under the names `bfe-content` and `bfe-sim`),
`bfe-content-admission`, `bfe-family`, `bfe-online`, `bfe-script`, `bfe-storage`
and `bfe-transport`. It must not depend on `bfe-client`, the window or the
audio crates. Tests: `src/` and `rust/bfe-server/tests/` (input corpus
captured from the released decoder, rotation golden, inbound limits, 2005
battles). Serves both games. See [native-server.md](native-server.md).

### Build tools and test helpers

**`xtask`** owns `cargo xtask`: it writes and checks every generated file
(simulation schema code, presentation, environment, transport and audio
layouts, shader tables). `cargo xtask check` fails when a checked-in
generated file differs from what its generator writes. It depends on
`sim-gen`. See [development.md](development.md), "Code generation and schema
checks".

**`bfe-test-alloc`** owns the counting global allocator that allocation tests
install (`Counting`, `Tracking`, `measure_thread`, `measure_all`). Only
`[dev-dependencies]` name it. Tests: `rust/bfe-test-alloc/tests/`.

**`bfe-test-gate`** owns a test-only gate that plays both games, handed to the
servers and clients a test starts. Only `[dev-dependencies]` name it, and
`build/ci/check-release-gate.sh` fails if a shipped crate depends on it or a
release binary contains its marker.

## Python tools (`tools/`)

The tools read the player's own game files and write the prepared data the
game loads. Nothing they read or write is committed
([invariants.md](invariants.md), "No game files").

- **Entry points.** `tools/prepare.py` runs every preparation step in order
  and records finished steps in `<content>/.prepare.json`; the desktop app
  runs it on first launch with its bundled Python. `tools/prepare_check.py`
  is the pre-flight check behind the app's confirm screen.
  `tools/prepare_server.py` prepares a dedicated server's games.
  `tools/extract.py` extracts one map, a side or the shared data.
- **2004 readers.** `tools/ucfb.py` reads the `.lvl` chunk trees; the
  `tools/zero_*.py` modules without a `2` read one kind of data each
  (`zero_odf.py` entity classes, `zero_weapons.py` weapons and ordnance,
  `zero_world.py`, `zero_terrain.py`, `zero_model.py`, `zero_sound.py`,
  `zero_lua.py` mission setup, and so on).
- **2005 readers.** `tools/extract_swbf2.py` and `tools/zero_swbf2.py` with
  the `zero_*2.py` modules (`zero_mission2.py`, `zero_hud2.py`,
  `zero_sound2.py`, `zero_vehicle2.py` and others). They are called when the
  client sets `BFE_FAMILY=swbf2`, and keep the 2004 pipeline separate.
  `tools/zero_family.py` holds the per-family profiles.
- **Shared rules.** `tools/portable_math.py` gives `sin`, `cos` and `atan2`
  that match on every platform, because prepared output is fingerprinted.
  `tools/content-version.json` holds the content generation numbers; raising
  one makes every client and server rebuild that part of its prepared data on
  its next start.
- **Audits and checks.** `audit-*.py`, `server-soak.py`,
  `platform-smoke-native.py` and `renderer-smoke-native.py` (the last two run
  in CI).

Tests live in `tests/test_*.py` at the repository root and run in CI through
`build/ci/python-tests.py`, without game files. The tools serve both games.

## Packaging and CI (`build/`)

- `build/native/`: packaging. `stage.py` assembles the application tree,
  `package-windows.py`, `package-linux.py` and `package-macos.py` build the
  installer, AppImage, Debian package and disk image, `server-archive.py` and
  `install-server.sh` the server archive, `update-payload.py` the update
  payload, `fetch-toolchain.py` the bundled Python and FFmpeg, and
  `host-runtime/` the dedicated server's updater and launcher.
- `build/ci/`: the scripts the workflows in `.github/workflows/` run:
  `check-generated.sh`, `linux.sh`, `linux-arm64.sh`, `windows.sh`,
  `macos.sh`, `check-release-gate.sh`, `python-tests.py` and the package smoke
  scripts.
- `build/publish-distribution.py`: publishes complete desktop releases and a
  signed APT repository. It never reads game content.

## Where do I change X

| To change | Look in | Notes |
| --- | --- | --- |
| A weapon value (damage, rate of fire, spread) | Values come from the player's own game files. How they are read: `tools/zero_weapons.py`, `tools/zero_odf.py` (2005: `tools/zero_swbf2.py` key tables); how they are loaded: `rust/content/src/odf.rs`, `rust/content/src/battle.rs`; how they are used: `rust/sim/src/combat/defs.rs`, `rust/sim/src/combat/weapons.rs` | Never write a game value into the code; fix how it is read or applied. See [weapon-targeting.md](weapon-targeting.md). |
| How a shot, blast or mine behaves | `rust/sim/src/combat/`, `rust/sim/src/ordnance/` | A changed 2004 result is a behaviour change ([invariants.md](invariants.md)). |
| A HUD element | 2004: `rust/bfe-render/src/hud.rs`, `rust/bfe-render/src/hud_model/`, `rust/sim/schema/hud.json`; 2005: `rust/bfe-render/src/hud_model2/`, prepared by `tools/zero_hud2.py`; the client side: `rust/bfe-client-core/src/online/hud*.rs` | See [hud.md](hud.md). |
| A menu screen | Look: `rust/bfe-ui/ui/screens/*.slint`; model and flow: `rust/bfe-shell/src/screens/`; binding: `rust/bfe-client/src/app/slint_*.rs`; Classic menus: `rust/bfe-interface/src/` | See [menus.md](menus.md). |
| A setting | Schema, page and when it applies: `rust/bfe-interface/src/options.rs`; defaults and presets: `rust/bfe-interface/src/settings.rs`; the player's file: `rust/bfe-client/src/app/settings.rs`; the desktop file: `rust/bfe-desktop/src/settings.rs` | Saved files must stay byte identical until the player changes something ([invariants.md](invariants.md)). |
| Touch controls in a battle | Fingers, layout and actions: `rust/bfe-client-core/src/input/touch.rs`; window events, menus and focus: `rust/bfe-client/src/app/touch.rs`; drawing: `rust/bfe-ui/ui/components/touch-controls.slint` | The buttons are the default pad layout's (`rust/bfe-client-core/src/input/controller.rs`). See [controllers.md](controllers.md#touch-screens). |
| The spawn screen, scoreboard or pause menu | `rust/bfe-battle-ui/src/spawn/`, `scoreboard/`, `pause/`; 2005 screens: `rust/bfe-battle-ui/src/battle2/` | See [spawn-screen.md](spawn-screen.md), [scoreboard.md](scoreboard.md). |
| A network message or record | Layouts: `rust/sim/schema/wire*.json`, `rust/sim/schema/transport-layout.json` (then `cargo xtask schema` / `cargo xtask transport-schema`); encoding: `rust/sim/src/wire/` (2005 records and revisions: `wire/revisions.rs`); server: `rust/bfe-server/src/world_worker.rs`; client: `rust/bfe-client-core/src/online/` | Wire rules: [invariants.md](invariants.md), [network-contract.md](network-contract.md), [network-two-games.md](network-two-games.md). |
| A mission script call (2005) | Host functions: `rust/sim/src/battle/script/host_api.rs`; events: `rust/sim/src/battle/script/events.rs`; the Lua runtime: `rust/bfe-script/src/` | See [scripts.md](scripts.md). 2004 mission setup is read at preparation by `tools/zero_lua.py`. |
| A game mode's rules or scoring | `rust/sim/src/battle/rules/` (2004 Conquest: `conquest.rs`; 2005 event-driven rules: `events.rs`), `rust/sim/src/battle/ctf.rs` | See [objectives.md](objectives.md). |
| A sound rule | Decisions: `rust/audio-control/src/` (2005: `src/swbf2/`); rendering and the master chain: `rust/audio/src/`; sound data preparation: `tools/zero_sound.py`, `tools/zero_sound2.py` | See [audio.md](audio.md). |
| A map's preparation step | Step list: `tools/prepare.py`; the readers: `tools/zero_*.py` (2005: `tools/extract_swbf2.py`, `tools/zero_*2.py`); generation numbers: `tools/content-version.json`; the app's side: `rust/bfe-desktop/src/prepare.rs` | Raise the content generation when the output changes, so installs rebuild by themselves. See [formats.md](formats.md). |
| Bot behaviour | `rust/sim/src/ai/` (`control/`, `combat/`, `nav/`, `goals/`, `vehicles/`) | Classic must stay the original; see [ai.md](ai.md), [ai-enhanced.md](ai-enhanced.md). |
| Soldier movement | `rust/sim/src/movement/soldier.rs` (2004), `rust/sim/src/movement/soldier/swbf2.rs` (2005) | Prediction replays these on the client. |
| Vehicle handling, flight or Space | `rust/sim/src/vehicles/`, `rust/sim/src/flight/`, `rust/sim/src/space/` | See [vehicles.md](vehicles.md). |
| Hero powers or lightsaber combat | `rust/sim/src/combat/powers/`, `rust/sim/src/combat/combo/`; their sounds: `rust/audio-control/src/swbf2/powers.rs`, `saber.rs` | See [powers.md](powers.md), [melee.md](melee.md). |
| A camera | Simulated view: `rust/sim/src/cameras.rs`; displayed camera: `rust/bfe-presentation/src/cameras/`; flight view: `rust/bfe-client-core/src/local/flight_view.rs` | |
| A shader or how something is drawn | `rust/bfe-render/shaders/` (then `cargo xtask shaders`), `rust/bfe-render/src/` | Drawing never changes a battle. See [rendering.md](rendering.md). |
| An effect (explosion, weather, smoke) | `rust/bfe-presentation/src/effects/`, `rust/bfe-environment/src/` | See [destruction-effects.md](destruction-effects.md), [environment-effects.md](environment-effects.md). |
| The loading screen | `rust/bfe-shell/src/loading.rs`, `rust/bfe-shell/src/loading2.rs` (2005) | Loading time is the same fixed length on every client. |
| The server browser or joining | `rust/bfe-online/src/browser/`, `rust/bfe-client/src/app/page_browser.rs` | See [server-browser.md](server-browser.md). |
| Dedicated server options or admin | `rust/bfe-server/src/config.rs`, `rust/bfe-server/src/operator.rs`, `rust/bfe-server/src/main.rs` | Existing `config.json` files must keep working without edits. See [native-server.md](native-server.md). |
| Finding games, preparing, updating the app | `rust/bfe-desktop/src/discover.rs`, `prepare.rs`, `update/` | See [desktop.md](desktop.md), [desktop-updates.md](desktop-updates.md). |
| A new field in the simulation store | `rust/sim/schema/*.json`; `sim`'s build script generates the code | See [sim-store.md](sim-store.md). |
| Packages or CI | `build/native/`, `build/ci/`, `.github/workflows/` | CI workflows run on GitHub-hosted runners only; the macOS check of this repository's own branches is a commit status ([desktop.md](desktop.md#continuous-integration)). |
