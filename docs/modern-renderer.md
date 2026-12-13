# Choosing a renderer

OpenGL is the default renderer and stays the choice of every profile until
the player picks another. The wgpu choices are **experimental** and opt-in:
they have been tested on far fewer graphics cards, drivers and maps than
OpenGL, and VR has been tried on an OpenXR simulator only. Their names in
the menu end in **(EXPERIMENTAL)**.

Open **Options → Video Options → Renderer**. The note under the setting
identifies the active renderer. Pick a different one, choose **Restart Game**
and confirm. Choosing **No** keeps the preference for your next launch.

In a match the selection only changes what starts next time. You can restart
from the front end after leaving the match. If you host a server, close it
before using the restart button. A launch that forces a renderer leaves
the button out so you can change the saved choice and quit normally.

| Choice | Where it runs | Presentation |
| --- | --- | --- |
| OPENGL | Windows, Linux, macOS | Default for new and existing profiles without a preference |
| WGPU VULKAN (EXPERIMENTAL) | Windows, Linux | Desktop on Vulkan |
| WGPU METAL (EXPERIMENTAL) | macOS | Desktop on Metal |
| WGPU VR (EXPERIMENTAL) | Windows, Linux | Tracked stereo on the OpenXR runtime's Vulkan device, with a desktop mirror |

All choices use the same prepared content, simulation, input, map rotation,
server, replay and save formats. A server can host OpenGL and wgpu players
in the same battle. The choice stays on the client.

## Recovery

For one launch set `BFE_RENDERER` to `opengl`, `wgpu` or `openxr`. For example,
`BFE_RENDERER=opengl ./bfe-client` gets back to the menus on Linux. Launching
with `--desktop-gl` takes priority over the environment. Either override leaves
the saved preference in place.

If an experimental renderer closes or stops before it has shown its first
couple of seconds of frames, the next launch opens on OpenGL so the menus
are always reachable. The saved choice stays, the Video page says which
renderer was unavailable, and the launch after that tries it again. Pick
**OPENGL** there to stop trying.

An unavailable headset falls back to desktop wgpu. A failure to open wgpu
falls back to OpenGL. A map that cannot be converted or uploaded can use
OpenGL for that battle. In a headset this is a flat view. The log gives the
reason. An individual missing effect does not switch the whole map.

The client can recreate a lost window surface. If the headset disconnects
while its GPU is healthy, play continues on the monitor. A reset of the
shared GPU device requires a restart. A new renderer preference is never
written automatically in response to a device failure.

## Image quality and frame time

Turn on **Game → Stats Line** to see the active graphics path and frame
rate. Use **Video → Render Scale** for the 3D scene and **Video → Upscaler**
for how it reaches the display. Menus and HUD text stay at the display or
eye resolution. For an initial comparison, turn dynamic resolution off and
try 100% and 65% on the same map. At 100%, the built-in temporal mode can
smooth subpixel edges without reducing the scene resolution. At lower
scales, detail and speed depend on the map and the selected device.

| Upscaler on wgpu | Availability | Behavior |
| --- | --- | --- |
| Off | All | Native at 100%, bilinear for a smaller scene |
| Spatial | All | Bounded cubic reconstruction from one frame |
| Temporal | All | Motion, depth and half-float history with disocclusion rejection |
| AMD FSR 3.1 | Compatible Metal and Vulkan devices, including OpenXR | FSR 3.1.4 and optional RCAS sharpening through the [WGSL port](../rust/bfe-fsr/README.md), with Native AA at 100% |
| Apple MetalFX | Supported Macs | Temporal reconstruction on the same Metal device, textures and queue |
| Intel XeSS | Windows x64 with a compatible Vulkan device and runtime | Super Resolution and Native AA. Follow the [application-local runtime instructions](../rust/bfe-xess/README.md) |
| NVIDIA DLSS | Supported desktop Vulkan GPU and [optional SDK build](#optional-nvidia-dlss-build) | Super Resolution and DLAA |

These modes reconstruct images. They do not add frames or replace textures.
Only available device implementations appear in the menu. An unavailable
saved choice uses Temporal and stays in the profile. Device presets can
round the requested input size. The stats line and the `graphics: upscaler=`
log show the applied mode and size. An unsupported configuration can be
tried again after an option or size change. A dispatch failure retires that
implementation for the current device. Above 100% the client downsamples
the larger scene.

Temporal reconstruction can leave trails behind moving sparks, rain or
translucent shields. The renderer compares the scene before and after
blended effects, separately for each eye. A reactive mask tells the
upscaler where to favor the current frame. The built-in Temporal mode and
FSR use it directly. MetalFX and XeSS use it when the runtime supports it.
The optional DLSS build passes the mask as a current-frame color bias.
Single-frame modes skip the comparison. The comparison happens before
bloom, color grading and HUD composition.

Dynamic resolution adjusts scene size to a target frame rate. The renderer
uses GPU timestamps where available and queue-completion measurements
otherwise. A lower scene resolution can cost more when reconstruction or
CPU work dominates the frame. Compare actual frame times on the intended
hardware. OpenGL can be faster even on a Mac.

For single-frame modes, the renderer picks the largest supported MSAA
sample count up to the request across the scene's color, motion and depth
formats. FXAA covers non-temporal output. Temporal reconstruction and
supersampling use a single-sample scene. The adapter can retain compressed
BC textures and their authored mip levels. When that is unavailable the
renderer uses RGBA and filtered mipmaps.

**Video → Ambient Occlusion** adds soft contact shadows to nearby surfaces
on wgpu. **Map Default** follows an active mod's SSAO settings and leaves
stock maps unchanged. **Low** and **High** also work on stock maps. High
samples more of the surrounding scene and smooths the result twice. Try Low
if frame time matters more, or Off to disable the effect even in mods.
Each eye uses its own depth image. Objects outside the view and surfaces
hidden by closer objects cannot contribute. You can change this option
during a battle.

## VR

Start the headset's OpenXR runtime before starting the game. It must support
`XR_KHR_vulkan_enable2` and use a Vulkan device that can also present to the
desktop. Linux needs the OpenXR loader (`libopenxr_loader.so.1`). Windows
links the loader at build time and needs CMake.

This is seated VR with mouse, keyboard or gamepad controls. Head movement
changes the view. Aim and movement still use the normal game controls.
There are no motion-controller bindings. Each eye uses the runtime's pose,
lens angles and recommended resolution. The first valid pose establishes the
local tracking origin. Recentering and session restarts reset the origin
and both temporal histories. The runtime paces active stereo frames even
when the desktop mirror is hidden.

**Video → VR HUD Size** adjusts both games' displays live from 80% to 120%
in steps of five percentage points. Smaller sizes bring the panels inward.
At the default 100%, scores sit above the action, messages at the upper
left, radar or systems at the upper right, health at the lower left and
equipment at the lower right. Messages wrap on a fading panel so names
remain legible over snow and bright skies. In the headset, stronger
team colors and gauge fills keep the scores and health visible against
dark scenery. Prompts appear below the action. The layout fits the area
that both eyes can see, including asymmetric and angled lenses. Reticles, names, flags
and lock markers project separately in each eye. Resizing the HUD leaves
the aim point alone. The 2004 radar keeps pins and capture flashes. Open
the full map (M by default) to read command-post names at their locations.
Menus and loading screens use a head-relative panel.

In first person on foot, looking down can reveal the animated torso and
legs. The two eyes share the same pose. Turning your head moves the view
independently of the shoulders. The arms follow the game's animation.
This uses compatible humanoid models with the expected joints. Models
without that rig keep their original first-person pieces. Vehicle views
use the available game assets, which can omit the cockpit interior.

Each eye gets its own render targets and reconstruction history. FSR is the
optional device upscaler on OpenXR. Both eyes use the built-in temporal path
if one side rejects the device configuration. The mirror and screenshots
sample the left eye through a centered view with square pixels. Narrow
lenses or unusually shaped windows can leave black margins to keep the
instruments in view.

A simulator can check the projections and layer order. Use a physical
headset to judge comfort, motion latency and actual display cadence.

## Rendering paths

wgpu draws the world with its own indexed meshes, buffers, WGSL shaders,
depth, motion, lighting and presentation surface. Both paths read the same
published actor poses, map effects and weather. This includes cloth, moving
buildings, distant ships, tow cables, shields, saber cores and halos, ship
exhaust, lightning, heat and refraction. The two games keep their own
material, lighting, sky, bloom and grading choices.

If you prepared Battlefront II with an earlier build, run preparation
again to recover ship contrails and the smoke and flames on damaged
generators. Both renderers use the updated effects. The importer
checks the joint names recorded by the mission against the model. Exact
names take precedence. An unresolved attachment stays unbound instead of
appearing at the object's center.

The terrain shader blends neighboring world-space texture patches in
Enhanced. Classic keeps the original repeat pattern. The distant scene
fades into the near scene using the camera's view-distance setting.
Both eyes share stabilized shadow cascades. Foliage placement, opaque
batching, shadow bias, filtering and transparency can still cause local
differences from OpenGL.

Flat water supports quality-dependent planar reflections, screen-space
reflections, refraction, wakes, shoreline foam and underwater effects.
Oceans use displaced waves and sky probes. Screen-space reflections can
lose objects outside the view. Bloom keeps bright values in a floating-point
target. The 2005 post chain also supports authored exposure, grading,
soft focus and sharpening.

Slint, movie backdrops, previews, loading art and normal battle HUD draws
use the wgpu device. The log reports `wgpu Slint pages` and
`wgpu battle HUD native` when those paths are active. A hidden OpenGL
drawable is still required for shared resource preparation and compatibility
draws. A missing HUD image or mask can use the interface canvas for that
frame. Stereo recovery replays the per-eye geometry where possible, with
a single coherent panel as the last fallback. Some resources remain
resident in both graphics APIs.

## Optional NVIDIA DLSS build

The normal build uses no NVIDIA SDK. For local development on x86-64
Windows or Linux, follow the [dlss_wgpu setup guide](https://docs.rs/crate/dlss_wgpu/6.0.1)
and [NVIDIA SDK release instructions](https://github.com/NVIDIA/DLSS/releases).
Install the Vulkan SDK, Clang with libclang and the DLSS Super Resolution
SDK. Set `VULKAN_SDK` and `DLSS_SDK` to their absolute installation
directories. Set `LIBCLANG_PATH` if bindgen cannot locate libclang.
From the repository root run

```sh
cargo build --manifest-path rust/Cargo.toml --locked -p bfe-client --bin bfe-client --features dlss
```

Follow the setup guide for the matching NGX runtime library alongside the
executable. Keep SDK files and runtime binaries out of the repository.
This build option has no effect on the standard release packages.

Select desktop wgpu, restart and open **Video → Upscaler**. **NVIDIA DLSS**
appears only when the Vulkan device and NGX report support. Native resolution
selects DLAA. A lower render scale selects the nearest Super Resolution
preset. Above the window resolution the client downsamples instead.
If support disappears, a saved DLSS preference falls back to temporal
reconstruction on desktop. Frame generation and ray reconstruction are
outside this integration.

## Testing a build

The platform smoke and the multiplayer check each use a private Mesa
shader cache to isolate software rendering runs at different vector widths.
The platform smoke uses a temporary player profile, a synthetic room
and an empty movie archive. This keeps the menu from looking for installed
movies while the test runs.
It checks the selected backend, nonblank frames, input and the profile's
original bytes and modification time. On Linux it uses Xvfb when no display
is set. Install Mesa's software GL and Vulkan drivers. From the repository
root run

```sh
cargo build --manifest-path rust/Cargo.toml --locked -p bfe-client --bin bfe-client
python3 tools/platform-smoke-native.py --client-bin rust/target/debug/bfe-client --renderer opengl --output-dir smoke-gl
python3 tools/platform-smoke-native.py --client-bin rust/target/debug/bfe-client --renderer wgpu --output-dir smoke-wgpu
```

Use `--renderer openxr` with a compatible OpenXR simulator or headset.
For a hardware check, verify movement and independent eye views in battle,
return to the menu and disconnect the headset. On an RTX system check the
upscaler after a resize, a camera cut and a return to the same map.
See the [OpenGL smoke guide](renderer-smoke.md) for shader and map checks.

### Checking Vulkan shader layouts

The [SPIR-V writer adapter](../rust/wgpu-spirv/src/layout.rs) works around
Naga 30 emitting explicit memory offsets and strides for shader-local types
(`VUID-StandaloneSpirv-None-10684`). It keeps layouts reachable from GPU
buffers. Index a buffer's array in place when its element type also appears
in a function. Copying a whole aggregate into a local variable can make the
same type require incompatible layouts.

Run the `graphics::spirv_tests` tests on Linux. To check the actual pipeline
modules as well, set `MESA_SPIRV_DUMP_PATH` to a new empty directory when
running the graphics tests on Mesa Vulkan. Use a current Vulkan SDK to
validate the resulting `.spirv` files with
`spirv-val --target-env vulkan1.3 --relax-block-layout`. Recheck both the
shader fixtures and the full GPU suite before removing the adapter on a
wgpu upgrade.

### Testing multiplayer

Build the client and server from the same revision. Set `CLIENT` and
`SERVER` to the executables and `CONTENT` to the prepared library root.
The [join smoke test](../tools/renderer-join-smoke.py) starts a local server
and two clients with separate temporary profiles. It checks that OpenGL
and wgpu players join the same battle, agree on content and see each
other alive at common server ticks on 2004 Bespin and 2005 Kamino.

```sh
python3 tools/renderer-join-smoke.py --client-bin "$CLIENT" --server-bin "$SERVER" --content-dir "$CONTENT"
```

Append `--openxr` to play the wgpu side in a headset or simulator. This
requires a Vulkan OpenXR runtime, native battle HUD and successful
submission of both projection views. Falling back to the desktop fails
the test. The OpenGL player still joins the same server on the monitor.

On Linux, append `--xvfb --move-players` to check that movement from each
client reaches the other. This requires Xvfb and xdotool. The tool sends
input only to windows on its private display. For a single map, append
`--mission swbf2/hot1:gcw:con`. Test rotation and reconnect separately.

### Checking a battle frame

Use a prepared game library with Hero Assault installed. Set `CONTENT` to
the library root, and `CLIENT` to the executable. On Linux, the following
captures the same simulation tick and camera on both renderers.

```sh
for renderer in opengl wgpu
do
    output="captures/$renderer"
    mkdir -p "$output"
    BFE_RENDERER="$renderer" \
    BFE_BENCH="fixed_battle=swbf2/tat2:gcw:eli&tick=100&subject=maul&strictSubject=1&view=$output/camera.json&look=enhanced&bloom=1&upscaler=off&effects=1&audit=1&captureOnly=1" \
    "$CLIENT" --no-audio --skip-update-check --width 1280 --height 720 \
        --content-dir "$CONTENT" --shots-dir "$output"
done
```

Each run writes `world.png`, the view matrices and `audit.json`. Check that
the two camera files match and the log names the expected actor and
renderer. `strictSubject=1` fails if the requested subject is unavailable.
The wgpu path logs `renderer=modern`. An explicit wgpu request fails the
capture if the backend or map falls back to OpenGL. Normal play keeps its
automatic fallback.

The effects check injects a blast and a tracer in front of the camera.
Remove `&effects=1` to get a control frame. For a lightsaber view, use
`tick=146&subject=vader` without the injected effects. For the space hangar,
use `fixed_battle=swbf2/spa6:cw:ass&tick=120&subject=vehicle` and check
the chosen subject in the log. At a narrow field of view the tracer may
have already crossed the frame, leaving only its starting flash. For a
wide view of the Mos Eisley test, append
`&eye=97.38970611123825,2.035159685664135,-35.12982375829709,147.789,-12.868,118`
to the example above.
`captureOnly=1` exits after the first image, skipping the subsequent timing
or effect validation runs. A successful capture confirms which renderer
drew the frame. Check the pixels separately for missing effects.

To see which layers actually contributed pixels on wgpu, replace `audit=1`
with, for example, `audit=shields,heat,sprites`. Keep the upscaler off.
The capture draws the same frame once without each named layer, then
repeats the original. The report counts changed pixels and saves the
frames that differ. Check the repeat for noise before attributing a small
difference to any layer. A layer may submit geometry and still be off
screen or hidden behind another object.
