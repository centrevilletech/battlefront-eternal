# Renderer smoke check

## Native software-OpenGL renderer smoke (`tools/renderer-smoke-native.py`)

`python3 tools/renderer-smoke-native.py` compiles the whole native shader catalog
on Linux over Mesa software OpenGL (`LIBGL_ALWAYS_SOFTWARE=1`,
`GALLIUM_DRIVER=llvmpipe`) without prepared game files. The
`renderer-smoke-native` job in `.github/workflows/ci.yml` runs it on
`ubuntu-24.04` and uploads `renderer-smoke-native.png` and
`renderer-smoke-native.jsonl`.

It cross-checks all 1,948 programs in `rust/bfe-render/shaders/*/manifest.json`
across six families (1,169 world, 554 actors, 167 effects, 15 interface,
19 post-HUD and 24 utility programs), then runs `render-smoke` over surfaceless EGL
software OpenGL. `render-smoke` compiles and links every variant uncached through
`bfe-render`'s own program builder and draws one representative scene per family
into an offscreen framebuffer, checking for non-clear pixels, at least two
colors, zero GL errors and zero renderer faults. The six draws form the contact
sheet PNG.

The release client itself is checked on software OpenGL by
`tools/platform-smoke-native.py` (startup, menu and the synthetic room).

macOS has no EGL of its own, so there `render-smoke` makes an offscreen
context of the system's OpenGL (the 4.1 core profile the game's window gets)
and the check runs on the Mac's GPU, from a logged-in desktop session:

```bash
cargo build --manifest-path rust/Cargo.toml --release --locked -p bfe-client --bin render-smoke
python3 tools/renderer-smoke-native.py --hardware-gl --backend apple-opengl \
  --render-smoke-bin rust/target/release/render-smoke
```

## Shader catalog and pass coverage

At startup the renderer smoke check reads every
`rust/bfe-render/shaders/*/manifest.json` and registers every declared shader
variant through `bfe-render` before drawing the synthetic fixtures. The check
compares the family counts and shader keys with the native catalog and verifies
the expected counts for each subfamily. Reports include each variant's compile/link result,
shader/link call counts, cache status and elapsed milliseconds, plus compile
milliseconds per family. Rejected variants are reported by key.

A successful run requires:

- Every manifest variant compiles and links. Every declared post/HUD program
  also draws; all other programs instantiated by the fixture link. Every observed
  draw and frame is free of OpenGL errors, and `bfe-render` reports no errors.
- All 15 Rust pass counters report actual draws: world, instances, far,
  terrain, transparent, effects, foliage, view, post, HUD, water, shadow,
  motion, canopies and screen. Both FXAA variants and bilinear, spatial and
  temporal post passes execute. A repeated temporal sequence is pixel-exact.
- The generated scene is visible, repeated Rust frames are stable, and the
  unlit HUD texture matches its known generated RGB colour. The motion target
  contains nonzero velocity and is stable across repeated Rust draws.
- Forced context loss and restoration rebuild the Rust resources and reproduce
  the generated frame.
- Terrain has two separated visible index runs, an unpainted layer between
  painted layers, and a deliberately prebound comparison texture on the
  unpainted layer's unit. Rust must replace it with its empty color texture
  to avoid rejecting the whole draw.
- A four-sample phase draws alpha-tested cutouts with alpha to coverage enabled.
  Terrain receivers must change pixels when shadow strength changes, both before
  and during that multisampled phase.

- No unit body draws black under a white light. Each game gives a unit its
  light its own way: the 2004 game through the map's one ambient colour, the
  2005 game also through its shade regions, and a 2005 map may leave its own
  ambient at nothing (Coruscant). `render-smoke` draws a white skinned body
  with the program a battle of each game draws its unit registry with, under
  that game's plain white light and under no light, and reports the stage
  `unit-light`: the body is white in the lit frame and black in the unlit one.
  The 2004 game's program under the 2005 game's light stays black: that was the
  mistake that drew the 2005 game's droidekas black, and the stage keeps it on
  record.
- A body that moved leaves its motion in the velocity image. `render-smoke`
  moves a rigid and a skinned body and reports the stage `body-motion`: the
  motion is there where the scene's depth shows the body, and absent where it
  shows something nearer. Without it the temporal upscaler takes a moving body
  for a part of the standing world.

### The unit parade on a real game library

A unit that is silently black stops nothing, so nothing else looks for it. With
a prepared game library the smoke also walks its battles:

```bash
python3 tools/renderer-smoke-native.py --hardware-gl --units-only \
  --unit-library <prepared library> --client-bin rust/target/release/bfe-client
```

For every battle of the library (each 2004 map once for each war it has, every
Battlefront II mission the library plays; `--unit-battles` names a few) the
client opens the battle without a player, steps it to `--unit-tick` (900), and
puts one living unit of every class in the field (soldiers, heroes, walkers,
creatures, vehicles) in the middle of the frame, from up to six sides, at
the heights a body of its kind may be at and on up to four units of the class
(one may stand in a bush). Each is drawn twice: under its game's
plain white light and under no light. The share of its window that is brighter
under the white light is what the game's light reaches. A class that answers on
less than a fifth is drawn by a program that reads none of its game's light, or
without its texture: the run fails, names the class and keeps its white frame
beside the report (`unit-parade/`). The report lists the classes seen in each
game. CI has no game files, so this part runs where a library is; it needs a
display, and `--unit-jobs` walks several battles at a time.

The catalog check covers every declared Rust-owned source variant, including
families added later. Generated draws exercise a smaller set of material and
phase contracts; they do not enumerate every loaded scene, combination of
effects, texture format or rendering configuration.

## Why Windows native GL stays device-independent in CI

On `windows-latest`, the `windows` job in `.github/workflows/ci.yml`
builds `bfe-client`, `bfeserver`, `bfe-online`, and `bfe-desktop`, runs all
device-independent unit and integration tests across `x86_64-pc-windows-msvc`,
and checks CLI startup, while leaving live OpenGL context creation to the Linux
`renderer-smoke-native` job:

- **`static-frame` uses `EGL_EXT_device_enumeration`:** Headless EGL calls
  `glutin::api::egl::device::Device::query_devices()` followed by
  `Display::from_device(&device, None)` to create a surfaceless EGL context
  without an OS window. That extension is provided by Mesa (`llvmpipe`) and
  Linux GPU drivers, not by the headless Windows Server runner image.
- **Windowed `bfe-client` uses `glutin-winit`:** Creating a WGL/EGL window on
  `windows-latest` requires a hardware/WARP display adapter with OpenGL ES 3.0 /
  WGL context creation, whereas `ubuntu-24.04` provides `xvfb-run` +
  `libegl1-mesa-dev` + `libgl1-mesa-dri` (`llvmpipe`) deterministically.
- **What would be needed to enable live GL on Windows CI:** Bundling ANGLE's
  `libEGL.dll` + `libGLESv2.dll` (backed by D3D11 WARP, `D3D_DRIVER_TYPE_WARP`)
  alongside the test runner and setting the window creation preference in
  the client's window setup to `PreferEgl` with ANGLE's
  surfaceless/offscreen pbuffer extension on Windows.
