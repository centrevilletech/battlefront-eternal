//! Native static-world asset descriptors. Ports world.js::geometryFor and
//! materials.js::describe/materialFor. Shared native sources feed colour and
//! depth; cold emitter discovery consumes authored arrays without draw shells.
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub texture: String,
    pub tree_canopies: Option<crate::static_special::Trees>,
    pub vertex_count: usize,
    pub stride: usize,
    pub attributes: Vec<String>,
    pub flags: u32,
    pub color_kind: Option<String>,
    pub dynamic: bool,
    pub far: bool,
    pub terrain: bool,
    pub bump: Option<String>,
    pub scroll: Option<[f64; 2]>,
    pub specular: Option<[f64; 4]>,
    pub scales: Vec<f64>,
    pub layers: Vec<String>,
    #[serde(flatten)]
    pub projection: TerrainProjection,
    pub overview_repeat: Option<f32>,
    pub low_res_scale: Option<f64>,
    /// Terrain: the battlefield's centre (x, z) and radius, and the far end
    /// of the map's own near scene. Outside the battlefield the near ground
    /// ends at that range even when the view distance is set longer, and
    /// the far ground starts where it always did.
    pub ground_reach: Option<[f64; 4]>,
    /// A 2005 far ground: the mean colour (0 to 1) of the near ground's layers,
    /// by their weights over the map. Enhanced terrain brings the far picture to it.
    pub ground_mean: Option<[f64; 3]>,
}

/// Parallel to the draw's layers. Older maps use unrotated XZ throughout.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TerrainProjection {
    pub axes: Vec<u8>,
    pub rotations: Vec<f32>,
    /// Whole height field XZ limits, shared by every local palette.
    pub terrain_bounds: Option<[f32; 4]>,
}

impl TerrainProjection {
    /// ZeroEditor's TILE_MODE order, then the same six modes with both
    /// coordinates negated. Both shader paths use this exact transform.
    pub fn tile(&self, slot: usize, scale: f32) -> [f32; 4] {
        let mode = self.axes.get(slot).copied().unwrap_or(0);
        let [u, v] = [[0., 2.], [0., 1.], [1., 2.], [2., 0.], [1., 0.], [2., 1.]][usize::from(mode % 6)];
        let frequency = if mode < 6 { 1. } else { -1. } / scale;
        let rotation = self.rotations.get(slot).copied().unwrap_or(0.);
        let (sin, cos) = rotation.sin_cos();
        [u, v, cos * frequency, sin * frequency]
    }
}

fn paint_uniforms(record: &Record, geometry: &Geometry, values: &mut BTreeMap<&'static str, Vec<f32>>) {
    let names = ["layerUV0", "layerUV1", "layerUV2", "layerUV3", "layerUV4", "layerUV5", "layerUV6", "layerUV7"];
    for (slot, name) in names.iter().enumerate() {
        let scale = record.scales.get(slot).map_or(8., |s| *s as f32);
        let scale = if scale.is_finite() && scale > 0. { scale } else { 8. };
        values.insert(name, record.projection.tile(slot, scale).to_vec());
    }
    let b = geometry.bounds;
    let mut overview = [0.; 4];
    if let Some(repeat) = record.overview_repeat {
        if b[7] > b[4] && b[9] > b[6] {
            overview = [b[4] as f32, b[6] as f32, repeat / (b[7] - b[4]) as f32, repeat / (b[9] - b[6]) as f32];
        }
    }
    values.insert("terrainOverview", overview.to_vec());
}

/// Authored segment properties. Keep the signed source words in the surface
/// identity even if the referenced 2D image could not be admitted.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelUv {
    pub detail: Option<String>,
    pub missing_detail: Option<String>,
    pub parameters: Option<[f64; 2]>,
    pub detail_scale: Option<[f64; 2]>,
    pub atlas: Option<[f64; 2]>,
}

impl ModelUv {
    /// XY are independent detail repeats (zero means no image). Animated
    /// surfaces use YZ for grid width and frames/sec, with unit detail UVs.
    pub fn shader_values(&self, detail_bound: bool) -> [f32; 3] {
        if let Some([frames, rate]) = self.atlas {
            let width = frames.sqrt();
            if (2.0..=15.0).contains(&width) && width.fract() == 0.
                && (1.0..=255.0).contains(&rate) && rate.fract() == 0.
            {
                return [f32::from(detail_bound), width as f32, rate as f32];
            }
        }
        if !detail_bound { return [0.; 3]; }
        // An authored zero on either axis means no tiling on that axis.
        let [u, v] = self.detail_scale.unwrap_or([1.; 2]).map(|n| {
            if (1.0..=255.0).contains(&n) { n as f32 } else { 1. }
        });
        [u, v, 0.]
    }
}

/// Slot names remain part of the grouping key even for unavailable images.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Reflection {
    environment: Option<String>,
    source_bump: Option<String>,
    environment_atlas: Option<String>,
    swbf2_flags: Option<f64>,
    #[serde(skip)]
    pub image: Option<usize>,
}

impl Reflection {
    pub fn atlas(&self) -> Option<&str> {
        // Lit, non-glowing, specular with environment mapping enabled.
        if self.swbf2_flags? as u32 & 0x191 != 0x181 || self.environment.as_deref()?.is_empty() {
            return None;
        }
        self.environment_atlas.as_deref()
    }

    pub fn constant_gloss(&self) -> bool {
        self.swbf2_flags.is_some_and(|raw| raw as u32 & 8 == 0)
    }
}

/// Extended material overrides used only on the 2005 static-world admission path.
#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ExtendedRecordMaterial {
    #[serde(flatten)]
    pub reflection: Reflection,
    #[serde(flatten)]
    pub model_uv: ModelUv,
    pub glow: bool,
    pub double_sided: Option<bool>,
    pub bump: Option<String>,
    pub blend_mode: Option<String>,
    pub alpha_cutout: Option<f64>,
    pub scroll: Option<[f64; 2]>,
    pub specular: Option<[f64; 4]>,
}

/// 2005 static-world mesh descriptor parsed only through the 2005 admission path.
#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ExtendedRecord {
    #[serde(flatten)]
    pub base: Record,
    pub glow: bool,
    pub material: Option<ExtendedRecordMaterial>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtendedBlend {
    Opaque,
    Alpha,
    Additive,
}

/// Resolved 2005 surface state shared across source ordering, shader selection,
/// static depth casters, and render bucket routing so those stages never disagree.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtendedSurface {
    pub reflection: Reflection,
    pub model_uv: ModelUv,
    pub flags: u32,
    pub glow: bool,
    pub double_sided: bool,
    pub bump: Option<String>,
    pub cutout: bool,
    pub blend_mode: ExtendedBlend,
    pub scroll: Option<[f64; 2]>,
    pub specular: Option<[f64; 4]>,
}

impl ExtendedSurface {
    pub fn resolve(record: &ExtendedRecord) -> Result<Self, String> {
        if record.base.terrain {
            return Ok(Self {
                flags: 1,
                reflection: Reflection::default(),
                model_uv: ModelUv::default(),
                glow: false,
                double_sided: false,
                bump: None,
                cutout: false,
                blend_mode: ExtendedBlend::Opaque,
                scroll: None,
                specular: None,
            });
        }
        let m = record.material.as_ref();
        if let Some(v) = m.and_then(|m| m.alpha_cutout) {
            if !v.is_finite() || v < 0.0 {
                return Err(format!("invalid extended alphaCutout {v}"));
            }
        }
        let cutout = (record.base.flags & 2 != 0)
            || m.is_some_and(|m| m.alpha_cutout.is_some_and(|v| v > 0.0));
        let blend_mode = match m.and_then(|m| m.blend_mode.as_deref()) {
            Some("opaque") => {
                if record.base.flags & 0x80 != 0 {
                    return Err("contradictory extended material: opaque blendMode with additive flag".into());
                }
                if (record.base.flags & 4 != 0) && !cutout {
                    return Err("contradictory extended material: opaque blendMode with alpha flag".into());
                }
                ExtendedBlend::Opaque
            }
            Some("alpha") => {
                if cutout {
                    return Err("contradictory extended material: alpha blendMode with alphaCutout".into());
                }
                if record.base.flags & 0x80 != 0 {
                    return Err("contradictory extended material: alpha blendMode with additive flag".into());
                }
                ExtendedBlend::Alpha
            }
            Some("additive") => {
                if cutout {
                    return Err("contradictory extended material: additive blendMode with alphaCutout".into());
                }
                ExtendedBlend::Additive
            }
            Some(other) => {
                return Err(format!("unsupported extended blendMode {other}"));
            }
            None => {
                if record.base.flags & 0x80 != 0 {
                    ExtendedBlend::Additive
                } else if (record.base.flags & 4 != 0) && !cutout {
                    ExtendedBlend::Alpha
                } else {
                    ExtendedBlend::Opaque
                }
            }
        };
        let double_sided = m.and_then(|m| m.double_sided)
            .unwrap_or(record.base.flags & 0x86 != 0 || blend_mode != ExtendedBlend::Opaque || cutout);
        let mut flags = record.base.flags & !(2 | 4 | 0x80);
        if cutout {
            flags |= 2;
        }
        match blend_mode {
            ExtendedBlend::Additive => flags |= 0x80,
            ExtendedBlend::Alpha => flags |= 4,
            ExtendedBlend::Opaque => {}
        }
        Ok(Self {
            flags,
            reflection: m.map(|m| m.reflection.clone()).unwrap_or_default(),
            model_uv: m.map(|m| m.model_uv.clone()).unwrap_or_default(),
            glow: record.glow || m.is_some_and(|m| m.glow),
            double_sided,
            bump: record.base.bump.clone().or_else(|| m.and_then(|m| m.bump.clone())),
            cutout,
            blend_mode,
            scroll: record.base.scroll.or_else(|| m.and_then(|m| m.scroll)),
            specular: record.base.specular.or_else(|| m.and_then(|m| m.specular)),
        })
    }

    pub fn is_blended(&self) -> bool {
        self.blend_mode != ExtendedBlend::Opaque
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Attribute { pub name: String, pub size: i32, pub offset: i32 }
pub struct Geometry {
    pub vertices: Vec<f32>,
    pub index: Vec<u32>,
    pub index_width: u32,
    pub interleaved: bool,
    pub fabric: bool,
    pub tree_groups: Option<Vec<f32>>,
    pub attributes: Vec<Attribute>,
    pub stride: i32,
    pub bounds: [f64; 10],
}
impl Geometry {
    // geometryFor's layout is authored, but component types, byte strides and
    // bounds are native policy. Check before any index or multiplication can
    // reach the GPU; malformed cold assets produce one load error.
    pub fn new(record: &Record, vertices: &[f32], index: &[u32]) -> Result<Self, &'static str> {
        if record.vertex_count == 0 || record.vertex_count > 8_388_608 || record.stride > 32 || record.stride < 3
            || vertices.len() != record.vertex_count.checked_mul(record.stride).ok_or("world vertex overflow")?
            || index.len() > 50_331_648 || !index.len().is_multiple_of(3) || index.iter().any(|v| *v as usize >= record.vertex_count)
            || vertices.chunks_exact(record.stride).any(|row|row[..3].iter().any(|v|!v.is_finite())) { return Err("invalid world stream capacity or index"); }
        // geometryFor used one authored interleaved stream. Attribute order
        // determines byte offsets; shader locations come only from the catalog.
        let mut attributes = Vec::with_capacity(record.attributes.len());
        let mut offset = 0;
        for name in &record.attributes {
            let size = match name.as_str() { "position" | "normal" | "tangent" | "binormal" => 3, "uv" => 2, "color" => 4, _ => return Err("unknown world attribute") };
            if attributes.iter().any(|a: &Attribute| &a.name == name) { return Err("duplicate world attribute"); }
            attributes.push(Attribute { name: name.clone(), size, offset: offset * 4 });
            offset += size;
        }
        if offset as usize != record.stride || attributes.first().is_none_or(|a| a.name != "position") { return Err("invalid world vertex layout"); }
        // geometryFor forwards authored UV bits, including NaNs on unused
        // atlas edges. Validate positions for bounds, preserving other streams
        // byte for byte rather than repairing values the GPU already consumed.
        let mut geometry = Self { vertices: vertices.to_vec(), index: index.to_vec(), index_width: 4, interleaved: true, fabric: false, tree_groups: None, attributes, stride: (record.stride*4) as i32, bounds: [0.;10] };
        geometry.update_bounds();
        if record.terrain {
            // Keep every palette on the same overview and reduced-level grid.
            if let Some([x0, z0, x1, z1]) = record.projection.terrain_bounds {
                let b = &mut geometry.bounds;
                if x0 < x1 && z0 < z1 && f64::from(x0) <= b[4] && f64::from(z0) <= b[6]
                    && f64::from(x1) >= b[7] && f64::from(z1) >= b[9] {
                    b[4] = x0.into();
                    b[6] = z0.into();
                    b[7] = x1.into();
                    b[9] = z1.into();
                    b[0] = (b[4] + b[7]) * 0.5;
                    b[2] = (b[6] + b[9]) * 0.5;
                    b[3] = (b[7] - b[0]).hypot(b[8] - b[1]).hypot(b[9] - b[2]);
                }
            }
        }
        if !record.far && !record.terrain && record.texture.split('_').any(|s| ["banner","flag","cloth","fabric"].iter().any(|n|s.eq_ignore_ascii_case(n))) { crate::static_special::fabric(&mut geometry)?; }
        crate::static_special::trees(&mut geometry,record)?;
        Ok(geometry)
    }

    // BufferGeometry.computeBoundingSphere centres on the box, then finds
    // the farthest vertex. Compute in f64 over the retained f32 positions.
    pub fn update_bounds(&mut self) {
        let stride=self.stride as usize/4;
        let mut lo=[f64::INFINITY;3];let mut hi=[f64::NEG_INFINITY;3];
        for row in self.vertices.chunks_exact(stride) {for k in 0..3 {lo[k]=lo[k].min(row[k] as f64);hi[k]=hi[k].max(row[k] as f64);}}
        let center=[(lo[0]+hi[0])*0.5,(lo[1]+hi[1])*0.5,(lo[2]+hi[2])*0.5];let mut radius2:f64=0.;
        for row in self.vertices.chunks_exact(stride) {let x=row[0] as f64-center[0];let y=row[1] as f64-center[1];let z=row[2] as f64-center[2];radius2=radius2.max(x*x+y*y+z*z);}
        self.bounds=[center[0],center[1],center[2],radius2.sqrt(),lo[0],lo[1],lo[2],hi[0],hi[1],hi[2]];
    }
    pub fn positions(&self) -> Vec<f32> { self.vertices.chunks_exact(self.stride as usize / 4).flat_map(|r| r[..3].iter().copied()).collect() }
    pub fn cells(&self) -> bool { !self.attributes.iter().any(|a|a.name=="fabricAnchor") && self.index.len() >= 1536 && (self.bounds[7]-self.bounds[4] >= 48. || self.bounds[9]-self.bounds[6] >= 48.) }
}

#[derive(Deserialize, Debug)]
pub struct Selector {
    pub key: String, pub defines: Vec<(String,String)>, pub side: u32, pub shadows: u32, pub points: u32,
    pub csm: bool, pub fabric: bool, pub tree: bool, pub map: bool, pub lamps: bool,
}
// The catalog is immutable generated input. Parse it once on cold admission,
// never during frame selection or after each material settings change.
fn selectors() -> &'static [Selector] {
    static TABLE: OnceLock<Vec<Selector>> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(include_str!("world-selectors.json")).expect("generated world selectors"))
}
/// The order in which a surface kind the catalog lacks gives up its features, first given
/// up first: highlight, bump, scrolling, tint, lamp light (the selector's flag, not a define),
/// the point-light cut, additive output, glow, vertex colour, flat-ground relighting, the light
/// kind, cutout and blending. A future version of a supported mod may pair features as no
/// owned program does; it is drawn by the nearest one instead of refusing the battle.
const GIVE_UP: [&str; 15] = [
    "SPECULAR", "BUMP", "SCROLL", "TINT", "lamps", "NO_POINT", "ADDITIVE", "GLOW", "HAS_COLOR",
    "TERRAIN_RELIGHT", "DYNAMIC", "BAKED", "UNLIT", "ALPHA_TEST", "BLENDED",
];

/// The owned program nearest a surface kind the catalog lacks: the same shadow setting, ground
/// and far-scenery layout, no feature the surface does not name, no vertex input its geometry
/// lacks. Of those, the one that keeps the texture, then the tree sway, then the most painted
/// layers, then the features `GIVE_UP` lists last. Each layout's plainest program (for near
/// painted ground, any layer count) is owned at every shadow setting, so a candidate exists
/// for every surface a preparation writes.
#[allow(clippy::too_many_arguments)]
fn nearest(defines: &[(String, String)], features: &[u32], side: u32, map: bool, fabric: bool, tree: bool, lamps: bool, geometry: &Geometry) -> Option<&'static Selector> {
    let named = |list: &[(String, String)], name: &str| list.iter().any(|(n, _)| n == name);
    let layers = |list: &[(String, String)]| list.iter().find(|(n, _)| n == "TERRAIN_LAYERS").and_then(|(_, v)| v.parse::<u32>().ok());
    let wanted = layers(defines);
    let inputs = |s: &Selector| crate::programs::spec(&s.key).is_ok_and(|p| {
        p.attributes.iter().all(|(n, _)| matches!(*n, "weights0" | "weights1") || geometry.attributes.iter().any(|a| a.name == *n))
    });
    selectors()
        .iter()
        .filter(|s| {
            s.shadows == features[0] && s.csm == (features[2] != 0) && (map || !s.map) && (tree || !s.tree) && (lamps || !s.lamps)
                && ["EXTENDED_LIGHT", "TERRAIN", "FAR"].iter().all(|n| named(&s.defines, n) == named(defines, n))
                && s.defines.iter().all(|d| d.0 == "TERRAIN_LAYERS" || defines.contains(d))
                && (wanted.is_some() || layers(&s.defines).is_none())
                && inputs(s)
        })
        .max_by_key(|s| {
            // More layers than painted draw the extra ones at no weight; fewer drop the last ones.
            let fit = match (layers(&s.defines), wanted) {
                (Some(c), Some(w)) if c >= w => 16 - (c - w),
                (Some(c), _) => c,
                (None, _) => 0,
            };
            let kept: u32 = GIVE_UP.iter().enumerate()
                .filter(|(_, n)| if **n == "lamps" { s.lamps } else { named(&s.defines, n) })
                .map(|(i, _)| 1 << i)
                .sum();
            (s.map == map, s.tree == tree, fit, kept, s.fabric == fabric, s.points == features[1], s.side == side)
        })
}

/// A surface kind drawn by the nearest owned program: what it named, by which program, and
/// what that program gives up. The client names each kind once per map.
#[derive(Clone, Debug, PartialEq)]
pub struct StandIn {
    pub combination: String,
    pub program: String,
    pub given_up: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn describe_substitute(selector: &Selector, defines: &[(String, String)], side: u32, map: bool, fabric: bool, tree: bool, lamps: bool) -> StandIn {
    let shown = |(n, v): &(String, String)| if v.is_empty() { n.clone() } else { format!("{n} {v}") };
    let layers = |list: &[(String, String)]| list.iter().find(|(n, _)| n == "TERRAIN_LAYERS").and_then(|(_, v)| v.parse::<u32>().ok());
    // In the order given up; names this build does not know come last.
    let rank = |name: &str| GIVE_UP.iter().position(|g| *g == name).unwrap_or(GIVE_UP.len());
    let mut dropped: Vec<(usize, String)> = defines.iter()
        .filter(|d| d.0 != "TERRAIN_LAYERS" && !selector.defines.contains(d))
        .map(|d| (rank(&d.0), shown(d)))
        .collect();
    if lamps && !selector.lamps {
        dropped.push((rank("lamps"), "lamps".into()));
    }
    dropped.sort_by_key(|(r, _)| *r);
    let mut given_up: Vec<String> = dropped.into_iter().map(|(_, g)| g).collect();
    if let Some(wanted) = layers(defines) {
        let drawn = layers(&selector.defines).unwrap_or(0);
        if drawn < wanted { given_up.push(format!("painted layers past {drawn}")); }
    }
    for (yes, what) in [(map && !selector.map, "texture"), (tree && !selector.tree, "tree sway"), (fabric && !selector.fabric, "fabric sway")] {
        if yes { given_up.push(what.into()); }
    }
    let named = defines.iter().filter(|(n, _)| !matches!(n.as_str(), "EXTENDED_LIGHT" | "WORLD_SPACE" | "ZERO_LIGHTS")).map(shown).collect::<Vec<_>>();
    StandIn {
        combination: format!("[{}] side={side} map={map} fabric={fabric} tree={tree} lamps={lamps}", named.join(" ")),
        program: selector.key.clone(),
        given_up,
    }
}

// Even a layer with zero weight can have an active sampler. Never turn a
// missing texture (-1) into an unsigned index into the native texture table.
fn terrain_samplers(textures: &mut Vec<(&'static str, u32, u32)>, samplers: &[i32]) -> Result<(), String> {
    use crate::static_layout as layout;
    if samplers.len() != layout::SAMPLERS_LENGTH {
        return Err("terrain sampler count".into());
    }
    let texture = |slot: usize| {
        u32::try_from(samplers[slot])
            .or_else(|_| u32::try_from(samplers[layout::SAMPLERS_EMPTY]))
            .map_err(|_| format!("missing world terrain sampler {slot}"))
    };
    textures.push(("layer1Map", 4, texture(layout::SAMPLERS_LAYER1)?));
    textures.push(("detailMap", 5, texture(layout::SAMPLERS_DETAIL)?));
    let names = ["layerMap0", "layerMap1", "layerMap2", "layerMap3", "layerMap4", "layerMap5", "layerMap6", "layerMap7"];
    for (i, name) in names.into_iter().enumerate() {
        textures.push((name, 6 + i as u32, texture(layout::SAMPLERS_LAYERS + i)?));
    }
    Ok(())
}

// A retained draw owns values, sampler ids and its catalog key. No browser
// Material or named uniform value is consulted after this cold compilation.
pub struct Material {
    pub key: String,
    pub flags: u32,
    pub receive_shadow: bool,
    pub blend: Option<[u32; 7]>,
    pub values: BTreeMap<&'static str, Vec<f32>>,
    pub samplers: Vec<(&'static str, u32, u32)>,
    /// Set when the catalog lacks this surface kind.
    pub stand_in: Option<StandIn>,
}
impl Material {
    // describe/materialFor: flag precedence and f64 exponent clamping match
    // the old constructors, including hard alpha clearing normal blending.
    pub fn new(record: &Record, geometry: &Geometry, weights: &[u8], samplers: &[i32], features: &[u32]) -> Result<Self, String> {
        if features.len() != crate::static_layout::FEATURES_LENGTH || samplers.len() < 2 { return Err("invalid world material inputs".into()); }
        let f = if record.terrain { 1 } else { record.flags };
        let blend = if f & 0x80 != 0 {
            Some([1, glow::FUNC_ADD, glow::FUNC_ADD, glow::SRC_ALPHA, glow::ONE, glow::SRC_ALPHA, glow::ONE])
        } else if f & 4 != 0 && f & 2 == 0 {
            Some([1, glow::FUNC_ADD, glow::FUNC_ADD, glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA])
        } else { None };
        let kind = if record.terrain { "terrain" } else if record.color_kind.as_deref() == Some("lit") || f & 0x40 != 0 { "baked" }
            else if f & 1 == 0 { "unlit" } else if record.dynamic { "dynamic" } else { "lit" };
        // Closed catalog selection replaces material defines/version scans.
        // Keep zero-light capacity separate from actual map light counts.
        let mut defines: Vec<(String,String)> = vec![("ZERO_LIGHTS".into(), "16".into()), ("WORLD_SPACE".into(), "".into())];
        for (yes, name) in [(kind=="dynamic","DYNAMIC"),(kind=="baked","BAKED"),(kind=="unlit","UNLIT"),(kind=="terrain","TERRAIN"),
            (record.color_kind.is_some() || record.terrain,"HAS_COLOR"),(record.color_kind.as_deref()==Some("tint"),"TINT"),
            (f&1==0 && !record.terrain,"NO_POINT"),(samplers[1]>=0 && !record.terrain,"BUMP"),(record.scroll.is_some(),"SCROLL"),
            // Near additive draws use the blend function alone. Only the far pass reads ADDITIVE.
            (f&0x20!=0 && record.specular.is_some_and(|s| s[1..].iter().any(|v| *v>0.)),"SPECULAR"),(f&2!=0,"ALPHA_TEST"),(blend.is_some(),"BLENDED"),(record.far && f&0x80!=0,"ADDITIVE"),(record.far,"FAR")] {
            if yes { defines.push((name.into(), "".into())); }
        }
        // Terrain relighting detects a nearly uniform baked colour. The
        // threshold is the old paintedLayers/materialFor pixel policy.
        let mut lit = [0.;3];
        let mask = terrain_layer_mask(record, weights);
        if record.terrain {
            let color = geometry.attributes.iter().find(|a|a.name=="color").ok_or("terrain lacks baked colour")?.offset as usize / 4;
            for row in geometry.vertices.chunks_exact(record.stride) { for k in 0..3 { lit[k]=f64::max(lit[k],row[color+k] as f64); } }
            let flat = geometry.vertices.chunks_exact(record.stride).filter(|row| (0..3).all(|k|(row[color+k] as f64-lit[k]).abs()<0.02)).count();
            let relight = flat as f64 > record.vertex_count as f64 * 0.85;
            if relight { defines.push(("TERRAIN_RELIGHT".into(),"".into())); }
            if !record.far && mask!=0 { defines.push(("TERRAIN_LAYERS".into(),(32-mask.leading_zeros()).to_string())); }
        }
        defines.sort();
        let side = if f & 0x86 != 0 { 2 } else { 0 };
        let lamps = features[3] != 0 && kind == "dynamic" && f & 1 != 0 && !record.far;
        let fabric = geometry.attributes.iter().any(|a|a.name=="fabricAnchor");
        let tree = geometry.attributes.iter().any(|a|a.name=="treeGroup");
        let map = samplers[0] >= 0;
        // Keep every released exact match. Add-ons can pair any number of command
        // posts with any material. The legacy pointLights array is unused: active
        // lighting comes from zeroLights, whose capacity is in the defines.
        let exact = selectors().iter().find(|s| s.defines == defines && s.side == side
            && s.shadows == features[0] && s.points == features[1] && s.csm == (features[2] != 0)
            && s.fabric == fabric && s.tree == tree && s.map == map && s.lamps == lamps);
        // Untextured far scenery binds the pass's empty map below.
        let has_map = map || (record.far && samplers.get(crate::static_layout::SAMPLERS_EMPTY).is_some_and(|id| *id >= 0));
        let selector = match exact {
            Some(s) => s,
            None => nearest(&defines, features, side, has_map, fabric, tree, lamps, geometry)
                .ok_or_else(|| format!("unowned native world variant {defines:?}, side={side}, features={features:?}"))?,
        };
        // A different unused light count still draws the full authored surface.
        let stand_in = (exact.is_none() && (selector.defines != defines || (map && !selector.map)
            || selector.fabric != fabric || selector.tree != tree || selector.lamps != lamps))
            .then(|| describe_substitute(selector, &defines, side, map, fabric, tree, lamps));
        // worldMaterial clamps only the specular exponent. RGB strengths and
        // scrolling rates retain their original final Float32 assignments.
        let specular = if f&0x20!=0 { record.specular.unwrap_or([0.;4]) } else { [0.;4] };
        let scroll = record.scroll.unwrap_or([0.;2]);
        let mut values = BTreeMap::new();
        values.insert("sunScale", vec![1.]); values.insert("brightness", vec![1.]); values.insert("ambientPull", vec![0.,0.]);
        values.insert("scroll", scroll.map(|v|v as f32).to_vec());
        values.insert("specular", vec![specular[0].clamp(10.,100.) as f32,specular[1] as f32,specular[2] as f32,specular[3] as f32]);
        // Sampler units match the existing shader bindings. They are logical
        // resource ids, so uploads and loss recovery can replace GPU handles.
        let mut textures = vec![];
        if samplers[0]>=0 { textures.push(("map",0,samplers[0] as u32)); }
        else if record.far {
            // FarPass.emptyTexture supplied a zero texel even for a catalog
            // variant without an authored map; near-world binding is unchanged.
            if let Some(&empty)=samplers.get(crate::static_layout::SAMPLERS_EMPTY) {if empty>=0 {textures.push(("map",0,empty as u32));}}
        }
        if samplers[1] >= 0 && selector.defines.iter().any(|(name, _)| name == "BUMP") {
            textures.push(("bumpMap", 2, samplers[1] as u32));
        }
        if selector.tree {
            if let Some(&id)=samplers.get(crate::static_layout::SAMPLERS_TREE) { if id>=0 { textures.push(("treeStates",3,id as u32)); } }
            values.insert("treeStateCount",vec![record.tree_canopies.as_ref().map_or(0,|t|t.instances.len()) as f32]);
        }
        if record.terrain {
            terrain_samplers(&mut textures, samplers)?;
            // Low-resolution far terrain repeats one whole-map texture while
            // near terrain retains each authored layer scale and baked light.
            let scales = |i| record.scales.get(i).copied().unwrap_or(8.) as f32;
            if record.far {
                let repeat=record.low_res_scale.filter(|v|*v>0.).unwrap_or(1.);
                values.insert("farOrigin",vec![geometry.bounds[4] as f32,geometry.bounds[6] as f32]);
                values.insert("layerScales",vec![((geometry.bounds[7]-geometry.bounds[4])/repeat) as f32,((geometry.bounds[9]-geometry.bounds[6])/repeat) as f32]);
                values.insert("bakedLit",vec![(145./255.) as f32,(120./255.) as f32,(90./255.) as f32]);
            } else {
                values.insert("farOrigin",vec![0.,0.]); values.insert("layerScales",vec![scales(0),scales(1)]);
                values.insert("bakedLit",lit.map(|v|v as f32).to_vec());
            }
            if !record.far && mask != 0 { paint_uniforms(record, geometry, &mut values); }
            // No reach: zero, which the shaders read as no rule.
            values.insert("groundReach",record.ground_reach.map_or(vec![0.;4],|r|r.map(|v|v as f32).to_vec()));
        }
        Ok(Self { key: selector.key.clone(), flags: side | if f&2!=0 { 4 } else { 0 } | 8 | if f&1!=0 && kind!="unlit" && !record.far && !record.terrain { 16 } else { 0 } | if record.terrain { 32 } else { 0 },
            receive_shadow: kind!="baked" && kind!="unlit", blend, values, samplers: textures, stand_in })
    }

    /// 2005 static-world material builder consuming a single resolved `ExtendedSurface`.
    pub fn new_swbf2(
        record: &Record,
        surface: &ExtendedSurface,
        geometry: &Geometry,
        weights: &[u8],
        samplers: &[i32],
        features: &[u32],
    ) -> Result<Self, String> {
        if features.len() != crate::static_layout::FEATURES_LENGTH || samplers.len() < 2 {
            return Err("invalid world material inputs".into());
        }
        let f = surface.flags;
        let blend = match surface.blend_mode {
            ExtendedBlend::Additive => Some([1, glow::FUNC_ADD, glow::FUNC_ADD, glow::SRC_ALPHA, glow::ONE, glow::SRC_ALPHA, glow::ONE]),
            ExtendedBlend::Alpha => Some([1, glow::FUNC_ADD, glow::FUNC_ADD, glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA]),
            ExtendedBlend::Opaque => None,
        };
        let glow = !record.terrain && surface.glow;
        let kind = if record.terrain {
            "terrain"
        } else if glow {
            "unlit"
        } else if record.color_kind.as_deref() == Some("lit") || f & 0x40 != 0 {
            "baked"
        } else if f & 1 == 0 {
            "unlit"
        } else if record.dynamic {
            "dynamic"
        } else {
            "lit"
        };
        let scroll_opt = surface.scroll;
        let spec_opt = surface.specular;
        let mut defines: Vec<(String, String)> = vec![
            ("EXTENDED_LIGHT".into(), "".into()),
            ("ZERO_LIGHTS".into(), "16".into()),
            ("WORLD_SPACE".into(), "".into()),
        ];
        for (yes, name) in [
            (kind == "dynamic", "DYNAMIC"),
            (kind == "baked", "BAKED"),
            (kind == "unlit", "UNLIT"),
            (kind == "terrain", "TERRAIN"),
            (glow, "GLOW"),
            (record.color_kind.is_some() || record.terrain, "HAS_COLOR"),
            (record.color_kind.as_deref() == Some("tint"), "TINT"),
            ((f & 1 == 0 || glow) && !record.terrain, "NO_POINT"),
            (samplers[1] >= 0 && !record.terrain, "BUMP"),
            (scroll_opt.is_some(), "SCROLL"),
            (f & 0x20 != 0 && spec_opt.is_some_and(|s| s[1..].iter().any(|v| *v > 0.)), "SPECULAR"),
            (surface.cutout, "ALPHA_TEST"),
            (blend.is_some(), "BLENDED"),
            (surface.blend_mode == ExtendedBlend::Additive, "ADDITIVE"),
            (record.far, "FAR"),
        ] {
            if yes {
                defines.push((name.into(), "".into()));
            }
        }
        let mut lit = [0.; 3];
        let mask = terrain_layer_mask(record, weights);
        if record.terrain {
            let color = geometry.attributes.iter().find(|a| a.name == "color").ok_or("terrain lacks baked colour")?.offset as usize / 4;
            for row in geometry.vertices.chunks_exact(record.stride) {
                for k in 0..3 {
                    lit[k] = f64::max(lit[k], row[color + k] as f64);
                }
            }
            let flat = geometry.vertices.chunks_exact(record.stride).filter(|row| (0..3).all(|k| (row[color + k] as f64 - lit[k]).abs() < 0.02)).count();
            let relight = flat as f64 > record.vertex_count as f64 * 0.85;
            if relight {
                defines.push(("TERRAIN_RELIGHT".into(), "".into()));
            }
            if !record.far && mask != 0 {
                defines.push(("TERRAIN_LAYERS".into(), (32 - mask.leading_zeros()).to_string()));
            }
        }
        defines.sort();
        let side = if surface.double_sided { 2 } else { 0 };
        let lamps = features[3] != 0 && kind == "dynamic" && f & 1 != 0 && !record.far;
        let fabric = geometry.attributes.iter().any(|a| a.name == "fabricAnchor");
        let tree = geometry.attributes.iter().any(|a| a.name == "treeGroup");
        let layout_matches = |s: &Selector| {
            s.defines == defines && s.shadows == features[0] && s.csm == (features[2] != 0)
                && s.fabric == fabric && s.tree == tree && s.map == (samplers[0] >= 0) && s.lamps == lamps
        };
        // The extended shader uses raster front-facing for two-sided normals.
        // Culling is independent of the catalog entry's original side.
        let exact = selectors().iter().filter(|s| layout_matches(s))
            .min_by_key(|s| (s.points != features[1], s.side != side));
        let map = samplers[0] >= 0;
        let selector = match exact {
            Some(s) => s,
            None => nearest(&defines, features, side, map, fabric, tree, lamps, geometry)
                .ok_or_else(|| format!("unowned extended world variant {defines:?}, side={side}, features={features:?}"))?,
        };
        let stand_in = exact.is_none().then(|| describe_substitute(selector, &defines, side, map, fabric, tree, lamps));
        let specular = if f & 0x20 != 0 { spec_opt.unwrap_or([0.; 4]) } else { [0.; 4] };
        let scroll = scroll_opt.unwrap_or([0.; 2]);
        let mut values = BTreeMap::new();
        values.insert("sunScale", vec![1.]);
        values.insert("brightness", vec![1.]);
        values.insert("ambientPull", vec![0., 0.]);
        values.insert("scroll", scroll.map(|v| v as f32).to_vec());
        values.insert("specular", vec![specular[0].clamp(10., 100.) as f32, specular[1] as f32, specular[2] as f32, specular[3] as f32]);
        let mut textures = vec![];
        if samplers[0] >= 0 {
            textures.push(("map", 0, samplers[0] as u32));
        } else if record.far {
            if let Some(&empty) = samplers.get(crate::static_layout::SAMPLERS_EMPTY) {
                if empty >= 0 {
                    textures.push(("map", 0, empty as u32));
                }
            }
        }
        if !record.terrain && selector.defines.iter().any(|(n, _)| n == "SPECULAR") {
            let reflection = &surface.reflection;
            let environment = samplers.get(crate::static_layout::SAMPLERS_LAYER1).copied()
                .filter(|&id| id >= 0 && reflection.atlas().is_some());
            if let Some(id) = environment {
                textures.push(("environmentMap", crate::core::UNIT_LAYER1, id as u32));
            } else if record.far {
                // Far admission requires a source for every uniform, even
                // when the program's reflection branch is switched off.
                if let Some(&(_, _, map)) = textures.iter().find(|(name, _, _)| *name == "map") {
                    textures.push(("environmentMap", crate::core::UNIT_LAYER1, map));
                }
            }
            values.insert("bfeReflection", vec![f32::from(environment.is_some()), f32::from(reflection.constant_gloss())]);
        }
        if !record.terrain && selector.map {
            let detail = samplers.get(crate::static_layout::SAMPLERS_DETAIL).copied()
                .filter(|&id| id >= 0 && surface.model_uv.detail.is_some());
            if let Some(id) = detail {
                textures.push(("detailMap", crate::core::UNIT_DETAIL, id as u32));
            } else if record.far {
                // The far table requires a source for every sampler. A zero
                // transform disables the lookup, so reuse the diffuse binding.
                if let Some(&(_, _, id)) = textures.iter().find(|(name, _, _)| *name == "map") {
                    textures.push(("detailMap", crate::core::UNIT_DETAIL, id));
                }
            }
            // Set even a zero transform, as the previous draw can share this program.
            values.insert("bfeModelUv", surface.model_uv.shader_values(detail.is_some()).to_vec());
        }
        // A stand-in that gives up bump or tree sway binds neither's texture.
        if samplers[1] >= 0 && selector.defines.iter().any(|(n, _)| n == "BUMP") {
            textures.push(("bumpMap", 2, samplers[1] as u32));
        }
        if selector.tree {
            if let Some(&id) = samplers.get(crate::static_layout::SAMPLERS_TREE) {
                if id >= 0 {
                    textures.push(("treeStates", 3, id as u32));
                }
            }
            values.insert("treeStateCount", vec![record.tree_canopies.as_ref().map_or(0, |t| t.instances.len()) as f32]);
        }
        if record.terrain {
            terrain_samplers(&mut textures, samplers)?;
            let scales = |i| record.scales.get(i).copied().unwrap_or(8.) as f32;
            if record.far {
                let repeat = record.low_res_scale.filter(|v| *v > 0.).unwrap_or(1.);
                values.insert("farOrigin", vec![geometry.bounds[4] as f32, geometry.bounds[6] as f32]);
                values.insert("layerScales", vec![((geometry.bounds[7] - geometry.bounds[4]) / repeat) as f32, ((geometry.bounds[9] - geometry.bounds[6]) / repeat) as f32]);
                // The 2005 far ground reads bakedLit as the near layers' mean colour (zero: none known).
                values.insert("bakedLit", record.ground_mean.unwrap_or([0.; 3]).map(|v| v as f32).to_vec());
            } else {
                values.insert("farOrigin", vec![0., 0.]);
                values.insert("layerScales", vec![scales(0), scales(1)]);
                values.insert("bakedLit", lit.map(|v| v as f32).to_vec());
            }
            if !record.far && mask != 0 {
                paint_uniforms(record, geometry, &mut values);
            }
            // No reach: zero, which the shaders read as no rule.
            values.insert("groundReach", record.ground_reach.map_or(vec![0.; 4], |r| r.map(|v| v as f32).to_vec()));
        }
        Ok(Self {
            key: selector.key.clone(),
            flags: side
                | if surface.cutout { 4 } else { 0 }
                | 8
                | if f & 1 != 0 && kind != "unlit" && !record.far && !record.terrain { 16 } else { 0 }
                | if record.terrain { 32 } else { 0 },
            receive_shadow: kind != "baked" && kind != "unlit",
            blend,
            values,
            samplers: textures,
            stand_in,
        })
    }
}

// TerrainPatches' immutable bins and reduced level. Cells retain source triangle
// order within each bin; changing that order changes cutout/MSAA edge pixels.
pub struct Terrain { pub full: Level, pub reduced: Level, pub sphere: [f64;4] }
pub struct Level { pub index: Vec<u32>, pub cells: Vec<[f64;8]> }
impl Terrain {
    pub fn new(geometry: &Geometry) -> Self {
        let stride = geometry.stride as usize / 4;
        let p = |v: u32,k:usize| geometry.vertices[v as usize*stride+k] as f64;
        let lo = &geometry.bounds[4..7]; let hi = &geometry.bounds[7..10];
        // TerrainPatches partitions the whole map into bounded 128 m cells.
        // Its rounded cell count is observable at the outer terrain seams.
        let nx = ((hi[0]-lo[0])/128.).round().clamp(1.,32.) as usize;
        let nz = ((hi[2]-lo[2])/128.).round().clamp(1.,32.) as usize;
        let sx = ((hi[0]-lo[0])/nx as f64).max(f64::MIN_POSITIVE);
        let sz = ((hi[2]-lo[2])/nz as f64).max(f64::MIN_POSITIVE);
        let bin = |source:&[u32]| {
            // Bin by triangle centroid, retaining the authored triangle order
            // inside each cell. Full and reduced levels use the same policy.
            let mut bins = vec![Vec::new();nx*nz];
            for t in source.as_chunks::<3>().0 {
                let x = (p(t[0],0)+p(t[1],0)+p(t[2],0))/3.;
                let z = (p(t[0],2)+p(t[1],2)+p(t[2],2))/3.;
                let cx = ((x-lo[0])/sx).floor().clamp(0.,(nx-1) as f64) as usize;
                let cz = ((z-lo[2])/sz).floor().clamp(0.,(nz-1) as f64) as usize;
                bins[cz*nx+cx].extend_from_slice(t);
            }
            let mut index = Vec::with_capacity(source.len()); let mut cells = vec![];
            for b in bins { if b.is_empty() { continue; }
                // Per-cell boxes enclose referenced vertices rather than the
                // centroid grid, so a tall edge is not incorrectly culled.
                let start = index.len(); let mut min = [f64::INFINITY;3]; let mut max = [f64::NEG_INFINITY;3];
                for &v in &b { for k in 0..3 { min[k]=min[k].min(p(v,k));max[k]=max[k].max(p(v,k)); } }
                index.extend_from_slice(&b);
                cells.push([start as f64,index.len() as f64,min[0],min[1],min[2],max[0],max[1],max[2]]);
            }
            Level { index, cells }
        };
        let full = bin(&geometry.index);
        // level(true)'s most common horizontal edge, tied by first appearance.
        // Keep the JS Map insertion rule rather than sorting equal counts.
        let mut lengths: Vec<(f64,usize)> = vec![];
        for t in full.index[..full.index.len().min(30000)].as_chunks::<3>().0 { for k in 0..3 {
            let a=t[k];let b=t[(k+1)%3];
            let d=(((p(a,0)-p(b,0)).abs().max((p(a,2)-p(b,2)).abs()))*100.).round()/100.;
            if d>0. { if let Some((_,n))=lengths.iter_mut().find(|(v,_)|*v==d) { *n+=1; } else { lengths.push((d,1)); } }
        }}
        let (mut spacing,mut most) = (0.,0);
        for (d,n) in lengths { if n>most {most=n;spacing=d;} }
        let reduced = if spacing<=0. { bin(&full.index) } else {
            // level(true) snaps each source vertex to a twice-spaced grid.
            // The quarter-cell offset preserves its original tie boundaries.
            let step=spacing*2.;let count=geometry.vertices.len()/stride;
            let mut keys=vec![0i64;count];let mut best=std::collections::HashMap::new();
            for (v,key) in keys.iter_mut().enumerate() {
                let cx=((p(v as u32,0)-lo[0])/step+0.25).floor();let cz=((p(v as u32,2)-lo[2])/step+0.25).floor();
                *key=(cz*65536.+cx) as i64;
                let x=(*key as f64)%65536.;let z=(*key as f64/65536.).floor();
                let dx=p(v as u32,0)-(lo[0]+x*step);let dz=p(v as u32,2)-(lo[2]+z*step);let d=dx*dx+dz*dz;
                let held=best.entry(*key).or_insert((v as u32,d));if d<held.1 {*held=(v as u32,d);}
            }
            // Choose the nearest original vertex, preserving its height and
            // other attributes instead of interpolating a different surface.
            let rep:Vec<_>=keys.iter().map(|k|best[k].0).collect();
            let area=|a,b,c|(p(b,0)-p(a,0))*(p(c,2)-p(a,2))-(p(b,2)-p(a,2))*(p(c,0)-p(a,0));
            let mut kept=vec![];let mut seen=std::collections::HashSet::new();
            // Collapsed or reversed triangles disappear. Duplicate keys use
            // the original numeric arithmetic, including its f64 rounding.
            for t in full.index.as_chunks::<3>().0 {
                let a=rep[t[0] as usize];let b=rep[t[1] as usize];let c=rep[t[2] as usize];
                if a==b||b==c||a==c||area(t[0],t[1],t[2])*area(a,b,c)<=0. {continue;}
                let mut sorted=[a,b,c];sorted.sort();let [x,y,z]=sorted.map(|v|v as f64);
                if seen.insert(((x*count as f64+y)*count as f64+z).to_bits()) { kept.extend_from_slice(&[a,b,c]); }
            }
            bin(&kept)
        };
        // TerrainPatches used the box diagonal for its conservative sphere,
        // distinct from geometryFor's farthest-vertex sphere.
        let x=hi[0]-lo[0];let y=hi[1]-lo[1];let z=hi[2]-lo[2];
        Self { full,reduced,sphere:[geometry.bounds[0],geometry.bounds[1],geometry.bounds[2],(x*x+y*y+z*z).sqrt()*0.5] }
    }
}

// world.js::paintedLayers used eight normalized bytes per vertex. A malformed
// optional weight file keeps the old two-layer terrain instead of indexing it.
pub fn terrain_layer_mask(record:&Record, weights:&[u8])->u32 {
    if record.vertex_count.checked_mul(8)!=Some(weights.len()) {return 0;}
    let mut mask=0;
    for i in 0..record.layers.len().min(8) { if weights.iter().skip(i).step_by(8).any(|v|*v!=0) {mask|=1<<i;} }
    mask
}

// Shared upload policy for colour and depth descriptors. Fabric keeps its
// separate streams; ordinary buckets retain the authored interleave and tree
// masks retain their additional scalar stream. No host geometry is inspected.
pub fn upload_geometry<C:glow::HasContext,M:crate::core::MultiDraw>(core:&mut crate::core::Core<C,M>,id:u32,g:&Geometry,attributes:&[(&str,u32)]) -> Result<(),String> {
    // Fabric's previous constructor produced separate Float32 attributes.
    // Preserve that representation as well as its values for depth replay.
    let buffer=if g.interleaved {Some(core.geometry_buffer(id,crate::core::bytes(&g.vertices)))} else {None};
    for (name,location) in attributes {
        // Weight streams are attached by the terrain compiler after this
        // shared upload; no other family can manufacture normalized weights.
        if *name=="weights0"||*name=="weights1" {continue;}
        let a=g.attributes.iter().find(|a|a.name==*name).ok_or_else(||format!("missing static attribute {name}"))?;
        if *name=="treeGroup" {
            // Original-tree ids are a separate scalar buffer, not a stride
            // extension that could shift the authored normal/UV offsets.
            let groups=g.tree_groups.as_ref().ok_or("missing static tree groups")?;
            let slot=core.geometry_buffer(id,crate::core::bytes(groups));core.geometry_pointer(id,slot,*location,1,glow::FLOAT,false,0,0);
        } else if !g.interleaved {
            let from=a.offset as usize/4;let width=g.stride as usize/4;
            let values=g.vertices.chunks_exact(width).flat_map(|row|row[from..from+a.size as usize].iter().copied()).collect::<Vec<_>>();
            let slot=core.geometry_buffer(id,crate::core::bytes(&values));core.geometry_pointer(id,slot,*location,a.size,glow::FLOAT,false,0,0);
        } else {core.geometry_pointer(id,buffer.unwrap(),*location,a.size,glow::FLOAT,false,g.stride,a.offset);}
    }
    // BufferGeometry.setIndex chose sixteen bits for subdivided small cloth;
    // imported world buckets and merged static casters retain their u32 index.
    if g.index_width==2 {let indices=g.index.iter().map(|v|*v as u16).collect::<Vec<_>>();core.geometry_index(id,crate::core::bytes(&indices),glow::UNSIGNED_SHORT);}
    else {core.geometry_index(id,crate::core::bytes(&g.index),glow::UNSIGNED_INT);}
    Ok(())
}
