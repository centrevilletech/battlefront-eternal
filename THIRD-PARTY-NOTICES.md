# Third-party notices

Battlefront Eternal is licensed under the GNU General Public License,
version 3 only ([LICENSE](LICENSE)). It includes, derives from or bundles the
third-party work below, each under its own license.

No original game files are included in this repository or in the desktop
packages. Battlefront Eternal prepares its data from the player's own copies of
*Star Wars: Battlefront* (2004) and *Star Wars: Battlefront II* (2005), on the
player's machine.

## In this repository

| Component | Where | Copyright | License |
| --- | --- | --- | --- |
| [Saira](https://github.com/Omnibus-Type/Saira) typeface | `rust/bfe-client/assets/fonts/saira-*`, reduced to the letters the game needs by `tools/prepare-page-font.py`; also used to draw `build/native/assets/steam/` and the menu logo in `rust/bfe-ui/art/` | Copyright 2020 The Saira Project Authors (https://github.com/Omnibus-Type/Saira) | SIL Open Font License 1.1 (full text in `licenses/OFL-Saira.txt`) |
| [Exo 2](https://github.com/googlefonts/Exo-2.0) typeface | `rust/bfe-client/assets/fonts/exo2-*.ttf`: Cyrillic and rare Latin letters, prepared like Saira and given its line metrics | Copyright 2013 The Exo 2 Project Authors (https://github.com/googlefonts/Exo-2.0) | SIL Open Font License 1.1 (full text in `licenses/OFL-Exo-2.txt`) |
| [Chakra Petch](https://github.com/cadsondemak/Chakra-Petch) typeface | `rust/bfe-client/assets/fonts/chakra-petch-*.ttf`: Thai, prepared the same way | Copyright 2018 The Chakra Petch Project Authors (https://github.com/m4rc1e/Chakra-Petch.git) | SIL Open Font License 1.1 (full text in `licenses/OFL-Chakra-Petch.txt`) |
| [Noto Sans CJK](https://github.com/notofonts/noto-cjk) 2.004 typeface | `rust/bfe-client/assets/fonts/noto-sans-cjk.ttc`: Chinese characters, kana and Hangul, prepared the same way; installed as `resources/fonts/noto-sans-cjk.ttc` | Copyright 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font Name 'Source' | SIL Open Font License 1.1 (full text in `licenses/OFL-Noto-Sans-CJK.txt`) |
| Chromium audio platform | `rust/audio/src/hrtf.rs` translates HRTF kernel preparation, spatial convolution and delay; `rust/audio-decode/src/resample.rs` translates streaming asset-rate conversion; `rust/audio/data/irc-composite.f32` is its decoded composite response resource | Copyright 2015 The Chromium Authors<br>Copyright (C) 2010 Google Inc. All rights reserved. | BSD-3-Clause and the WebKit two-clause license (below) |
| [OpenAL Soft](https://github.com/kcat/openal-soft) 1.20.1 | `rust/audio/src/stabilizer.rs` translates its band splitter and front stabilizer; `rust/audio/src/stereo.rs` retains its stereo panning law; `rust/audio/src/layouts.rs` carries its speaker decoder coefficients | OpenAL Soft contributors | LGPL-2.0-or-later. The derived code is distributed under GPL-3.0-only, as section 3 of that license allows. |
| [libebur128](https://github.com/jiixyj/libebur128) | The K-weighting filter design in `rust/audio/src/meter.rs` and `tools/enhance_audio.py` | Copyright (c) 2011 Jan Kokemüller | MIT |
| AMD FidelityFX Super Resolution 1 | The RCAS sharpening pass in `rust/bfe-render/src/post.rs` follows its design | Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved. | MIT |
| AMD FidelityFX Super Resolution 3.1.4 and the sp-fidelity Rust/WGSL port | `rust/bfe-fsr` uses the temporal upscaling shaders and host algorithm | Copyright (C) 2024 Advanced Micro Devices, Inc. and (c) 2026 Steve Pryde | MIT, in `rust/bfe-fsr/LICENSE-sp-fidelity.txt` and `LICENSE-sp-fidelity-wgpu.txt` |
| Intel XeSS SDK header declarations | `rust/bfe-xess` uses the Vulkan interface declarations. The Intel runtime is supplied separately. | Copyright (c) 2026 Intel Corporation | MIT, in `rust/bfe-xess/LICENSE-Intel-headers.txt` |
| wgpu-types stencil descriptors | `rust/wgpu-stencil` adapts the Vulkan dynamic reference check for the menu renderer | Copyright (c) 2025 The gfx-rs developers | MIT, in `rust/wgpu-stencil/LICENSE-wgpu-types.txt` |
| [Shader Patch](https://github.com/SleepKiller/shaderpatch) 1.9.1, a replacement renderer for the 2005 game | `tools/zero_post_effects.py` reads its effects settings and bakes its colour grading table the way it does; the `look-*` shaders in `rust/bfe-render/shaders/post-hud/` follow its post effects (bloom, grading, vignette, sharpening and the order it draws them in) | Copyright (c) 2018 Hayden Kearns | MIT |
| AMD FidelityFX Contrast Adaptive Sharpening | The sharpening in `rust/bfe-render/shaders/post-hud/look-finish.frag` follows `ffx_cas.h` (sharpening only, with its approximations) | Copyright (c) 2017-2019 Advanced Micro Devices, Inc. | MIT |
| fdlibm, as translated to C++ in [V8](https://v8.dev) 13.6 (`base/ieee754.cc`), and V8's `math::pow` (`numbers/ieee754.cc`) | `rust/v8math/src/trig.rs`, `explog.rs`, `inv.rs` and the first part of `pow.rs` translate them to Rust | Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.<br>Copyright 2011 the V8 project authors. All rights reserved.<br>Copyright 2016 the V8 project authors. All rights reserved. | fdlibm: "Permission to use, copy, modify, and distribute this software is freely granted, provided that this notice is preserved." V8: BSD-3-Clause (below) |
| The double-precision `pow` of Arm's [optimized-routines](https://github.com/ARM-software/optimized-routines) (`math/pow.c` and its tables), which glibc ships as its `pow` | `rust/v8math/src/pow.rs` and `pow_data.rs` translate it to Rust | Copyright (c) 2018-2026, Arm Limited. | MIT (offered as MIT OR Apache-2.0 WITH LLVM-exception; used here under MIT) |
| [three.js](https://threejs.org) r170 math collections | `rust/three` transliterates its math classes and `Object3D`'s transform semantics to Rust, operation by operation, for the simulation | Copyright © 2010-2024 three.js authors | MIT |
| TimSort, as V8 runs it for `Array.prototype.sort` | `rust/jsrt/src/sort.rs` transliterates V8 13.6's `array-sort.tq`, itself a translation of CPython's listsort | Copyright (c) 2001, 2002, 2003, 2004, 2005, 2006, 2007, 2008, 2009, 2010, 2011, 2012, 2013, 2014, 2015, 2016, 2017, 2018 Python Software Foundation; All Rights Reserved<br>Copyright 2014, the V8 project authors. All rights reserved. | Python Software Foundation License 2.0; BSD-3-Clause (V8) |
| [swbf-unmunge](https://github.com/PrismaticFlower/swbf-unmunge) | `tools/zero_model.py` (2005 `MTRL` flags and layout) and `tools/zero_swbf2.py` (`CLTH`, 2005 `plan`, world animation records, transform conventions and config key tables) port chunk readers and format definitions. The shared ODF names are in `tools/swbf2-property-names.txt` | Copyright (c) 2017-2019 PrismaticFlower | MIT |
| [LibSWBF2](https://github.com/Ben1138/LibSWBF2) | `tools/zero_swbf2.py` ports the `zaf_` animation skeleton reader (`LEKS`/`TNOJ`). Additional ODF property names are in `tools/swbf2-property-names.txt` | Ben1138 and the LibSWBF2 contributors | GPL-3.0 |
| [Lua](https://www.lua.org) 5.0.3 | `rust/bfe-script` ports the Lua 5.0.3 binary chunk format, virtual machine semantics, table/upvalue behavior, and base, table, string, and math libraries to pure Rust | Copyright (C) 1994-2006 Tecgraf, PUC-Rio; Copyright (C) 2003-2006 Tecgraf, PUC-Rio | MIT |

## Libraries bundled in builds

| Component | Copyright | License |
| --- | --- | --- |
| bink-decoder 0.1.0, the native client's movie decoder (Bink 1 video and Bink audio), a Rust port of FFmpeg's Bink demuxer and decoders | FFmpeg's code: Copyright Konstantin Shishkov, Peter Ross and Daniel Verkamp; the port: Copyright Josh Lambert | GPL-3.0-only; the FFmpeg code it derives from is LGPL-2.1-or-later, placed under the GPL as section 3 of that license allows |
| rar-reader 0.1.0, the mod manager's RAR reader (RAR 1.5 to 4.x and RAR 5, solid archives and multi-part sets), a safe Rust port of libarchive's RAR readers | libarchive's readers: Copyright (c) 2003-2007 Tim Kientzle, Copyright (c) 2011 Andres Mejia, Copyright (c) 2018 Grzegorz Antoniak; PPMd var.H: Dmitry Shkarin and Igor Pavlov, public domain; BLAKE2sp after Samuel Neves's reference, used under CC0 | BSD-2-Clause (the crate's LICENSE and NOTICE) |
| [Slint](https://slint.dev) 1.18.1, compiled native menu components and FemtoVG renderer | Copyright © SixtyFPS GmbH &lt;info@slint.dev&gt; | GPL-3.0-only, selected from its offered license alternatives; full text in `licenses/Slint-GPL-3.0.txt` |
| [Claxon](https://github.com/ruuda/claxon) 0.4.3, pure Rust FLAC decoder | Copyright 2014 Ruud van Asseldonk | Apache-2.0 (full text in `rust/audio-decode/licenses/Claxon.txt`, installed as `legal/audio-codecs/Claxon.txt`) |
| [opus-pure](https://github.com/stephenberry/opus-pure) 0.2.2, pure Rust Opus decoder | Copyright 2026 Stephen Berry; Copyright 2026 restsend.com; Copyright 2001-2023 Xiph.Org, Skype Limited, Octasic, Jean-Marc Valin, Timothy B. Terriberry, CSIRO, Gregory Maxwell, Mark Borgerding, Erik de Castro Lopo, Mozilla, Amazon | BSD-3-Clause (full notices in `rust/audio-decode/licenses/Opus.txt`, installed as `legal/audio-codecs/Opus.txt`) |
| [Basis Universal](https://github.com/BinomialLLC/basis_universal) 2.50 transcoder, vendored through `rust/basis-transcode` | Copyright 2019-2026 Binomial LLC | Apache-2.0; `licenses/Basis-Universal.txt` |
| Zstandard 1.5.7 decompressor | Copyright (c) Meta Platforms, Inc. and affiliates. All rights reserved. | BSD-3-Clause; `licenses/Zstandard.txt` |
| nanoprintf 0.5.2 | Copyright (C) 2019- by Charles Nicholson &lt;charles.nicholson+nanoprintf@gmail.com&gt; | 0BSD (selected from 0BSD OR Unlicense); `licenses/Nanoprintf.txt` |
| png 0.18.1 | Copyright (c) 2015 nwin | MIT (selected from MIT OR Apache-2.0); `licenses/Png.txt` |
| image-webp 0.2.4 | image-rs contributors | MIT (selected from MIT OR Apache-2.0); `licenses/Image-Webp.txt` |
| [SDL_GameControllerDB](https://github.com/mdqinc/SDL_GameControllerDB), the controller layout database built into the client through gilrs 0.11.2 | Copyright (C) 1997-2025 Sam Lantinga &lt;slouken@libsdl.org&gt; and the database contributors | zlib; `licenses/SDL_GameControllerDB.txt` |
| Decoder dependencies: adler2, bitflags, byteorder-lite, cfg-if, crc32fast, fdeflate, flate2, miniz_oxide, quick-error and simd-adler32 | Their respective contributors, as listed in the shipped texts | MIT, Apache-2.0, BSD-3-Clause and Zlib as applicable; complete texts under `licenses/` |

<!-- BEGIN CARGO METADATA CRATES -->
## Rust crates (`cargo metadata`)

The following third-party Rust crates are resolved in `rust/Cargo.lock`
across the shipped native targets (`x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`):

| Crate | Version | License | Authors | Repository |
| --- | --- | --- | --- | --- |
| `ab_glyph` | `0.2.32` | Apache-2.0 | Alex Butler &lt;alexheretic@gmail.com&gt; | <https://github.com/alexheretic/ab-glyph> |
| `ab_glyph_rasterizer` | `0.1.10` | Apache-2.0 | Alex Butler &lt;alexheretic@gmail.com&gt; | <https://github.com/alexheretic/ab-glyph> |
| `adler2` | `2.0.1` | 0BSD OR MIT OR Apache-2.0 | Jonas Schievink &lt;jonasschievink@gmail.com&gt;, oyvindln &lt;oyvindln@users.noreply.github.com&gt; | <https://github.com/oyvindln/adler2> |
| `aead` | `0.5.2` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/traits> |
| `aes` | `0.8.4` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/block-ciphers> |
| `aes-gcm` | `0.10.3` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/AEADs> |
| `ahash` | `0.8.12` | MIT OR Apache-2.0 | Tom Kaitchuck &lt;Tom.Kaitchuck@gmail.com&gt; | <https://github.com/tkaitchuck/ahash> |
| `aho-corasick` | `1.1.5` | Unlicense OR MIT | Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/BurntSushi/aho-corasick> |
| `allocator-api2` | `0.2.21` | MIT OR Apache-2.0 | Zakarum &lt;zaq.dev@icloud.com&gt; | <https://github.com/zakarumych/allocator-api2> |
| `alsa` | `0.9.1` | Apache-2.0/MIT | David Henningsson &lt;coding@diwic.se&gt; | <https://github.com/diwic/alsa-rs> |
| `alsa-sys` | `0.3.1` | MIT | Pierre Krieger &lt;pierre.krieger1708@gmail.com&gt;, David Henningsson &lt;coding@diwic.se&gt; | <https://github.com/diwic/alsa-sys> |
| `annotate-snippets` | `0.12.17` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/annotate-snippets-rs> |
| `anstyle` | `1.0.14` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-cli/anstyle.git> |
| `arboard` | `3.7.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/1Password/arboard> |
| `arrayref` | `0.3.9` | BSD-2-Clause | David Roundy &lt;roundyd@physics.oregonstate.edu&gt; | <https://github.com/droundy/arrayref> |
| `arrayvec` | `0.7.8` | MIT OR Apache-2.0 | bluss | <https://github.com/bluss/arrayvec> |
| `as-raw-xcb-connection` | `1.0.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/psychon/as-raw-xcb-connection> |
| `ash` | `0.38.0+1.3.281` | MIT OR Apache-2.0 | Maik Klein &lt;maikklein@googlemail.com&gt;, Benjamin Saunders &lt;ben.e.saunders@gmail.com&gt;, Marijn Suijten &lt;marijn@traverseresearch.nl&gt; | <https://github.com/ash-rs/ash> |
| `async-broadcast` | `0.7.2` | MIT OR Apache-2.0 | Stjepan Glavina &lt;stjepang@gmail.com&gt;, Yoshua Wuyts &lt;yoshuawuyts@gmail.com&gt;, Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/smol-rs/async-broadcast> |
| `async-channel` | `2.5.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt; | <https://github.com/smol-rs/async-channel> |
| `async-executor` | `1.14.1` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/async-executor> |
| `async-io` | `2.6.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt; | <https://github.com/smol-rs/async-io> |
| `async-lock` | `3.5.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt; | <https://github.com/smol-rs/async-lock> |
| `async-process` | `2.5.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt; | <https://github.com/smol-rs/async-process> |
| `async-recursion` | `1.2.0` | MIT OR Apache-2.0 | Robert Usher &lt;266585+dcchut@users.noreply.github.com&gt; | <https://github.com/dcchut/async-recursion> |
| `async-signal` | `0.2.14` | Apache-2.0 OR MIT | John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/async-signal> |
| `async-task` | `4.7.1` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt; | <https://github.com/smol-rs/async-task> |
| `async-trait` | `0.1.92` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/async-trait> |
| `atomic-waker` | `1.1.2` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, Contributors to futures-rs | <https://github.com/smol-rs/atomic-waker> |
| `autocfg` | `1.5.1` | Apache-2.0 OR MIT | Josh Stone &lt;cuviper@gmail.com&gt; | <https://github.com/cuviper/autocfg> |
| `base64` | `0.22.1` | MIT OR Apache-2.0 | Marshall Pierce &lt;marshall@mpierce.org&gt; | <https://github.com/marshallpierce/rust-base64> |
| `base64` | `0.23.1` | MIT OR Apache-2.0 | Marshall Pierce &lt;marshall@mpierce.org&gt; | <https://github.com/marshallpierce/rust-base64> |
| `base64ct` | `1.8.3` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/formats> |
| `bincode` | `2.0.1` | MIT | Ty Overby &lt;ty@pre-alpha.com&gt;, Zoey Riordan &lt;zoey@dos.cafe&gt;, Victor Koenders &lt;bincode@trangar.com&gt; | <https://github.com/bincode-org/bincode> |
| `bindgen` | `0.72.1` | BSD-3-Clause | Jyun-Yan You &lt;jyyou.tw@gmail.com&gt;, Emilio Cobos Álvarez &lt;emilio@crisal.io&gt;, Nick Fitzgerald &lt;fitzgen@gmail.com&gt;, The Servo project developers | <https://github.com/rust-lang/rust-bindgen> |
| `bink-decoder` | `0.1.0` | GPL-3.0-only | The crate authors | <https://github.com/centrevilletech/bink-decoder> |
| `bit-set` | `0.10.0` | Apache-2.0 OR MIT | Alexis Beingessner &lt;a.beingessner@gmail.com&gt; | <https://github.com/contain-rs/bit-set> |
| `bit-vec` | `0.9.1` | Apache-2.0 OR MIT | Alexis Beingessner &lt;a.beingessner@gmail.com&gt; | <https://github.com/contain-rs/bit-vec> |
| `bitflags` | `1.3.2` | MIT/Apache-2.0 | The Rust Project Developers | <https://github.com/bitflags/bitflags> |
| `bitflags` | `2.13.2` | MIT OR Apache-2.0 | The Rust Project Developers | <https://github.com/bitflags/bitflags> |
| `block-buffer` | `0.10.4` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/utils> |
| `block2` | `0.5.1` | MIT | Steven Sheldon, Mads Marquart &lt;mads@marquart.dk&gt; | <https://github.com/madsmtm/objc2> |
| `block2` | `0.6.2` | MIT | Mads Marquart &lt;mads@marquart.dk&gt; | <https://github.com/madsmtm/objc2> |
| `blocking` | `1.7.0` | Apache-2.0 OR MIT | The crate authors | <https://github.com/smol-rs/blocking> |
| `borsh` | `1.8.1` | MIT OR Apache-2.0 | Near Inc &lt;hello@near.org&gt; | <https://github.com/near/borsh-rs> |
| `by_address` | `1.2.1` | MIT OR Apache-2.0 | Matt Brubeck &lt;mbrubeck@limpet.net&gt; | <https://github.com/mbrubeck/by_address> |
| `bytemuck` | `1.25.2` | Zlib OR Apache-2.0 OR MIT | Lokathor &lt;zefria@gmail.com&gt; | <https://github.com/Lokathor/bytemuck> |
| `bytemuck_derive` | `1.12.1` | Zlib OR Apache-2.0 OR MIT | Lokathor &lt;zefria@gmail.com&gt; | <https://github.com/Lokathor/bytemuck> |
| `byteorder-lite` | `0.1.0` | Unlicense OR MIT | The crate authors | <https://github.com/image-rs/byteorder-lite> |
| `bytes` | `1.12.1` | MIT | Carl Lerche &lt;me@carllerche.com&gt;, Sean McArthur &lt;sean@seanmonstar.com&gt; | <https://github.com/tokio-rs/bytes> |
| `calloop` | `0.13.0` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/Smithay/calloop> |
| `calloop` | `0.14.5` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/Smithay/calloop> |
| `calloop-wayland-source` | `0.3.0` | MIT | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/smithay/calloop-wayland-source> |
| `cc` | `1.11.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/cc-rs> |
| `cexpr` | `0.6.0` | Apache-2.0/MIT | Jethro Beekman &lt;jethro@jbeekman.nl&gt; | <https://github.com/jethrogb/rust-cexpr> |
| `cfg-if` | `1.0.5` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/rust-lang/cfg-if> |
| `cfg_aliases` | `0.2.2` | MIT | Zicklag &lt;zicklag@katharostech.com&gt; | <https://github.com/katharostech/cfg_aliases> |
| `cgl` | `0.3.2` | MIT / Apache-2.0 | The Servo Project Developers | <https://github.com/servo/cgl-rs> |
| `chrono` | `0.4.45` | MIT OR Apache-2.0 | The crate authors | <https://github.com/chronotope/chrono> |
| `cipher` | `0.4.4` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/traits> |
| `clang-sys` | `1.9.1` | Apache-2.0 | Kyle Mayes &lt;kyle@mayeses.com&gt; | <https://github.com/KyleMayes/clang-sys> |
| `claxon` | `0.4.3` | Apache-2.0 | Ruud van Asseldonk &lt;dev@veniogames.com&gt; | <https://github.com/ruuda/claxon> |
| `clipboard-win` | `5.4.3` | BSL-1.0 | Douman &lt;douman@gmx.se&gt; | <https://github.com/DoumanAsh/clipboard-win> |
| `clru` | `0.6.3` | MIT | marmeladema &lt;xademax@gmail.com&gt; | <https://github.com/marmeladema/clru-rs> |
| `cmake` | `0.1.58` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/rust-lang/cmake-rs> |
| `codespan-reporting` | `0.13.1` | Apache-2.0 | Brendan Zabarauskas &lt;bjzaba@yahoo.com.au&gt; | <https://github.com/brendanzab/codespan> |
| `color_quant` | `1.1.0` | MIT | nwin &lt;nwin@users.noreply.github.com&gt; | <https://github.com/image-rs/color_quant.git> |
| `concurrent-queue` | `2.5.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, Taiki Endo &lt;te316e89@gmail.com&gt;, John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/concurrent-queue> |
| `const-field-offset` | `0.2.1` | MIT OR Apache-2.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `const-field-offset-macro` | `0.2.1` | MIT OR Apache-2.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `const-oid` | `0.9.6` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/formats/tree/master/const-oid> |
| `convert_case` | `0.10.0` | MIT | rutrum &lt;dave@rutrum.net&gt; | <https://github.com/rutrum/convert-case> |
| `core-foundation` | `0.9.4` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/core-foundation-rs> |
| `core-foundation-sys` | `0.8.7` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/core-foundation-rs> |
| `core-graphics` | `0.23.2` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/core-foundation-rs> |
| `core-graphics-types` | `0.1.3` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/core-foundation-rs> |
| `core_maths` | `0.1.1` | MIT | Robert Bastian &lt;me@robertbastian.dev | <https://github.com/robertbastian/core_maths> |
| `coreaudio-rs` | `0.11.3` | MIT/Apache-2.0 | mitchmindtree &lt;mitchell.nordine@gmail.com&gt;, yupferris &lt;jake@fusetools.com&gt; | <https://github.com/RustAudio/coreaudio-rs.git> |
| `coreaudio-sys` | `0.2.18` | MIT | Mitchell Nordine &lt;mitchell.nordine@gmail.com&gt; | <https://github.com/RustAudio/coreaudio-sys.git> |
| `countme` | `3.0.1` | MIT OR Apache-2.0 | Aleksey Kladov &lt;aleksey.kladov@gmail.com&gt; | <https://github.com/matklad/countme> |
| `cpal` | `0.15.3` | Apache-2.0 | The crate authors | <https://github.com/rustaudio/cpal> |
| `cpufeatures` | `0.2.17` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/utils> |
| `crc32fast` | `1.5.4` | MIT OR Apache-2.0 | Sam Rijs &lt;srijs@airpost.net&gt;, Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/srijs/rust-crc32fast> |
| `critical-section` | `1.2.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-embedded/critical-section> |
| `crossbeam-channel` | `0.5.17` | MIT OR Apache-2.0 | The crate authors | <https://github.com/crossbeam-rs/crossbeam> |
| `crossbeam-deque` | `0.8.8` | MIT OR Apache-2.0 | The crate authors | <https://github.com/crossbeam-rs/crossbeam> |
| `crossbeam-epoch` | `0.9.21` | MIT OR Apache-2.0 | The crate authors | <https://github.com/crossbeam-rs/crossbeam> |
| `crossbeam-utils` | `0.8.23` | MIT OR Apache-2.0 | The crate authors | <https://github.com/crossbeam-rs/crossbeam> |
| `crypto-common` | `0.1.7` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/traits> |
| `ctor` | `0.10.1` | Apache-2.0 OR MIT | Matt Mastracci &lt;matthew@mastracci.com&gt; | <https://github.com/mmastrac/rust-ctor> |
| `ctr` | `0.9.2` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/block-modes> |
| `cursor-icon` | `1.2.0` | MIT OR Apache-2.0 OR Zlib | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/cursor-icon> |
| `curve25519-dalek` | `4.1.3` | BSD-3-Clause | Isis Lovecruft &lt;isis@patternsinthevoid.net&gt;, Henry de Valence &lt;hdevalence@hdevalence.ca&gt; | <https://github.com/dalek-cryptography/curve25519-dalek/tree/main/curve25519-dalek> |
| `curve25519-dalek-derive` | `0.1.1` | MIT/Apache-2.0 | The crate authors | <https://github.com/dalek-cryptography/curve25519-dalek> |
| `dasp_sample` | `0.11.0` | MIT OR Apache-2.0 | mitchmindtree &lt;mitchell.nordine@gmail.com&gt; | <https://github.com/rustaudio/sample.git> |
| `data-encoding` | `2.11.1` | MIT | The crate authors | <https://github.com/ia0/data-encoding> |
| `data-url` | `0.3.2` | MIT OR Apache-2.0 | Simon Sapin &lt;simon.sapin@exyr.org&gt; | <https://github.com/servo/rust-url> |
| `deflate64` | `0.1.12` | MIT | anatawa12 &lt;anatawa12@icloud.com&gt; | <https://github.com/anatawa12/deflate64-rs> |
| `der` | `0.7.10` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/formats/tree/master/der> |
| `derive_more` | `2.1.1` | MIT | Jelte Fennema &lt;github-tech@jeltef.nl&gt; | <https://github.com/JelteF/derive_more> |
| `derive_more-impl` | `2.1.1` | MIT | Jelte Fennema &lt;github-tech@jeltef.nl&gt; | <https://github.com/JelteF/derive_more> |
| `digest` | `0.10.7` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/traits> |
| `dispatch` | `0.2.0` | MIT | Steven Sheldon | <http://github.com/SSheldon/rust-dispatch> |
| `dispatch2` | `0.3.1` | Zlib OR Apache-2.0 OR MIT | Mads Marquart &lt;mads@marquart.dk&gt;, Mary &lt;mary@mary.zone&gt; | <https://github.com/madsmtm/objc2> |
| `displaydoc` | `0.2.7` | MIT OR Apache-2.0 | Jane Lusby &lt;jlusby@yaah.dev&gt; | <https://github.com/yaahc/displaydoc> |
| `dlib` | `0.5.3` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/elinorbgr/dlib> |
| `document-features` | `0.2.12` | MIT OR Apache-2.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/document-features> |
| `downcast-rs` | `1.2.1` | MIT/Apache-2.0 | Ashish Myles &lt;marcianx@gmail.com&gt;, Runji Wang &lt;wangrunji0408@163.com&gt; | <https://github.com/marcianx/downcast-rs> |
| `dpi` | `0.1.2` | Apache-2.0 AND MIT | The crate authors | <https://github.com/rust-windowing/winit> |
| `drm` | `0.14.1` | MIT | Tyler Slabinski &lt;tslabinski@slabity.net&gt;, Victoria Brekenfeld &lt;crates-io@drakulix.de&gt; | <https://github.com/Smithay/drm-rs> |
| `drm` | `0.15.0` | MIT | Tyler Slabinski &lt;slabity@slabity.dev&gt;, Victoria Brekenfeld &lt;crates-io@drakulix.de&gt; | <https://github.com/Smithay/drm-rs> |
| `drm-ffi` | `0.9.1` | MIT | Tyler Slabinski &lt;tslabinski@slabity.net&gt; | <https://github.com/Smithay/drm-rs> |
| `drm-fourcc` | `2.2.0` | MIT | Daniel Franklin &lt;daniel@danielzfranklin.org&gt; | <https://github.com/danielzfranklin/drm-fourcc-rs> |
| `drm-sys` | `0.8.1` | MIT | Tyler Slabinski &lt;tslabinski@slabity.net&gt; | <https://github.com/Smithay/drm-rs> |
| `dtor` | `0.8.1` | Apache-2.0 OR MIT | Matt Mastracci &lt;matthew@mastracci.com&gt; | <https://github.com/mmastrac/rust-ctor> |
| `ed25519` | `2.2.3` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/signatures/tree/master/ed25519> |
| `ed25519-dalek` | `2.2.0` | BSD-3-Clause | isis lovecruft &lt;isis@patternsinthevoid.net&gt;, Tony Arcieri &lt;bascule@gmail.com&gt;, Michael Rosenberg &lt;michael@mrosenberg.pub&gt; | <https://github.com/dalek-cryptography/curve25519-dalek/tree/main/ed25519-dalek> |
| `either` | `1.19.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rayon-rs/either> |
| `endi` | `1.1.1` | MIT | Zeeshan Ali Khan &lt;zeenix@gmail.com&gt; | <https://github.com/zeenix/endi> |
| `enumflags2` | `0.7.12` | MIT OR Apache-2.0 | maik klein &lt;maikklein@googlemail.com&gt;, Maja Kądziołka &lt;maya@compilercrim.es&gt; | <https://github.com/meithecatte/enumflags2> |
| `enumflags2_derive` | `0.7.12` | MIT OR Apache-2.0 | maik klein &lt;maikklein@googlemail.com&gt;, Maja Kądziołka &lt;maya@compilercrim.es&gt; | <https://github.com/meithecatte/enumflags2> |
| `equivalent` | `1.0.3` | Apache-2.0 OR MIT | The crate authors | <https://github.com/indexmap-rs/equivalent> |
| `errno` | `0.3.14` | MIT OR Apache-2.0 | Chris Wong &lt;lambda.fairy@gmail.com&gt;, Dan Gohman &lt;dev@sunfishcode.online&gt; | <https://github.com/lambda-fairy/rust-errno> |
| `error-code` | `3.4.0` | BSL-1.0 | Douman &lt;douman@gmx.se&gt; | <https://github.com/DoumanAsh/error-code> |
| `euclid` | `0.22.14` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/euclid> |
| `event-listener` | `5.4.2` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/event-listener> |
| `event-listener-strategy` | `0.5.4` | Apache-2.0 OR MIT | John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/event-listener-strategy> |
| `fallible-iterator` | `0.3.0` | MIT/Apache-2.0 | Steven Fackler &lt;sfackler@gmail.com&gt; | <https://github.com/sfackler/rust-fallible-iterator> |
| `fallible-streaming-iterator` | `0.1.9` | MIT/Apache-2.0 | Steven Fackler &lt;sfackler@gmail.com&gt; | <https://github.com/sfackler/fallible-streaming-iterator> |
| `fastrand` | `2.5.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt; | <https://github.com/smol-rs/fastrand> |
| `fdeflate` | `0.3.7` | MIT OR Apache-2.0 | The image-rs Developers | <https://github.com/image-rs/fdeflate> |
| `femtovg` | `0.27.0` | MIT OR Apache-2.0 | Peter Todorov &lt;ptodorov@cytec.bg&gt;, Adam Nemecek &lt;adamnemecek@gmail.com&gt; | <https://github.com/femtovg/femtovg> |
| `field-offset` | `0.3.6` | MIT OR Apache-2.0 | Diggory Blake &lt;diggsey@googlemail.com&gt; | <https://github.com/Diggsey/rust-field-offset> |
| `filetime` | `0.2.29` | MIT/Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/alexcrichton/filetime> |
| `find-msvc-tools` | `0.1.15` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/cc-rs> |
| `fixed_decimal` | `0.7.3` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `fixedbitset` | `0.5.9` | MIT OR Apache-2.0 | bluss | <https://github.com/petgraph/fixedbitset> |
| `flate2` | `1.1.10` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt;, Josh Triplett &lt;josh@joshtriplett.org&gt; | <https://github.com/rust-lang/flate2-rs> |
| `float-cmp` | `0.9.0` | MIT | Mike Dilger &lt;mike@mikedilger.com&gt; | <https://github.com/mikedilger/float-cmp> |
| `fnv` | `1.0.7` | Apache-2.0 / MIT | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/servo/rust-fnv> |
| `foldhash` | `0.1.5` | Zlib | Orson Peters &lt;orsonpeters@gmail.com&gt; | <https://github.com/orlp/foldhash> |
| `foldhash` | `0.2.0` | Zlib | Orson Peters &lt;orsonpeters@gmail.com&gt; | <https://github.com/orlp/foldhash> |
| `font-types` | `0.12.7` | MIT OR Apache-2.0 | The crate authors | <https://github.com/googlefonts/fontations> |
| `fontdb` | `0.24.0` | MIT | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/fontdb> |
| `fontdue` | `0.9.5` | MIT OR Apache-2.0 OR Zlib | Joe Cumbo &lt;mooman219@gmail.com&gt; | <https://github.com/mooman219/fontdue> |
| `fontique` | `0.11.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/parley> |
| `foreign-types` | `0.5.0` | MIT/Apache-2.0 | Steven Fackler &lt;sfackler@gmail.com&gt; | <https://github.com/sfackler/foreign-types> |
| `foreign-types-macros` | `0.2.4` | MIT/Apache-2.0 | Steven Fackler &lt;sfackler@gmail.com&gt; | <https://github.com/sfackler/foreign-types> |
| `foreign-types-shared` | `0.3.1` | MIT/Apache-2.0 | Steven Fackler &lt;sfackler@gmail.com&gt; | <https://github.com/sfackler/foreign-types> |
| `form_urlencoded` | `1.2.2` | MIT OR Apache-2.0 | The rust-url developers | <https://github.com/servo/rust-url> |
| `fs4` | `1.1.0` | MIT OR Apache-2.0 | Dan Burkert &lt;dan@danburkert.com&gt;, Al Liu &lt;scygliu1@gmail.com&gt; | <https://github.com/al8n/fs4> |
| `futures` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-channel` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-core` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-executor` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-io` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-lite` | `2.6.1` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, Contributors to futures-rs | <https://github.com/smol-rs/futures-lite> |
| `futures-macro` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-sink` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-task` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `futures-util` | `0.3.34` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/futures-rs> |
| `gbm` | `0.18.0` | MIT | Victoria Brekenfeld &lt;github@drakulix.de&gt; | <https://github.com/Smithay/gbm.rs> |
| `gbm-sys` | `0.4.0` | MIT | Drakulix (Victor Brekenfeld) | <https://github.com/Drakulix/gbm.rs/tree/master/gbm-sys> |
| `generic-array` | `0.14.7` | MIT | Bartłomiej Kamiński &lt;fizyk20@gmail.com&gt;, Aaron Trent &lt;novacrazy@gmail.com&gt; | <https://github.com/fizyk20/generic-array.git> |
| `gethostname` | `1.1.0` | Apache-2.0 | Sebastian Wiesner &lt;sebastian@swsnr.de&gt; | <https://codeberg.org/swsnr/gethostname.rs.git> |
| `getrandom` | `0.2.17` | MIT OR Apache-2.0 | The Rand Project Developers | <https://github.com/rust-random/getrandom> |
| `getrandom` | `0.3.4` | MIT OR Apache-2.0 | The Rand Project Developers | <https://github.com/rust-random/getrandom> |
| `getrandom` | `0.4.3` | MIT OR Apache-2.0 | The Rand Project Developers | <https://github.com/rust-random/getrandom> |
| `ghash` | `0.5.1` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/universal-hashes> |
| `gif` | `0.14.2` | MIT OR Apache-2.0 | The image-rs Developers | <https://github.com/image-rs/image-gif> |
| `gilrs` | `0.11.2` | Apache-2.0/MIT | Arvamer &lt;arvamer@gmail.com&gt; | <https://gitlab.com/gilrs-project/gilrs> |
| `gilrs-core` | `0.6.8` | Apache-2.0/MIT | Mateusz Sieczko &lt;arvamer@gmail.com&gt; | <https://gitlab.com/gilrs-project/gilrs> |
| `gl_generator` | `0.14.0` | Apache-2.0 | Brendan Zabarauskas &lt;bjzaba@yahoo.com.au&gt;, Corey Richardson, Arseny Kapoulkine | <https://github.com/brendanzab/gl-rs/> |
| `glob` | `0.3.4` | MIT OR Apache-2.0 | The Rust Project Developers | <https://github.com/rust-lang/glob> |
| `glow` | `0.17.0` | MIT OR Apache-2.0 OR Zlib | Joshua Groves &lt;josh@joshgroves.com&gt;, Dzmitry Malyshau &lt;kvarkus@gmail.com&gt; | <https://github.com/grovesNL/glow> |
| `glow` | `0.18.0` | MIT OR Apache-2.0 OR Zlib | Joshua Groves &lt;josh@joshgroves.com&gt;, Dzmitry Malyshau &lt;kvarkus@gmail.com&gt; | <https://github.com/grovesNL/glow> |
| `glutin` | `0.32.3` | Apache-2.0 | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/glutin> |
| `glutin-winit` | `0.5.0` | MIT | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/glutin> |
| `glutin_egl_sys` | `0.7.1` | Apache-2.0 | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/glutin> |
| `glutin_glx_sys` | `0.6.1` | Apache-2.0 | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/glutin> |
| `glutin_wgl_sys` | `0.6.1` | Apache-2.0 | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/glutin> |
| `gpu-allocator` | `0.28.0` | MIT OR Apache-2.0 | Traverse Research &lt;opensource@traverseresearch.nl&gt; | <https://github.com/Traverse-Research/gpu-allocator> |
| `grid` | `1.0.1` | MIT | Armin Becher &lt;armin.becher@gmai.com&gt; | <https://github.com/becheran/grid> |
| `half` | `2.7.1` | MIT OR Apache-2.0 | Kathryn Long &lt;squeeself@gmail.com&gt; | <https://github.com/VoidStarKat/half-rs> |
| `harfrust` | `0.12.0` | MIT | The crate authors | <https://github.com/harfbuzz/harfrust> |
| `hashbrown` | `0.14.5` | MIT OR Apache-2.0 | Amanieu d'Antras &lt;amanieu@gmail.com&gt; | <https://github.com/rust-lang/hashbrown> |
| `hashbrown` | `0.15.5` | MIT OR Apache-2.0 | Amanieu d'Antras &lt;amanieu@gmail.com&gt; | <https://github.com/rust-lang/hashbrown> |
| `hashbrown` | `0.16.1` | MIT OR Apache-2.0 | Amanieu d'Antras &lt;amanieu@gmail.com&gt; | <https://github.com/rust-lang/hashbrown> |
| `hashbrown` | `0.17.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/hashbrown> |
| `hashlink` | `0.9.1` | MIT OR Apache-2.0 | kyren &lt;kerriganw@gmail.com&gt; | <https://github.com/kyren/hashlink> |
| `heck` | `0.5.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/withoutboats/heck> |
| `hex` | `0.4.3` | MIT OR Apache-2.0 | KokaKiwi &lt;kokakiwi@kokakiwi.net&gt; | <https://github.com/KokaKiwi/rust-hex> |
| `hidapi` | `2.6.7` | MIT | Roland Ruckerbauer &lt;mail@ruabmbua.dev&gt;, Osspial &lt;osspial@gmail.com&gt;, Artyom Pavlov &lt;newpavlov@gmail.com&gt;, mberndt123, niklasad1, Stefan Kerkmann | <https://github.com/ruabmbua/hidapi-rs> |
| `hkdf` | `0.12.4` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/KDFs/> |
| `hmac` | `0.12.1` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/MACs> |
| `htmlparser` | `0.2.1` | MIT OR Apache-2.0 | Jeremie Drouet &lt;jeremie.drouet@gmail.com&gt; | <https://github.com/jdrouet/htmlparser.git> |
| `http` | `1.5.0` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt;, Carl Lerche &lt;me@carllerche.com&gt;, Sean McArthur &lt;sean@seanmonstar.com&gt; | <https://github.com/hyperium/http> |
| `httparse` | `1.10.1` | MIT OR Apache-2.0 | Sean McArthur &lt;sean@seanmonstar.com&gt; | <https://github.com/seanmonstar/httparse> |
| `i-slint-backend-linuxkms` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-backend-selector` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-backend-winit` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-common` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-compiler` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-core` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-core-macros` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-renderer-femtovg` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-renderer-skia` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `i-slint-renderer-software` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `iana-time-zone` | `0.1.65` | MIT OR Apache-2.0 | Andrew Straw &lt;strawman@astraw.com&gt;, René Kijewski &lt;rene.kijewski@fu-berlin.de&gt;, Ryan Lopopolo &lt;rjl@hyperbo.la&gt; | <https://github.com/strawlab/iana-time-zone> |
| `icu_collections` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_decimal` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_decimal_data` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_locale_core` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_locale_fallback` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_locale_fallback_data` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_normalizer` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_normalizer_data` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_plurals` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_plurals_data` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_properties` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_properties_data` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_provider` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_segmenter` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `icu_segmenter_data` | `2.4.0` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `idna` | `1.1.0` | MIT OR Apache-2.0 | The rust-url developers | <https://github.com/servo/rust-url/> |
| `idna_adapter` | `1.2.2` | Apache-2.0 OR MIT | The rust-url developers | <https://github.com/hsivonen/idna_adapter> |
| `image` | `0.25.10` | MIT OR Apache-2.0 | The image-rs Developers | <https://github.com/image-rs/image> |
| `image-webp` | `0.2.4` | MIT OR Apache-2.0 | The crate authors | <https://github.com/image-rs/image-webp> |
| `imagesize` | `0.15.0` | MIT | Maid Dog &lt;maiddogsrl@gmail.com&gt; | <https://github.com/Roughsketch/imagesize> |
| `imgref` | `1.12.3` | CC0-1.0 OR Apache-2.0 | Kornel Lesiński &lt;kornel@geekhood.net&gt; | <https://github.com/kornelski/imgref> |
| `indexmap` | `2.14.2` | Apache-2.0 OR MIT | The crate authors | <https://github.com/indexmap-rs/indexmap> |
| `inno-data` | `0.1.0` | GPL-3.0-only | Josh Lambert | <https://github.com/centrevilletech/inno-data> |
| `inotify` | `0.11.5` | ISC | The crate authors | <https://github.com/hannobraun/inotify-rs> |
| `inotify-sys` | `0.1.8` | ISC | Hanno Braun &lt;hb@hannobraun.de&gt; | <https://github.com/hannobraun/inotify-sys> |
| `inout` | `0.1.4` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/utils> |
| `itertools` | `0.13.0` | MIT OR Apache-2.0 | bluss | <https://github.com/rust-itertools/itertools> |
| `itertools` | `0.15.0` | MIT OR Apache-2.0 | bluss | <https://github.com/rust-itertools/itertools> |
| `itoa` | `1.0.18` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/itoa> |
| `jobserver` | `0.1.35` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/rust-lang/jobserver-rs> |
| `keyboard-types` | `0.7.0` | MIT OR Apache-2.0 | Pyfisch &lt;pyfisch@posteo.org&gt; | <https://github.com/pyfisch/keyboard-types> |
| `khronos-egl` | `6.0.0` | MIT/Apache-2.0 | Timothée Haudebourg &lt;author@haudebourg.net&gt;, Sean Kerr &lt;sean@metatomic.io&gt; | <https://github.com/timothee-haudebourg/khronos-egl> |
| `khronos_api` | `3.1.0` | Apache-2.0 | Brendan Zabarauskas &lt;bjzaba@yahoo.com.au&gt;, Corey Richardson, Arseny Kapoulkine, Pierre Krieger &lt;pierre.krieger1708@gmail.com&gt; | <https://github.com/brendanzab/gl-rs/> |
| `kurbo` | `0.13.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/kurbo> |
| `lazy_static` | `1.5.1` | MIT OR Apache-2.0 | Marvin Löbel &lt;loebel.marvin@gmail.com&gt; | <https://github.com/rust-lang-nursery/lazy-static.rs> |
| `libc` | `0.2.191` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-lang/libc> |
| `libloading` | `0.8.9` | ISC | Simonas Kazlauskas &lt;libloading@kazlauskas.me&gt; | <https://github.com/nagisa/rust_libloading/> |
| `libloading` | `0.9.1` | ISC | Simonas Kazlauskas &lt;libloading@kazlauskas.me&gt; | <https://github.com/nagisa/rust_libloading/> |
| `libm` | `0.2.16` | MIT | Alex Crichton &lt;alex@alexcrichton.com&gt;, Amanieu d'Antras &lt;amanieu@gmail.com&gt;, Jorge Aparicio &lt;japaricious@gmail.com&gt;, Trevor Gross &lt;tg@trevorgross.com&gt; | <https://github.com/rust-lang/compiler-builtins> |
| `libsqlite3-sys` | `0.30.1` | MIT | The rusqlite developers | <https://github.com/rusqlite/rusqlite> |
| `linebender_resource_handle` | `0.1.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/raw_resource_handle> |
| `linux-raw-sys` | `0.12.1` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Dan Gohman &lt;dev@sunfishcode.online&gt; | <https://github.com/sunfishcode/linux-raw-sys> |
| `linux-raw-sys` | `0.4.15` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Dan Gohman &lt;dev@sunfishcode.online&gt; | <https://github.com/sunfishcode/linux-raw-sys> |
| `linux-raw-sys` | `0.9.4` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Dan Gohman &lt;dev@sunfishcode.online&gt; | <https://github.com/sunfishcode/linux-raw-sys> |
| `litemap` | `0.8.3` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `litrs` | `1.0.1` | MIT OR Apache-2.0 | Lukas Kalbertodt &lt;lukas.kalbertodt@gmail.com&gt; | <https://github.com/LukasKalbertodt/litrs> |
| `lock_api` | `0.4.14` | MIT OR Apache-2.0 | Amanieu d'Antras &lt;amanieu@gmail.com&gt; | <https://github.com/Amanieu/parking_lot> |
| `log` | `0.4.35` | MIT OR Apache-2.0 | The Rust Project Developers | <https://github.com/rust-lang/log> |
| `lyon_algorithms` | `1.0.22` | MIT OR Apache-2.0 | Nicolas Silva &lt;nical@fastmail.com&gt; | <https://github.com/nical/lyon> |
| `lyon_extra` | `1.1.0` | MIT OR Apache-2.0 | Nicolas Silva &lt;nical@fastmail.com&gt; | <https://github.com/nical/lyon> |
| `lyon_geom` | `1.0.20` | MIT OR Apache-2.0 | Nicolas Silva &lt;nical@fastmail.com&gt; | <https://github.com/nical/lyon> |
| `lyon_path` | `1.0.19` | MIT OR Apache-2.0 | Nicolas Silva &lt;nical@fastmail.com&gt; | <https://github.com/nical/lyon> |
| `lzma-rust2` | `0.26.0` | Apache-2.0 | The crate authors | <https://github.com/hasenbanck/lzma-rust2/> |
| `mach2` | `0.4.3` | BSD-2-Clause OR MIT OR Apache-2.0 | The crate authors | <https://github.com/JohnTitor/mach2> |
| `md-5` | `0.10.6` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/hashes> |
| `memchr` | `2.8.3` | Unlicense OR MIT | Andrew Gallant &lt;jamslam@gmail.com&gt;, bluss | <https://github.com/BurntSushi/memchr> |
| `memmap2` | `0.9.12` | MIT OR Apache-2.0 | Dan Burkert &lt;dan@danburkert.com&gt;, Yevhenii Reizner &lt;razrfalcon@gmail.com&gt;, The Contributors | <https://github.com/RazrFalcon/memmap2-rs> |
| `memoffset` | `0.9.1` | MIT | Gilad Naaman &lt;gilad.naaman@gmail.com&gt; | <https://github.com/Gilnaa/memoffset> |
| `minimal-lexical` | `0.2.1` | MIT/Apache-2.0 | Alex Huszagh &lt;ahuszagh@gmail.com&gt; | <https://github.com/Alexhuszagh/minimal-lexical> |
| `miniz_oxide` | `0.8.9` | MIT OR Zlib OR Apache-2.0 | Frommi &lt;daniil.liferenko@gmail.com&gt;, oyvindln &lt;oyvindln@users.noreply.github.com&gt;, Rich Geldreich richgel99@gmail.com | <https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide> |
| `miniz_oxide` | `0.9.1` | MIT OR Zlib OR Apache-2.0 | Frommi &lt;daniil.liferenko@gmail.com&gt;, oyvindln &lt;oyvindln@users.noreply.github.com&gt;, Rich Geldreich richgel99@gmail.com | <https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide> |
| `mio` | `1.2.6` | MIT | Carl Lerche &lt;me@carllerche.com&gt;, Thomas de Zeeuw &lt;thomasdezeeuw@gmail.com&gt;, Tokio Contributors &lt;team@tokio.rs&gt; | <https://github.com/tokio-rs/mio> |
| `moxcms` | `0.8.1` | BSD-3-Clause OR Apache-2.0 | Radzivon Bartoshyk | <https://github.com/awxkee/moxcms.git> |
| `muda` | `0.19.3` | Apache-2.0 OR MIT | The crate authors | <https://github.com/tauri-apps/muda> |
| `naga` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `naga-types` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `natord` | `1.0.9` | MIT | Kang Seonghoon &lt;public+rust@mearie.org&gt; | <https://github.com/lifthrasiir/rust-natord> |
| `nix` | `0.31.3` | MIT | The crate authors | <https://github.com/nix-rust/nix> |
| `nom` | `7.1.3` | MIT | contact@geoffroycouprie.com | <https://github.com/Geal/nom> |
| `nom` | `8.0.0` | MIT | contact@geoffroycouprie.com | <https://github.com/rust-bakery/nom> |
| `num-traits` | `0.2.19` | MIT OR Apache-2.0 | The Rust Project Developers | <https://github.com/rust-num/num-traits> |
| `num_enum` | `0.7.6` | BSD-3-Clause OR MIT OR Apache-2.0 | Daniel Wagner-Hall &lt;dawagner@gmail.com&gt;, Daniel Henry-Mantilla &lt;daniel.henry.mantilla@gmail.com&gt;, Vincent Esche &lt;regexident@gmail.com&gt; | <https://github.com/illicitonion/num_enum> |
| `num_enum_derive` | `0.7.6` | BSD-3-Clause OR MIT OR Apache-2.0 | Daniel Wagner-Hall &lt;dawagner@gmail.com&gt;, Daniel Henry-Mantilla &lt;daniel.henry.mantilla@gmail.com&gt;, Vincent Esche &lt;regexident@gmail.com&gt; | <https://github.com/illicitonion/num_enum> |
| `objc-sys` | `0.3.5` | MIT | Mads Marquart &lt;mads@marquart.dk&gt; | <https://github.com/madsmtm/objc2> |
| `objc2` | `0.5.3` | MIT | Steven Sheldon, Mads Marquart &lt;mads@marquart.dk&gt; | <https://github.com/madsmtm/objc2> |
| `objc2` | `0.6.5` | MIT | Mads Marquart &lt;mads@marquart.dk&gt; | <https://github.com/madsmtm/objc2> |
| `objc2-app-kit` | `0.2.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-app-kit` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-core-data` | `0.2.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-core-foundation` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-core-graphics` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-core-image` | `0.2.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-core-text` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-encode` | `4.1.0` | MIT | Mads Marquart &lt;mads@marquart.dk&gt; | <https://github.com/madsmtm/objc2> |
| `objc2-foundation` | `0.2.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-foundation` | `0.3.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-io-kit` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-io-surface` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-metal` | `0.2.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-metal` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-quartz-core` | `0.2.2` | MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `objc2-quartz-core` | `0.3.2` | Zlib OR Apache-2.0 OR MIT | The crate authors | <https://github.com/madsmtm/objc2> |
| `once_cell` | `1.21.4` | MIT OR Apache-2.0 | Aleksey Kladov &lt;aleksey.kladov@gmail.com&gt; | <https://github.com/matklad/once_cell> |
| `opaque-debug` | `0.3.1` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/utils> |
| `openxr` | `0.23.0` | MIT OR Apache-2.0 | Benjamin Saunders &lt;ben.e.saunders@gmail.com&gt; | <https://github.com/Ralith/openxrs> |
| `openxr-sys` | `0.15.0` | MIT OR Apache-2.0 | Benjamin Saunders &lt;ben.e.saunders@gmail.com&gt; | <https://github.com/Ralith/openxrs> |
| `opus-pure` | `0.2.2` | BSD-3-Clause | The crate authors | <https://github.com/stephenberry/opus-pure> |
| `ordered-float` | `5.5.1` | MIT | Jonathan Reem &lt;jonathan.reem@gmail.com&gt;, Matt Brubeck &lt;mbrubeck@limpet.net&gt; | <https://github.com/reem/rust-ordered-float> |
| `ordered-stream` | `0.2.0` | MIT OR Apache-2.0 | Daniel De Graaf &lt;code@danieldg.net&gt;, Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/danieldg/ordered-stream> |
| `os_pipe` | `1.2.3` | MIT | Jack O'Connor | <https://github.com/oconnor663/os_pipe.rs> |
| `owned_ttf_parser` | `0.25.1` | Apache-2.0 | Alex Butler &lt;alexheretic@gmail.com&gt; | <https://github.com/alexheretic/owned-ttf-parser> |
| `parking` | `2.2.1` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, The Rust Project Developers | <https://github.com/smol-rs/parking> |
| `parking_lot` | `0.12.5` | MIT OR Apache-2.0 | Amanieu d'Antras &lt;amanieu@gmail.com&gt; | <https://github.com/Amanieu/parking_lot> |
| `parking_lot_core` | `0.9.12` | MIT OR Apache-2.0 | Amanieu d'Antras &lt;amanieu@gmail.com&gt; | <https://github.com/Amanieu/parking_lot> |
| `parlance` | `0.1.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/parley> |
| `parley` | `0.11.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/parley> |
| `parley_data` | `0.11.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/parley> |
| `percent-encoding` | `2.3.2` | MIT OR Apache-2.0 | The rust-url developers | <https://github.com/servo/rust-url/> |
| `petgraph` | `0.8.3` | MIT OR Apache-2.0 | bluss, mitchmindtree | <https://github.com/petgraph/petgraph> |
| `pico-args` | `0.5.0` | MIT | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/pico-args> |
| `pin-project` | `1.1.13` | Apache-2.0 OR MIT | The crate authors | <https://github.com/taiki-e/pin-project> |
| `pin-project-internal` | `1.1.13` | Apache-2.0 OR MIT | The crate authors | <https://github.com/taiki-e/pin-project> |
| `pin-project-lite` | `0.2.17` | Apache-2.0 OR MIT | The crate authors | <https://github.com/taiki-e/pin-project-lite> |
| `pin-utils` | `0.1.1` | MIT OR Apache-2.0 | Josef Brandl &lt;mail@josefbrandl.de&gt; | <https://github.com/rust-lang/pin-utils> |
| `pin-weak` | `1.1.0` | MIT | Olivier Goffart &lt;ogoffart@sixtyfps.io&gt; | <https://github.com/sixtyfpsui/pin-weak> |
| `piper` | `0.2.5` | MIT OR Apache-2.0 | Stjepan Glavina &lt;stjepang@gmail.com&gt;, John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/piper> |
| `pkcs8` | `0.10.2` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/formats/tree/master/pkcs8> |
| `pkg-config` | `0.3.34` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/rust-lang/pkg-config-rs> |
| `png` | `0.18.1` | MIT OR Apache-2.0 | The image-rs Developers | <https://github.com/image-rs/image-png> |
| `polling` | `3.11.0` | Apache-2.0 OR MIT | Stjepan Glavina &lt;stjepang@gmail.com&gt;, John Nunley &lt;dev@notgull.net&gt; | <https://github.com/smol-rs/polling> |
| `pollster` | `0.4.0` | Apache-2.0/MIT | Joshua Barretto &lt;joshua.s.barretto@gmail.com&gt; | <https://github.com/zesterer/pollster> |
| `polycool` | `0.4.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/linebender/kurbo> |
| `polyval` | `0.6.2` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/universal-hashes> |
| `portable-atomic` | `1.15.0` | Apache-2.0 OR MIT | The crate authors | <https://github.com/taiki-e/portable-atomic> |
| `potential_utf` | `0.1.6` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `ppmd-rust` | `1.5.2` | CC0-1.0 OR MIT-0 | The crate authors | <https://github.com/hasenbanck/ppmd-rust> |
| `ppv-lite86` | `0.2.21` | MIT OR Apache-2.0 | The CryptoCorrosion Contributors | <https://github.com/cryptocorrosion/cryptocorrosion> |
| `presser` | `0.3.1` | MIT OR Apache-2.0 | Embark &lt;opensource@embark-studios.com&gt;, Gray Olson &lt;gray@grayolson.com | <https://github.com/EmbarkStudios/presser> |
| `prettyplease` | `0.2.37` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/prettyplease> |
| `proc-macro-crate` | `3.5.0` | MIT OR Apache-2.0 | Bastian Köcher &lt;git@kchr.de&gt; | <https://github.com/bkchr/proc-macro-crate> |
| `proc-macro2` | `1.0.107` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt;, Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/dtolnay/proc-macro2> |
| `profiling` | `1.0.18` | MIT OR Apache-2.0 | Philip Degarmo &lt;aclysma@gmail.com&gt; | <https://github.com/aclysma/profiling> |
| `pulldown-cmark` | `0.13.6` | MIT | Raph Levien &lt;raph.levien@gmail.com&gt;, Marcus Klaas de Vries &lt;mail@marcusklaas.nl&gt; | <https://github.com/raphlinus/pulldown-cmark> |
| `pxfm` | `0.1.30` | BSD-3-Clause OR Apache-2.0 | Radzivon Bartoshyk | <https://github.com/awxkee/pxfm> |
| `quick-error` | `2.0.1` | MIT/Apache-2.0 | Paul Colomiets &lt;paul@colomiets.name&gt;, Colin Kiegel &lt;kiegel@gmx.de&gt; | <http://github.com/tailhook/quick-error> |
| `quick-xml` | `0.41.0` | MIT | The crate authors | <https://github.com/tafia/quick-xml> |
| `quote` | `1.0.47` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/quote> |
| `rand` | `0.9.5` | MIT OR Apache-2.0 | The Rand Project Developers, The Rust Project Developers | <https://github.com/rust-random/rand> |
| `rand_chacha` | `0.9.0` | MIT OR Apache-2.0 | The Rand Project Developers, The Rust Project Developers, The CryptoCorrosion Contributors | <https://github.com/rust-random/rand> |
| `rand_core` | `0.6.4` | MIT OR Apache-2.0 | The Rand Project Developers, The Rust Project Developers | <https://github.com/rust-random/rand> |
| `rand_core` | `0.9.5` | MIT OR Apache-2.0 | The Rand Project Developers, The Rust Project Developers | <https://github.com/rust-random/rand> |
| `range-alloc` | `0.1.5` | MIT OR Apache-2.0 | the gfx-rs Developers | <https://github.com/gfx-rs/range-alloc> |
| `rar-reader` | `0.1.0` | BSD-2-Clause | The crate authors | <https://github.com/centrevilletech/rar-reader> |
| `raw-window-handle` | `0.6.2` | MIT OR Apache-2.0 OR Zlib | Osspial &lt;osspial@gmail.com&gt; | <https://github.com/rust-windowing/raw-window-handle> |
| `raw-window-metal` | `1.1.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-windowing/raw-window-metal> |
| `rayon` | `1.12.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rayon-rs/rayon> |
| `rayon-core` | `1.13.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rayon-rs/rayon> |
| `read-fonts` | `0.41.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/googlefonts/fontations> |
| `regex` | `1.13.1` | MIT OR Apache-2.0 | The Rust Project Developers, Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/rust-lang/regex> |
| `regex-automata` | `0.4.18` | MIT OR Apache-2.0 | The Rust Project Developers, Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/rust-lang/regex> |
| `regex-syntax` | `0.8.11` | MIT OR Apache-2.0 | The Rust Project Developers, Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/rust-lang/regex> |
| `renderdoc-sys` | `1.1.0` | MIT OR Apache-2.0 | Eyal Kalderon &lt;ebkalderon@gmail.com&gt; | <https://github.com/ebkalderon/renderdoc-rs> |
| `resvg` | `0.48.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/resvg> |
| `rgb` | `0.8.53` | MIT | Kornel Lesiński &lt;kornel@geekhood.net&gt;, James Forster &lt;james.forsterer@gmail.com&gt; | <https://github.com/kornelski/rust-rgb> |
| `ring` | `0.17.14` | Apache-2.0 AND ISC | The crate authors | <https://github.com/briansmith/ring> |
| `rowan` | `0.17.0` | MIT OR Apache-2.0 | Aleksey Kladov &lt;aleksey.kladov@gmail.com&gt; | <https://github.com/rust-analyzer/rowan> |
| `roxmltree` | `0.21.2` | MIT OR Apache-2.0 | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/roxmltree> |
| `rspolib` | `0.1.2` | MIT | The crate authors | <https://github.com/mondeja/rspolib> |
| `rusqlite` | `0.32.1` | MIT | The rusqlite developers | <https://github.com/rusqlite/rusqlite> |
| `rustc-hash` | `1.1.0` | Apache-2.0/MIT | The Rust Project Developers | <https://github.com/rust-lang-nursery/rustc-hash> |
| `rustc-hash` | `2.1.3` | Apache-2.0 OR MIT | The Rust Project Developers | <https://github.com/rust-lang/rustc-hash> |
| `rustc_version` | `0.4.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/djc/rustc-version-rs> |
| `rustix` | `0.38.44` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Dan Gohman &lt;dev@sunfishcode.online&gt;, Jakub Konka &lt;kubkon@jakubkonka.com&gt; | <https://github.com/bytecodealliance/rustix> |
| `rustix` | `1.1.6` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Dan Gohman &lt;dev@sunfishcode.online&gt;, Jakub Konka &lt;kubkon@jakubkonka.com&gt; | <https://github.com/bytecodealliance/rustix> |
| `rustls` | `0.23.46` | Apache-2.0 OR ISC OR MIT | The crate authors | <https://github.com/rustls/rustls> |
| `rustls-pki-types` | `1.15.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rustls/pki-types> |
| `rustls-webpki` | `0.103.16` | ISC | The crate authors | <https://github.com/rustls/webpki> |
| `rustversion` | `1.0.23` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/rustversion> |
| `rusty-xinput` | `1.3.0` | Zlib OR Apache-2.0 OR MIT | Lokathor &lt;zefria@gmail.com&gt; | <https://github.com/Lokathor/rusty-xinput> |
| `same-file` | `1.0.6` | Unlicense/MIT | Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/BurntSushi/same-file> |
| `scoped-tls` | `1.0.1` | MIT/Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/alexcrichton/scoped-tls> |
| `scoped-tls-hkt` | `0.1.5` | MIT/Apache-2.0 | Diggory Blake &lt;diggsey@googlemail.com&gt; | <https://github.com/Diggsey/scoped-tls-hkt> |
| `scopeguard` | `1.2.0` | MIT OR Apache-2.0 | bluss | <https://github.com/bluss/scopeguard> |
| `sctk-adwaita` | `0.10.1` | MIT | Poly &lt;marynczak.bartlomiej@gmail.com&gt; | <https://github.com/PolyMeilex/sctk-adwaita> |
| `semver` | `1.0.28` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/semver> |
| `serde` | `1.0.229` | MIT OR Apache-2.0 | Erick Tryzelaar &lt;erick.tryzelaar@gmail.com&gt;, David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/serde-rs/serde> |
| `serde_core` | `1.0.229` | MIT OR Apache-2.0 | Erick Tryzelaar &lt;erick.tryzelaar@gmail.com&gt;, David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/serde-rs/serde> |
| `serde_derive` | `1.0.229` | MIT OR Apache-2.0 | Erick Tryzelaar &lt;erick.tryzelaar@gmail.com&gt;, David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/serde-rs/serde> |
| `serde_json` | `1.0.154` | MIT OR Apache-2.0 | The crate authors | <https://github.com/serde-rs/json> |
| `serde_repr` | `0.1.21` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/serde-repr> |
| `serde_spanned` | `1.1.3` | MIT OR Apache-2.0 | The crate authors | <https://github.com/toml-rs/toml> |
| `sevenz-rust2` | `0.27.0` | Apache-2.0 | The crate authors | <https://github.com/hasenbanck/sevenz-rust> |
| `sha1` | `0.10.7` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/hashes> |
| `sha2` | `0.10.9` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/hashes> |
| `shlex` | `1.3.0` | MIT OR Apache-2.0 | comex &lt;comexk@gmail.com&gt;, Fenhl &lt;fenhl@fenhl.net&gt;, Adrian Taylor &lt;adetaylor@chromium.org&gt;, Alex Touchet &lt;alextouchet@outlook.com&gt;, Daniel Parks &lt;dp+git@oxidized.org&gt;, Garrett Berg &lt;googberg@gmail.com&gt; | <https://github.com/comex/rust-shlex> |
| `shlex` | `2.0.1` | MIT OR Apache-2.0 | comex &lt;comexk@gmail.com&gt;, Fenhl &lt;fenhl@fenhl.net&gt;, Adrian Taylor &lt;adetaylor@chromium.org&gt;, Alex Touchet &lt;alextouchet@outlook.com&gt;, Daniel Parks &lt;dp+git@oxidized.org&gt;, Garrett Berg &lt;googberg@gmail.com&gt; | <https://github.com/comex/rust-shlex> |
| `signal-hook-registry` | `1.4.8` | MIT OR Apache-2.0 | Michal 'vorner' Vaner &lt;vorner@vorner.cz&gt;, Masaki Hara &lt;ackie.h.gmai@gmail.com&gt; | <https://github.com/vorner/signal-hook> |
| `signature` | `2.2.0` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/traits/tree/master/signature> |
| `simd-adler32` | `0.3.10` | MIT | Marvin Countryman &lt;me@maar.vin&gt; | <https://github.com/mcountryman/simd-adler32> |
| `simplecss` | `0.2.2` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/simplecss> |
| `siphasher` | `1.0.4` | MIT OR Apache-2.0 | Frank Denis &lt;github@pureftpd.org&gt; | <https://github.com/jedisct1/rust-siphash> |
| `skia-bindings` | `0.153.3` | MIT | LongYinan &lt;lynweklm@gmail.com&gt;, Armin Sander &lt;armin@replicator.org&gt; | <https://github.com/rust-skia/rust-skia> |
| `skia-safe` | `0.153.3` | MIT | Armin Sander &lt;armin@replicator.org&gt; | <https://github.com/rust-skia/rust-skia> |
| `skrifa` | `0.44.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/googlefonts/fontations> |
| `slab` | `0.4.12` | MIT | Carl Lerche &lt;me@carllerche.com&gt; | <https://github.com/tokio-rs/slab> |
| `slint` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `slint-build` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `slint-macros` | `1.18.1` | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `slotmap` | `1.1.1` | Zlib | Orson Peters &lt;orsonpeters@gmail.com&gt; | <https://github.com/orlp/slotmap> |
| `smallvec` | `1.16.5` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/rust-smallvec> |
| `smithay-client-toolkit` | `0.19.2` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt;, i509VCB &lt;mail@i509.me&gt;, Ashley Wulber &lt;ashley@system76.com&gt; | <https://github.com/smithay/client-toolkit> |
| `smol_str` | `0.2.2` | MIT OR Apache-2.0 | Aleksey Kladov &lt;aleksey.kladov@gmail.com&gt; | <https://github.com/rust-analyzer/smol_str> |
| `smol_str` | `0.3.7` | MIT OR Apache-2.0 | Aleksey Kladov &lt;aleksey.kladov@gmail.com&gt;, Lukas Wirth &lt;lukastw97@gmail.com&gt; | <https://github.com/rust-lang/rust-analyzer/tree/master/lib/smol_str> |
| `snafu` | `0.8.9` | MIT OR Apache-2.0 | Jake Goulding &lt;jake.goulding@gmail.com&gt; | <https://github.com/shepmaster/snafu> |
| `snafu-derive` | `0.8.9` | MIT OR Apache-2.0 | Jake Goulding &lt;jake.goulding@gmail.com&gt; | <https://github.com/shepmaster/snafu> |
| `socket2` | `0.6.5` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt;, Thomas de Zeeuw &lt;thomasdezeeuw@gmail.com&gt; | <https://github.com/rust-lang/socket2> |
| `softbuffer` | `0.4.8` | MIT OR Apache-2.0 | The crate authors | <https://github.com/rust-windowing/softbuffer> |
| `sp-fidelity` | `0.3.5` | MIT | The crate authors | <https://github.com/stevepryde/sp-fidelity> |
| `spin_on` | `0.1.1` | Apache-2.0 OR MIT | paulkernfeld &lt;me@paulkernfeld.com&gt; | - |
| `spirv` | `0.4.0+sdk-1.4.341.0` | Apache-2.0 | Lei Zhang &lt;antiagainst@gmail.com&gt; | <https://github.com/gfx-rs/rspirv> |
| `spki` | `0.7.3` | Apache-2.0 OR MIT | RustCrypto Developers | <https://github.com/RustCrypto/formats/tree/master/spki> |
| `stable_deref_trait` | `1.2.1` | MIT OR Apache-2.0 | Robert Grosse &lt;n210241048576@gmail.com&gt; | <https://github.com/storyyeller/stable_deref_trait> |
| `static_assertions` | `1.1.0` | MIT OR Apache-2.0 | Nikolai Vazquez | <https://github.com/nvzqz/static-assertions-rs> |
| `strict-num` | `0.1.1` | MIT | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/strict-num> |
| `strum` | `0.28.0` | MIT | Peter Glotfelty &lt;peter.glotfelty@microsoft.com&gt; | <https://github.com/Peternator7/strum> |
| `strum_macros` | `0.28.0` | MIT | Peter Glotfelty &lt;peter.glotfelty@microsoft.com&gt; | <https://github.com/Peternator7/strum> |
| `subtle` | `2.6.1` | BSD-3-Clause | Isis Lovecruft &lt;isis@patternsinthevoid.net&gt;, Henry de Valence &lt;hdevalence@hdevalence.ca&gt; | <https://github.com/dalek-cryptography/subtle> |
| `svgtypes` | `0.16.2` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/svgtypes> |
| `swash` | `0.2.10` | Apache-2.0 OR MIT | Chad Brokaw &lt;cbrokaw@gmail.com&gt; | <https://github.com/dfrg/swash> |
| `syn` | `2.0.119` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/syn> |
| `syn` | `3.0.9` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/syn> |
| `synstructure` | `0.14.0` | MIT | Nika Layzell &lt;nika@thelayzells.com&gt; | <https://github.com/mystor/synstructure> |
| `sys-locale` | `0.3.2` | MIT OR Apache-2.0 | 1Password | <https://github.com/1Password/sys-locale> |
| `taffy` | `0.10.1` | MIT | Alice Cecile &lt;alice.i.cecile@gmail.com&gt;, Johnathan Kelley &lt;jkelleyrtp@gmail.com&gt;, Nico Burns &lt;nico@nicoburns.com&gt; | <https://github.com/DioxusLabs/taffy> |
| `tar` | `0.4.46` | MIT OR Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt; | <https://github.com/composefs/tar-rs> |
| `tempfile` | `3.27.0` | MIT OR Apache-2.0 | Steven Allen &lt;steven@stebalien.com&gt;, The Rust Project Developers, Ashley Mannix &lt;ashleymannix@live.com.au&gt;, Jason White &lt;me@jasonwhite.io&gt; | <https://github.com/Stebalien/tempfile> |
| `termcolor` | `1.4.1` | Unlicense OR MIT | Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/BurntSushi/termcolor> |
| `text-size` | `1.1.1` | MIT OR Apache-2.0 | Aleksey Kladov &lt;aleksey.kladov@gmail.com&gt;, Christopher Durham (CAD97) &lt;cad97@cad97.com&gt; | <https://github.com/rust-analyzer/text-size> |
| `thiserror` | `1.0.69` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/thiserror> |
| `thiserror` | `2.0.21` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/thiserror> |
| `thiserror-impl` | `1.0.69` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/thiserror> |
| `thiserror-impl` | `2.0.21` | MIT OR Apache-2.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/thiserror> |
| `tiny-skia` | `0.11.4` | BSD-3-Clause | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/tiny-skia> |
| `tiny-skia` | `0.12.0` | BSD-3-Clause | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/linebender/tiny-skia> |
| `tiny-skia-path` | `0.11.4` | BSD-3-Clause | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/tiny-skia/tree/master/path> |
| `tiny-skia-path` | `0.12.0` | BSD-3-Clause | Yevhenii Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/linebender/tiny-skia/tree/master/path> |
| `tiny-xlib` | `0.2.5` | MIT OR Apache-2.0 OR Zlib | John Nunley &lt;dev@notgull.net&gt; | <https://github.com/rust-windowing/tiny-xlib> |
| `tinystr` | `0.8.5` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `tinyvec` | `1.13.3` | Zlib OR Apache-2.0 OR MIT | Lokathor &lt;zefria@gmail.com&gt; | <https://github.com/Lokathor/tinyvec> |
| `tokio` | `1.54.1` | MIT | Tokio Contributors &lt;team@tokio.rs&gt; | <https://github.com/tokio-rs/tokio> |
| `tokio-macros` | `2.7.2` | MIT | Tokio Contributors &lt;team@tokio.rs&gt; | <https://github.com/tokio-rs/tokio> |
| `toml` | `1.2.1+spec-1.1.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/toml-rs/toml> |
| `toml_datetime` | `1.1.3+spec-1.1.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/toml-rs/toml> |
| `toml_edit` | `0.25.19+spec-1.1.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/toml-rs/toml> |
| `toml_parser` | `1.1.5+spec-1.1.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/toml-rs/toml> |
| `toml_writer` | `1.2.0+spec-1.1.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/toml-rs/toml> |
| `tracing` | `0.1.44` | MIT | Eliza Weisman &lt;eliza@buoyant.io&gt;, Tokio Contributors &lt;team@tokio.rs&gt; | <https://github.com/tokio-rs/tracing> |
| `tracing-attributes` | `0.1.31` | MIT | Tokio Contributors &lt;team@tokio.rs&gt;, Eliza Weisman &lt;eliza@buoyant.io&gt;, David Barsky &lt;dbarsky@amazon.com&gt; | <https://github.com/tokio-rs/tracing> |
| `tracing-core` | `0.1.36` | MIT | Tokio Contributors &lt;team@tokio.rs&gt; | <https://github.com/tokio-rs/tracing> |
| `tree_magic_mini` | `3.2.2` | MIT | Matt Brubeck &lt;mbrubeck@limpet.net&gt;, Allison Hancock &lt;aahancoc@umich.edu&gt; | <https://github.com/mbrubeck/tree_magic/> |
| `ttf-parser` | `0.25.1` | MIT OR Apache-2.0 | Caleb Maclennan &lt;caleb@alerque.com&gt;, Laurenz Stampfl &lt;laurenz.stampfl@gmail.com&gt;, Yevhenii Reizner &lt;razrfalcon@gmail.com&gt;, خالد حسني (Khaled Hosny) &lt;khaled@aliftype.com&gt; | <https://github.com/harfbuzz/ttf-parser> |
| `tungstenite` | `0.26.2` | MIT OR Apache-2.0 | Alexey Galakhov, Daniel Abramov | <https://github.com/snapview/tungstenite-rs> |
| `typed-index-collections` | `3.5.0` | MIT OR Apache-2.0 | Andrey Zheleznov &lt;zheland.net@gmail.com&gt; | <https://github.com/zheland/typed-index-collections> |
| `typenum` | `1.20.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/paholg/typenum> |
| `uds_windows` | `1.2.1` | MIT | Azure IoT Edge Devs, Harald Hoyer &lt;harald@redhat.com&gt; | <https://github.com/haraldh/rust_uds_windows> |
| `unicase` | `2.10.0` | MIT OR Apache-2.0 | Sean McArthur &lt;sean@seanmonstar.com&gt; | <https://github.com/seanmonstar/unicase> |
| `unicode-bidi` | `0.3.18` | MIT OR Apache-2.0 | The Servo Project Developers | <https://github.com/servo/unicode-bidi> |
| `unicode-ident` | `1.0.27` | (MIT OR Apache-2.0) AND Unicode-3.0 | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/unicode-ident> |
| `unicode-linebreak` | `0.1.5` | Apache-2.0 | Axel Forsman &lt;axelsfor@gmail.com&gt; | <https://github.com/axelf4/unicode-linebreak> |
| `unicode-script` | `0.5.9` | MIT OR Apache-2.0 | Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-rs/unicode-script> |
| `unicode-segmentation` | `1.13.3` | MIT OR Apache-2.0 | kwantam &lt;kwantam@gmail.com&gt;, Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-rs/unicode-segmentation> |
| `unicode-vo` | `0.1.0` | MIT/Apache-2.0 | Evgeniy Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/unicode-vo> |
| `unicode-width` | `0.2.3` | MIT OR Apache-2.0 | kwantam &lt;kwantam@gmail.com&gt;, Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-rs/unicode-width> |
| `unicode-xid` | `0.2.6` | MIT OR Apache-2.0 | erick.tryzelaar &lt;erick.tryzelaar@gmail.com&gt;, kwantam &lt;kwantam@gmail.com&gt;, Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-rs/unicode-xid> |
| `universal-hash` | `0.5.1` | MIT OR Apache-2.0 | RustCrypto Developers | <https://github.com/RustCrypto/traits> |
| `untrusted` | `0.9.0` | ISC | Brian Smith &lt;brian@briansmith.org&gt; | <https://github.com/briansmith/untrusted> |
| `unty` | `0.0.4` | MIT OR Apache-2.0 | Victor Koenders &lt;bincode@trang.ar&gt; | <https://github.com/bincode-org/unty> |
| `ureq` | `3.5.1` | MIT OR Apache-2.0 | Martin Algesten &lt;martin@algesten.se&gt;, Jacob Hoffman-Andrews &lt;ureq@hoffman-andrews.com&gt; | <https://github.com/algesten/ureq> |
| `ureq-proto` | `0.7.1` | MIT OR Apache-2.0 | Martin Algesten &lt;martin@algesten.se&gt; | <https://github.com/algesten/ureq-proto> |
| `url` | `2.5.8` | MIT OR Apache-2.0 | The rust-url developers | <https://github.com/servo/rust-url> |
| `usvg` | `0.48.1` | Apache-2.0 OR MIT | The crate authors | <https://github.com/linebender/resvg> |
| `utf-8` | `0.7.6` | MIT OR Apache-2.0 | Simon Sapin &lt;simon.sapin@exyr.org&gt; | <https://github.com/SimonSapin/rust-utf8> |
| `utf8-zero` | `0.8.1` | MIT OR Apache-2.0 | Simon Sapin &lt;simon.sapin@exyr.org&gt;, Martin Algesten &lt;martin@algesten.se&gt; | <https://github.com/algesten/utf8-zero> |
| `utf8_iter` | `1.1.0` | Apache-2.0 OR MIT | Henri Sivonen &lt;hsivonen@hsivonen.fi&gt; | <https://github.com/hsivonen/utf8_iter> |
| `utf_types` | `1.0.0` | Apache-2.0 OR MIT | Henri Sivonen &lt;hsivonen@hsivonen.fi&gt; | <https://github.com/hsivonen/utf_types> |
| `uuid` | `1.29.2` | Apache-2.0 OR MIT | The crate authors | <https://github.com/uuid-rs/uuid> |
| `vcpkg` | `0.2.15` | MIT/Apache-2.0 | Jim McGrath &lt;jimmc2@gmail.com&gt; | <https://github.com/mcgoo/vcpkg-rs> |
| `vec_map` | `0.8.2` | MIT/Apache-2.0 | Alex Crichton &lt;alex@alexcrichton.com&gt;, Jorge Aparicio &lt;japaricious@gmail.com&gt;, Alexis Beingessner &lt;a.beingessner@gmail.com&gt; and contributors | <https://github.com/contain-rs/vec-map> |
| `version_check` | `0.9.5` | MIT/Apache-2.0 | Sergio Benitez &lt;sb@sergio.bz&gt; | <https://github.com/SergioBenitez/version_check> |
| `vtable` | `0.5.0` | MIT OR Apache-2.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `vtable-macro` | `0.5.0` | MIT OR Apache-2.0 | Slint Developers &lt;info@slint.dev&gt; | <https://github.com/slint-ui/slint> |
| `wayland-backend` | `0.3.17` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-client` | `0.31.15` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-csd-frame` | `0.3.0` | MIT | Kirill Chibisov &lt;contact@kchibisov.com&gt; | <https://github.com/rust-windowing/wayland-csd-frame> |
| `wayland-cursor` | `0.31.14` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-protocols` | `0.32.13` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-protocols-plasma` | `0.3.12` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-protocols-wlr` | `0.3.12` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-scanner` | `0.31.11` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `wayland-sys` | `0.31.11` | MIT | Elinor Berger &lt;elinor@safaradeg.net&gt; | <https://github.com/smithay/wayland-rs> |
| `webbrowser` | `1.2.6` | MIT OR Apache-2.0 | Amod Malviya @amodm | <https://github.com/amodm/webbrowser-rs> |
| `webpki-roots` | `0.26.11` | CDLA-Permissive-2.0 | The crate authors | <https://github.com/rustls/webpki-roots> |
| `webpki-roots` | `1.0.11` | CDLA-Permissive-2.0 | The crate authors | <https://github.com/rustls/webpki-roots> |
| `weezl` | `0.1.12` | MIT OR Apache-2.0 | The image-rs Developers | <https://github.com/image-rs/weezl> |
| `wgpu` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `wgpu-core` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `wgpu-core-deps-apple` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `wgpu-core-deps-windows-linux-android` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `wgpu-hal` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `wgpu-naga-bridge` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `wgpu-types` | `30.0.1` | MIT OR Apache-2.0 | gfx-rs developers | <https://github.com/gfx-rs/wgpu> |
| `winapi` | `0.3.9` | MIT/Apache-2.0 | Peter Atashian &lt;retep998@gmail.com&gt; | <https://github.com/retep998/winapi-rs> |
| `winapi-util` | `0.1.11` | Unlicense OR MIT | Andrew Gallant &lt;jamslam@gmail.com&gt; | <https://github.com/BurntSushi/winapi-util> |
| `windows` | `0.54.0` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `windows` | `0.62.2` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-collections` | `0.3.2` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-core` | `0.54.0` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `windows-core` | `0.62.2` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-future` | `0.3.2` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-implement` | `0.60.2` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-interface` | `0.59.3` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-link` | `0.2.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-numerics` | `0.3.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-result` | `0.1.2` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `windows-result` | `0.4.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-strings` | `0.5.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-sys` | `0.52.0` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `windows-sys` | `0.61.2` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows-targets` | `0.52.6` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `windows-threading` | `0.2.1` | MIT OR Apache-2.0 | The crate authors | <https://github.com/microsoft/windows-rs> |
| `windows_x86_64_gnu` | `0.52.6` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `windows_x86_64_msvc` | `0.52.6` | MIT OR Apache-2.0 | Microsoft | <https://github.com/microsoft/windows-rs> |
| `winit` | `0.30.13` | Apache-2.0 | The winit contributors, Pierre Krieger &lt;pierre.krieger1708@gmail.com&gt; | <https://github.com/rust-windowing/winit> |
| `winnow` | `1.0.5` | MIT | The crate authors | <https://github.com/winnow-rs/winnow> |
| `wl-clipboard-rs` | `0.9.5` | MIT OR Apache-2.0 | Ivan Molodetskikh &lt;yalterz@gmail.com&gt; | <https://github.com/YaLTeR/wl-clipboard-rs> |
| `write-fonts` | `0.50.0` | MIT OR Apache-2.0 | The crate authors | <https://github.com/googlefonts/fontations> |
| `writeable` | `0.6.4` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `x11-dl` | `2.21.0` | MIT | daggerbot &lt;daggerbot@gmail.com&gt;, Erle Pereira &lt;erle@erlepereira.com&gt;, AltF02 &lt;contact@altf2.dev&gt; | <https://github.com/AltF02/x11-rs.git> |
| `x11rb` | `0.13.2` | MIT OR Apache-2.0 | Uli Schlachter &lt;psychon@znc.in&gt;, Eduardo Sánchez Muñoz &lt;eduardosm-dev@e64.io&gt;, notgull &lt;jtnunley01@gmail.com&gt; | <https://github.com/psychon/x11rb> |
| `x11rb-protocol` | `0.13.2` | MIT OR Apache-2.0 | Uli Schlachter &lt;psychon@znc.in&gt;, Eduardo Sánchez Muñoz &lt;eduardosm-dev@e64.io&gt;, notgull &lt;jtnunley01@gmail.com&gt; | <https://github.com/psychon/x11rb> |
| `x25519-dalek` | `2.0.1` | BSD-3-Clause | Isis Lovecruft &lt;isis@patternsinthevoid.net&gt;, DebugSteven &lt;debugsteven@gmail.com&gt;, Henry de Valence &lt;hdevalence@hdevalence.ca&gt; | <https://github.com/dalek-cryptography/curve25519-dalek/tree/main/x25519-dalek> |
| `xattr` | `1.7.0` | MIT OR Apache-2.0 | Steven Allen &lt;steven@stebalien.com&gt; | <https://github.com/Stebalien/xattr> |
| `xcursor` | `0.3.11` | MIT | Samuele Esposito | <https://github.com/esposm03/xcursor-rs> |
| `xkbcommon-dl` | `0.4.2` | MIT | Francesca Frangipane &lt;francesca@comfysoft.net&gt; | <https://github.com/rust-windowing/xkbcommon-dl> |
| `xkeysym` | `0.2.1` | MIT OR Apache-2.0 OR Zlib | John Nunley &lt;jtnunley01@gmail.com&gt; | <https://github.com/notgull/xkeysym> |
| `xml-rs` | `0.8.29` | MIT | Vladimir Matveev &lt;vmatveev@citrine.cc&gt; | <https://github.com/kornelski/xml-rs> |
| `xmlwriter` | `0.1.0` | MIT | Evgeniy Reizner &lt;razrfalcon@gmail.com&gt; | <https://github.com/RazrFalcon/xmlwriter> |
| `yazi` | `0.2.2` | Apache-2.0 OR MIT | Chad Brokaw &lt;cbrokaw@gmail.com&gt; | <https://github.com/dfrg/yazi> |
| `yeslogic-fontconfig-sys` | `6.0.1` | MIT | Austin Bonander &lt;austin.bonander@gmail.com&gt;, The Servo Project Developers, YesLogic Pty. Ltd. &lt;info@yeslogic.com&gt; | <https://github.com/yeslogic/fontconfig-rs> |
| `yoke` | `0.8.4` | Unicode-3.0 | Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-org/icu4x> |
| `yoke-derive` | `0.8.4` | Unicode-3.0 | Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-org/icu4x> |
| `zbus` | `5.19.0` | MIT | Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/z-galaxy/zbus/> |
| `zbus_macros` | `5.19.0` | MIT | Marc-André Lureau &lt;marcandre.lureau@redhat.com&gt;, Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/z-galaxy/zbus/> |
| `zbus_names` | `4.3.5` | MIT | Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/z-galaxy/zbus/> |
| `zcheapstr` | `1.2.0` | MIT | Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/z-galaxy/zcheapstr/> |
| `zeno` | `0.3.3` | Apache-2.0 OR MIT | Chad Brokaw &lt;cbrokaw@gmail.com&gt; | <https://github.com/dfrg/zeno> |
| `zerocopy` | `0.8.63` | BSD-2-Clause OR Apache-2.0 OR MIT | The crate authors | <https://github.com/google/zerocopy> |
| `zerocopy-derive` | `0.8.63` | BSD-2-Clause OR Apache-2.0 OR MIT | The crate authors | <https://github.com/google/zerocopy> |
| `zerofrom` | `0.1.8` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `zerofrom-derive` | `0.1.8` | Unicode-3.0 | Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-org/icu4x> |
| `zeroize` | `1.9.1` | Apache-2.0 OR MIT | The RustCrypto Project Developers | <https://github.com/RustCrypto/utils> |
| `zeroize_derive` | `1.5.0` | Apache-2.0 OR MIT | The RustCrypto Project Developers | <https://github.com/RustCrypto/utils> |
| `zerotrie` | `0.2.5` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `zerovec` | `0.11.9` | Unicode-3.0 | The ICU4X Project Developers | <https://github.com/unicode-org/icu4x> |
| `zerovec-derive` | `0.11.7` | Unicode-3.0 | Manish Goregaokar &lt;manishsmail@gmail.com&gt; | <https://github.com/unicode-org/icu4x> |
| `zlib-rs` | `0.6.8` | Zlib | The crate authors | <https://github.com/trifectatechfoundation/zlib-rs> |
| `zmij` | `1.0.23` | MIT | David Tolnay &lt;dtolnay@gmail.com&gt; | <https://github.com/dtolnay/zmij> |
| `zune-core` | `0.5.3` | MIT OR Apache-2.0 OR Zlib | The crate authors | <https://github.com/etemesi254/zune-image> |
| `zune-jpeg` | `0.5.15` | MIT OR Apache-2.0 OR Zlib | caleb &lt;etemesicaleb@gmail.com&gt; | <https://github.com/etemesi254/zune-image/tree/dev/crates/zune-jpeg> |
| `zvariant` | `5.15.1` | MIT | Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/z-galaxy/zbus/> |
| `zvariant_derive` | `5.15.1` | MIT | Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt; | <https://github.com/z-galaxy/zbus/> |
| `zvariant_utils` | `4.2.0` | MIT | Zeeshan Ali Khan &lt;zeeshanak@gnome.org&gt;, turbocooler &lt;turbocooler@cocaine.ninja&gt; | <https://github.com/z-galaxy/zbus/> |
<!-- END CARGO METADATA CRATES -->

## Tools bundled in desktop packages

The desktop packages include these programs, fetched by
`build/native/fetch-toolchain.py` and each checked against a pinned checksum, to
prepare game data on the player's machine. The preparation tools run them as
separate programs (through command lines and pipes); none of them is linked into
Battlefront Eternal.

### FFmpeg

`resources/toolchain/bin/ffmpeg` is the `ffmpeg` program of FFmpeg, built by
this project from pinned sources with only what the preparation tools use
(`build/toolchain/ffmpeg.py`, `build/toolchain/ffmpeg.json`,
`.github/workflows/toolchain.yml`). It is configured without `--enable-gpl` and
without `--enable-nonfree`, so it is licensed under the GNU Lesser General
Public License version 2.1 or later.

| Component | Version | License | Home |
| --- | --- | --- | --- |
| FFmpeg | 8.1.4 (release/8.1 branch, commit 8524289d26) | LGPL-2.1-or-later | <https://ffmpeg.org> |
| libopus (linked into it) | 1.6.1-103-gf1afc422 (commit f1afc4222a) | BSD-3-Clause | <https://opus-codec.org> |
| libsoxr (linked into it) | 0.1.3 | LGPL-2.1-or-later | <https://sourceforge.net/projects/soxr/> |

This software uses code of FFmpeg licensed under the LGPLv2.1, and its source
can be downloaded from the project's toolchain release:
<https://github.com/centrevilletech/battlefront-eternal/releases/tag/toolchain-1>.
That release holds the complete corresponding source of the programs it
publishes: FFmpeg, libopus and libsoxr as source archives, the build script with
its configure line, and the SHA-256 checksum of every file. Each preview release
on GitHub carries the same source files.

The license texts: `licenses/LGPL-2.1.txt` (FFmpeg and libsoxr),
`licenses/libopus-BSD-3-Clause.txt` (libopus, with the royalty-free patent
licenses Opus is subject to) and `licenses/libsoxr.txt` (libsoxr, with the
notices of its pffft and fft4g files). This software is based in part on the
work of the Independent JPEG Group: FFmpeg's libavcodec includes three files
derived from libjpeg (`jfdctfst.c`, `jfdctint_template.c`, `jrevdct.c`).

### Python and its modules

| Component | License | Source |
| --- | --- | --- |
| CPython 3.13.16 (python-build-standalone 20261009) | Python Software Foundation License 2.0; its license and the PSF copyright notice ship unchanged in `toolchain/python/lib/python3.13/LICENSE.txt` (Windows: `toolchain/python/LICENSE.txt`) | <https://www.python.org>, <https://github.com/astral-sh/python-build-standalone> |
| Libraries python-build-standalone builds into CPython: OpenSSL 3 (Apache-2.0), libffi (MIT), zlib (Zlib), bzip2, XZ Utils liblzma, SQLite (public domain), mpdecimal (BSD-2-Clause), Expat (MIT), libedit (BSD-3-Clause), ncurses (X11), libuuid (BSD-3-Clause), Tcl/Tk and Tix (TCL), libX11, libXau and libxcb (MIT/X11 style) | as named; the texts are in `licenses/python-standalone-*.txt` | the python-build-standalone repository at tag 20261009 |
| Pillow 13.0.0 | MIT-CMU (HPND) | <https://github.com/python-pillow/Pillow> |
| NumPy 2.5.3, SciPy 1.18.1 | BSD-3-Clause. Their wheels also carry OpenBLAS and LAPACK (BSD-3-Clause), the GCC runtime library libgfortran (GPL-3.0-or-later with the GCC Runtime Library Exception 3.1) and libquadmath (LGPL-2.1-or-later); the texts are in each package's `.dist-info` folder | <https://numpy.org>, <https://scipy.org> |
| python-soundfile 0.14.0, with libsndfile 1.2.2 | BSD-3-Clause; libsndfile LGPL-2.1-or-later (its text is in `_soundfile_data/COPYING`) | <https://github.com/bastibe/python-soundfile>, <https://github.com/libsndfile/libsndfile> |
| python-soxr 1.1.0, with libsoxr | LGPL-2.1-or-later | <https://github.com/dofuuz/python-soxr> |
| cffi 2.1.1, pycparser 3.12, typing-extensions 4.16.0 | MIT; BSD-3-Clause; PSF-2.0 | <https://pypi.org> |

### KTX-Software

| Component | License | Source |
| --- | --- | --- |
| KTX-Software 4.4.2 (Khronos Group) | Apache-2.0 | <https://github.com/KhronosGroup/KTX-Software> |

## Downloaded on the player's machine

`tools/make_binaural.py` downloads the SADIE II database's D1 head-related
impulse responses (University of York, Apache-2.0) and uses
[spaudiopy](https://github.com/chris-hld/spaudiopy) (MIT) to build the
headphone decoder. Neither is stored in this repository.

## Acknowledgments

[swbf-unmunge](https://github.com/PrismaticFlower/swbf-unmunge) by
PrismaticFlower (MIT) was a valuable reference: some property-name spellings
were checked against its name list, and its PATH decoder helped cross-check
the path reader. The 2005 chunk reader ports listed above use its MIT license.
Of the 193 stock interface hashes in `tools/zero_hud2.py`, 172 spellings match
its dictionary exactly and 20 match after case folding. `LoadDisplay` comes
from `tools/zero_shell.py`.

Copyright (c) 2017-2019 PrismaticFlower

[lua5.0-swbf2-x64](https://github.com/Ben1138/lua5.0-swbf2-x64) (GPL-3.0) was
used as a reference to cross-check the 2005 game's Lua 5.0 header sizes,
32-bit float number type, and `MAXSTACK = 128` register/constant split. No
code from it is included.

[SWBF2-Lua-API](https://github.com/marth8880/SWBF2-Lua-API) (GPL-3.0)
documents two of the host function names that the recording host in
`rust/bfe-script/src/recorder.rs` uses, `OpenAudioStream` and `ScriptPreInit`.
No list, code or other material from it is included.

## MIT License

The components above marked MIT are provided under the following terms, with
the copyright notices listed above:

> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to
> deal in the Software without restriction, including without limitation the
> rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
> sell copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in
> all copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
> FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
> IN THE SOFTWARE.

## BSD-3-Clause License (V8)

The V8 code above is provided under the following terms:

> Copyright 2014, the V8 project authors. All rights reserved.
> Redistribution and use in source and binary forms, with or without
> modification, are permitted provided that the following conditions are
> met:
>
> * Redistributions of source code must retain the above copyright
>   notice, this list of conditions and the following disclaimer.
> * Redistributions in binary form must reproduce the above
>   copyright notice, this list of conditions and the following
>   disclaimer in the documentation and/or other materials provided
>   with the distribution.
> * Neither the name of Google Inc. nor the names of its
>   contributors may be used to endorse or promote products derived
>   from this software without specific prior written permission.
>
> THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
> "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
> LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
> A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
> OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
> SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
> LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
> DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
> THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
> (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
> OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

## BSD-3-Clause License (Chromium audio)

```
// Copyright 2015 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
> this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## WebKit two-clause license (HRTF implementation)

```text
Copyright (C) 2010 Google Inc. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:
1.  Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.
2.  Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY APPLE INC. AND ITS CONTRIBUTORS ``AS IS'' AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL APPLE INC. OR ITS CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH
DAMAGE.
```
