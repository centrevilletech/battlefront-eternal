//! Live 2005 Capture the Flag banners and flag objects (standing, carried, dropped).
//!
//! 2005 CTF flags combine a rigid pole or object mesh (from the map's props pack) with
//! an optional dynamic cloth banner (from `common/cloth.json`) simulated with the same
//! Verlet cloth engine as character capes. Carried ground flags attach directly to the
//! carrier's `SoldierAttachBone` or `bone_ribcage` (where `com_icon_neutral_flag_carried`
//! is authored diagonally across the back), and fall back to `CarriedOffset` on classes
//! or vehicles without that bone. Neutral flags keep their gold art untinted; team flags
//! are colorized in the viewer's friendly blue or enemy red via `vertexTint`.
use super::{lights::SceneLights, receiver::Receiver, unit_light::UnitLight};
use crate::{
    characters::{cloth, CarrierPose, Characters},
    render_bridge::Bridge,
};
use bfe_content::Value as Source;
use bfe_content_native::{
    geometry::{Attribute, Geometry, Group, Scalar},
    loader::{Blend, Material, MaterialKind},
    BattleContent,
};
use bfe_family::GameFamily;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_render::instances as draw;
use bfe_sim::battle::ctf::FlagSight;
use serde::Deserialize;
use std::collections::BTreeMap;
use three::Matrix4;

/// Maximum simultaneous live flags tracked with dedicated dynamic cloth buffers.
const MAX_FLAGS: usize = 8;

/// Team tint colors matching the 2005 game's relation palette (`holograms/swbf2.rs`).
const TINT_WHITE: [u8; 4] = [255, 255, 255, 255];
const TINT_FRIENDLY: [u8; 4] = [1, 86, 213, 255];
const TINT_ENEMY: [u8; 4] = [223, 32, 32, 255];

/// Default carry offset when no skeleton attach bone exists.
const DEFAULT_CARRIED_OFFSET: [f64; 3] = [0.0, 1.5, -0.5];

/// Jump distance (metres) that triggers a cloth simulation reset.
const TELEPORT_RESET_M: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TintKind {
    White = 0,
    Friendly = 1,
    Enemy = 2,
}

impl TintKind {
    fn rgba(self) -> [u8; 4] {
        match self {
            Self::White => TINT_WHITE,
            Self::Friendly => TINT_FRIENDLY,
            Self::Enemy => TINT_ENEMY,
        }
    }
    fn rgb_f64(self) -> [f64; 3] {
        let c = self.rgba();
        [f64::from(c[0]) / 255., f64::from(c[1]) / 255., f64::from(c[2]) / 255.]
    }
}

/// Authored properties for one 2005 flag class.
#[derive(Clone, Debug, PartialEq)]
struct FlagMeta {
    geometry: String,
    carried_geometry: String,
    carried_offset: [f64; 3],
    attach_bone: Option<String>,
    carried_colorize: bool,
    dropped_colorize: bool,
    light: Option<([f64; 3], f64)>,
}

impl Default for FlagMeta {
    fn default() -> Self {
        Self {
            geometry: String::new(),
            carried_geometry: String::new(),
            carried_offset: DEFAULT_CARRIED_OFFSET,
            attach_bone: None,
            carried_colorize: true,
            dropped_colorize: true,
            light: None,
        }
    }
}

/// One rigid part of a flag model with three pre-tinted GPU geometries (white, friendly, enemy).
struct RigidPart {
    geometries: [u32; 3],
    row: [f64; draw::REC_STRIDE],
}

/// A rigid flag model (pole or Space/campaign flag object).
struct RigidModel {
    parts: Vec<RigidPart>,
}

/// One cloth banner template loaded from `common/cloth.json`.
struct ClothTemplate {
    piece: cloth::Piece,
    texture: i32,
    texture_name: String,
    program: u32,
    flags: f64,
    indices: Vec<u32>,
}

/// Per-flag runtime state (one dynamic cloth GPU buffer + Verlet particle arrays).
struct FlagSlot {
    geometry: u32,
    clock: cloth::Clock,
    pos: Vec<cloth::V3>,
    old: Vec<cloth::V3>,
    normal: Vec<cloth::V3>,
    last_cloth: Option<usize>,
    last_tint: Option<TintKind>,
    last_carried: Option<bool>,
    last_origin: Option<[f64; 3]>,
    last_shown: f64,
    initialized: bool,
}

/// Pre-built draw commands emitted into `InstancePass` during `Flags::append`.
struct DrawnFlag {
    rows: Vec<[f64; draw::REC_STRIDE]>,
}

#[derive(Clone, Copy)]
struct SeatedCarrier {
    epoch: f64,
    unit: (u32, u32),
    tick: u32,
    leaving: bool,
}

/// Live 2005 flag presentation state. Empty (no-op) on 2004 battles.
pub struct Flags {
    active: bool,
    meta: BTreeMap<String, FlagMeta>,
    default_meta: FlagMeta,
    rigid: BTreeMap<String, RigidModel>,
    cloth_templates: Vec<ClothTemplate>,
    cloth_by_name: BTreeMap<String, usize>,
    slots: Vec<FlagSlot>,
    scratch: Vec<cloth::Affine>,
    vertices: Vec<f32>,
    tint_bytes: Vec<u8>,
    drawn: Vec<DrawnFlag>,
    anchors: Vec<[f32; 3]>,
    seated: [Option<SeatedCarrier>; MAX_FLAGS],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawClothPiece {
    name: String,
    transform: [f64; 12],
    texture: String,
    positions: Vec<[f64; 3]>,
    uvs: Vec<[f64; 2]>,
    fixed_points: Vec<usize>,
    triangles: Vec<[usize; 3]>,
    #[serde(default)]
    stretch_constraints: Vec<[usize; 2]>,
    #[serde(default)]
    bend_constraints: Vec<[usize; 2]>,
    #[serde(default)]
    cross_constraints: Vec<[usize; 2]>,
}

fn raw_prop<'a>(class: &'a Source, key: &str) -> Option<&'a str> {
    class
        .get("properties")
        .and_then(Source::as_array)?
        .iter()
        .rev()
        .find_map(|pair| {
            pair.at(0)?.as_str()?.eq_ignore_ascii_case(key).then_some(())?;
            pair.at(1)?.as_str()
        })
}

fn find_entc<'a>(table: &'a BTreeMap<String, Source>, name: &str) -> Option<&'a Source> {
    table
        .get(name)
        .or_else(|| table.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v))
}

fn parse_vec3(text: &str) -> Option<[f64; 3]> {
    let mut it = text.split_whitespace().filter_map(|s| s.parse::<f64>().ok());
    let v = [it.next()?, it.next()?, it.next()?];
    v.iter().all(|c| c.is_finite()).then_some(v)
}

fn parse_bool(text: &str) -> Option<bool> {
    let n = text.split_whitespace().next()?.parse::<f64>().ok()?;
    Some(n != 0.0)
}

fn parse_light_class(entc: &BTreeMap<String, Source>, name: &str) -> Option<([f64; 3], f64)> {
    let class = find_entc(entc, name)?;
    let radius = raw_prop(class, "OmniRadius")
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|r| r.is_finite() && *r > 0.0)?;
    let color_str = raw_prop(class, "Color").unwrap_or("255 255 255 255");
    let nums: Vec<f64> = color_str
        .split_whitespace()
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    let ch = |i: usize, def: f64| nums.get(i).copied().unwrap_or(def);
    let alpha = (ch(3, 255.0) / 255.0).clamp(0.0, 1.0);
    let rgb = [
        (ch(0, 255.0) / 255.0 * alpha).clamp(0.0, 1.0),
        (ch(1, 255.0) / 255.0 * alpha).clamp(0.0, 1.0),
        (ch(2, 255.0) / 255.0 * alpha).clamp(0.0, 1.0),
    ];
    Some((rgb, radius))
}

/// Collect `FlagMeta` for every class in `entc` inheriting from `flag`.
fn read_flag_classes(classes: &Source) -> BTreeMap<String, FlagMeta> {
    let mut out = BTreeMap::new();
    let Some(obj) = classes.get("entc").and_then(Source::as_object) else {
        return out;
    };
    let mut entc = BTreeMap::new();
    for (k, v) in obj.entries() {
        entc.insert(k.to_string(), v.clone());
    }
    for name in entc.keys() {
        // Walk inheritance chain (base -> parent -> ... -> "flag").
        let mut chain = Vec::new();
        let mut cur = name.as_str();
        let mut is_flag = false;
        for _ in 0..16 {
            let Some(cls) = find_entc(&entc, cur) else { break };
            chain.push(cls);
            let base = cls.get("base").and_then(Source::as_str).unwrap_or("");
            if base.eq_ignore_ascii_case("flag") {
                is_flag = true;
                break;
            }
            if base.is_empty() {
                break;
            }
            cur = base;
        }
        if !is_flag {
            continue;
        }
        chain.reverse();
        let mut meta = FlagMeta::default();
        for cls in chain {
            if let Some(g) = raw_prop(cls, "GeometryName").filter(|s| !s.is_empty()) {
                meta.geometry = g.to_ascii_lowercase();
            }
            if let Some(g) = raw_prop(cls, "CarriedGeometryName").filter(|s| !s.is_empty()) {
                meta.carried_geometry = g.to_ascii_lowercase();
            }
            if let Some(v) = raw_prop(cls, "CarriedOffset").and_then(parse_vec3) {
                meta.carried_offset = v;
            }
            if let Some(b) = raw_prop(cls, "SoldierAttachBone").filter(|s| !s.is_empty()) {
                meta.attach_bone = Some(b.to_ascii_lowercase());
            }
            if let Some(c) = raw_prop(cls, "CarriedColorize").and_then(parse_bool) {
                meta.carried_colorize = c;
            }
            if let Some(c) = raw_prop(cls, "DroppedColorize").and_then(parse_bool) {
                meta.dropped_colorize = c;
            }
            if let Some(light) = raw_prop(cls, "LightOdf")
                .filter(|s| !s.is_empty())
                .and_then(|light_name| parse_light_class(&entc, light_name))
            {
                meta.light = Some(light);
            }
        }
        let key = name.to_ascii_lowercase();
        if !meta.geometry.is_empty() {
            out.entry(meta.geometry.clone()).or_insert_with(|| meta.clone());
        }
        if !meta.carried_geometry.is_empty() {
            out.entry(meta.carried_geometry.clone()).or_insert_with(|| meta.clone());
        }
        out.insert(key, meta);
    }
    out
}

/// Normalize a flag's requested geometry name for its current lying vs carried state.
///
/// Some 2005 mission scripts pass a `*_flag_carried` name even while the flag is
/// standing at home or dropped, or pass a standing `*_flag` name when carried.
/// Standing and dropped ground flags must use the upright `*_flag` form; carried
/// ground flags must use the angled `*_flag_carried` form.
fn normalize_flag_geometry(raw: &str, carried: bool) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return if carried {
            "com_icon_neutral_flag_carried".to_string()
        } else {
            "com_icon_neutral_flag".to_string()
        };
    }
    if carried {
        if lower.starts_with("com_icon_") && lower.ends_with("_flag") {
            return format!("{lower}_carried");
        }
    } else if lower.starts_with("com_icon_") && lower.ends_with("_flag_carried") {
        return lower.trim_end_matches("_carried").to_string();
    }
    lower
}

/// Map a faction banner name (e.g. `com_icon_republic_flag_carried`) to its shared rigid pole model.
fn rigid_pole_for(geometry: &str) -> &str {
    if geometry.starts_with("com_icon_") && geometry.ends_with("_flag_carried") {
        "com_icon_neutral_flag_carried"
    } else if geometry.starts_with("com_icon_") && geometry.ends_with("_flag") {
        "com_icon_neutral_flag"
    } else {
        geometry
    }
}

/// Decide the tint color for a flag given its team, the viewer's team, spectator state,
/// whether its texture is already pre-colored (neutral gold), and whether colorization is enabled.
fn choose_tint(
    flag_team: u8,
    viewer_team: u8,
    spectator: bool,
    precolored_neutral: bool,
    colorize: bool,
) -> TintKind {
    if !colorize || precolored_neutral || flag_team == 0 {
        return TintKind::White;
    }
    let friendly = if spectator || viewer_team == 0 {
        flag_team == 1
    } else {
        flag_team == viewer_team
    };
    if friendly {
        TintKind::Friendly
    } else {
        TintKind::Enemy
    }
}

fn translation_matrix(x: f64, y: f64, z: f64) -> Matrix4 {
    let mut m = Matrix4::default();
    m.make_translation(x, y, z);
    m
}

/// Resolve a flag's world transform when carried vs standing/dropped.
/// Returns `None` when the carrier's body is hidden in own first-person view.
fn carried_world_matrix(
    pose_matrix: Matrix4,
    attached_to_bone: bool,
    offset: [f64; 3],
) -> Matrix4 {
    if attached_to_bone {
        pose_matrix
    } else {
        let mut world = pose_matrix;
        let shift = translation_matrix(offset[0], offset[1], offset[2]);
        world.multiply(&shift);
        world
    }
}

/// The drawn place of the space craft this unit pilots at the shown time.
fn piloted_craft(history: &crate::local::space::History, shown: f64, unit: u32) -> Option<Matrix4> {
    let (frame, alpha) = history.sample(shown)?;
    let hull = frame.hulls.iter().find(|hull| hull.pilot_unit == Some(unit))?;
    Some(hull.previous.matrix(&hull.current, alpha))
}

/// The body a carried flag is drawn on, unless it is hidden or is not where its soldier is.
pub(crate) fn worn(pose: Option<CarrierPose>, left_behind: bool) -> Option<(Matrix4, bool)> {
    pose.filter(|pose| !pose.hidden && !left_behind).map(|pose| (pose.matrix, pose.attached))
}

/// Where a carried flag is drawn: on the craft or vehicle its carrier rides, else on
/// his drawn body, else at the place the world gives it.
pub(crate) fn carried_world(
    ridden: Option<Matrix4>,
    worn: Option<(Matrix4, bool)>,
    position: [f64; 3],
    offset: [f64; 3],
) -> Matrix4 {
    match (ridden, worn) {
        (Some(craft), _) => carried_world_matrix(craft, false, offset),
        (None, Some((body, attached))) => carried_world_matrix(body, attached, offset),
        (None, None) => {
            let [x, y, z] = std::array::from_fn(|i| position[i] + offset[i]);
            translation_matrix(x, y, z)
        }
    }
}

fn build_cloth_piece(raw: &RawClothPiece) -> Result<cloth::Piece, String> {
    let n = raw.positions.len();
    if n == 0 || n != raw.uvs.len() || n > usize::from(u16::MAX) {
        return Err("invalid flag cloth vertex counts".into());
    }
    let rest: Vec<cloth::V3> = raw.positions.iter().map(|p| p.map(|v| v as f32)).collect();
    let uvs: Vec<[f32; 2]> = raw.uvs.iter().map(|uv| uv.map(|v| v as f32)).collect();
    // Flag cloth pieces store fixed points in contiguous prefix 0..fixed.
    let fixed = raw.fixed_points.len().min(n);
    let mut links = Vec::new();
    for pair_list in [&raw.cross_constraints, &raw.bend_constraints, &raw.stretch_constraints] {
        for &[a, b] in pair_list {
            if a >= n || b >= n {
                return Err("invalid flag cloth constraint index".into());
            }
            let d = [0, 1, 2].map(|i| rest[b][i] - rest[a][i]);
            let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            links.push(cloth::Link {
                a: a as u16,
                b: b as u16,
                rest: length,
            });
        }
    }
    let mut triangles = Vec::with_capacity(raw.triangles.len());
    for &tri in &raw.triangles {
        if tri.iter().any(|&i| i >= n) {
            return Err("invalid flag cloth triangle index".into());
        }
        triangles.push(tri.map(|i| i as u16));
    }
    let t = raw.transform;
    let placement = Matrix4 {
        elements: [
            t[0], t[1], t[2], 0., t[3], t[4], t[5], 0., t[6], t[7], t[8], 0., t[9], t[10], t[11],
            1.,
        ],
    };
    Ok(cloth::Piece {
        parent: 0,
        placement,
        rest,
        uvs,
        fixed,
        pins: Vec::new(),
        joints: Vec::new(),
        links,
        shapes: Vec::new(),
        triangles,
        params: cloth::Params::default(),
        start: Vec::new(),
    })
}

fn upload_common_texture(
    content: &mut BattleContent,
    bridge: &mut Bridge,
    gpu: &mut crate::resources::Resources,
    name: &str,
) -> Option<i32> {
    let lower = name.to_ascii_lowercase();
    let candidates = [
        format!("common/textures/{lower}.png"),
        format!("common/textures/{lower}.ktx2"),
        format!("common/textures/{name}.png"),
        format!("common/textures/{name}.ktx2"),
    ];
    let mut loaded_idx = None;
    for path in candidates {
        if let Ok(idx) = content.textures.load(&path) {
            loaded_idx = Some(idx);
            break;
        }
    }
    let idx = loaded_idx?;
    let image = content.textures.images.get(idx)?;
    let compressed =
        image.format != bfe_render::texture_format::Format::Rgba || image.mips.len() > 1;
    let format = image.format.descriptor();
    let source = gpu
        .source(
            &serde_json::json!({
                "width": image.width,
                "height": image.height,
                "depth": 1,
                "target": glow::TEXTURE_2D,
                "format": format,
                "dataType": 1009,
                "srgb": false,
                "greyAlpha": false
            })
            .to_string(),
        )
        .ok()?;
    if compressed {
        let mips: Vec<_> = image
            .mips
            .iter()
            .map(|m| serde_json::json!({"width": m.width, "height": m.height, "offset": m.offset, "length": m.length}))
            .collect();
        gpu.source_blocks(source, &image.data, &serde_json::to_string(&mips).ok()?)
            .ok()?;
    } else {
        gpu.source_pixels(source, &image.data).ok()?;
    }
    let mipmaps = if compressed { "false" } else { "true" };
    let sampling = format!(
        r#"{{"wrapS":1000,"wrapT":1000,"wrapR":1000,"min":1008,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":{mipmaps},"compare":null}}"#
    );
    let sample = gpu.sample(source, &sampling).ok()?;
    gpu.upload(sample).ok()?;
    let _ = gpu.release_pixels(source);
    let tex = gpu.texture(sample).ok()?;
    let handle = bridge.r.core.add_texture(tex);
    if let Err(error) = bridge.actors.content_image(handle as u32, idx, image) {
        eprintln!("graphics: banner texture {name} unavailable on wgpu ({error})");
    }
    Some(handle as i32)
}

fn rigid_actor_key(material: &Material, cascades: usize) -> Result<(String, bool), String> {
    if let Ok(key) = crate::static_scene::actor_key_extended(material, cascades, false, false, false) {
        return Ok((key, material.blend != Blend::Opaque));
    }
    let no_spec = Material {
        kind: material.kind,
        extended: material.extended.clone(),
        blend: material.blend,
        cutout: material.cutout,
        double_sided: material.double_sided,
        flags: material.flags & !0x20,
        far: material.far,
        texture: material.texture,
        bump: material.bump,
        detail: material.detail,
        record: material.record.clone(),
    };
    if let Ok(key) = crate::static_scene::actor_key_extended(&no_spec, cascades, false, false, false) {
        return Ok((key, no_spec.blend != Blend::Opaque));
    }
    let fallback = Material {
        extended: None,
        kind: MaterialKind::Dynamic,
        blend: Blend::Opaque,
        cutout: false,
        double_sided: material.double_sided,
        flags: if material.flags & 1 != 0 { 3 } else { 0 },
        far: false,
        texture: None,
        bump: None,
        detail: None,
        record: Default::default(),
    };
    let key = crate::static_scene::actor_key_extended(&fallback, cascades, false, false, false)?;
    Ok((key, false))
}

fn build_rigid_model(
    content: &BattleContent,
    bridge: &mut Bridge,
    textures: &[u32],
    name: &str,
    cascades: usize,
) -> Result<Option<RigidModel>, String> {
    let prefix = format!("{name}/");
    let meshes: Vec<_> = content
        .models
        .iter()
        .filter(|m| {
            m.name.len() > prefix.len()
                && m.name[..prefix.len()].eq_ignore_ascii_case(&prefix)
        })
        .collect();
    if meshes.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::with_capacity(meshes.len());
    for mesh in meshes {
        let material = &mesh.material;
        let (key, is_blended) = rigid_actor_key(material, cascades)?;
        let program = bridge.add_owned_program(&key)?;
        let vcount = mesh.geometry.vertices;
        let mut geometries = [0u32; 3];
        for (ti, tint) in [TintKind::White, TintKind::Friendly, TintKind::Enemy]
            .into_iter()
            .enumerate()
        {
            let mut geom = mesh.geometry.clone();
            let tint_buf = geom.buffers.len();
            let rgba = tint.rgba();
            let mut bytes = Vec::with_capacity(vcount * 4);
            for _ in 0..vcount {
                bytes.extend_from_slice(&rgba);
            }
            geom.buffers.push(bytes);
            geom.attributes.push(Attribute {
                name: "vertexTint".into(),
                buffer: tint_buf,
                size: 4,
                scalar: Scalar::U8,
                normalized: true,
                stride: 0,
                offset: 0,
            });
            geometries[ti] = geom.register(&mut bridge.r, &key)?;
            bridge.actors.admit(geometries[ti], &geom, crate::graphics::actors::Surface::single_pass(material));
        }

        // Compute local bounds from interleaved position/normal/uv buffer 0.
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        if let Some(attr) = mesh.geometry.attributes.iter().find(|a| a.name == "position") {
            let pos_offset = attr.offset;
            let stride_bytes = if attr.stride > 0 { attr.stride } else { 12 };
            if let Some(buf) = mesh.geometry.buffers.get(attr.buffer) {
                for v in 0..vcount {
                    let at = v * stride_bytes + pos_offset;
                    if at + 12 <= buf.len() {
                        for (k, (lo_k, hi_k)) in lo.iter_mut().zip(hi.iter_mut()).enumerate() {
                            let c = f32::from_le_bytes(
                                buf[at + k * 4..at + k * 4 + 4].try_into().unwrap(),
                            ) as f64;
                            *lo_k = lo_k.min(c);
                            *hi_k = hi_k.max(c);
                        }
                    }
                }
            }
        }
        if !lo[0].is_finite() {
            lo = [-1.0; 3];
            hi = [1.0; 3];
        }
        let center: [f64; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) * 0.5);
        let radius = ((hi[0] - center[0]).powi(2)
            + (hi[1] - center[1]).powi(2)
            + (hi[2] - center[2]).powi(2))
        .sqrt()
        .max(0.5);

        let mut row = [0.0; draw::REC_STRIDE];
        row[draw::REC_KIND] = 2.0;
        row[draw::REC_PROGRAM] = program as f64;
        row[draw::REC_GEOMETRY] = geometries[0] as f64;
        crate::static_scene::model_uv_row(&mut row, material, textures);
        row[draw::REC_TEXTURES] = material
            .texture
            .and_then(|t| textures.get(t).copied())
            .filter(|&h| h != u32::MAX)
            .map_or(-1.0, |h| h as f64);
        row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&Matrix4::default().elements);
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16]
            .copy_from_slice(&Matrix4::default().elements);
        row[draw::REC_BOX..draw::REC_BOX + 3].copy_from_slice(&lo);
        row[draw::REC_BOX + 3..draw::REC_BOX + 6].copy_from_slice(&hi);
        row[draw::REC_SPHERE..draw::REC_SPHERE + 3].copy_from_slice(&center);
        row[draw::REC_SPHERE + 3] = radius;
        row[draw::REC_LOOK] = 1.0;
        row[draw::REC_LOOK + 3] = 1.0;
        row[draw::REC_FLAGS] = (if material.double_sided { 2 } else { 0 }
            | if material.cutout { 4 } else { 0 }
            | 8) as f64;
        if cascades > 0 && material.flags & 1 != 0 {
            row[draw::REC_RECEIVE_SHADOW] = 1.0;
        }
        if is_blended {
            let additive = material.blend == Blend::Additive;
            let blend = [
                1,
                glow::FUNC_ADD,
                glow::FUNC_ADD,
                glow::SRC_ALPHA,
                if additive { glow::ONE } else { glow::ONE_MINUS_SRC_ALPHA },
                glow::ONE,
                if additive { glow::ONE } else { glow::ONE_MINUS_SRC_ALPHA },
            ];
            let id = bridge.inst_add_blend(
                &blend,
                1,
                glow::LEQUAL,
                &[program, if material.double_sided { 2 } else { 0 }],
            );
            row[draw::REC_KIND] = draw::KIND_BLENDED_RIGID;
            row[draw::REC_BLEND] = id as f64;
            row[draw::REC_BLEND + 3] = parts.len() as f64;
        }
        parts.push(RigidPart { geometries, row });
    }
    Ok(Some(RigidModel { parts }))
}

impl Flags {
    pub fn empty() -> Self {
        Self {
            active: false,
            meta: BTreeMap::new(),
            default_meta: FlagMeta::default(),
            rigid: BTreeMap::new(),
            cloth_templates: Vec::new(),
            cloth_by_name: BTreeMap::new(),
            slots: Vec::new(),
            scratch: Vec::new(),
            vertices: Vec::new(),
            tint_bytes: Vec::new(),
            drawn: Vec::new(),
            anchors: Vec::new(),
            seated: [None; MAX_FLAGS],
        }
    }

    pub fn new(
        content: &mut BattleContent,
        family: GameFamily,
        bridge: &mut Bridge,
        textures: &[u32],
        gpu: &mut crate::resources::Resources,
    ) -> Result<Self, String> {
        if family != GameFamily::Swbf2 {
            return Ok(Self::empty());
        }
        let cascades = bridge.shadow_cascades();
        let meta = content
            .content
            .battle
            .swbf2
            .as_ref()
            .and_then(|s| s.map_admission.map_classes.as_ref())
            .map(read_flag_classes)
            .unwrap_or_default();
        let default_meta = meta
            .get("com_item_flag")
            .cloned()
            .unwrap_or_default();

        // Collect all rigid flag model names referenced by flag classes plus standard CTF poles.
        let mut rigid_names: Vec<String> = vec![
            "com_icon_neutral_flag".into(),
            "com_icon_neutral_flag_carried".into(),
            "com_icon_spaceflag".into(),
            "com_icon_spaceflag_carried".into(),
        ];
        for m in meta.values() {
            for name in [&m.geometry, &m.carried_geometry] {
                if !name.is_empty() && !rigid_names.iter().any(|n| n == name) {
                    rigid_names.push(name.clone());
                }
            }
        }
        let mut rigid = BTreeMap::new();
        for name in rigid_names {
            if let Some(model) = build_rigid_model(content, bridge, textures, &name, cascades)? {
                rigid.insert(name, model);
            }
        }

        // Load 2005 flag cloth banners from `common/cloth.json`.
        let cloth_material = Material {
            extended: None,
            kind: MaterialKind::Dynamic,
            blend: Blend::Opaque,
            cutout: false,
            double_sided: true,
            flags: 3,
            far: false,
            texture: None,
            bump: None,
            detail: None,
            record: Default::default(),
        };
        let cloth_key =
            crate::static_scene::actor_key_extended(&cloth_material, cascades, false, false, false)?;
        let cloth_program = bridge.add_owned_program(&cloth_key)?;
        let cloth_flags = (2 | 8) as f64;

        let mut cloth_templates = Vec::new();
        let mut cloth_by_name = BTreeMap::new();
        let mut uploaded_tex: BTreeMap<String, i32> = BTreeMap::new();

        if let Some(all) = content
            .textures
            .read("common/cloth.json")
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Vec<RawClothPiece>>>(&bytes).ok())
        {
            for (model_name, pieces) in all {
                let lower_model = model_name.to_ascii_lowercase();
                if !lower_model.contains("flag") {
                    continue;
                }
                let Some(raw) = pieces
                    .iter()
                    .find(|p| !p.name.to_ascii_lowercase().contains("low1"))
                else {
                    continue;
                };
                let Ok(piece) = build_cloth_piece(raw) else {
                    continue;
                };
                let tex_lower = raw.texture.to_ascii_lowercase();
                let tex_handle = *uploaded_tex.entry(tex_lower.clone()).or_insert_with(|| {
                    upload_common_texture(content, bridge, gpu, &raw.texture).unwrap_or(-1)
                });
                let indices: Vec<u32> = piece
                    .triangles
                    .iter()
                    .flatten()
                    .map(|&i| u32::from(i))
                    .collect();
                let idx = cloth_templates.len();
                cloth_templates.push(ClothTemplate {
                    piece,
                    texture: tex_handle,
                    texture_name: tex_lower,
                    program: cloth_program,
                    flags: cloth_flags,
                    indices,
                });
                cloth_by_name.insert(lower_model, idx);
            }
        }

        if rigid.is_empty() && cloth_templates.is_empty() {
            return Ok(Self::empty());
        }

        let max_vertices = cloth_templates
            .iter()
            .map(|t| t.piece.rest.len())
            .max()
            .unwrap_or(0);
        let max_indices = cloth_templates
            .iter()
            .map(|t| t.indices.len())
            .max()
            .unwrap_or(0);
        let max_scratch = cloth_templates
            .iter()
            .map(|t| t.piece.scratch_len())
            .max()
            .unwrap_or(1);

        let mut slots = Vec::with_capacity(MAX_FLAGS);
        if max_vertices > 0 && max_indices > 0 {
            let mut geom = Geometry::model(
                &serde_json::json!({
                    "vertexCount": max_vertices,
                    "vertexOffset": 0,
                    "indexOffset": 0,
                    "indexCount": max_indices
                }),
                crate::session::bytes(&vec![0f32; max_vertices * 8]),
                crate::session::bytes(&vec![0u32; max_indices]),
            )?;
            let tint_buf = geom.buffers.len();
            geom.buffers.push(vec![255u8; max_vertices * 4]);
            geom.attributes.push(Attribute {
                name: "vertexTint".into(),
                buffer: tint_buf,
                size: 4,
                scalar: Scalar::U8,
                normalized: true,
                stride: 0,
                offset: 0,
            });
            geom.groups = vec![Group {
                first: 0,
                count: max_indices,
                material: 0,
            }];
            for _ in 0..MAX_FLAGS {
                let g = geom.register(&mut bridge.r, &cloth_key)?;
                bridge.actors.admit_stream(g, &geom, Default::default());
                slots.push(FlagSlot {
                    geometry: g,
                    clock: cloth::Clock::default(),
                    pos: vec![[0.0; 3]; max_vertices],
                    old: vec![[0.0; 3]; max_vertices],
                    normal: vec![[0.0; 3]; max_vertices],
                    last_cloth: None,
                    last_tint: None,
                    last_carried: None,
                    last_origin: None,
                    last_shown: 0.0,
                    initialized: false,
                });
            }
        }

        Ok(Self {
            active: true,
            meta,
            default_meta,
            rigid,
            cloth_templates,
            cloth_by_name,
            slots,
            scratch: vec![cloth::Affine::default(); max_scratch],
            vertices: vec![0.0; max_vertices * 8],
            tint_bytes: vec![255u8; max_vertices * 4],
            drawn: Vec::with_capacity(MAX_FLAGS),
            anchors: Vec::with_capacity(MAX_FLAGS),
            seated: [None; MAX_FLAGS],
        })
    }

    fn meta_for(&self, geometry: &str) -> &FlagMeta {
        let lower = geometry.to_ascii_lowercase();
        self.meta
            .get(&lower)
            .or_else(|| self.meta.get(rigid_pole_for(&lower)))
            .unwrap_or(&self.default_meta)
    }

    /// Resolve a carrier's roster slot to its active soldier unit `(id, generation)`.
    fn find_carrier_unit(
        receiver: &Receiver,
        character_slots: &std::collections::HashMap<u32, (u32, u16)>,
        hud: &super::hud::Hud,
        roster_slot: usize,
    ) -> Option<(u32, u32)> {
        if receiver.own.alive
            && receiver
                .roster
                .local
                .is_some_and(|local| local == roster_slot)
        {
            return Some((receiver.own.id as u32, receiver.own.generation as u32));
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
        {
            let id = row[r::ID] as u32;
            let generation = row[r::GENERATION] as u32;
            let matches_map = character_slots
                .get(&id)
                .is_some_and(|&(g, slot)| g == generation && usize::from(slot) == roster_slot);
            if matches_map || hud.player_slot(id, generation) == Some(roster_slot) {
                return Some((id, generation));
            }
        }
        None
    }

    /// Update all live 2005 flags for this frame: resolve carrier poses, step cloth,
    /// emit point lights, and prepare `InstancePass` rows.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn present(
        &mut self,
        receiver: &Receiver,
        characters: &mut Characters,
        character_slots: &std::collections::HashMap<u32, (u32, u16)>,
        hud: &super::hud::Hud,
        hulls: &super::hulls::Hulls,
        unit_light: &UnitLight,
        lights: &mut SceneLights,
        spectator: bool,
        own_first_person: bool,
        bridge: &mut Bridge,
    ) {
        self.drawn.clear();
        self.anchors.clear();
        if !self.active {
            return;
        }
        let Some(mission) = &receiver.mission_view else {
            return;
        };
        let flags: &[FlagSight] = mission.flags();
        if flags.is_empty() {
            return;
        }
        let viewer_team = receiver.own.team;
        let shown = receiver.clock.shown;
        let own_unit = (receiver.own.id as u32, receiver.own.generation as u32);

        for (slot_idx, flag) in flags.iter().take(MAX_FLAGS).enumerate() {
            let carrier = flag.carrier.and_then(|(slot, _)| {
                Self::find_carrier_unit(receiver, character_slots, hud, slot)
            });
            let left_behind = self.left_behind(slot_idx, receiver, characters, carrier, flag);
            let anchor = Self::indicator_world(receiver, characters, carrier, left_behind, flag);
            self.anchors.push(anchor);
            let carried = flag.carrier.is_some();
            let raw_geom = flag.geometry.as_deref().unwrap_or("");
            let meta = self.meta_for(raw_geom);
            let geom_name = normalize_flag_geometry(raw_geom, carried);
            let cloth_idx = self.cloth_by_name.get(&geom_name).copied();
            let rigid_name = rigid_pole_for(&geom_name);

            // Compute world matrix and visibility.
            let world = if let Some((roster_slot, _carrier_team)) = flag.carrier {
                let is_local_carrier = receiver
                    .roster
                    .local
                    .is_some_and(|local| local == roster_slot);
                if is_local_carrier && own_first_person && !spectator {
                    // Own carried flag is hidden in first person (`player1_1stperson_hastheflag`).
                    continue;
                }
                let unit = carrier;
                let pose = unit.and_then(|id| characters.carrier_pose(id, meta.attach_bone.as_deref()));
                let hidden = pose.as_ref().is_some_and(|pose| pose.hidden);
                if hidden && unit == Some(own_unit) && own_first_person && !spectator {
                    continue;
                }
                // Carrier is inside a craft or vehicle: the flag rides it as it is drawn.
                let ridden = receiver.space.as_ref().zip(unit)
                    .and_then(|(history, (id, _))| piloted_craft(history, shown, id))
                    .or_else(|| (hidden && unit == Some(own_unit))
                        .then_some(receiver.own.mount)
                        .flatten()
                        .and_then(|(mid, mgen, _)| hulls.drawn((mid, mgen))));
                carried_world(ridden, worn(pose, left_behind), flag.position, meta.carried_offset)
            } else {
                translation_matrix(flag.position[0], flag.position[1], flag.position[2])
            };

            let precolored_neutral = cloth_idx
                .and_then(|ci| self.cloth_templates.get(ci))
                .is_some_and(|t| t.texture_name.contains("neutral"));
            let colorize = if carried {
                meta.carried_colorize
            } else {
                meta.dropped_colorize
            };
            let tint = choose_tint(
                flag.team,
                viewer_team,
                spectator,
                precolored_neutral,
                colorize,
            );
            let origin = [world.elements[12], world.elements[13], world.elements[14]];
            let light_sample = unit_light.at(origin);
            let cloth_tex = cloth_idx
                .and_then(|ci| self.cloth_templates.get(ci))
                .map(|t| t.texture);

            // Emit the flag's point light (`flaglight`).
            if let Some((rgb, radius)) = meta.light {
                let tinted = if tint == TintKind::White {
                    rgb
                } else {
                    let tr = tint.rgb_f64();
                    [
                        (rgb[0] * 0.5 + tr[0] * 0.5).clamp(0.0, 1.0),
                        (rgb[1] * 0.5 + tr[1] * 0.5).clamp(0.0, 1.0),
                        (rgb[2] * 0.5 + tr[2] * 0.5).clamp(0.0, 1.0),
                    ]
                };
                lights.add(origin, tinted, radius, 1.0);
            }

            let mut rows = Vec::with_capacity(3);

            // 1. Rigid pole or flag object.
            if let Some(model) = self.rigid.get(rigid_name) {
                for part in &model.parts {
                    let mut row = part.row;
                    row[draw::REC_GEOMETRY] = part.geometries[tint as usize] as f64;
                    if let Some(tex) = cloth_tex.filter(|&t| t >= 0) {
                        row[draw::REC_TEXTURES] = tex as f64;
                    }
                    row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&world.elements);
                    row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&light_sample);
                    rows.push(row);
                }
            }

            // 2. Dynamic waving cloth banner.
            if let (Some(ci), Some(slot)) = (cloth_idx, self.slots.get_mut(slot_idx)) {
                let tpl = &self.cloth_templates[ci];
                let n = tpl.piece.rest.len();
                let state_changed = !slot.initialized
                    || slot.last_cloth != Some(ci)
                    || slot.last_carried != Some(carried);
                let jumped = slot.last_origin.is_some_and(|prev| {
                    let d = [0, 1, 2].map(|k| origin[k] - prev[k]);
                    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() > TELEPORT_RESET_M
                });
                let cut = state_changed || jumped;

                if slot.last_cloth != Some(ci) {
                    bridge.r.core.geometry_index_sub_data(
                        slot.geometry,
                        0,
                        crate::session::bytes(&tpl.indices),
                    );
                    bridge.r.core.geometry_count(slot.geometry, tpl.indices.len());
                    bridge.actors.stream_indices(slot.geometry, &tpl.indices);
                    slot.last_cloth = Some(ci);
                }
                if slot.last_tint != Some(tint) || state_changed {
                    let rgba = tint.rgba();
                    let (chunks, _) = self.tint_bytes[..n * 4].as_chunks_mut::<4>();
                    for chunk in chunks {
                        *chunk = rgba;
                    }
                    bridge.r.core.geometry_buffer_sub_data(
                        slot.geometry,
                        1,
                        0,
                        &self.tint_bytes[..n * 4],
                    );
                    slot.last_tint = Some(tint);
                }

                let elapsed = if slot.initialized {
                    ((shown - slot.last_shown) / 60.0) as f32
                } else {
                    0.0
                };
                slot.last_shown = shown;
                slot.last_carried = Some(carried);
                slot.last_origin = Some(origin);
                slot.initialized = true;

                let bones = [world];
                let frame = tpl.piece.frame(&bones);
                let scratch = &mut self.scratch[..tpl.piece.scratch_len()];
                tpl.piece.prepare(&frame, &bones, scratch);
                let mut particles = cloth::Particles {
                    pos: &mut slot.pos[..n],
                    old: &mut slot.old[..n],
                    normal: &mut slot.normal[..n],
                };
                let fe = &frame.elements;
                let frame_origin = [fe[12] as f32, fe[13] as f32, fe[14] as f32];
                let seed = ((slot_idx as u32 + 1).wrapping_mul(97)) | 1;
                tpl.piece.frame_step(
                    &mut particles,
                    &mut slot.clock,
                    scratch,
                    frame_origin,
                    elapsed,
                    cut,
                    seed,
                );
                let out = &mut self.vertices[..n * 8];
                let reach = tpl.piece.draw(&particles, scratch, out).max(0.8) as f64;
                bridge.r.core.geometry_buffer_sub_data(
                    slot.geometry,
                    0,
                    0,
                    crate::session::bytes(out),
                );
                bridge.actors.stream_vertices(slot.geometry, out.as_chunks::<8>().0, tint.rgba());

                let mut row = [0.0; draw::REC_STRIDE];
                row[draw::REC_KIND] = 2.0;
                row[draw::REC_PROGRAM] = tpl.program as f64;
                row[draw::REC_GEOMETRY] = slot.geometry as f64;
                row[draw::REC_TEXTURES] = tpl.texture as f64;
                row[draw::REC_BIND..draw::REC_BIND + 16]
                    .copy_from_slice(&Matrix4::default().elements);
                row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16]
                    .copy_from_slice(&Matrix4::default().elements);
                row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&frame.elements);
                row[draw::REC_BOX..draw::REC_BOX + 3].copy_from_slice(&[-reach; 3]);
                row[draw::REC_BOX + 3..draw::REC_BOX + 6].copy_from_slice(&[reach; 3]);
                row[draw::REC_SPHERE + 3] = reach;
                row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&light_sample);
                row[draw::REC_FLAGS] = tpl.flags;
                rows.push(row);
            }

            if !rows.is_empty() {
                self.drawn.push(DrawnFlag { rows });
            }
        }
    }

    pub(crate) fn append(
        &self,
        bridge: &mut Bridge,
        mut records: usize,
        bones: usize,
        camera: &crate::characters::near::Sight,
    ) -> (usize, usize) {
        if self.drawn.is_empty() {
            return (records, bones);
        }
        for flag in &self.drawn {
            for row in &flag.rows {
                if records == draw::MAX_RECORDS {
                    bridge.r.instances.overflow.note_record_drop(1);
                    return (records, bones);
                }
                let center = [
                    row[draw::REC_WORLD + 12],
                    row[draw::REC_WORLD + 13],
                    row[draw::REC_WORLD + 14],
                ];
                let radius = row[draw::REC_SPHERE + 3].max(1.5);
                if !camera.sphere(&center, radius) {
                    continue;
                }
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(row);
                records += 1;
            }
        }
        (records, bones)
    }

    /// Live 3D indicator anchors (one per active flag, aligned with `mission.flags()`).
    pub fn anchors(&self) -> &[[f32; 3]] {
        &self.anchors
    }

    /// Whether the carrier's body can still be drawn where he boarded a craft.
    /// Network snapshots repeat that pose while he is seated, and his body then
    /// moves from it to where he got out. Local pilots keep a live pose.
    pub(crate) fn left_behind(
        &mut self,
        slot: usize,
        receiver: &Receiver,
        characters: &Characters,
        carrier: Option<(u32, u32)>,
        flag: &FlagSight,
    ) -> bool {
        let seated = &mut self.seated[slot];
        if flag.carrier.is_none() {
            *seated = None;
        }
        let Some(unit) = carrier else { return false };
        let tick = receiver.swbf2_summary_tick() as u32;
        if receiver.is_space_seated(unit.0) {
            *seated = Some(SeatedCarrier { epoch: receiver.epoch, unit, tick, leaving: false });
            return true;
        }
        let Some(stay) = seated.as_mut().filter(|s| s.epoch == receiver.epoch && s.unit == unit) else {
            return false;
        };
        // Keep the first tick on foot, even while the delayed hull is still
        // visible. Later packets must not move it.
        if !stay.leaving {
            stay.tick = stay.tick.max(tick.saturating_sub(1));
            stay.leaving = true;
        }
        characters.drawn_tick(unit).is_some_and(|drawn| drawn <= stay.tick)
    }

    /// World-space anchor for the 2D HUD on-screen flag indicator above a carrier's head
    /// (or above a dropped flag), using live character head poses when available.
    pub(crate) fn indicator_world(
        receiver: &Receiver,
        characters: &mut Characters,
        carrier: Option<(u32, u32)>,
        left_behind: bool,
        flag: &FlagSight,
    ) -> [f32; 3] {
        if flag.carrier.is_some() {
            if let Some(unit) = carrier {
                // Prefer the pilot's interpolated hull to the newest flag sample.
                if let Some(craft) = receiver.space.as_ref()
                    .and_then(|history| piloted_craft(history, receiver.clock.shown, unit.0))
                {
                    let e = &craft.elements;
                    return [e[12] as f32, (e[13] + 2.35) as f32, e[14] as f32];
                }
                if !left_behind {
                    if let Some(head) = characters.head_world(unit) {
                        return head.map(|axis| axis as f32);
                    }
                }
            }
            return [
                flag.position[0] as f32,
                (flag.position[1] + 2.35) as f32,
                flag.position[2] as f32,
            ];
        }
        [
            flag.position[0] as f32,
            (flag.position[1] + 0.95) as f32,
            flag.position[2] as f32,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pilot's flag stays put on his craft as it is drawn, through its turns and between publications, while the
    /// place the world gives it moves only once a publication.
    #[test]
    fn a_pilots_flag_rides_his_craft_as_it_is_drawn() {
        use crate::local::space::{Counts, Frame, History, Hull, Pose};
        let size = Counts { fighters: 1, ..Default::default() };
        let (mut history, mut frame) = (History::new(size), Frame::reserved(size));
        let pose = |tick: u32| {
            let turn = f64::from(tick) * 0.03;
            Pose { position: [f64::from(tick) * 2.5, 40., 0.], rotation: [0., turn.sin(), 0., turn.cos()], ..Default::default() }
        };
        let offset = [0., 1.5, -1.5];
        for tick in [3u32, 6, 9] {
            frame.tick = tick;
            frame.prev_tick = Some(tick - 3);
            frame.hulls.clear();
            frame.hulls.push(Hull { pilot_unit: Some(7), previous: pose(tick - 3), current: pose(tick), ..Default::default() });
            history.publish(&mut frame);
        }
        for step in 1..36 {
            let shown = f64::from(step) * 0.25;
            let world = carried_world(piloted_craft(&history, shown, 7), None, pose(9).position, offset);
            let (frame, alpha) = history.sample(shown).unwrap();
            let mut on_craft = frame.hulls[0].previous.matrix(&frame.hulls[0].current, alpha);
            on_craft.invert();
            on_craft.multiply(&world);
            for (at, want) in on_craft.elements[12..15].iter().zip(offset) {
                assert!((at - want).abs() < 1e-9, "at tick {shown} the flag is at {:?} on its craft", &on_craft.elements[12..15]);
            }
        }
        assert!(piloted_craft(&history, 5., 8).is_none());
    }

    #[test]
    fn flag_geometry_normalizes_carried_and_standing_variants() {
        // Script quirks (e.g. a carried name while standing) map back to upright standing mesh.
        assert_eq!(
            normalize_flag_geometry("com_icon_cis_flag_carried", false),
            "com_icon_cis_flag"
        );
        assert_eq!(
            normalize_flag_geometry("com_icon_republic_flag", true),
            "com_icon_republic_flag_carried"
        );
        // Non-banner objects (such as an invented space/campaign objective) stay verbatim.
        assert_eq!(
            normalize_flag_geometry("invented_power_core", true),
            "invented_power_core"
        );
        assert_eq!(
            rigid_pole_for("com_icon_alliance_flag_carried"),
            "com_icon_neutral_flag_carried"
        );
        assert_eq!(
            rigid_pole_for("com_icon_imperial_flag"),
            "com_icon_neutral_flag"
        );
        assert_eq!(rigid_pole_for("invented_power_core"), "invented_power_core");
    }

    #[test]
    fn team_tinting_matches_friendly_enemy_neutral_and_spectator() {
        // Neutral gold flag stays untinted white for every viewer.
        assert_eq!(choose_tint(0, 1, false, true, true), TintKind::White);
        assert_eq!(choose_tint(0, 2, false, false, true), TintKind::White);
        // Friendly flag is blue; enemy flag is red.
        assert_eq!(choose_tint(1, 1, false, false, true), TintKind::Friendly);
        assert_eq!(choose_tint(2, 1, false, false, true), TintKind::Enemy);
        assert_eq!(choose_tint(2, 2, false, false, true), TintKind::Friendly);
        assert_eq!(choose_tint(1, 2, false, false, true), TintKind::Enemy);
        // Spectator sees team 1 as blue and team 2 as red.
        assert_eq!(choose_tint(1, 0, true, false, true), TintKind::Friendly);
        assert_eq!(choose_tint(2, 0, true, false, true), TintKind::Enemy);
        // Uncolorized flag stays white.
        assert_eq!(choose_tint(2, 1, false, false, false), TintKind::White);
    }

    #[test]
    fn carried_attachment_uses_bone_directly_and_applies_offset_only_on_fallback() {
        let bone = translation_matrix(10.0, 1.48, -3.0);
        let attached = carried_world_matrix(bone, true, [0.0, 1.5, -0.5]);
        assert_eq!(
            [attached.elements[12], attached.elements[13], attached.elements[14]],
            [10.0, 1.48, -3.0]
        );
        let fallback = carried_world_matrix(bone, false, [0.0, 1.5, -0.5]);
        assert_eq!(
            [fallback.elements[12], fallback.elements[13], fallback.elements[14]],
            [10.0, 2.98, -3.5]
        );
    }

    #[test]
    fn flag_class_metadata_inherits_base_properties_and_light_odf() {
        let raw = bfe_content::json::parse(
            r#"{
                "entc": {
                    "base_lamp": {
                        "base": "light",
                        "properties": [["Color", "200 255 255 128"], ["OmniRadius", "9.5"]]
                    },
                    "invented_flag_base": {
                        "base": "flag",
                        "properties": [
                            ["GeometryName", "Invented_Pole"],
                            ["CarriedGeometryName", "Invented_Pole_Carried"],
                            ["CarriedOffset", "0.2 1.4 -0.6"],
                            ["CarriedColorize", "1"],
                            ["DroppedColorize", "1"],
                            ["LightOdf", "base_lamp"]
                        ]
                    },
                    "invented_flag_child": {
                        "base": "invented_flag_base",
                        "properties": [
                            ["SoldierAttachBone", "bone_pelvis"],
                            ["CarriedColorize", "0"]
                        ]
                    }
                }
            }"#,
        )
        .unwrap();
        let table = read_flag_classes(&raw);
        let child = table.get("invented_flag_child").expect("child flag class");
        assert_eq!(child.geometry, "invented_pole");
        assert_eq!(child.carried_geometry, "invented_pole_carried");
        assert_eq!(child.carried_offset, [0.2, 1.4, -0.6]);
        assert_eq!(child.attach_bone.as_deref(), Some("bone_pelvis"));
        assert!(!child.carried_colorize);
        assert!(child.dropped_colorize);
        let (rgb, radius) = child.light.expect("inherited light");
        assert!((radius - 9.5).abs() < 1e-6);
        assert!(rgb[1] > 0.45 && rgb[1] < 0.55);
    }

    #[test]
    fn invented_flag_cloth_banner_builds_and_steps_without_nan() {
        let raw: RawClothPiece = serde_json::from_value(serde_json::json!({
            "name": "invented_banner",
            "transform": [1,0,0, 0,1,0, 0,0,1, 0,0,0],
            "texture": "invented_tex",
            "positions": [[0.0, 0.5, 0.0], [0.5, 0.5, 0.0], [0.0, 0.0, 0.0], [0.5, 0.0, 0.0]],
            "uvs": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            "fixedPoints": [0, 1],
            "triangles": [[0, 2, 1], [1, 2, 3]],
            "stretchConstraints": [[0, 2], [1, 3], [2, 3]],
            "bendConstraints": [],
            "crossConstraints": [[0, 3], [1, 2]]
        }))
        .unwrap();
        let piece = build_cloth_piece(&raw).unwrap();
        assert_eq!(piece.fixed, 2);
        assert!(piece.pins.is_empty());
        let bones = [translation_matrix(4.0, 2.0, -1.0)];
        let frame = piece.frame(&bones);
        let mut scratch = vec![cloth::Affine::default(); piece.scratch_len()];
        piece.prepare(&frame, &bones, &mut scratch);
        let mut pos = vec![[0.0; 3]; 4];
        let mut old = vec![[0.0; 3]; 4];
        let mut normal = vec![[0.0; 3]; 4];
        let mut clock = cloth::Clock::default();
        let mut particles = cloth::Particles {
            pos: &mut pos,
            old: &mut old,
            normal: &mut normal,
        };
        piece.frame_step(&mut particles, &mut clock, &scratch, [4.0, 2.0, -1.0], 0.016, true, 7);
        piece.frame_step(&mut particles, &mut clock, &scratch, [4.2, 2.0, -1.0], 0.016, false, 7);
        let mut verts = vec![0.0f32; 4 * 8];
        let reach = piece.draw(&particles, &scratch, &mut verts);
        assert!(reach.is_finite() && reach > 0.0);
        assert!(verts.iter().all(|v| v.is_finite()));
        // Fixed top-edge vertices stay pinned to their rest positions.
        assert!((verts[0] - 0.0).abs() < 1e-4 && (verts[1] - 0.5).abs() < 1e-4);
        assert!((verts[8] - 0.5).abs() < 1e-4 && (verts[9] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn rigid_actor_key_handles_blended_specular_flag_material() {
        let material = Material {
            extended: None,
            kind: MaterialKind::Dynamic,
            blend: Blend::Alpha,
            cutout: false,
            double_sided: true,
            flags: 0x21,
            far: false,
            texture: None,
            bump: None,
            detail: None,
            record: serde_json::json!({"specular": [64.0, 1.0, 1.0, 1.0]}),
        };
        let (key, is_blended) = rigid_actor_key(&material, 4).expect("owned rigid selector");
        assert!(key.starts_with("actors/rigid-ext-"));
        assert!(is_blended);
    }
}
