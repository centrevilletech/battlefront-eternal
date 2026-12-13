# FidelityFX Super Resolution for the desktop renderer

This crate runs the FSR 3.1.4 temporal upscaler and optional RCAS sharpening
on the caller's wgpu device. The algorithm and pass schedule come from
[AMD FidelityFX SDK 1.1.4](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/c6efa6bf7f2027b3ec94f28578bb5965eabb9e55)
via Steve Pryde's [unofficial Rust and WGSL port](https://docs.rs/crate/sp-fidelity/0.3.5).
AMD does not maintain or certify this integration. It implements desktop SDR
Super Resolution and Native AA. Frame generation is disabled.

## Build and test

Use the normal workspace build. Cargo locks the source-only `sp-fidelity`
dependency to 0.3.5. The crate needs no SDK installation, native library,
shader compiler executable, downloaded shader blobs or build script.
After the workspace dependencies have been fetched, run these commands
from the project root.

```sh
cargo test --manifest-path rust/Cargo.toml --locked --offline -p bfe-fsr
cargo test --manifest-path rust/Cargo.toml --locked --offline -p bfe-fsr --test gpu -- --ignored --nocapture --test-threads=1
```

The first command checks device limits, sizes, the SDK's actual dispatch
schedule and camera constants. On Windows and Linux it also translates all
active WGSL variants to SPIR-V without opening a device. The second command
requires native Vulkan or Metal. A Vulkan CPU implementation works for this
test. To select Mesa lavapipe, point `VK_DRIVER_FILES` at its installed ICD
JSON file before running the command.

The offscreen test draws a jittered moving foreground with depth and motion.
It records nine frames before a single submission, samples the result in a
subsequent pass, reverses the vectors as a control and compares a camera cut
with a fresh context. A separate 8×8 supersampled reference checks that
temporal accumulation reduces the pattern's RGB error. The test covers
both storage layouts, sharpening, replaced views, resize, Native AA and
release before submission. A second test replaces and removes an R8 mask
on that same moving pattern. It compares the marked half against a camera
cut and the unmarked half against the accumulated image. Only the tests
read back pixels.

## Integration

1. Call `bfe_fsr::configure_device` before requesting a desktop device. The
   downsampler requires six storage textures per shader stage and a group
   of 256 threads. The helper requests adapter-specific formats only when
   the adapter supports the narrow storage layout. It preserves the
   descriptor on failure.
2. Create one `Fsr::new(adapter, device, queue)` per independent camera.
   It checks the native backend, formats and enabled limits. The first
   `prepare(output, scale)` compiles the pipelines and allocates history.
   Handle errors from both methods. The returned input size is the nearest
   integer to each output dimension times the scale. A scale of 1 selects
   Native AA.
3. Draw the world with `jitter(index, scale)` applied as a raster displacement
   in input pixels, positive right and down. Pass the same displacement to
   `Frame`. The SDK's phase count uses the actual input and output widths.
   The recommended texture mip bias is `log2(scale) - 1`.
4. Call `render` before the HUD. Supply single-sample display-referred
   `Rgba8Unorm` color, finite forward `Depth32Float` depth and unjittered
   `Rg16Float` motion in current UV minus previous UV, all at input size.
   The adapter multiplies motion by the negative input dimensions. Use a
   separate output-sized `Rgba8Unorm` texture with storage, render and
   sampling usage. The camera uses a vertical FOV in radians, elapsed time
   in milliseconds and one world unit per meter. Set `reset` on camera
   cuts and scene changes. `set_sharpness(0.)` skips RCAS.
5. Submit the caller's encoder in frame order. FSR never submits the queue
   or populates the optional native command slot. The output can be sampled
   immediately by the next pass. Keep the session across frames. A size
   change rebuilds its history. `release()` frees the working set and
   retains the compiled pipelines.

`Fsr::reactive_mask_grid()` returns `Some(MaskGrid::Raster)`. For effects
with unreliable depth or motion, set `Frame::reactive` to a sampled
`R8Unorm` view with one layer and one sample per pixel. Match the input
size and jitter. Leave stable
areas at zero and raise the mask toward one to favor the current frame.
The [SDK's reactive input](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/c6efa6bf7f2027b3ec94f28578bb5965eabb9e55/sdk/include/FidelityFX/host/ffx_fsr3upscaler.h#L196)
is optional. A frame with `None` uses the SDK's zero mask. The separate
transparency and composition mask stays at its SDK default. Changing or
removing the reactive view preserves temporal history.

## Source and validation notes

The [port at its pinned revision](https://github.com/stevepryde/sp-fidelity/tree/417332e7d7f0ad662d84c83c32eae65be71f8081/crates/sp-fidelity)
includes AMD's original host and shader sources. This crate implements its
`FfxInterface` directly to preserve wgpu resource tracking in the borrowed
encoder. See [AMD's integration guide](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/c6efa6bf7f2027b3ec94f28578bb5965eabb9e55/docs/techniques/super-resolution-upscaler.md)
and the [port's conformance notes](https://github.com/stevepryde/sp-fidelity/blob/417332e7d7f0ad662d84c83c32eae65be71f8081/crates/sp-fidelity/CONFORMANCE.md).

- Use FP32 arithmetic, render-resolution motion and the downsampler's
  no-wave path. Separate dispatches publish luma tiles before the tail
  reduction. The reconstructed depth uses a GPU atomic buffer shared by
  the writing and reading passes.
- If narrow storage is unavailable, widen the number of channels while
  preserving per-channel precision. Both color histories remain RGBA16F.
  Only the final display write uses RGBA8.
- Pass the clipping box through a function-local variable to work around
  a Naga 30 SPIR-V code generation failure for pointers to structure fields.
- Restore the [SDK's joint YCoCg history clamp](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/c6efa6bf7f2027b3ec94f28578bb5965eabb9e55/sdk/include/FidelityFX/gpu/fsr3upscaler/ffx_fsr3upscaler_accumulate.h#L56-L68).
  The port's SDK-P39 change targets linear HDR and affects SDR as well.

The motion test's reference values were measured by replaying the same
21 sets of GPU inputs, SDK constants and bindings through the SDK's Vulkan
GLSL passes on Mesa lavapipe. The test allows numerical differences across
drivers. AMD's GLSL declares RGBA8 for luma history while its C++ component
allocates RGBA16F. This integration follows the component. With that single
format declaration aligned, all 21 RGB outputs matched the reference on
the test device. With the original RGBA8 declaration, 46 pixels differed
across the three final reversed-motion frames. These observations apply to
this fixture and driver.

The [AMD and port license](LICENSE-sp-fidelity.txt) covers the SDK and
Rust/WGSL port. The [backend notice](LICENSE-sp-fidelity-wgpu.txt) credits
the reference wgpu backend's storage and downsampling adaptations.
