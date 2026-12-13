# Intel XeSS Super Resolution

This crate records Intel XeSS-SR on the same Vulkan device and queue as the
desktop renderer. It includes no Intel binaries, import libraries, build scripts
or SDK downloads. Other targets return a capability error without loading any
native library. Intel's current SDK supplies no native Linux XeSS-SR runtime.

## Windows setup

Use Windows 10 or 11 x64, a current Vulkan driver, and the Microsoft Visual C++
x64 Redistributable 14.40.33810 or later. Obtain the official
[Intel XeSS SDK 3.0.2](https://github.com/intel/xess/releases/tag/v3.0.2)
and place its unmodified `bin/libxess.dll` beside the game executable in a
trusted application directory. The SR component in this release reports
version 2.0.2. The SHA-256 of that release's DLL is
`251659dd84a3e84de67c886a4186e01f3eca49b00641906fe38bb6b807e5d5b7`.

The loader uses that exact application-local filename and limits dependency
lookup to its directory and Windows System32. It ignores the working directory,
PATH, settings, mods and user-data folders. Missing, incompatible or unsupported
runtimes produce an error so the client can retain ordinary wgpu rendering.
Consult [Intel's binary license](https://github.com/intel/xess/blob/v3.0.2/LICENSE.txt)
and [third-party notices](https://github.com/intel/xess/blob/v3.0.2/third-party-programs.txt)
before any redistribution. The Rust ABI declarations follow Intel's
[public headers](https://github.com/intel/xess/tree/de0fb9c1c510661c571164e1418ceca8101dab69/inc/xess)
under the [headers' MIT license](LICENSE-Intel-headers.txt).

## Host integration

1. Call `bfe_xess::instance(&desc)` and choose the adapter using the desktop
   surface. The SDK determines Vulkan requirements at runtime. For example,
   the 2.0.2 SR runtime can request Vulkan 1.3 and mutable descriptors.
2. Call `bfe_xess::request_device(&adapter, &desc)`. An existing Vulkan
   instance is accepted after checking its API version and enabled extensions.
   To retain another SDK's extensions on that adapter, pass the result of
   `device_extensions(&other_device)` to `request_device_with_extensions`
   before initializing either SDK on the combined device.
3. Use `XeSS::new(&adapter, &device, &queue)` to probe the GPU and driver.
   Keep all XeSS operations on the renderer thread. Call `Upscaler::prepare`
   before rendering, with scale 1 for native AA. Render at the returned input
   extent and use the backend's jitter cycle. The requested scale chooses the
   closest SDK-recommended preset. The SDK supplies exact dimensions.
4. Pass the single-layer, single-mip 2D textures described by
   `bfe_upscale::Frame` on that same device. Use display-referred RGBA8 UNORM color,
   non-inverted D32 depth and low-resolution RG16F motion without jitter.
   Request a reset on scene or camera discontinuities. The current-minus-previous
   UV motion is converted to previous-minus-current input pixels in XeSS.
   The renderer supplies LDR color, so the backend sets Intel's LDR input flag.
   Intel recommends HDR input before tone mapping for the best quality.
5. After `prepare`, check `reactive_mask_grid()`. For `Some(MaskGrid::Stable)`,
   `Frame::reactive` accepts an unjittered input-resolution R8 UNORM
   texture. Zero leaves the reconstruction unchanged. Higher values favor
   the current frame for effects such as particles. XeSS applies its
   [default 0.8 clamp](https://github.com/intel/xess/blob/v3.0.2/doc/xess_sr_developer_guide_english.md#responsive-pixel-mask).
   Omitting the mask uses a reusable, GPU-cleared zero texture. Changing or
   removing the mask preserves scene history. If initialization rejects this
   option the backend retries without it and returns `None` for the mask grid.
6. Finish the frame encoder immediately after `render` and submit it followed by
   `Frame::native` in the same queue submission. Keep those textures alive and
   do not explicitly destroy them during use. The backend handles the Vulkan
   depth layout round trip, view lifetimes and output initialization. Submit
   or discard all recorded work before reconfiguring or dropping XeSS.
   When switching methods, call `release` to wait for submitted work and
   free the history. The next `prepare` creates a new context.

See the [XeSS-SR developer guide](https://github.com/intel/xess/blob/v3.0.2/doc/xess_sr_developer_guide_english.md)
for the API and resource conventions.

## Verification

Run `cargo test --locked -p bfe-xess` under `rust/` for the platform-independent
preset, validation and motion tests. To opt into the real Vulkan test on Windows,
set `$sdk` to the extracted SDK directory and run these PowerShell commands from
`rust/`. They stage the DLL only beside the compiled test in the build directory.

```powershell
$artifacts = cargo test --locked -p bfe-xess --test xess_gpu --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json }
$test = ($artifacts | Where-Object { $_.target.name -eq 'xess_gpu' -and $_.executable }).executable
if (!$test) { throw 'Failed to build xess_gpu' }
Copy-Item (Join-Path $sdk 'bin/libxess.dll') (Split-Path $test)
& $test --ignored --nocapture
```

The test fails if discovery or dispatch fails. It reads back a jittered scene,
compares temporal accumulation, camera reset and cold output, and checks
reprojection of a one-pixel translation against reversed velocity at 2×.
It requires responsive mask support and compares a marked region with an
unmarked control, checking mask replacement and removal against zero input.
It replaces textures in flight, switches to native AA, resizes to odd dimensions,
and releases and recreates history. It checks rejection of a foreign device's
output or mask and reconfiguration with unsubmitted work. Enable the Khronos Vulkan
validation layer and synchronization validation when available.
