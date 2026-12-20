//! SkyFlyers' native resource host. Admission and flight stay in the shared
//! environment owner; the renderer retains the instanced model parts.
use crate::{ocean_host::Probe, render_bridge::Bridge, resources::Resources, scene::View};
use bfe_content_native::BattleContent;
use bfe_environment::{SkyPhase, layout::{sky_frame as sf, sky_result as sr}};
use bfe_render::{actor_layout::flyer as f, shader,
    frame_plan::layout::{facts as facts, state as state}};
use serde_json::{json, Value};
use std::collections::BTreeMap;

struct Part { mesh: usize, source: u32, flags: u32, texture: i32 }
struct Draw { class: usize, mesh: usize, slot: usize, fading: bool, capacity: usize }
pub struct SkyHost {
    phase: SkyPhase,
    draws: Vec<Draw>,
    pub probe: Probe,
    previous: f64,
}
fn member(name: &str) -> usize {
    shader::FRAME_OFFSETS[shader::FRAME_MEMBERS.iter().position(|(n, _)| *n == name).expect("frame member")]
}
impl SkyHost {
    pub(crate) fn models(content: &BattleContent) -> impl Iterator<Item = &bfe_content_native::loader::Mesh> {
        content.models.iter().filter(|m| m.name.starts_with("sky/"))
    }
    /// Indices in the shared phase and sky model pack, once per admitted part.
    pub(crate) fn parts(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.draws.iter().filter(|d| !d.fading).map(|d| (d.class, d.mesh))
    }
    pub fn new(bridge: &mut Bridge, resources: &mut Resources, content: &BattleContent,
        textures: &[u32], slot: &mut usize, enhanced: bool) -> Result<Option<Self>, String> {
        let Some(data) = &content.sky_flyers else { return Ok(None); };
        let mut parts: BTreeMap<String, Vec<Part>> = BTreeMap::new();
        let mut bounds = serde_json::Map::new();
        let mut white = bridge.untextured_texture;
        for (index, mesh) in Self::models(content).enumerate() {
            let name = mesh.name.strip_prefix("sky/").unwrap().rsplit_once('/').ok_or("sky model part name")?.0;
            let vertices: Vec<f32> = mesh.geometry.buffers[0].chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
            let source = bridge.actor_source(&json!({"kind":"model","parts":[{
                "vertexOffset":0,"vertexCount":mesh.geometry.vertices,"indexOffset":0,
                "indexCount":mesh.geometry.indices.len(),"flags":mesh.material.flags}]}).to_string(),
                &vertices, &mesh.geometry.indices)?.ok_or("sky source capacity")?;
            let facts: Value = serde_json::from_str(&bridge.actor_source_facts(source)?).map_err(|e| e.to_string())?;
            bounds.entry(name.to_owned()).or_insert_with(|| json!([])).as_array_mut().unwrap().push(facts["bounds"].clone());
            // The far pass indexes a fixed sampler directly. Match wgpu's
            // white diffuse image for a part without a texture.
            let texture = match mesh.material.texture {
                Some(id) => textures[id],
                None => match white {
                    Some(id) => id,
                    None => {
                        let sample = resources.white_fallback()?;
                        let id = bridge.r.core.add_texture(resources.texture(sample)?);
                        white = Some(id);
                        id
                    }
                },
            };
            parts.entry(name.to_owned()).or_default().push(Part { mesh: index, source, flags: mesh.material.flags,
                texture: texture as i32 });
        }
        let mission = content.content.battle.mission().and_then(|v| v.get("name")).and_then(bfe_content::Value::as_str).unwrap_or("");
        let seed = content.content.battle.query.get("seed").parse::<u32>().unwrap_or(1);
        let (phase, admitted) = bfe_environment::admission::sky(&json!({
            "data":data,"mission":mission,"models":bounds,"seed":seed,"enhanced":enhanced}));
        let mut draws = Vec::new();
        for (class, record) in admitted["classes"].as_array().into_iter().flatten().enumerate() {
            let index = record["index"].as_u64().unwrap() as usize;
            let capacity = record["count"].as_f64().unwrap_or(0.) as usize;
            let name = data["flyers"][index]["model"].as_str().unwrap_or("");
            for part in &parts[name] { for fading in [false, true] {
                let end = *slot + 17 + f::LEN + capacity * 20;
                if end > bridge.r.far.input.len() { return Err("sky draw capacity".into()); }
                bridge.actor_flyer(part.source, part.flags, fading, capacity as u32, part.texture,
                    *slot as u32, *slot as u32, false)?.ok_or("sky item capacity")?;
                bridge.r.far.input[*slot+1..*slot+17].copy_from_slice(&three::Matrix4::default().elements);
                draws.push(Draw { class, mesh: part.mesh, slot:*slot, fading, capacity });
                *slot = end;
            }}
        }
        if draws.is_empty() { return Ok(None); }
        let probe = crate::ocean_host::cube(resources, bridge, 64)?;
        eprintln!("native sky: classes={} parts={} ships={}", phase.result.len()/sr::STRIDE, draws.len()/2,
            phase.sky.as_ref().unwrap().count());
        Ok(Some(Self { phase, draws, probe, previous:f64::NAN }))
    }
    pub fn set_enhanced(&mut self, enhanced: bool) {
        if self.previous.is_nan() {
            // Initial Classic admission must not consume Enhanced's random draws.
            self.phase.config[bfe_environment::layout::sky_config::ENHANCED] = enhanced as u8 as f64;
            self.phase.start();
        } else { self.phase.sky.as_mut().unwrap().set_enhanced(enhanced); }
    }
    pub fn hide(&self, input: &mut [f64]) { for draw in &self.draws { input[draw.slot] = 0.; } }
    /// Advance once for the displayed view. Neither eye nor a probe advances flight.
    pub(crate) fn publish(&mut self, view: &View, far: f64) -> &SkyPhase {
        let time = view.values[member("time")];
        let dt = if self.previous.is_nan() {0.} else {(time-self.previous).clamp(0.,8./60.)};
        self.previous = time;
        self.update(view, far, dt);
        &self.phase
    }
    pub fn frame(&mut self, bridge: &mut Bridge, view: &View, far: f64) -> bool {
        self.publish(view, far);
        self.write(bridge, view, far);
        let f = &mut bridge.r.frames.plan.facts;
        f[facts::PROBE_ENABLED] = self.phase.sky.as_ref().unwrap().probe_needed() as u8 as f64;
        f[facts::PROBE_TIME] = self.previous;
        f[facts::PROBE_GENERATION] = 1.;
        f[facts::PROBE_EYE..facts::PROBE_EYE+3].copy_from_slice(&view.values[32..35]);
        bridge.r.frames.plan.select();
        bridge.r.frames.plan.state[state::PROBE_CAPTURE] != 0.
    }
    pub fn place(&mut self, bridge: &mut Bridge, view: &View, far: f64, dt: f64) {
        self.update(view, far, dt);
        self.write(bridge, view, far);
    }
    fn update(&mut self, view: &View, far: f64, dt: f64) {
        let frame = &mut self.phase.frame;
        frame[sf::DT] = dt; frame[sf::HAS_EYE] = 1.; frame[sf::VISIBLE] = 1.;
        frame[sf::EYE..sf::EYE+3].copy_from_slice(&view.values[32..35]);
        frame[sf::FAR] = far; frame[sf::MISTY] = 1.;
        self.phase.update();
    }
    fn write(&self, bridge: &mut Bridge, view: &View, far: f64) {
        let sky = self.phase.sky.as_ref().unwrap();
        for draw in &self.draws {
            let result = &self.phase.result[draw.class*sr::STRIDE..][..sr::STRIDE];
            let count = result[if draw.fading {sr::FADINGS} else {sr::SOLIDS}];
            let input = &mut bridge.r.far.input;
            input[draw.slot] = result[sr::ON];
            let at = draw.slot + 17;
            input[at+f::REACH] = far;
            input[at+f::PROBE] = if sky.enhanced() {self.probe.texture as f64} else {-1.};
            input[at+f::COUNT] = count; input[at+f::CAPACITY] = draw.capacity as f64;
            for (name, target) in [("sunDirection",f::SUN_DIRECTION),("sunColor",f::SUN_COLOR),("ambient",f::AMBIENT)] {
                input[at+target..at+target+3].copy_from_slice(&view.values[member(name)..][..3]);
            }
            let array = if draw.fading {2} else {0};
            for (source, target) in [(sky.array(draw.class,array),at+f::LEN),
                (sky.array(draw.class,array+1),at+f::LEN+draw.capacity*16)] {
                for (to, &from) in input[target..target+source.len()].iter_mut().zip(source) { *to = from as f64; }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        canvas::Canvas,
        graphics::diagnostics::{read_rgba8, Target},
        headless,
        resources::Ranges,
    };
    use bfe_render::{cameras::layout::shader_frame as frame, core::VIEW_FAR, far};

    #[test]
    #[ignore = "requires a headless OpenGL or GLES context"]
    fn sky_flyer_materials_survive_shadow_changes() -> Result<(), String> {
        check_materials(headless::headless()?)
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    #[ignore = "requires a headless desktop OpenGL context"]
    fn sky_flyer_materials_on_desktop_gl() -> Result<(), String> {
        check_materials(headless::headless_of(true)?)
    }

    fn check_materials(context: headless::Headless) -> Result<(), String> {
        let size = [8, 8];
        let canvas = Canvas::new(context.gl(), size)?;
        let mut gpu = Resources::new(context.gl());
        gpu.canvas = Some(canvas.framebuffer);
        let mut bridge = Bridge::new_boxed(context.gl(), Ranges::new(context.gl()));
        let source = gpu.source(&json!({"width":2,"height":1,"depth":1,"target":glow::TEXTURE_2D,
            "format":1023,"dataType":1009,"srgb":false}).to_string())?;
        gpu.source_pixels(source, &[192, 0, 0, 127, 192, 0, 0, 128])?;
        let sample = gpu.sample(source, r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
        gpu.upload(sample)?;
        let image = bridge.r.core.add_texture(gpu.texture(sample)?) as i32;
        let plane = bridge.actor_source(r#"{"kind":"plane","width":2,"height":2}"#, &[], &[])?.unwrap();
        let identity = three::Matrix4::default().elements;
        let mut draws = Vec::new();
        let mut slot = far::FAR_SLOTS;
        for flags in [0, 1, 2, 3, 4, 5, 128, 129] {
            for fading in [false, true] {
                let item = bridge.actor_flyer(plane, flags, fading, 1, image, slot as u32, slot as u32, false)?.unwrap();
                let input = &mut bridge.r.far.input;
                input[slot + 1..slot + 17].copy_from_slice(&identity);
                let at = slot + 17;
                input[at + f::PROBE] = -1.;
                input[at + f::COUNT] = 1.;
                let matrix = at + f::LEN;
                input[matrix..matrix + 16].copy_from_slice(&identity);
                let fade = if fading { 0.5 } else { 1. };
                input[matrix + 16..matrix + 20].copy_from_slice(&[fade, 0., 0., 1.]);
                draws.push((item, slot, flags, fade));
                slot = matrix + 20;
            }
        }
        gpu.bind(-1, 0, 0, 0, 0, 8, 8, 0, 0, 8, 8, false)?;
        for at in [frame::PROJECTION, frame::VIEW] {
            bridge.r.core.input[at..at + 16].copy_from_slice(&identity);
        }
        bridge.r.core.input[frame::AMBIENT..frame::AMBIENT + 3].fill(0.5);
        bridge.r.far.input[far::FAR_DRAW] = 1.;
        bridge.r.far.input[far::FAR_CLEAR + 1] = 1.;
        for shadows in [false, true, false] {
            bridge.effect_settings(shadows)?;
            let r = &mut bridge.r;
            for &(item, slot, flags, fade) in &draws {
                let program = r.far.program_id(item).unwrap();
                let key = r.core.program_key(program as usize).unwrap().to_string();
                assert_eq!(key.ends_with("-shadow"), shadows, "{key}");
                r.far.input[slot] = 1.;
                r.far.draw(&mut r.core, VIEW_FAR);
                r.far.input[slot] = 0.;
                let pixels = read_rgba8(&r.core.gl, canvas.framebuffer, size, Target::Scene)?;
                for (x, mask) in [(2, 127.), (6, 128.)] {
                    let opacity = fade * match flags & 0x86 {
                        2 if mask < 128. => 0.,
                        4 => mask / 255.,
                        _ => 1.,
                    };
                    let red = if flags & 1 != 0 { 96. } else { 192. };
                    let green = if flags & 128 != 0 { 255. } else { 255. * (1. - opacity) };
                    let expected = [(red * opacity).round() as u8, green.round() as u8, 0];
                    let actual = &pixels[(4 * 8 + x) * 4..][..3];
                    assert!(actual.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                        "{key} fade {fade} alpha {mask}, got {actual:?}, expected {expected:?}");
                }
                assert_eq!(headless::gl_error(&r.core.gl), glow::NO_ERROR, "{key}");
            }
        }
        Ok(())
    }
}
