// Source-owned programs. Names belong to a family, independently of the draw
// kind and pass numbers. The manifest also declares browser phase layouts.
use crate::{core::{Core, MultiDraw}, shader::Kind};
use glow::HasContext;
#[path = "program_catalog.rs"]
mod catalog;

pub struct Spec {
    pub key: &'static str,
    pub kind: Kind,
    pub vertex_prefix: &'static str,
    pub fragment_prefix: &'static str,
    pub expanded: bool,
    pub lamps: bool,
    // Line (vertex, fragment) at which a shadowed twin inserts the shadow defines
    // into the unshadowed source it shares; None for a program with its own text.
    pub shadow_at: Option<(usize, usize)>,
    // Each stage's text as ordered parts, concatenated before compiling (the
    // actor family's shared chunks; one part for every other family).
    pub vertex: &'static [&'static str],
    pub fragment: &'static [&'static str],
    pub attributes: &'static [(&'static str, u32)],
    pub uniforms: &'static [(&'static str, u32)],
    pub uniform_sizes: &'static [(&'static str, u32)],
}

// These programs use ShaderMaterial's small, explicit GLSL vocabulary. No
// colour-space, tone-map or lighting chunks are injected. Arithmetic in the
// bodies is unchanged from render-passes, graphics, fxaa, upscaler and batch.
const PREFIX: &str = "#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler2D;\nprecision highp sampler2DShadow;\nprecision highp samplerCube;\nprecision highp sampler3D;\nprecision highp sampler2DArray;\nprecision highp isampler2D;\nprecision highp isampler3D;\nprecision highp isamplerCube;\nprecision highp isampler2DArray;\nprecision highp usampler2D;\nprecision highp usampler3D;\nprecision highp usamplerCube;\nprecision highp usampler2DArray;\n";
// No macro here or in a shader carries the name of a keyword or a built-in of another GLSL
// version (three's `#define varying in`, `#define texture2D texture`, `#define gl_FragColor ...`):
// the bodies say `in`, `out`, `texture` and `pc_fragColor` themselves. tools/shader_lint.py
// refuses any name of ours that some version of GLSL keeps for itself.
const VERTEX: &str = "uniform mat4 modelViewMatrix;\nuniform mat4 projectionMatrix;\nin vec3 position;\nin vec2 uv;\n";
const FRAGMENT: &str = "layout(location = 0) out highp vec4 pc_fragColor;\n";

pub fn specs() -> &'static [Spec] { catalog::PROGRAMS }

pub fn spec(key: &str) -> Result<&'static Spec, String> {
    catalog::PROGRAMS.iter().find(|s| s.key == key).ok_or_else(|| format!("unknown shader variant: {key}"))
}

// The two lines three adds when shadow maps are on. Twins keep one copy of the
// text and add them here, so the catalog is not stored twice.
const SHADOW_DEFINES: &str = "#define USE_SHADOWMAP\n#define SHADOWMAP_TYPE_PCF_SOFT\n";

fn with_shadow(text: &str, line: Option<usize>) -> String {
    let Some(line) = line else { return text.to_string() };
    let at: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    format!("{}{SHADOW_DEFINES}{}", &text[..at], &text[at..])
}

pub fn sources(s: &Spec) -> (String, String) {
    let vertex = with_shadow(&s.vertex.concat(), s.shadow_at.map(|a| a.0));
    let fragment = with_shadow(&s.fragment.concat(), s.shadow_at.map(|a| a.1));
    if s.expanded { return (format!("{}{}", s.vertex_prefix, vertex), format!("{}{}", s.fragment_prefix, fragment)); }
    // Interface model and projector variants use the same finite prefixes as
    // expanded world sources. Apply them to body sources before their text;
    // dropping a skin/colour define silently links the wrong active inputs.
    (format!("{PREFIX}{VERTEX}{}{}", s.vertex_prefix, vertex), format!("{PREFIX}{FRAGMENT}{}{}", s.fragment_prefix, fragment))
}

/// What of a context decides a catalog program's text: whether it compiles GLSL ES 3.00 as it is
/// (an embedded context, or a desktop one with GL_ARB_ES3_compatibility), and the three
/// abilities a few programs ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dialect {
    /// GLSL ES 3.00 as authored; otherwise the desktop GLSL 3.30 spelling.
    pub es: bool,
    /// GL_ARB_shading_language_packing (desktop GLSL only).
    pub packing: bool,
    /// Texture gather (GLSL ES 3.10).
    pub gather: bool,
    /// Depth clamping.
    pub depth_clamp: bool,
}

/// A catalog program's text for a context before the frame rewrite, and whether its draws
/// clamp depth: what `add_owned_program` hands the builder.
fn context_sources(s: &Spec, gather: bool, depth_clamp: bool) -> (String, String, bool) {
    let (mut vs, mut fs) = sources(s);
    // Keep the ES 3.0 path on contexts without gather support.
    if matches!(s.key, "post-hud/motion" | "post-hud/resolve") && gather {
        vs = vs.replacen("#version 300 es", "#version 310 es", 1);
        fs = fs.replacen("#version 300 es", "#version 310 es\n#define BFE_GATHER_DEPTH", 1);
    }
    let clamp = depth_clamp && water_raster_depth(s.key, &mut vs, &mut fs);
    (vs, fs, clamp)
}

/// A catalog program's two stages exactly as a driver's compiler gets them from a context of
/// `dialect`. No context is needed: the shader checks read every variant in every dialect.
pub fn driver_sources(s: &Spec, dialect: Dialect) -> Result<(String, String), String> {
    let (vs, fs, _) = context_sources(s, dialect.gather, dialect.depth_clamp);
    crate::shader::for_driver(&vs, &fs, s.kind, s.lamps, !dialect.es, dialect.packing)
}

// Water extends through the near plane. Hardware depth clamping preserves
// that coverage without writing fragment depth, allowing early rejection of
// water hidden by opaque surfaces. Other contexts retain the shader path.
fn water_raster_depth(key: &str, vertex: &mut String, fragment: &mut String) -> bool {
    let key = key.strip_suffix("-shadow").unwrap_or(key);
    if !matches!(key, "effects/water-refraction-s2" | "effects/water-reflection-s2" | "effects/water-textured-s2") { return false; }
    const VERTEX_DEPTH: &str = "gl_Position.z = 0.0;";
    const FRAGMENT_DEPTH: &str = "gl_FragDepth = clamp((cameraRange.y - cameraRange.x * cameraRange.y / max(vSurfaceDepth, 0.0001))\n      / (cameraRange.y - cameraRange.x), 0.0, 1.0);";
    if !vertex.contains(VERTEX_DEPTH) || !fragment.contains(FRAGMENT_DEPTH) { return false; }
    *vertex = vertex.replace(VERTEX_DEPTH, "");
    *fragment = fragment.replace(FRAGMENT_DEPTH, "");
    true
}

fn uniform_type(ty: u32) -> u32 {
    match ty {
        glow::FLOAT => 1, glow::FLOAT_VEC2 => 2, glow::FLOAT_VEC3 => 3, glow::FLOAT_VEC4 => 4,
        glow::INT | glow::BOOL => 5, glow::FLOAT_MAT3 => 9, glow::FLOAT_MAT4 => 16,
        glow::SAMPLER_2D => 32, glow::SAMPLER_3D => 33, glow::SAMPLER_2D_SHADOW => 34, glow::SAMPLER_CUBE => 35, _ => 0,
    }
}

impl<G: HasContext, M: MultiDraw> Core<G, M> {
    // The cache belongs to this context. Context loss discards the bridge;
    // handles are never shared with a new context or another Core.
    pub fn add_owned_program(&mut self, key: &str) -> Result<u32, String> {
        if let Some((_, id)) = self.owned_programs.iter().find(|(k, _)| k == key) { return Ok(*id); }
        let started = std::time::Instant::now();
        let s = spec(key)?;
        let version = self.gl.version();
        let gather = if version.is_embedded { (version.major, version.minor) >= (3, 1) }
            else { self.gl.supported_extensions().contains("GL_ARB_ES3_1_compatibility") };
        let clamp_supported = (!version.is_embedded && (version.major, version.minor) >= (3, 2))
            || self.gl.supported_extensions().contains("GL_EXT_depth_clamp");
        let (vs, fs, clamp) = context_sources(s, gather, clamp_supported);
        let attributes = s.attributes.iter().map(|(n, l)| (n.to_string(), *l)).collect::<Vec<_>>();
        let uniforms = s.uniforms.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>();
        // A driver's refusal is kept with the program it refused: its own text names a line only.
        let id = self.add_program_lamps(s.kind, &vs, &fs, &attributes, &uniforms, s.lamps).map_err(|refused| format!("{key}: {refused}"))?;
        self.builds = self.builds.saturating_add(1);
        self.longest_build = self.longest_build.max(started.elapsed().as_secs_f64());
        self.programs[id as usize].depth_clamp = clamp;
        let gl = &self.gl;
        let program = self.programs[id as usize].program;
        let validation = (|| unsafe {
            // glow's per-uniform block-index query is unsupported on WebGL.
            // Enumerate each block's member indices through the portable API.
            let count = gl.get_active_uniforms(program);
            let mut members = vec![false; count as usize];
            for block in 0..gl.get_program_parameter_i32(program, glow::ACTIVE_UNIFORM_BLOCKS) as u32 {
                let name = gl.get_active_uniform_block_name(program, block);
                if !matches!(s.kind, Kind::World | Kind::Skinned | Kind::Rigid | Kind::Effect | Kind::Motion) || !matches!(name.as_str(), "BfeFrame" | "BfeShadow" | "BfeLight2") {
                    return Err(format!("{key}: undeclared uniform block {name}"));
                }
                let count = gl.get_active_uniform_block_parameter_i32(program, block, glow::UNIFORM_BLOCK_ACTIVE_UNIFORMS);
                let mut indices = vec![0; count as usize];
                gl.get_active_uniform_block_parameter_i32_slice(program, block, glow::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES, &mut indices);
                for index in indices { members[index as usize] = true; }
            }
            for i in 0..count {
                if members[i as usize] { continue; }
                let u = gl.get_active_uniform(program, i).ok_or("missing active uniform")?;
                if matches!(s.kind, Kind::Effect | Kind::World | Kind::Skinned) && gl.get_uniform_location(program, &u.name).is_none()
                    && (crate::shader::FRAME_MEMBERS.iter().any(|(n, _)| *n == u.name)
                        || ["bfeLightCount", "bfeFramePad", "bfePointLights[0]"].contains(&u.name.as_str())) { continue; }
                if matches!(s.kind, Kind::Motion | Kind::Skinned) && ((u.name == "bfeInstances" && u.utype == glow::SAMPLER_2D)
                    || (u.name == "bfeInstanceBase" && u.utype == glow::INT)) { continue; }
                // An instanced actor program gets four inputs from the rewrite itself
                // (shader.rs): the row base, the row and lamp tables, and the
                // cascade depth samplers (three's single shadow-map array becomes
                // up to four comparison samplers). They are not material values, so
                // a manifest does not declare them; each is exempt only at its exact
                // name, type and size.
                let instanced = matches!(s.kind, Kind::Skinned | Kind::Rigid);
                if instanced && u.size == 1 && ((u.name == "bfeInstanceBase" && u.utype == glow::INT) || (matches!(u.name.as_str(), "bfeInstances" | "bfeLamps") && u.utype == glow::SAMPLER_2D)) { continue; }
                if instanced && u.name == "cascadeMaps[0]" && u.size <= 4 && u.utype == glow::SAMPLER_2D_SHADOW { continue; }
                // A 2005 baked surface's moving-caster atlas (ext-actor.frag,
                // ext-world.frag): bound by the core, never a material value.
                if (instanced || s.kind == Kind::World) && u.name == "unitAtlas" && u.size == 1 && u.utype == glow::SAMPLER_2D_SHADOW { continue; }
                // Without the lamp table the soldier's four local lights stay the
                // ordinary uniform arrays three's source declares; with it the
                // rewrite removes them, so only then are they undeclared.
                if instanced && !s.lamps && u.size == 4 && ((u.name == "localLightPositions[0]" && u.utype == glow::FLOAT_VEC4) || (u.name == "localLightColors[0]" && u.utype == glow::FLOAT_VEC3)) { continue; }
                let name = u.name.strip_suffix("[0]").unwrap_or(&u.name);
                let size = s.uniform_sizes.iter().find(|(n, _)| *n == name).map_or(1, |(_, size)| *size);
                if u.size != size as i32 || !s.uniforms.iter().any(|(n, t)| *n == name && *t == uniform_type(u.utype)) {
                    return Err(format!("{key}: undeclared uniform {}", u.name));
                }
            }
            for i in 0..gl.get_active_attributes(program) {
                let a = gl.get_active_attribute(program, i).ok_or("missing active attribute")?;
                // Drivers can enumerate built-in inputs (gl_InstanceID, which the
                // instanced rewrite reads), without an attribute location or, on
                // macOS, with one. The name is reserved, so it is never a manifest's.
                if a.name.starts_with("gl_") { continue; }
                if !s.attributes.iter().any(|(n, l)| *n == a.name && gl.get_attrib_location(program, n) == Some(*l)) {
                    return Err(format!("{key}: undeclared attribute {}", a.name));
                }
            }
            Ok(())
        })();
        if let Err(error) = validation {
            self.programs.pop();
            unsafe { gl.delete_program(program); }
            return Err(error);
        }
        self.owned_programs.push((key.to_string(), id));
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_program_built_without_shadows_still_says_how_many_shadow_maps_it_reads() {
        // A name that is not defined is an error in `#if` for a strict compiler, wherever it
        // stands in the expression: every 2005 battle stopped at its first such program on the
        // drivers that are strict (software OpenGL reads the name as 0, or not at all after `&&`).
        let es = Dialect { es: true, packing: false, gather: false, depth_clamp: false };
        let mut tested = 0;
        for s in specs() {
            let (_, fragment) = driver_sources(s, es).unwrap();
            let mut defined = false;
            for line in fragment.lines().map(str::trim) {
                defined |= line.starts_with("#define NUM_DIR_LIGHT_SHADOWS");
                if (line.starts_with("#if ") || line.starts_with("#elif ")) && line.contains("NUM_DIR_LIGHT_SHADOWS") {
                    assert!(defined, "{}: `{line}` before the count is defined", s.key);
                    tested += 1;
                }
            }
        }
        assert!(tested > 600, "the programs that test the count: {tested}");
    }
    #[test]
    fn the_shader_dump_is_what_the_builder_compiles() {
        // Desktop GLSL differs from the authored text in its first line (and the half-float
        // functions, where the driver lacks them): the same body either way.
        let s = spec("post-hud/copy").unwrap();
        let es = driver_sources(s, Dialect { es: true, packing: false, gather: false, depth_clamp: false }).unwrap();
        let desktop = driver_sources(s, Dialect { es: false, packing: true, gather: false, depth_clamp: false }).unwrap();
        assert!(es.1.starts_with("#version 300 es\n") && desktop.1.starts_with("#version 330 core\n"));
        assert_eq!(es.1.trim_start_matches("#version 300 es"), desktop.1.trim_start_matches("#version 330 core"));
        // Texture gather moves two programs to GLSL ES 3.10; no other program's text changes.
        let gather = Dialect { es: true, packing: false, gather: true, depth_clamp: false };
        assert!(driver_sources(spec("post-hud/resolve").unwrap(), gather).unwrap().1.starts_with("#version 310 es\n#define BFE_GATHER_DEPTH\n"));
        assert_eq!(driver_sources(s, gather).unwrap(), es);
    }
    #[test]
    fn body_variants_apply_their_declared_feature_prefixes() {
        let s = spec("interface/model-skin-color").unwrap();
        let (vertex, _) = sources(s);
        assert!(vertex.contains("#define USE_SKINNING\n#define USE_COLOR\n"));
        let (vertex, _) = sources(spec("interface/basic-map").unwrap());
        assert!(vertex.contains("#define USE_MAP\n"));
    }
    #[test]
    fn a_shadowed_twin_is_its_base_with_the_shadow_defines_inserted() {
        let (bv, bf) = sources(spec("effects/shock-s0").unwrap());
        let (tv, tf) = sources(spec("effects/shock-s0-shadow").unwrap());
        for (base, twin) in [(bv, tv), (bf, tf)] {
            assert!(!base.contains("USE_SHADOWMAP"));
            assert_eq!(twin.replace("#define USE_SHADOWMAP\n#define SHADOWMAP_TYPE_PCF_SOFT\n", ""), base);
        }
    }
    #[test]
    fn expanded_world_sources_keep_their_vocabulary_and_use_frame_rewrite() {
        let s = Spec { key: "world/test", vertex_prefix: "", fragment_prefix: "", kind: Kind::World, expanded: true, lamps: false, shadow_at: None,
            vertex: &["#version 300 es\nuniform mat4 projectionMatrix;\nuniform mat4 viewMatrix;\nin vec3 position;\nvoid main() { gl_Position = projectionMatrix * viewMatrix * vec4(position, 1.0); }\n"],
            fragment: &["#version 300 es\nprecision highp float;\nout vec4 color;\nvoid main() { color = vec4(1.0); }\n"],
            attributes: &[("position", 0)], uniforms: &[], uniform_sizes: &[] };
        let (v, f) = sources(&s);
        assert_eq!(v, s.vertex.concat());
        assert_eq!(f, s.fragment.concat());
        let rewritten = crate::shader::rewrite_lamps(&v, crate::shader::Stage::Vertex, s.kind, s.lamps).unwrap();
        assert!(rewritten.contains("uniform BfeFrame"));
        assert!(rewritten.contains("projectionMatrix * viewMatrix * vec4(position, 1.0)"));
    }
    // The registry's own rewrite, over every actor variant: each must go through
    // its kind's input rewrite (and its lamp-table option) without error, and
    // leave nothing for three's chunk expansion. A bad selector or a source the
    // rewrite cannot place fails here, with no GPU.
    #[test]
    fn every_actor_variant_rewrites_for_its_kind() {
        use crate::shader::{rewrite_lamps, Stage};
        let mut seen = 0;
        for s in catalog::PROGRAMS.iter().filter(|s| s.key.starts_with("actors/")) {
            let (v, f) = sources(s);
            for (stage, text) in [(Stage::Vertex, v), (Stage::Fragment, f)] {
                let out = rewrite_lamps(&text, stage, s.kind, s.lamps).unwrap_or_else(|e| panic!("{}: {e}", s.key));
                assert!(!out.contains("#include"), "{}", s.key);
                if matches!(s.kind, Kind::Skinned | Kind::Rigid) { assert!(out.contains("bfeInstances") || stage == Stage::Fragment, "{}", s.key); }
            }
            seen += 1;
        }
        assert!(seen >= 100, "the actor family has {seen} variants");
    }
    #[test]
    fn expanded_actor_kinds_preserve_the_captured_parts() {
        for kind in [Kind::Skinned, Kind::Rigid] {
            let s = Spec { key: "actors/test", kind, expanded: true, lamps: false, shadow_at: None,
                vertex_prefix: "", fragment_prefix: "",
                vertex: &["#version 300 es\n", "void main() {}\n"],
                fragment: &["#version 300 es\n", "void main() {}\n"],
                attributes: &[], uniforms: &[], uniform_sizes: &[] };
            let (v, f) = sources(&s);
            assert_eq!(v, s.vertex.concat()); assert_eq!(f, s.fragment.concat());
        }
    }
    #[test]
    fn water_depth_clamp_replaces_both_shader_depth_overrides() {
        for stem in ["reflection", "refraction", "textured"] {
            for suffix in ["", "-shadow"] {
                let key = format!("effects/water-{stem}-s2{suffix}");
                let (mut v, mut f) = sources(spec(&key).unwrap());
                assert!(water_raster_depth(&key, &mut v, &mut f), "{key}");
                assert!(v.contains("gl_Position = projectionMatrix * view;"));
                assert!(!v.contains("gl_Position.z = 0.0;"));
                assert!(!f.contains("gl_FragDepth ="));
            }
        }
        let key = "effects/water-reflection-far-s2";
        let (mut v, mut f) = sources(spec(key).unwrap());
        let original = (v.clone(), f.clone());
        assert!(!water_raster_depth(key, &mut v, &mut f));
        assert_eq!((v, f), original);
    }
    #[test]
    fn registry_is_closed_and_sources_need_no_three_expansion() {
        assert!(spec("post-hud/unknown").is_err());
        for s in catalog::PROGRAMS {
            let (v, f) = sources(s);
            assert!(v.starts_with("#version 300 es\n") && f.starts_with("#version 300 es\n"));
            assert!(!v.contains("#include") && !f.contains("#include"));
            if s.key.starts_with("world/") || s.key.starts_with("effects/") {
                for (source, stage) in [(&v, crate::shader::Stage::Vertex), (&f, crate::shader::Stage::Fragment)] {
                    crate::shader::rewrite_lamps(source, stage, s.kind, s.lamps).unwrap_or_else(|e| panic!("{}: {e}", s.key));
                }
            }
            if s.key.starts_with("post-hud/") { assert!(s.uniforms.len() <= crate::post::MAX_UNIFORMS); }
        }
        assert_eq!(catalog::PROGRAMS.iter().filter(|s| s.key.starts_with("post-hud/")).count(), 19);
    }
    #[test]
    fn shadowed_world_programs_declare_cascade_maps_as_shadow_sampler_arrays() {
        let shadow_sampler = uniform_type(glow::SAMPLER_2D_SHADOW);
        let mut checked = 0usize;
        for s in catalog::PROGRAMS.iter().filter(|s| s.key.starts_with("world/")) {
            let Some(&(_, ty)) = s.uniforms.iter().find(|(n, _)| *n == "cascadeMaps") else {
                continue;
            };
            assert_eq!(ty, shadow_sampler, "{}: cascadeMaps must be a shadow sampler", s.key);
            let declared_size = s.uniform_sizes.iter().find(|(n, _)| *n == "cascadeMaps").map(|(_, sz)| *sz);
            let prefix_cascades = s.fragment_prefix.lines().find_map(|line| {
                line.strip_prefix("#define NUM_DIR_LIGHT_SHADOWS ")?.trim().parse::<u32>().ok()
            });
            if let Some(cascades) = prefix_cascades.filter(|&n| n > 0) {
                assert_eq!(declared_size, Some(cascades), "{}: cascadeMaps array size must match NUM_DIR_LIGHT_SHADOWS", s.key);
            } else {
                assert!(declared_size.is_some_and(|n| (2..=4).contains(&n)), "{}: cascadeMaps must declare an array size", s.key);
            }
            checked += 1;
        }
        assert!(checked >= 400, "checked {checked} shadowed world programs");
    }

    #[test]
    fn stock_particle_vertex_shaders_define_all_varyings_and_guard_degenerate_warmup_inputs() {
        fn brace_body<'a>(src: &'a str, marker: &str) -> &'a str {
            let start = src.find(marker).unwrap_or_else(|| panic!("missing `{marker}`")) + marker.len();
            let mut depth = 1i32;
            for (offset, ch) in src[start..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return &src[start..start + offset];
                        }
                    }
                    _ => {}
                }
            }
            panic!("unclosed `{marker}`");
        }

        let dialects = [
            ("es300", Dialect { es: true, packing: false, gather: false, depth_clamp: false }),
            ("gl330", Dialect { es: false, packing: false, gather: false, depth_clamp: false }),
        ];
        for key in [
            "effects/particle-cpu",
            "effects/particle-cpu-shadow",
            "effects/particle-analytic",
            "effects/particle-analytic-shadow",
            "effects/particle-bolt",
            "effects/particle-bolt-shadow",
        ] {
            let s = spec(key).unwrap();
            for (dialect_name, dialect) in dialects {
                let (vs, _) = driver_sources(s, dialect).unwrap();
                let main = brace_body(&vs, "void main() {");
                assert!(!main.contains("return;"), "{key} ({dialect_name}): early return in main");
                let prologue = main.split("if (").next().unwrap_or(main);
                let prologue = prologue.split("for (").next().unwrap_or(prologue);
                for varying in ["vUv", "vColor", "vDepth", "vSoftDistance", "gl_Position"] {
                    assert!(
                        prologue.contains(&format!("{varying} =")),
                        "{key} ({dialect_name}): `{varying}` not initialized before first branch"
                    );
                }
                assert!(
                    main.contains("if (gl_Position == vec4(0.0))"),
                    "{key} ({dialect_name}): missing zero-matrix clip guard"
                );
                assert!(
                    !main.contains("normalize((modelViewMatrix * vec4(dir, 0.0)).xyz)")
                        && !main.contains("normalize(mv.xyz)"),
                    "{key} ({dialect_name}): unguarded normalize on streak path"
                );
                if key.starts_with("effects/particle-analytic") {
                    assert!(vs.contains("max(trackRows, 1.0)"), "{key} ({dialect_name})");
                    assert!(vs.contains("max(emitterRows, 1.0)"), "{key} ({dialect_name})");
                    assert!(!vs.contains("/ trackRows)"), "{key} ({dialect_name})");
                    assert!(!vs.contains("/ emitterRows)"), "{key} ({dialect_name})");
                }
            }
        }
    }
}
