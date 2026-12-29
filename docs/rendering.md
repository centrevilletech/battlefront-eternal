# Rendering audit and controls

The original gamma-space lighting, texture palette, baked lighting, near/far
scene dissolve, map blur, and HUD ordering are preserved. Bloom, FXAA, and soft
particle intersections are optional additions.

`rust/bfe-render` owns all battle and interface drawing on the OpenGL / GLES 3.0
context. Its catalogs provide world, actor, effects, post/HUD and interface
shader sources; its native resource families own geometry, material, sampler and
target recipes. Module or shader-link failure stops the battle with the GPU name
and error. Context loss suspends drawing; restoration rebuilds Rust's GPU
resources and resumes the same battle. Tow cables and flight/navigation helpers
also draw through `bfe-render`, preserving line strips, segments, loops, vertex
colours and dynamic buffer updates.

## Brightness and contrast

In **Options → Video Options**, adjust **Brightness** to lighten or darken
the game world and **Contrast** to change the separation between dark and
light areas. Both sliders work during play in either game. They range from
50% to 150% in steps of 1%. Return both to 100% for the original picture.
The HUD and menus keep their own colors. Changing the performance preset
preserves these adjustments.

## Texture and target ownership

`rust/bfe-assets` and `rust/bfe-render` decode PNG rows, lossless WebP HUD
atlases, and KTX2 textures. Completed images awaiting paced upload have a
bounded queue. A declared asset failure stops loading with the GPU name and
cause, rather than choosing another image format. It keeps the original
gamma-space values, authored compressed mip chain and premultiplied-alpha flag.
Format selection preserves the capability order, including BC1/BC3 instead of
BC7 on drivers that unpack BC7 into RGBA storage.

The Rust resource bank creates and uploads textures, applies filtering, wrap,
flip, anisotropy and depth comparison, and owns framebuffer/renderbuffer storage.
It binds far/near, shadow, post, temporal, particle-depth, mirror and probe targets,
resolves MSAA and performs color/depth copies. Battle actor, effect, world
and interface resources use native descriptors.

Sampler clones share source storage while their settings agree. A changed sampler
can split without moving its logical draw id. PNG sources retain encoded bytes
rather than a second full RGBA copy; compressed sources retain one block chain.
Dynamic arrays use subimage updates. Restore reacquires context extensions, rebuilds
source images and attachments, then replays draw registrations using stable ids.

## Findings and fixes

| Area | Finding | Change |
| --- | --- | --- |
| Detached shadows | A normalized bias of -0.0004 across a 2999-unit depth range displaced the depth comparison by about 1.2 world units. | Bias now represents 0.015 world units; normal bias is zero. Front-facing caster surfaces restore contact. |
| Animated self-shadow smudges | A constant normal offset did not correct depth across filter taps on sloping character faces. | Each PCF tap compares against the receiver triangle's depth plane. A deterministic 4×4 tent footprint avoids temporal noise; derivatives are evaluated outside cascade-selection branches. |
| Animated normal maps | Normal-map tangent/binormal directions stayed in the bind pose. Normal transformation also mishandled nonuniform object scale. | Skin the tangent frame with the bones, and use the inverse-transpose normal transform. |
| Moving shadow edges | FOV easing repeatedly changed cascade extents and texel size. Nearby characters shared the initial cascade with substantial distant ground. Cascade selection had a hard boundary. | A conservative shadow FOV stays fixed through normal camera easing; texel snapping is retained. Splits favor nearby detail, and adjacent cascades overlap/blend over 10% of the preceding interval. |
| Held unit shadows | OpenGL drew moving units into the farthest cascade every other frame and, below 30 FPS, into every cascade but the nearest only each second or fourth frame. Between those frames a shadow stayed where its unit had been. | Every cascade takes the moving units each frame, as in the modern renderer. |
| First-person shadows | Casters were tested against the view camera's layers rather than the shadow camera's layers. | The shadow pass receives a camera copy with the hidden-body layer enabled. The normal view remains unchanged. |
| Fence/foliage shadows | Custom material uniforms did not expose the alpha mask to the depth pass. | Material `map` and `alphaTest` properties now match the visual cutout. |
| Shadow quality changes | Replacing cascades without releasing shadow render targets leaked GPU memory. | Dispose each light's shadow maps before replacing cascades. |
| Antialiasing | MSAA worked on geometry but binary alpha discard left jagged texture silhouettes. Requested sample counts could collapse to identical hardware settings. | Derivative-smoothed alpha-to-coverage for opaque cutouts, actual format-supported sample counts, explicit fallback labels, and FXAA after every enabled AA mode to catch shader/specular edges. FXAA-only remains the inexpensive option. |
| Texture filtering | Anisotropy was already wired to loaded textures. The difference is strongest at grazing angles and can be obscured by the original blur. | Verified real pixel differences with a mipmapped oblique texture; clamp the effective setting and label the base mode as trilinear. |
| Bloom | Soft focus only mixed a reduced-size frame back into the image. It did not bloom highlights. | Separate soft-threshold extraction and separable blur at quarter width/height, combined without changing exposure or color space. |
| Particle/wall cuts | Depth testing sliced flat sprites sharply at opaque surfaces. Double-sided batches also drew twice. | Snapshot opaque depth once before particles and fade billboards/streaks as they approach it. Keep depth testing and flat decals intact. Each instance draws once. |
| Particle smoke and blaster bolts | The first use of a Classic material decided which effect covered the other. Enhanced bolts always drew after particle smoke. | Both renderers compare Classic, Enhanced and sniper bolt heads with CPU and analytic smoke sprites along the view axis. Each streak uses its head for the whole length. The Classic glow and core stay together. Separate Enhanced destruction smoke, jetpack smoke, rolling dust and sniper vapour retain their own layers. |
| 2005 effect models | Every model particle took a random orientation at birth and glowed additive through both faces, so the shield generator's glass tank tumbled and washed out to a milky white. | A 2005 model particle stands as its effect is turned (plus its start rotation and spin about its up axis), and one whose material blends by alpha lays its texture over the scene by that alpha. Lightning balls and other additive models keep the glow; 2004 effect models keep the random turn and the additive glow. |
| 2005 particle colour keys | A particle spawned in hue, saturation and value turned to red, green and blue at birth, and its colour keys then moved red, green and blue: a grey smoke whose value key brightens it turned blue, a darkening one yellow or salmon, and landmine dirt violet. | In a 2005 battle such a particle keeps hue, saturation and value until it is drawn, its keys move those three, and those emitters are presented on the CPU (the analytic track moves red, green and blue). 2004 effects are unchanged. |
| Frame overhead | Unused depth resolves, two-triangle fullscreen passes, and unconditional far-scene texture reads. | Disable unused resolves, use fullscreen triangles, and sample the far image only within the dissolve. Reject hidden far fragments before texture reads. |
| Shadow submission | Merged material buckets spanned the whole map, so nearly every cascade submitted entire buckets. | Cull triangle groups in 48-unit spatial cells, compacting visible indices into one persistent buffer with a range per cascade. Share vertex buffers and retain one draw per material/cascade. |
| Small point lights | Per-vertex lighting could miss a light pool entirely when no triangle vertex fell inside it. The separate first-person scene also lacked point lights. | Evaluate dynamic-object point lights per fragment and mirror scene-level point lights into the view scene. |
| Outdoor lamps | Extracts contain emissive fixture geometry but no corresponding placed light records. | Optional reconstructed lights illuminate nearby dynamic objects; up to four candidates per object, with cached collision-BVH visibility rays. |

The initial cascade at the tested 640×400 viewport used approximately 1.52 cm
texels on Naboo and 1.40 cm on Bespin at High. Resolution depends on aspect ratio,
shadow preset, and view distance. This remains a shadow-map renderer: it cannot
guarantee perfectly continuous subpixel motion at every distance or setting.

## Cost and controls

- Bloom adds three quarter-width/quarter-height draws; disabling it skips all
  three. Its final combination shares the existing output pass.
- Soft particles add one full-resolution depth blit when a particle batch is
  drawn, with no extra geometry pass. They need a depth snapshot target. The
  blit is skipped when disabled or no particle batch is drawn.
- Heat haze (the Enhanced engine exhaust of Battlefront II craft) is a
  screen-space refraction. Its particles carry no colour: they are drawn into
  a half-size half-float field of their own, each adding how far the scene
  behind it bends, read from ripples placed in the world so they do not swim
  with the camera, and each testing the opaque scene's depth itself. The scene
  drawn so far is then copied once (the same sorted copy the 2005 game's blur
  particles use) and one quad, covering only the screen rectangle the
  particles reach, lays it back with every pixel taken from a little way off.
  Nothing in front of the hot air bends or is drawn into it, a particle fades
  out as it shrinks on screen, and the HUD is drawn afterwards. It needs the
  depth snapshot whatever the soft particle setting, and half-float colour
  targets: on OpenGL ES 3.0 and 3.1 without them, or once a driver refuses one
  of its images, the haze is left out for the battle. A frame
  with no haze particle in view runs none of it.
- Particle batches draw both faces in one pass. Smoke, fire and decals
  always retain their material and instance order. Each view uses a 32 by
  32 grid to find possible overlaps, then tests each camera-facing puff
  as a disc against the projected streak. This approximates the texture's
  coverage. Velocity-stretched smoke keeps conservative bounds. A Classic
  bolt moves only as far as needed to clear farther smoke and stay under
  the first closer puff. If a farther puff follows that closer one, both
  cover the bolt. The CPU cannot tell whether a wall hides a bolt.
  OpenGL packs just the bolt materials per view. WebGPU keeps the original
  upload and adds contiguous ranges for scattered bolt strips in the main
  view. Other eyes and mirrors can use either range.
- All enabled AA modes finish with one FXAA fullscreen pass; the 2x/4x/8x
  modes also multisample geometry. FXAA-only uses no MSAA buffers. Supported
  sample counts vary by GPU; diagnostics reports both samples and `postAA`.
- Ultra shadows use four 4096² maps. High uses four 2048² maps. Stable cascades
  and closer splits improve quality without increasing those allocations.
- Receiver-plane filtering uses 16 depth comparisons per active cascade, and
  two cascades only in their overlap. This trades fragment work for cleaner
  self-shadows. Spatial index culling reduces vertex submission separately;
  neither change is a guarantee of higher FPS on every GPU.
- Spatial culling allocates four index ranges per large caster bucket plus
  compact CPU cell indices. Vertex attributes remain shared. This exchanges
  index memory for fewer submitted triangles and avoids adding per-cell draws.
- Lamp lighting uses four local-light slots per dynamic draw, not hundreds of
  global point lights. Candidate visibility refreshes at most every 0.1 seconds
  unless an object moves over 0.5 units. Toggle **Lamp light on characters** to compare it.
- The map's original soft focus remains a separate checkbox. Disable it when
  comparing filtering or edge sharpness at a fixed camera position.

Lamp reconstruction is an enhancement, not recovered original light authoring:
source color comes from explicit emissive lamp surfaces, with a modest fixed
radius/intensity. Occlusion is sampled at each object's center, so this does
not provide per-pixel point-light shadows and can switch at a doorway. Dynamic
characters and props receive these lights; baked architecture retains its
original lighting. The renderer remains rasterized; BVH visibility rays are not
hardware ray tracing.

Frozen 640×400 map views at High shadows, with all other state held constant:

| Map | Shadow triangles, original buckets | Spatial culling | Shadow draws | Changed pixels |
| --- | ---: | ---: | ---: | ---: |
| Naboo | 380,760 | 198,748 (48% fewer) | 441 in both | 0 |
| Bespin | 384,880 | 180,751 (53% fewer) | 339 in both | 0 |

These are same-scene submission comparisons, not end-to-end FPS gains. More
complex scenes, camera positions, GPUs, and shadow presets change the benefit.

## Enhanced water and command-post glow

A 2005 map's water (Dagobah, Felucia, Kashyyyk, Naboo and Yavin 4 have some) is the
same surface as the 2004 game's: its grid, cells and shore patches read from the
prepared map, with their counts and indices as whole numbers.

Water quality is independent of the other graphics settings:

- **Low (original)** retains the 512×256 far-scene reflection and flipbook water.
- **High** (default) reflects the full near scene, including architecture and
  characters, at half the drawing-buffer width/height, capped at 1024 on the
  longer side. Cross-flowing world-space normals and directional waves reduce
  repetition; Fresnel reflection and derivative-filtered sun highlights improve
  the surface at grazing angles without changing swimming or collision heights.
  Opaque color/depth supply shallow refraction, depth-dependent absorption,
  small caustic highlights, and a soft shoreline edge.
- **Ultra** uses the same shading at full drawing-buffer reflection resolution,
  capped at 2048 on the longer side.

Detailed reflections draw the near scene again. Existing shadow maps are reused;
water itself and wake rings are hidden during that pass to avoid feedback.
The reflected surface is disabled below and within 3 cm of the water plane; the
underwater view transmits the scene above it instead of projecting a stale mirror.
Surface triangles preserve projected coverage across the near plane and write
their original depth per fragment, clamped only at the near boundary, so close
water does not expose a rectangular dry riverbed. Refraction uses original view
depth. High/Ultra underwater views use depth-dependent color absorption and
scattering, with a light moving distortion, rather than the original dark screen
tint. The late scene pass captures current color/depth even when the surface is
out of view and runs before final antialiasing. Low retains the original tint.
Reflection targets follow render-scale/viewport changes and the additional far
reflection and surface color/depth targets are released when returning to Low.
High/Ultra also add one full-resolution color/depth blit before the water draw,
reusing that image for refraction without another geometry pass. These are planar
reflections and screen-space refraction, not ray tracing.

Command posts carry a soft, depth-tested additive halo around their colored
beam. This explicit emission halo remains visible for saturated red/green team
colors, which the generic LDR bright-pass often missed. The **Bloom and hologram
glow** checkbox controls it, and beam/flare/halo all follow capture fade and
flicker. The halo adds one sprite draw per visible post and cannot shine through
opaque walls. It uses a shared procedural texture rather than a new asset.

A 2005 battle draws the same holograms (beam, halo, symbol and light, the same
code) from the 2005 data: the post class's hologram class gives the look and the
owner colours, the post model's `hp_hologram` mount places it, and the symbol is
the post class's `HoloImageGeometry` model for the slot of the owning team's
mission name. Hero Assault's teams (`hero`, `villain`) have no symbol slot in the
post class, so its posts show the beam, halo and light alone; Space Assault's
(`rep`, `cis`) show the class-change symbol. The 2005 data has no flare texture,
so no flare is drawn.

Held weapons register as shadow casters when their meshes are created,
before luminous muzzle flashes are attached. They receive world shadows too.
The world weapon follows the hand bones and continues casting when hidden in
first person. Graphics shadow toggles retain this registration.

Banner materials use pinned-top GPU wind deformation with a subdivided mesh,
adjusted normals, expanded culling bounds, and the same motion in shadow depth.
This is restricted to explicit banner/cloth material names; it doesn't move
architecture or collision geometry.

HUD raster upscaling and runtime atlas caching are documented in
[hud-vectors.md](hud-vectors.md).

High and Ultra water also add small animated foam patches and intermittent
droplets where solid map triangles meet the water plane. Shore discovery is
cached in nearby tiles and bounded to two new tiles per frame, with at most
192 patches on High or 384 on Ultra. Low disables these draws. The effects
follow water motion and are hidden during its reflection pass.

## Battle loading across both games

A scenery preview skips the battle HUD, player admission and combat effects.
To check the transition from a 2004 battle to a 2005 battle, run the native
client with prepared content for both games. This example uses the end
screen to advance through six rounds in one process. The last two rounds
use different versions of Geonosis.

```sh
BFE_RENDERER=opengl BFE_DEV_DRIVER_WITHOUT=multi-draw,shared-context \
BFE_BENCH='map=nab1&then=bes1,bes2,bes1,geo1,swbf2/geo1:cw:con&side=rep&seed=2&cycle=4&cycles=6&how=end&again=1' \
bfe-client --content-dir "$CONTENT" --width 2048 --height 1152
```

Look for six separate `bench: battle` starts and six `bench: memory at=battle`
samples after deployment. The last battle stays open. Check the log for
`particle draws complete` and any graphics errors. The driver switches run
particle setup in the window context and disable multi-draw. They exercise
the same code paths available to older graphics drivers. A run on a different
device cannot rule out a fault specific to one driver. Remove
`BFE_DEV_DRIVER_WITHOUT` to test the normal device selection.

The first particle draw needs a complete frame uniform buffer and initialized
instance data, even when the loading screen will hide that draw. An
intervening loading frame can change GL bindings. Setup rebinds its own
resources after yielding and polls the completion fence across frames.
If an optional warm-up fails, the first real draw can grow its buffer to
the admitted capacity. Heat haze uses its own smaller limit.

Worlds prepared from 2005 content draw through declared extended entries in the
same closed program catalog, warmed ahead of drawing so no shaders compile
mid-frame. 2004 worlds stay on their original catalog keys, pass schedule, and
clip planes. Both games share raised per-frame instance limits (`4096` records,
`8192` draw rows clamped to each device's texture size, `1024` blended items,
with a `256`-skin shadow caster pool) so busy battles no longer leave
buildings, items, projectiles, and debris undrawn; soldiers claim the shared
record bank before buildings and craft, the player's own soldier first among
them. If a scene still exceeds a limit, excess draws are counted in the
renderer overflow state and surfaced in the developer stats overlay
(`showStats`) and stderr log rather than dropped silently.
The 2004 velocity pass keeps its 256-record input, history, upload rows and
frame packet. It samples scene records first and places first-person masks in the
remaining slots. A 2005 scene reserves the larger banks during admission and
can draw 512 velocity records with 16 reserved for first-person masks. Records
sharing a skin pose refer to the same previous bone range.

- **Lighting and shadows**: Extended world and actor variants read the
  `BfeLight2` uniform block (binding 2) for a second global directional light
  (bounce or rim fill) and up to four localized regions covering both regional
  directional lights and interior shadow/ambient boxes or spheres. Static point
  lights illuminate nearby surfaces, four-cascade shadow maps cast world and
  prop shadows from the primary sun or from the active interior shadow-casting
  regional directional light. One camera selects the shadow source for the whole
  view. When the sun weight falls below 0.25, shadow-casting regions with a
  weight above 0.5 take precedence in authored order. The cascade admits static
  triangles and placed models whose bounds overlap that volume with a four-metre
  margin. Exterior surfaces visible through the doorway share this selection.
  Glowing surfaces (the material's glow flag) draw unlit at their colour times
  `1 + a + a * a`, as the 2005 game does: an opaque one takes `a` from its
  texture's alpha (a glow mask), a cut-out or blended one glows at `a = 1`.
- **Bloom**: every 2005 map blooms, as the 2005 game does. A world's own bloom
  (`Effect("HDR")`, kept in the mission effect pack as `hdr`) sets the values it
  names (Space Mygeeto: threshold 0.7, factor 1, 4 passes); the rest, and every
  value of a world without one (Mos Eisley), keep the game's own: a quarter of the
  scene, 5 passes, weight 1.2, threshold 0.5, factor 1.
  The player's `bloomSwbf2` setting (LIGHT BLOOM) is the 2005 game's Light Bloom
  option: on a 2005 map it runs the game's steps in place of the 2004 bloom. It is
  on in a new settings folder, as the 2005 game starts on every PC that can run
  it, and no quality preset changes it; the 2004 bloom and glow setting does not
  reach a 2005 battle. A settings file records it only once the player changes it. The scene is drawn in
  half-float colour so a glowing surface keeps its light above white; the bloom
  target (the map's `DownSizeFactor` of the scene) takes the texels of the
  half-lit frame whose luminance-weighted excess over `GlowThreshold` is above 0.05,
  then `NumBloomPasses` passes go back and forth between two such targets, each
  four diagonal taps `i + 0.5` texels away weighted `0.25 + (MaxTotalWeight - 1) * i
  / NumBloomPasses`, and the result is added to the finished frame times
  `GlowFactor`. The 2004 bloom is a 2004 look.
  A mod's Shader Patch look (see [mods-internals.md](mods-internals.md)) takes
  the place of this bloom and of the soft focus where its settings say so.
- **Placed prop materials and animation**: Rigid placed props support
  derivative cotangent-frame bump mapping, specular highlights modulated by
  diffuse alpha gloss when present, emissive glow, UV scrolling, and two-pass
  back-then-front double-sided alpha blending. Rigid and skinned Battlefront II
  placements use the authored vertex light at unit scale. As on world geometry,
  point lights contribute at the vertices of normally lit parts before the
  diffuse light is clamped. Baked diffuse light survives skinning and receives
  no additional directional light or shadow. Vertex tint multiplies the
  diffuse colour, including emissive colour. Specular and coverage keep their
  material inputs. `WorldAnimations` evaluates
  authored `worldAnimations` clips, default-on groups, and rigid hierarchies
  without per-frame heap allocations, and exposes a fixed 60 Hz
  simulation-tick clock (`sim_time(tick, alpha)`) with interpolation so future
  simulation collision and rendered poses agree at every tick. In the developer
  viewer it steps from the viewer's `time=` parameter; it stays out of the
  presentation clock on live battle paths until driven by simulation ticks.
- **Ground LOD and space scale**: Ground worlds keep their authored near/far
  LOD meshes, low-resolution far terrain, and three-layer painted terrain
  blending across the authored dissolve band. Space worlds read their
  `NearSceneRange` as every 2005 map does (the 2005 game's near-scene camera
  ends at that range and fades from its start; Original is the authored longest
  pair, `[1100, 1600] m` on the stock Space maps): units, craft, buildings, ship
  systems and every shot are drawn out to it, and the near band holds every
  static ship part it reaches so a hull hides what is behind it. A far band
  (`25 m` to `FarSceneRange`) draws the ship parts reaching past the fade's
  start, the mission's live ship sections and guns included, so kilometer-scale
  fleets keep their depth precision. The parts are skinned, so the far band's
  frame packet carries their bones as the near scene's does; without them the
  far pass posed each part with the near scene's bones and the hull went
  see-through where the near scene fades. Transparent far world surfaces and actors draw in a single
  back-to-front order. Each two-sided surface draws its back and front together
  using the fade range of its source. Space skies render layered opaque, blended, and alpha-tested
  sky domes over `effects/sky-stars`, a procedurally generated provisional
  starfield shader (the prepared sky data contains no authored star-field table
  yet; retail star-field fidelity is not settled). Interior sectors cull
  through authored portals. Authored sectors overlap, so the walk starts from
  every sector that holds the eye, as the 2005 game's does.

## Verification

Run the native renderer unit and shader catalog tests and the headless GL smoke gate:

```sh
cargo test --locked -p bfe-render
```
