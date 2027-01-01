//! Battlefront II (2005) first-person arms, weapons and vehicle cockpits.
//!
//! Keeps the released 2004 first-person path untouched. Cold admission reads
//! the prepared `firstperson/` package (`manifest.json`, `anims.bin`, rig
//! geometry/buffers, textures) and each side's 2005 weapon `HighResGeometry`
//! (`weapons.json`, `weapons.bin`, `weapons_index.bin`) with full 2005
//! material support (diffuse, bump, specular, scroll, cutout, blending).
//!
//! Runtime updates ingest published 60 Hz simulation facts (`Receiver`,
//! `receiver.checkpoint` weapons, `receiver.infantry`, schema-8 combat events)
//! and advance/interpolate pose clocks continuously at any display refresh
//! rate with zero per-frame heap allocations once warm.

use super::{checkpoint::Arsenal, receiver::Receiver};
use crate::graphics::actors::sleeve::{self, ArmEnd, Cuff};
use crate::render_bridge::Bridge;
use bfe_content::{battle::SideFiles, Value as Source};
use bfe_content_native::{
    geometry::{asset_label, Geometry},
    loader::{authored_json, material_swbf2, Blend, Material, MaterialKind},
    BattleContent,
};
use bfe_presentation::{
    cameras::motion::{Keys as MotionKeys, RollClock},
    network_layout::{net_kind as k, net_record as r},
};
use bfe_render::instances as draw;
use bfe_sim::movement::soldier::swbf2::RollDirection;
use serde_json::Value;
use std::collections::HashMap;
use three::{Matrix4, Quaternion, Vector3};

pub const MAX_RIGS: usize = 64;
pub const MAX_BANKS: usize = 8;
pub const MAX_CLIPS_PER_BANK: usize = 64;
pub const MAX_BONES: usize = 64;
/// Far above any bank's own skeleton (at most `MAX_BONES` of its joints are keyed).
const MAX_JOINTS_PER_BANK: usize = 1024;
pub const MAX_PARTS_PER_RIG: usize = 64;
pub const MAX_FRAMES: usize = 4096;
pub const MAX_VERTICES_PER_PART: usize = 65_536;
pub const MAX_INDICES_PER_PART: usize = 262_144;

// Eleven 2005 humanfp clip slots per weapon set.
pub const SLOT_IDLE: usize = 0;
pub const SLOT_RUN: usize = 1;
pub const SLOT_SHOOT: usize = 2;
pub const SLOT_SHOOT2: usize = 3;
pub const SLOT_CHARGE: usize = 4;
pub const SLOT_RELOAD: usize = 5;
pub const SLOT_REPAIR: usize = 6;
pub const SLOT_JUMP: usize = 7;
pub const SLOT_FLAIL: usize = 8;
pub const SLOT_HANDS_DOWN: usize = 9;
pub const SLOT_JUMP_LAND: usize = 10;
pub const SLOT_COUNT: usize = 11;

pub const SET_RIFLE: usize = 0;
pub const SET_BAZOOKA: usize = 1;
pub const SET_TOOL: usize = 2;
pub const SET_GRENADE: usize = 3;
pub const SET_COUNT: usize = 4;

const NONE: usize = usize::MAX;
const BLEND_RATE: f64 = 3.0;
const FLASH_SCALE: f64 = 0.6;
/// Base camera-to-arms transform (`T(0, 0.35, 0.05) * Rz(0.05) * Ry(3.0)`),
/// shifted by the camera attachment in the installed animation bank,
/// or `T(0.01, 0.35, 0) * Ry(3.2)` for droideka arms.
fn camera_offset_matrix(camera_hp: [f64; 3], droideka: bool) -> Matrix4 {
    let mut m = Matrix4::default();
    let mut rot = Matrix4::default();
    if droideka {
        m.make_translation(0.01, 0.35, 0.0);
        rot.make_rotation_y(3.2);
        m.multiply(&rot);
    } else {
        m.make_translation(
            0.0 + camera_hp[0],
            0.35 + camera_hp[1],
            0.05 + camera_hp[2],
        );
        rot.make_rotation_z(0.05);
        m.multiply(&rot);
        rot.make_rotation_y(3.0);
        m.multiply(&rot);
    }
    m
}

// ----------------------------------------------------------------- cold data

struct PreparedPart {
    bone: usize,
    geometry: Geometry,
    material: Material,
}

/// A joint of the bank only: its keys in each clip, and its place where a clip has none.
#[derive(Clone)]
struct Omitted {
    track_offsets: Vec<Option<usize>>,
    place: Vector3,
    turn: Quaternion,
}

#[derive(Clone)]
struct Bone {
    name: String,
    crc: u32,
    track_offsets: Vec<Option<usize>>,
    parent: Option<usize>,
    bind_pos: Vector3,
    fixed_pivot: bool,
    /// The bank's joints the rig leaves out between this bone and its parent, nearest first.
    omitted: Vec<Omitted>,
    /// The bind in the nearest of those joints' frame.
    rest: (Vector3, Quaternion),
    bind_rot: Quaternion,
    bind_scale: Vector3,
}

struct PreparedRig {
    bones: Vec<Bone>,
    root: Option<usize>,
    hand: usize,
    parts: Vec<PreparedPart>,
    offset: Matrix4,
}

#[derive(Clone)]
struct ClipTrack {
    bone_crc: u32,
    offset: usize,
}

#[derive(Clone)]
struct Clip {
    name: String,
    frames: usize,
    fps: f64,
    duration: f64,
    tracks: Vec<ClipTrack>,
}

#[derive(Clone)]
struct Bank {
    clips: Vec<Clip>,
    sets: [[usize; SLOT_COUNT]; SET_COUNT],
    forced_set: Option<usize>,
    camera_offset: [f64; 3],
}

#[derive(Clone, Copy)]
struct ClassBinding {
    registry: usize,
    rig: usize,
    bank: usize,
    aim_tension: f64,
    fov: f64,
}

struct PreparedWeapon {
    channel: usize,
    set: usize,
    thrown: Option<ThrowStyle>,
    repair: bool,
    no_fire_anim: bool,
    offhand: bool,
    reload_time: f64,
    fire_point: Option<[f64; 3]>,
    flash_length: f64,
    flash_color: [f64; 4],
    flash_light: Option<([f64; 3], f64, f64)>,
    parts: Vec<(Geometry, Material)>,
}

/// CPU-only prepared 2005 first-person package ready to cross to the GL thread.
#[derive(Default)]
pub struct Prepared {
    cockpits: Cockpits<Vec<PreparedPart>>,
    anims: Vec<f32>,
    banks: Vec<Bank>,
    rigs: Vec<PreparedRig>,
    classes: Vec<Option<ClassBinding>>,
    weapons: Vec<PreparedWeapon>,
    by_weapon_id: Vec<Vec<(usize, usize)>>,
    /// Camera motion curves decoded from the 2005 `globals` script, ordered as
    /// `[RollLeft, RollRight, StandToProne, CrouchToProne, ProneToStand, CrouchToStand, Land]`.
    pub camera_motions: [MotionKeys; 7],
    has_arsenal: bool,
}

// ------------------------------------------------------------------- parsing

mod cockpits;
use super::seat_cockpit::{self, begin_parts, blended_part, canonical, Cockpits};
mod limits;
use limits::Budget;

fn finite_f64(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("first-person: non-finite {what}"))
}

fn parse_u32_hex(s: &str, what: &str) -> Result<u32, String> {
    u32::from_str_radix(s, 16).map_err(|_| format!("first-person: invalid hex {what} '{s}'"))
}

fn parse_usize_bound(v: &Value, max: usize, what: &str) -> Result<usize, String> {
    let n = v
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0)
        .ok_or_else(|| format!("first-person: missing integer {what}"))?;
    if n > max as f64 {
        return Err(format!("first-person: {what} {n} exceeds limit {max}"));
    }
    Ok(n as usize)
}

fn parse_color4(value: &Value, default: [f64; 4]) -> [f64; 4] {
    let norm = |v: f64| if v > 1.0 { v / 255.0 } else { v };
    if let Some(arr) = value.as_array() {
        let mut out = default;
        for (dst, src) in out.iter_mut().zip(arr) {
            if let Some(n) = src.as_f64().filter(|n| n.is_finite()) {
                *dst = norm(n).clamp(0.0, 1.0);
            }
        }
        return out;
    }
    let Some(s) = value.as_str() else {
        return default;
    };
    let mut vals = s
        .split_whitespace()
        .filter_map(|p| p.parse::<f64>().ok())
        .filter(|n| n.is_finite());
    let r = norm(vals.next().unwrap_or(default[0] * 255.0));
    let g = norm(vals.next().unwrap_or(default[1] * 255.0));
    let b = norm(vals.next().unwrap_or(default[2] * 255.0));
    let a = norm(vals.next().unwrap_or(default[3] * 255.0));
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), a.clamp(0.0, 1.0)]
}

fn odf_flag(value: Option<&Source>) -> bool {
    match value {
        Some(Source::Bool(b)) => *b,
        Some(Source::Number(n)) => n.is_finite() && *n != 0.0,
        Some(Source::String(s)) => {
            let trimmed = s.trim();
            if let Ok(n) = trimmed.parse::<f64>() {
                n.is_finite() && n != 0.0
            } else {
                !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("false")
            }
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThrowStyle {
    /// A thermal detonator with no wind-up stays low in the right hand
    /// in first person. The soldier seen by other players throws overhand.
    QuickGrenade,
    ChargedGrenade,
    Underhand,
    Overhand,
}

impl ThrowStyle {
    fn for_weapon(base: &str, max_pressed: f64, fire_anim: bool) -> Self {
        match base {
            "grenade" if max_pressed > 0. => Self::ChargedGrenade,
            "grenade" => Self::QuickGrenade,
            _ if fire_anim => Self::Overhand,
            _ => Self::Underhand,
        }
    }

    fn high(self, charge: f64) -> bool {
        self == Self::Overhand || (self == Self::ChargedGrenade && charge > 0.4)
    }
}

fn weapon_pose(
    base: &str,
    bank: &str,
    hide_on_fire: Option<f64>,
    max_pressed: f64,
    fire_anim: bool,
) -> (usize, Option<ThrowStyle>) {
    // Honor an explicitly authored grenade bank. Infer it from the throw
    // timer only for weapons that leave the hand.
    if bank == "grenade" || super::lightning::thrown_weapon_kind(Some(base), hide_on_fire).is_some() {
        return (SET_GRENADE, Some(ThrowStyle::for_weapon(base, max_pressed, fire_anim)));
    }
    let set = match bank {
        "bazooka" => SET_BAZOOKA,
        "rifle" => SET_RIFLE,
        _ => SET_TOOL,
    };
    (set, None)
}

fn build_bank_sets(bank_name: &str, clips: &[Clip]) -> ([[usize; SLOT_COUNT]; SET_COUNT], Option<usize>) {
    let find = |name: &str| clips.iter().position(|c| c.name == name);
    let mut sets = [[NONE; SLOT_COUNT]; SET_COUNT];
    if bank_name == "droidekafp" {
        let idle = find("droidekafp_rifle_idle").unwrap_or(NONE);
        let walk = find("droidekafp_rifle_walk").unwrap_or(idle);
        let shoot = find("droidekafp_rifle_shoot").unwrap_or(idle);
        let reload = find("droidekafp_rifle_reload").unwrap_or(idle);
        for set in &mut sets {
            set.fill(idle);
            set[SLOT_IDLE] = idle;
            set[SLOT_RUN] = walk;
            set[SLOT_SHOOT] = shoot;
            set[SLOT_SHOOT2] = shoot;
            set[SLOT_RELOAD] = reload;
        }
        return (sets, Some(0));
    }
    if bank_name == "sbdroidfp" {
        let idle = find("sbdroidfp_rifle_idle").unwrap_or(NONE);
        let run = find("sbdroidfp_rifle_run").unwrap_or(idle);
        let shoot = find("sbdroidfp_rifle_shoot").unwrap_or(idle);
        for set in &mut sets {
            set.fill(idle);
            set[SLOT_IDLE] = idle;
            set[SLOT_RUN] = run;
            set[SLOT_SHOOT] = shoot;
            set[SLOT_SHOOT2] = shoot;
        }
        return (sets, Some(0));
    }

    let fallback = find("humanfp_tool_idle")
        .or_else(|| find("humanfp_rifle_idle"))
        .or_else(|| (!clips.is_empty()).then_some(0))
        .unwrap_or(NONE);
    let handsdown = find("humanfp_handsdown").unwrap_or(fallback);
    let pick = |name: &str| find(name).unwrap_or(fallback);

    // Set 0: rifle
    sets[SET_RIFLE] = [
        pick("humanfp_rifle_idle"),
        pick("humanfp_rifle_run"),
        pick("humanfp_rifle_shoot"),
        pick("humanfp_rifle_shoot"),
        fallback,
        pick("humanfp_rifle_reload"),
        pick("humanfp_tool_repair"),
        pick("humanfp_rifle_jump"),
        pick("humanfp_rifle_flail"),
        handsdown,
        pick("humanfp_rifle_jump_land"),
    ];
    // Set 1: bazooka
    sets[SET_BAZOOKA] = [
        pick("humanfp_bazooka_idle"),
        pick("humanfp_bazooka_run"),
        pick("humanfp_bazooka_shoot"),
        pick("humanfp_bazooka_shoot"),
        fallback,
        pick("humanfp_bazooka_reload"),
        pick("humanfp_tool_repair"),
        pick("humanfp_bazooka_jump"),
        pick("humanfp_bazooka_flail"),
        handsdown,
        pick("humanfp_bazooka_jump_land"),
    ];
    // Set 2: tool / pistol / default
    sets[SET_TOOL] = [
        pick("humanfp_tool_idle"),
        pick("humanfp_tool_run"),
        pick("humanfp_tool_shoot"),
        pick("humanfp_tool_shoot"),
        fallback,
        pick("humanfp_tool_reload"),
        pick("humanfp_tool_repair"),
        pick("humanfp_tool_jump"),
        pick("humanfp_tool_flail"),
        handsdown,
        pick("humanfp_tool_jump_land"),
    ];
    // Set 3: grenade / thrown
    sets[SET_GRENADE] = [
        pick("humanfp_tool_idle"),
        pick("humanfp_tool_run"),
        pick("humanfp_grenade_shoot"),
        pick("humanfp_grenade_shoot2"),
        pick("humanfp_grenade_charge"),
        pick("humanfp_tool_reload"),
        pick("humanfp_tool_repair"),
        pick("humanfp_tool_jump"),
        pick("humanfp_tool_flail"),
        handsdown,
        pick("humanfp_rifle_jump_land"),
    ];
    (sets, None)
}

fn parse_banks(manifest: &Value, anims: &[f32]) -> Result<(Vec<String>, Vec<Bank>), String> {
    let banks_obj = manifest["banks"]
        .as_object()
        .ok_or("first-person: manifest missing banks object")?;
    if banks_obj.len() > MAX_BANKS {
        return Err(format!("first-person: bank count {} exceeds {MAX_BANKS}", banks_obj.len()));
    }
    let mut names = Vec::with_capacity(banks_obj.len());
    let mut banks = Vec::with_capacity(banks_obj.len());
    for (bank_name, bank_val) in banks_obj {
        let clips_obj = bank_val["clips"]
            .as_object()
            .ok_or_else(|| format!("first-person: bank {bank_name} missing clips"))?;
        if clips_obj.is_empty() || clips_obj.len() > MAX_CLIPS_PER_BANK {
            return Err(format!(
                "first-person: bank {bank_name} clip count {} exceeds {MAX_CLIPS_PER_BANK}",
                clips_obj.len()
            ));
        }
        let mut clips = Vec::with_capacity(clips_obj.len());
        for (clip_name, clip_val) in clips_obj {
            let frames = parse_usize_bound(&clip_val["frames"], MAX_FRAMES, "clip frames")?;
            if frames == 0 {
                return Err(format!("first-person: clip {clip_name} has zero frames"));
            }
            let fps = finite_f64(&clip_val["fps"], "clip fps")?;
            if fps != 30.0 {
                return Err(format!("first-person: clip {clip_name} must use 30 frames per second"));
            }
            let base_offset = parse_usize_bound(&clip_val["offset"], anims.len(), "clip offset")?;
            let tracks_arr = clip_val["tracks"]
                .as_array()
                .ok_or_else(|| format!("first-person: clip {clip_name} missing tracks"))?;
            if tracks_arr.len() > MAX_BONES {
                return Err(format!(
                    "first-person: clip {clip_name} tracks {} exceeds {MAX_BONES}",
                    tracks_arr.len()
                ));
            }
            let total_floats = tracks_arr
                .len()
                .checked_mul(frames)
                .and_then(|n| n.checked_mul(7))
                .and_then(|n| n.checked_add(base_offset))
                .ok_or_else(|| format!("first-person: clip {clip_name} extent overflow"))?;
            if total_floats > anims.len() {
                return Err(format!(
                    "first-person: clip {clip_name} extends past anims.bin ({total_floats} > {})",
                    anims.len()
                ));
            }
            let mut tracks = Vec::with_capacity(tracks_arr.len());
            for (ti, tval) in tracks_arr.iter().enumerate() {
                let crc_str = tval["crc"]
                    .as_str()
                    .ok_or_else(|| format!("first-person: clip {clip_name} track missing crc"))?;
                let bone_crc = parse_u32_hex(crc_str, "track bone crc")?;
                let track_offset = base_offset + ti * frames * 7;
                tracks.push(ClipTrack {
                    bone_crc,
                    offset: track_offset,
                });
            }
            clips.push(Clip {
                name: clip_name.to_ascii_lowercase(),
                frames,
                fps,
                duration: frames.saturating_sub(1) as f64 / fps,
                tracks,
            });
        }
        let camera_offset = bank_val["skeleton"]["cameraOffset"]
            .as_array()
            .filter(|a| a.len() == 3)
            .and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?]))
            .filter(|v| v.iter().all(|x| x.is_finite()))
            .ok_or_else(|| format!("first-person: bank {bank_name} has no finite camera bind"))?;
        let (sets, forced_set) = build_bank_sets(&bank_name.to_ascii_lowercase(), &clips);
        names.push(bank_name.to_ascii_lowercase());
        banks.push(Bank {
            clips,
            sets,
            forced_set,
            camera_offset,
        });
    }
    Ok((names, banks))
}

fn attach_skin(geometry: &mut Geometry, joints: &Value, bone_count: usize) -> Result<(), String> {
    use bfe_content_native::geometry::{Attribute, Scalar};
    let joints = joints.as_array().filter(|j| j.len() == geometry.vertices)
        .ok_or("first-person: expected one skin joint per vertex")?;
    let mut indices = Vec::with_capacity(joints.len() * 8);
    let mut weights = Vec::with_capacity(joints.len() * 16);
    for joint in joints {
        let joint = joint
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n < bone_count as f64)
            .ok_or("first-person: skin joint outside rig")? as u16;
        indices.extend([joint, 0, 0, 0].into_iter().flat_map(u16::to_le_bytes));
        weights.extend([1.0, 0.0, 0.0, 0.0].into_iter().flat_map(f32::to_le_bytes));
    }
    for (name, scalar, bytes) in [("skinIndex", Scalar::U16, indices), ("skinWeight", Scalar::Float, weights)] {
        let buffer = geometry.buffers.len();
        geometry.buffers.push(bytes);
        geometry.attributes.push(Attribute { name: name.into(), buffer, size: 4, scalar, normalized: false, stride: 0, offset: 0 });
    }
    Ok(())
}

fn parse_rig(
    rig_doc: &Value,
    verts: &[u8],
    indices: &[u8],
    tex_map: &HashMap<String, usize>,
    camera_offset: [f64; 3],
    bank_name: &str,
) -> Result<PreparedRig, String> {
    let bones_arr = rig_doc["bones"]
        .as_array()
        .ok_or("first-person: rig missing bones")?;
    if bones_arr.is_empty() || bones_arr.len() > MAX_BONES {
        return Err(format!(
            "first-person: rig bone count {} out of bounds (1..={MAX_BONES})",
            bones_arr.len()
        ));
    }
    let mut bones: Vec<Bone> = Vec::with_capacity(bones_arr.len());
    for (idx, bval) in bones_arr.iter().enumerate() {
        let name = bval["name"]
            .as_str()
            .ok_or("first-person: bone missing name")?
            .to_ascii_lowercase();
        let crc = bval["crc"]
            .as_str()
            .map(|s| parse_u32_hex(s, "bone crc"))
            .transpose()?
            .unwrap_or_else(|| bfe_content::zero_hash::crc(&name));
        let parent_raw = bval["parent"]
            .as_f64()
            .filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= -1.0 && *n <= MAX_BONES as f64)
            .map(|n| n as isize)
            .ok_or("first-person: bone missing parent")?;
        if parent_raw < -1 {
            return Err(format!("first-person: invalid negative parent for {name}"));
        }
        let parent = if parent_raw < 0 {
            None
        } else {
            let p = usize::try_from(parent_raw)
                .map_err(|_| "first-person: invalid bone parent")?;
            if p >= idx {
                return Err(format!(
                    "first-person: bone {name} ({idx}) parent {p} is not topologically earlier"
                ));
            }
            Some(p)
        };
        let mat_arr = bval["matrix"]
            .as_array()
            .filter(|a| a.len() == 16)
            .ok_or_else(|| format!("first-person: bone {name} invalid matrix"))?;
        let mut elements = [0.0; 16];
        for (dst, src) in elements.iter_mut().zip(mat_arr) {
            *dst = finite_f64(src, "bone matrix")?;
        }
        let mat = Matrix4 { elements };
        let mut bind_pos = Vector3::default();
        let mut bind_rot = Quaternion::default();
        let mut bind_scale = Vector3::new(1.0, 1.0, 1.0);
        mat.decompose(&mut bind_pos, &mut bind_rot, &mut bind_scale);
        if !bind_rot.length_sq().is_finite() || bind_rot.length_sq() <= 1e-12 {
            bind_rot = Quaternion::default();
        } else {
            bind_rot.normalize();
        }
        // The SBD wrist clips use a longer forearm than the rigid first-person
        // mesh. Rotate its plate around the mesh pivot so the plate and the
        // weapon hardpoint stay attached throughout the animation.
        let fixed_pivot = bank_name == "sbdroidfp"
            && name == "bone_r_wrist"
            && parent.is_some_and(|p| bones[p].name == "bone_r_forearm");
        bones.push(Bone {
            fixed_pivot,
            omitted: Vec::new(),
            rest: Default::default(),
            name,
            crc,
            track_offsets: Vec::new(),
            parent,
            bind_pos,
            bind_rot,
            bind_scale,
        });
    }
    let root = bones
        .iter()
        .position(|b| b.name == "dummyroot")
        .or_else(|| bones.iter().position(|b| b.parent.is_none()));
    let hand = bones
        .iter()
        .position(|b| b.name == "hp_weapons")
        .unwrap_or(0);

    let parts = parse_parts(rig_doc, verts, indices, tex_map, &bones)?;
    Ok(PreparedRig {
        bones,
        root,
        hand,
        parts,
        offset: camera_offset_matrix(camera_offset, bank_name == "droidekafp"),
    })
}

fn parse_parts(
    rig_doc: &Value,
    verts: &[u8],
    indices: &[u8],
    tex_map: &HashMap<String, usize>,
    bones: &[Bone],
) -> Result<Vec<PreparedPart>, String> {
    let parts_arr = rig_doc["parts"]
        .as_array()
        .ok_or("first-person: rig missing parts")?;
    if parts_arr.len() > MAX_PARTS_PER_RIG {
        return Err(format!(
            "first-person: rig part count {} exceeds {MAX_PARTS_PER_RIG}",
            parts_arr.len()
        ));
    }
    let mut parts = Vec::with_capacity(parts_arr.len());
    for (part, pval) in parts_arr.iter().enumerate() {
        let vc = parse_usize_bound(&pval["vertexCount"], MAX_VERTICES_PER_PART, "part vertexCount")?;
        let ic = parse_usize_bound(&pval["indexCount"], MAX_INDICES_PER_PART, "part indexCount")?;
        if vc == 0 || ic == 0 {
            continue;
        }
        let mut geometry = Geometry::model(pval, verts, indices).map_err(|e| {
            let model = asset_label(rig_doc["model"].as_str().unwrap_or_default());
            format!("first-person rig {model} part {part}: {e}")
        })?;
        if geometry.buffers[0].chunks_exact(4).any(|b| !f32::from_le_bytes(b.try_into().unwrap()).is_finite()) {
            return Err("first-person: non-finite rig vertex".into());
        }
        if let Some(joints) = pval.get("joints") {
            attach_skin(&mut geometry, joints, bones.len())?;
        }
        let bone_name = pval["bone"].as_str().unwrap_or("");
        let bone = if bones.is_empty() && pval["bone"].is_null() {
            0 // Rigid cockpit, already in the view model's bind frame.
        } else {
            bones.iter()
                .position(|b| b.name.eq_ignore_ascii_case(bone_name))
                .ok_or_else(|| format!("first-person: unknown part attachment {bone_name}"))?
        };
        let diffuse = pval["texture"]
            .as_str()
            .filter(|s| !s.is_empty())
            .and_then(|s| tex_map.get(&s.to_ascii_lowercase()).copied());
        let detail = pval["material"]["detail"]
            .as_str()
            .filter(|s| !s.is_empty())
            .and_then(|s| tex_map.get(&s.to_ascii_lowercase()).copied());
        let bump = pval["bump"]
            .as_str()
            .filter(|s| !s.is_empty())
            .and_then(|s| tex_map.get(&s.to_ascii_lowercase()).copied());
        let flags = pval["material"]["flags"]
            .as_f64()
            .or_else(|| pval["flags"].as_f64())
            .unwrap_or(1.0) as u32;
        let material = material_swbf2(pval.clone(), MaterialKind::Dynamic, flags, diffuse, bump).with_detail(detail);
        parts.push(PreparedPart {
            bone,
            geometry,
            material,
        });
    }
    Ok(parts)
}

fn class_property<'a>(record: &'a Source, key: &str) -> Option<&'a str> {
    record
        .get(key)
        .and_then(Source::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            record
                .get("properties")
                .and_then(Source::as_array)?
                .iter()
                .rev()
                .find(|row| {
                    row.as_array()
                        .and_then(|v| v.first())
                        .and_then(Source::as_str)
                        .is_some_and(|k| k.eq_ignore_ascii_case(key))
                })?
                .as_array()?
                .get(1)?
                .as_str()
                .filter(|s| !s.is_empty())
        })
}

/// A missing arm rig is allowed for explicitly third-person classes and
/// non-soldiers. Vehicle seat views have their own bindings.
fn seen_from_behind_unless_bound(
    found: Result<Option<ClassBinding>, String>,
    key: &str,
    soldier: bool,
    third_person_only: &Value,
) -> Result<Option<ClassBinding>, String> {
    match found {
        Err(_) if !soldier || third_person_only.get(key).is_some() => Ok(None),
        other => other,
    }
}

/// A look may select another loaded pair of arms. Compare the whole archive and
/// model so a namesake from a different package cannot win. The class retains
/// its own camera and timing, and a missing or incompatible rig keeps its arms.
fn arm_look(
    source: &str,
    bank: usize,
    rigs: &serde_json::Map<String, Value>,
    loaded: &[(String, usize)],
) -> Option<usize> {
    let source = source.trim().replace('\\', "/");
    let (archive, model) = source.rsplit_once(';')?;
    if archive.is_empty() || model.is_empty() { return None; }
    // A shared model may have a separate rig ID for each bank.
    loaded.iter().position(|(id, rig_bank)| {
        let Some(rig) = rigs.get(id) else { return false };
        rig["kind"].as_str() != Some("cockpit")
            && *rig_bank == bank
            && rig["source"].as_str().is_some_and(|s| s.replace('\\', "/").eq_ignore_ascii_case(&source))
    })
}

/// A loaded rig by its exact ID, else by one that differs only in case, with
/// the bank its bones were bound to: its keys can be read in no other.
fn loaded_rig(rigs: &[(String, usize)], id: &str) -> Option<(usize, usize)> {
    let at = rigs.iter().position(|(name, _)| name == id)
        .or_else(|| rigs.iter().position(|(name, _)| name.eq_ignore_ascii_case(id)))?;
    Some((at, rigs[at].1))
}

fn resolve_class_binding(
    key: &str,
    registry: usize,
    record: &Source,
    classes_obj: &serde_json::Map<String, Value>,
    rigs: &[(String, usize)],
) -> Result<Option<ClassBinding>, String> {
    if let Some(centry) = classes_obj.get(key) {
        let Some((rig, bank)) = loaded_rig(rigs, centry["rig"].as_str().unwrap_or("")) else {
            return Ok(None);
        };
        let aim_tension = centry["aimTension"]
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .unwrap_or(0.0);
        return Ok(Some(ClassBinding {
            registry,
            rig,
            bank,
            aim_tension,
            fov: finite_f64(&centry["fov"], "class first-person field of view")?.to_radians(),
        }));
    }
    let Some(fp_prop) = class_property(record, "firstperson") else {
        return Ok(None);
    };
    let rig_key = fp_prop
        .rsplit(';')
        .next()
        .unwrap_or("")
        .trim();
    let Some((rig, bank)) = loaded_rig(rigs, rig_key) else {
        return Err(format!("first-person: missing class binding {key}"));
    };
    let fov = class_property(record, "firstpersonfov")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 1.0 && *v < 179.0)
        .unwrap_or(70.0);
    let aim_tension = class_property(record, "aimtension")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);
    Ok(Some(ClassBinding {
        registry,
        rig,
        bank,
        aim_tension,
        fov: fov.to_radians(),
    }))
}

fn texture_in_side(side: &SideFiles, name: &str) -> Option<String> {
    let path = side
        .units_file
        .get("textures")
        .and_then(Source::as_object)
        .and_then(|o| {
            o.get(name).or_else(|| {
                o.entries()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|p| p.1)
            })
        })
        .and_then(Source::as_str)?;
    Some(format!("{}/{}", side.dir.trim_start_matches('/'), path))
}

fn resolve_weapon_texture(
    side: &SideFiles,
    all_sides: &[SideFiles],
    texture_paths: &std::collections::BTreeMap<String, String>,
    primary: &str,
    fallback: &str,
    library: &mut bfe_content_native::textures::Library,
) -> Result<Option<usize>, String> {
    let name = if !primary.is_empty() { primary } else { fallback };
    if name.is_empty() {
        return Ok(None);
    }
    let path = texture_in_side(side, name)
        .or_else(|| all_sides.iter().find_map(|other| texture_in_side(other, name)))
        .or_else(|| texture_paths.get(&name.to_ascii_lowercase()).cloned());
    path.map(|p| library.load(&p)).transpose()
}

fn model_records<'a>(side: &'a SideFiles, name: &str) -> Option<&'a [Source]> {
    let models = side.weapons.get("models")?.as_object()?;
    models.get(name).or_else(|| {
        models.entries().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|p| p.1)
    })?.as_array()
}

/// The battle moves the played side to the front. Recover the authored
/// order once for dedicated first-person models shared across packages.
fn weapon_sides<'a>(sides: &'a [SideFiles], mission: Option<&Source>) -> Vec<&'a SideFiles> {
    let mut ordered: Vec<_> = sides.iter().collect();
    if let Some(names) = mission.and_then(|m| m.get("sides")).and_then(Source::as_array) {
        ordered.sort_by_key(|side| names.iter().position(|n| {
            n.as_str().is_some_and(|name| name.eq_ignore_ascii_case(&side.name))
        }).unwrap_or(names.len()));
    }
    ordered
}

/// The first package to supply a dedicated model owns its geometry and
/// muzzle. A model shared with third person stays with the soldier's side.
fn weapon_owner<'a>(holder: &'a SideFiles, ordered: &[&'a SideFiles], hires: &str, geom: &str) -> &'a SideFiles {
    if hires.is_empty() || hires.eq_ignore_ascii_case(geom) { return holder; }
    ordered.iter().copied().find(|side| model_records(side, hires).is_some()).unwrap_or(holder)
}

fn find_model_records<'a>(
    side: &'a SideFiles,
    all_sides: &'a [SideFiles],
    model_name: &str,
) -> Option<(&'a SideFiles, &'a [Source])> {
    std::iter::once(side).chain(all_sides).find_map(|s| model_records(s, model_name).map(|records| (s, records)))
}

fn load_weapon_parts(
    side: &SideFiles,
    all_sides: &[SideFiles],
    texture_paths: &std::collections::BTreeMap<String, String>,
    model_name: &str,
    library: &mut bfe_content_native::textures::Library,
    budget: &mut Budget,
) -> Result<Vec<(Geometry, Material)>, String> {
    if model_name.is_empty() {
        return Ok(Vec::new());
    }
    let Some((owner_side, records)) = find_model_records(side, all_sides, model_name) else {
        return Ok(Vec::new());
    };
    if records.len() > MAX_PARTS_PER_RIG {
        return Err(format!("first-person: too many parts in weapon {model_name}"));
    }
    let mut out = Vec::with_capacity(records.len());
    for (part, source) in records.iter().enumerate() {
        let mut rec = authored_json(source);
        for key in ["vertexOffset", "vertexCount", "indexOffset", "indexCount"] {
            let n = rec[key]
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= u32::MAX as f64)
                .ok_or_else(|| format!("first-person weapon {model_name}: invalid {key}"))?;
            rec[key] = Value::from(n as u32);
        }
        let vc = parse_usize_bound(&rec["vertexCount"], MAX_VERTICES_PER_PART, "weapon vertexCount")?;
        let ic = parse_usize_bound(&rec["indexCount"], MAX_INDICES_PER_PART, "weapon indexCount")?;
        if vc == 0 || ic == 0 {
            continue;
        }
        budget.spend(vc * 32 + ic * 4)?;
        let geometry = Geometry::model(&rec, &owner_side.weapon_buf, &owner_side.weapon_index_buf)
            .map_err(|e| format!("first-person weapon {} part {part}: {e}", asset_label(model_name)))?;
        let missing = rec["material"]["missingTexture"].as_str().unwrap_or("");
        let diffuse = resolve_weapon_texture(
            owner_side,
            all_sides,
            texture_paths,
            rec["texture"].as_str().unwrap_or(""),
            missing,
            library,
        )?;
        let detail = resolve_weapon_texture(
            owner_side,
            all_sides,
            texture_paths,
            rec["material"]["detail"].as_str().unwrap_or(""),
            "",
            library,
        )?;
        let bump = resolve_weapon_texture(
            owner_side,
            all_sides,
            texture_paths,
            rec["bump"].as_str().unwrap_or(""),
            "",
            library,
        )?;
        let flags = rec["material"]["flags"]
            .as_f64()
            .or_else(|| rec["flags"].as_f64())
            .unwrap_or(1.0) as u32;
        let material = material_swbf2(rec, MaterialKind::Dynamic, flags, diffuse, bump).with_detail(detail)
            .with_reflection(library, &|name| texture_in_side(owner_side, name));
        out.push((geometry, material));
    }
    Ok(out)
}

fn muzzle_point(muzzle: Option<&bfe_content::derived::Muzzle>) -> Option<[f64; 3]> {
    match muzzle {
        Some(bfe_content::derived::Muzzle::Found(point)) => {
            point.iter().all(|x| x.is_finite()).then_some(*point)
        }
        Some(bfe_content::derived::Muzzle::Authored(Some(bfe_content::Value::Array(list))))
            if list.len() >= 3 =>
        {
            let v = std::array::from_fn(|i| list[i].as_f64().unwrap_or(f64::NAN));
            v.iter().all(|x| x.is_finite()).then_some(v)
        }
        _ => None,
    }
}

fn weapon_fire_point(
    side: &SideFiles,
    all_sides: &[SideFiles],
    hires: &str,
    geom: &str,
) -> Option<[f64; 3]> {
    let lookup_in = |s: &SideFiles, name: &str| -> Option<[f64; 3]> {
        if name.is_empty() {
            return None;
        }
        let fps = s.weapons.get("firePoints")?.as_object()?;
        let arr = fps
            .get(name)
            .or_else(|| {
                fps.entries()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|p| p.1)
            })?
            .as_array()?;
        if arr.len() < 3 {
            return None;
        }
        let v = [arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?];
        v.iter().all(|x| x.is_finite()).then_some(v)
    };
    let lookup = |name: &str| {
        lookup_in(side, name).or_else(|| all_sides.iter().find_map(|other| lookup_in(other, name)))
    };
    lookup(hires).or_else(|| lookup(geom))
}

fn is_jedi_or_forced_third(record: &Source) -> bool {
    if record
        .get("parents")
        .and_then(Source::as_array)
        .is_some_and(|parents| {
            parents
                .iter()
                .any(|p| p.as_str().is_some_and(|s| s.eq_ignore_ascii_case("com_jedi_default")))
        })
    {
        return true;
    }
    let mut force_mode = record.get("ForceMode").or_else(|| record.get("9d1f5707"));
    if let Some(props) = record.get("properties").and_then(Source::as_array) {
        for row in props {
            if let Some([k, v]) = row.as_array() {
                if k.as_str().is_some_and(|s| {
                    s.eq_ignore_ascii_case("ForceMode") || s.eq_ignore_ascii_case("9d1f5707")
                }) {
                    force_mode = Some(v);
                }
            }
        }
    }
    force_mode.and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())) == Some(1.)
}

fn parse_camera_motions(manifest: &Value) -> Result<[MotionKeys; 7], String> {
    let names = ["RollLeft", "RollRight", "StandToProne", "CrouchToProne", "ProneToStand", "CrouchToStand", "Land"];
    let mut motions: [MotionKeys; 7] = Default::default();
    for (motion, name) in motions.iter_mut().zip(names) {
        let entry = &manifest["cameraMotions"][name];
        let count = entry["Time"].as_array().map_or(0, Vec::len);
        if !(1..=64).contains(&count) || ["Vec", "Slope", "Ore", "RSlope"].iter()
            .any(|k| entry[*k].as_array().is_none_or(|v| v.len() != count)) {
            return Err(format!("first-person: invalid camera segments in {name}"));
        }
        *motion = serde_json::from_value(entry.clone()).map_err(|e| format!("first-person camera {name}: {e}"))?;
        if motion.time.iter().any(|t| !(0.0 < *t && *t <= 60.0)) {
            return Err(format!("first-person: invalid camera duration in {name}"));
        }
    }
    Ok(motions)
}

impl Prepared {
    /// Cold-admit the prepared 2005 first-person package and weapon high-res models.
    pub fn new(content: &mut BattleContent) -> Result<Self, String> {
        let mut budget = Budget::new();
        let manifest_bytes = budget.read(&content.textures, "manifest.json", 8 << 20)?;
        let manifest: Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("first-person manifest parse error: {e}"))?;
        if manifest["version"].as_f64() != Some(2.0) || manifest["family"].as_str() != Some("swbf2") {
            return Err(format!(
                "first-person manifest version {:?} unsupported (expected 2)",
                manifest["version"]
            ));
        }
        let anims_name = manifest["animsData"].as_str().ok_or("missing first-person samples")?;
        let anims_raw = budget.read(&content.textures, anims_name, 32 << 20)?;
        let anims = bfe_content_native::geometry::floats(&anims_raw)?;
        if anims.iter().any(|x| !x.is_finite()) {
            return Err("first-person: non-finite sample in anims.bin".into());
        }
        let farthest = farthest(&anims);
        let (bank_names, banks) = parse_banks(&manifest, &anims)?;
        if ["humanfp", "droidekafp", "sbdroidfp"].iter().any(|n| !bank_names.iter().any(|bank| bank == n)) {
            return Err("first-person: missing required animation bank".into());
        }
        let camera_motions = parse_camera_motions(&manifest)?;

        if let Source::Object(common) = &mut content.content.battle.common {
            let curves = bfe_content::json::parse(&manifest["cameraMotions"].to_string())
                .map_err(|error| format!("first-person camera curves: {error}"))?;
            std::rc::Rc::make_mut(common).set("cameraMotions".into(), curves);
        }

        // Only the selected seats need their namespaced cockpit textures.
        let requested = cockpits::requests(&content.content.battle);
        let mut cockpits = Cockpits::default();
        // All active cockpits together share one bounded allowance. Keep
        // infantry geometry and textures within their existing budget.
        let mut cockpit_budget = Budget::new();
        let mut tex_map = HashMap::new();
        if let Some(textures_obj) = manifest["textures"].as_object() {
            for (name, rel) in textures_obj {
                if name.strip_prefix("cockpit-").and_then(|s| s.split_once('-'))
                    .is_some_and(|(id, _)| id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    continue;
                }
                let rel = rel
                    .as_str()
                    .ok_or_else(|| format!("first-person: invalid texture path for {name}"))?;
                if rel.starts_with("reflections/") { continue; }
                budget.texture(&content.textures, rel)?;
                let id = content.textures.load(&format!("firstperson/{rel}"))?;
                tex_map.insert(name.to_ascii_lowercase(), id);
            }
        }

        // Arm rigs are shared. Cockpits are needed only for this battle's seats.
        let rigs_obj = manifest["rigs"]
            .as_object()
            .ok_or("first-person: manifest missing rigs object")?;
        let cockpit_count = rigs_obj.values().filter(|r| r["kind"].as_str() == Some("cockpit")).count();
        if cockpit_count > MAX_RIGS || rigs_obj.len() - cockpit_count > MAX_RIGS {
            return Err(format!("first-person: more than {MAX_RIGS} arm rigs or cockpits"));
        }
        let mut rig_banks: Vec<(String, usize)> = Vec::with_capacity(rigs_obj.len());
        let mut rigs = Vec::with_capacity(rigs_obj.len());
        for (rig_id, rentry) in rigs_obj {
            let seats = if rentry["kind"].as_str() == Some("cockpit") {
                let source = rentry["source"].as_str().ok_or("first-person: cockpit missing source")?;
                let Some(seats) = requested.get(&canonical(source)) else { continue };
                Some(seats)
            } else {
                None
            };
            let budget = if seats.is_some() { &mut cockpit_budget } else { &mut budget };
            let rel_json = rentry["file"]
                .as_str()
                .ok_or_else(|| format!("first-person: rig {rig_id} missing file"))?;
            let stem = rel_json
                .strip_suffix(".json")
                .ok_or_else(|| format!("first-person: rig {rig_id} file must end in .json"))?;
            let rig_bytes = budget.read(&content.textures, rel_json, 4 << 20)?;
            let rig_doc: Value = serde_json::from_slice(&rig_bytes)
                .map_err(|e| format!("first-person rig {rig_id}: {e}"))?;
            let vert_bytes = budget.read(&content.textures, &format!("{stem}.bin"), 16 << 20)?;
            let idx_bytes = budget.read(&content.textures, &format!("{stem}_index.bin"), 8 << 20)?;
            budget.rig(&rig_doc)?;
            if let Some(seats) = seats {
                let keys = rentry["textures"].as_object()
                    .filter(|keys| keys.len() <= MAX_PARTS_PER_RIG * 3)
                    .ok_or("first-person: invalid cockpit textures")?;
                let mut textures = HashMap::new();
                for (name, key) in keys {
                    let rel = key.as_str().and_then(|k| manifest["textures"].get(k))
                        .and_then(Value::as_str).ok_or("first-person: missing cockpit texture")?;
                    let id = budget.cockpit_texture(&mut content.textures, rel)?;
                    textures.insert(name.to_ascii_lowercase(), id);
                }
                let mut parts = parse_parts(&rig_doc, &vert_bytes, &idx_bytes, &textures, &[])?;
                budget.bind_reflections(&mut content.textures, &manifest, &mut parts)?;
                if !parts.is_empty() {
                    let points: Vec<_> = parts.iter().flat_map(|part| seat_cockpit::points(&part.geometry)).collect();
                    cockpits.bind(seats, &points, parts);
                }
                continue;
            }
            let bank_name = rentry["bank"].as_str().ok_or("first-person: rig missing bank")?.to_ascii_lowercase();
            let bank_index = bank_names
                .iter()
                .position(|n| *n == bank_name)
                .ok_or_else(|| format!("first-person: rig {rig_id} references unknown bank {bank_name}"))?;
            let mut rig = parse_rig(
                &rig_doc,
                &vert_bytes,
                &idx_bytes,
                &tex_map,
                banks[bank_index].camera_offset,
                &bank_name,
            )?;
            budget.bind_reflections(&mut content.textures, &manifest, &mut rig.parts)?;
            bind_tracks(&mut rig.bones, &banks[bank_index].clips);
            let joints = manifest["banks"].as_object().and_then(|all| all.values().nth(bank_index))
                .and_then(|bank| bank["skeleton"]["joints"].as_array());
            bind_omitted(&mut rig.bones, joints.map_or(&[], Vec::as_slice), &banks[bank_index].clips, farthest);
            rig_banks.push((rig_id.clone(), bank_index));
            rigs.push(rig);
        }

        // Bind battle classes to prepared rigs and banks (excluding Jedi / ForceMode=1).
        let defs = content.defs()?;
        let classes_obj = manifest["classes"].as_object().ok_or("first-person: missing class table")?;
        if classes_obj.len() > 1024 || defs.classes.len() > 2048 || defs.weapons.len() > 4096 {
            return Err("first-person: class or weapon count exceeds limit".into());
        }
        for (name, row) in classes_obj {
            let fov = finite_f64(&row["fov"], "class field of view")?;
            if row["rig"].as_str().and_then(|id| rigs_obj.get(id)).and_then(|rig| rig["bank"].as_str()) != row["bank"].as_str()
                || !(1. < fov && fov < 179.) || finite_f64(&row["aimTension"], "class aim tension")? < 0.
                || !row["rig"].as_str().is_some_and(|v| rig_banks.iter().any(|(n, _)| n == v))
                || !row["bank"].as_str().is_some_and(|v| bank_names.iter().any(|n| n == v)) {
                return Err(format!("first-person: invalid class binding {name}"));
            }
        }
        let mut classes = vec![None; defs.registry.classes.len() + 1];
        for class in &defs.classes {
            let Some(reg_id) = class.registry_id else {
                continue;
            };
            if is_jedi_or_forced_third(&class.record) {
                continue;
            }
            let side = defs.names.text(class.side).to_ascii_lowercase();
            let cname = defs.names.text(class.name).to_ascii_lowercase();
            let key = format!("{side}/{cname}");
            let found = resolve_class_binding(
                &key,
                reg_id as usize,
                &class.record,
                classes_obj,
                &rig_banks,
            );
            let soldier = matches!(class.record.get("base").and_then(Source::as_str), Some("soldier" | "walkerdroid"));
            if let Some(mut binding) = seen_from_behind_unless_bound(found, &key, soldier, &manifest["thirdPersonOnly"])? {
                if let Some(source) = content.looks.class(&side, &cname)
                    .and_then(|look| look.def.get("FirstPerson")).and_then(Source::as_str)
                {
                    if let Some(rig) = arm_look(source, binding.bank, rigs_obj, &rig_banks) {
                        binding.rig = rig;
                    }
                }
                classes[reg_id as usize] = Some(binding);
            }
        }

        // Load high-res weapon parts and metadata for every weapon in the battle.
        let battle = &content.content.battle;
        let ordered = weapon_sides(&battle.sides, battle.mission());
        let mut weapons = Vec::with_capacity(defs.weapons.len());
        let mut by_weapon_id = vec![Vec::new(); classes.len()];
        for (idx, weapon) in defs.weapons.iter().enumerate() {
            let holder = &defs.classes[weapon.owner];
            let side_name = defs.names.text(holder.side);
            let side = content
                .content
                .battle
                .sides
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(side_name));
            let def = authored_json(&weapon.record);
            let base = def["base"].as_str().unwrap_or("").to_ascii_lowercase();
            let bank = def["AnimationBank"]
                .as_str()
                .unwrap_or("rifle")
                .to_ascii_lowercase();
            let offhand = odf_flag(weapon.record.get("OffhandWeapon"));
            let repair = base == "repair";
            let channel = bfe_content::odf::num(weapon.record.get("channel"), 0.0).max(0.0) as usize;
            let no_fire_anim = odf_flag(weapon.record.get("NoFirstPersonFireAnim"));
            let prop_last = |key: &str| -> Option<&str> {
                def[key].as_str().filter(|s| !s.is_empty()).or_else(|| {
                    def["properties"]
                        .as_array()?
                        .iter()
                        .rev()
                        .find(|p| p[0].as_str().is_some_and(|k| k.eq_ignore_ascii_case(key)))?
                        .get(1)?
                        .as_str()
                        .filter(|s| !s.is_empty())
                })
            };
            let hires = prop_last("HighResGeometry").unwrap_or("");
            let geom = prop_last("GeometryName").unwrap_or("");
            let chosen_model = if !hires.is_empty() { hires } else { geom };
            let all_sides = &content.content.battle.sides;
            let texture_paths = &content.texture_paths;
            let owner = side.map(|s| weapon_owner(s, &ordered, hires, geom));
            let mut parts = if let Some(s) = owner {
                load_weapon_parts(s, all_sides, texture_paths, chosen_model, &mut content.textures, &mut budget)?
            } else {
                Vec::new()
            };
            if parts.is_empty() && !hires.is_empty() && !geom.is_empty() && !hires.eq_ignore_ascii_case(geom) {
                if let Some(s) = side {
                    parts = load_weapon_parts(s, all_sides, texture_paths, geom, &mut content.textures, &mut budget)?;
                }
            }
            let fire_point = owner
                .and_then(|s| weapon_fire_point(s, all_sides, hires, geom))
                .or_else(|| muzzle_point(weapon.muzzle.as_ref()));
            let flash_length = def["FlashLength"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| def["FlashLength"].as_f64())
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.025);
            let flash_color = parse_color4(&def["FlashColor"], [1.0, 0.9, 0.7, 1.0]);
            let flash_light = {
                let radius = def["FlashLightRadius"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| def["FlashLightRadius"].as_f64())
                    .filter(|v| v.is_finite() && *v > 0.0);
                let duration = def["FlashLightDuration"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| def["FlashLightDuration"].as_f64())
                    .filter(|v| v.is_finite() && *v > 0.0);
                match (radius, duration) {
                    (Some(rad), Some(dur)) => {
                        let c = parse_color4(&def["FlashLightColor"], [1.0, 0.9, 0.7, 1.0]);
                        Some(([c[0], c[1], c[2]], rad, dur))
                    }
                    _ => None,
                }
            };
            let max_pressed = prop_last("MaxPressedTime")
                .and_then(|s| s.trim().parse::<f64>().ok())
                .or_else(|| def["MaxPressedTime"].as_f64())
                .filter(|v| v.is_finite()).unwrap_or(0.);
            let fire_anim = odf_flag(weapon.record.get("FireAnim"))
                || prop_last("FireAnim")
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .is_some_and(|v| v.is_finite() && v != 0.0);
            let reload_time = prop_last("ReloadTime")
                .and_then(|s| s.trim().parse::<f64>().ok())
                .or_else(|| def["ReloadTime"].as_f64())
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0);
            let registry_id = weapon.registry_id.map_or(0, usize::from);
            let hide_on_fire = weapon.record.get("HideOnFire").and_then(Source::as_f64);
            let (set, thrown) = weapon_pose(&base, &bank, hide_on_fire, max_pressed, fire_anim);
            weapons.push(PreparedWeapon {
                channel,
                set,
                thrown,
                repair,
                no_fire_anim,
                offhand,
                reload_time,
                fire_point,
                flash_length,
                flash_color,
                flash_light,
                parts,
            });
            if let Some(class) = holder.registry_id.filter(|_| registry_id != 0) {
                by_weapon_id[class as usize].push((registry_id, idx));
            }
        }

        eprintln!(
            "swbf2 first-person admitted: rigs={} banks={} classes={} weapons={} motions={}",
            rigs.len(),
            banks.len(),
            classes.iter().flatten().count(),
            weapons.len(),
            camera_motions.len(),
        );

        Ok(Self {
            cockpits,
            anims,
            banks,
            rigs,
            classes,
            weapons,
            by_weapon_id,
            camera_motions,
            has_arsenal: true,
        })
    }

    /// Upload rig and weapon meshes to the GPU and allocate fixed runtime pose storage.
    pub async fn admit(
        self,
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
    ) -> Result<Views, String> {
        let mut budget = crate::loading_work::Budget::new();
        let mut rigs = Vec::with_capacity(self.rigs.len());
        for rig in self.rigs {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let mut parts = Vec::with_capacity(rig.parts.len());
            let mut ends = Vec::new();
            for part in rig.parts {
                if let Some((cuff, mesh)) = rig.bones.get(part.bone).and_then(|bone| Cuff::admit(&part.geometry, &bone.name)) {
                    let (row, blended) = register_view_part(bridge, textures, mesh, part.material.clone(), Cuff::JOINTS)?;
                    ends.push(ArmEnd::new(cuff, part.bone, row, blended));
                }
                let (row, blended) = register_view_part(bridge, textures, part.geometry, part.material, rig.bones.len())?;
                if let Some(bone) = rig.bones.get(part.bone) {
                    bridge.actors.admit_arm(&bone.name, &row);
                }
                parts.push(GpuPart {
                    bone: part.bone,
                    row,
                    blended,
                });
            }
            let closes = sleeve::closes(parts.iter().filter_map(|part| {
                Some((rig.bones.get(part.bone)?.name.as_str(), ends.iter().any(|end| end.at == part.bone)))
            }));
            rigs.push(RigGpu {
                ends,
                closes,
                bones: rig.bones,
                root: rig.root,
                hand: rig.hand,
                parts,
                offset: rig.offset,
            });
        }

        let mut weapons = Vec::with_capacity(self.weapons.len());
        for w in self.weapons {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let mut parts = Vec::with_capacity(w.parts.len());
            for (geom, mat) in w.parts {
                let (row, blended) = register_view_part(bridge, textures, geom, mat, 0)?;
                parts.push((row, blended));
            }
            weapons.push(WeaponGpu {
                channel: w.channel,
                set: w.set,
                thrown: w.thrown,
                repair: w.repair,
                no_fire_anim: w.no_fire_anim,
                offhand: w.offhand,
                reload_time: w.reload_time,
                fire_point: w.fire_point,
                flash_length: w.flash_length,
                flash_color: w.flash_color,
                flash_light: w.flash_light,
                parts,
            });
        }

        let arsenal = if self.has_arsenal {
            let defs = content.defs()?;
            let mut pred = bfe_sim::client::ClientPrediction::default();
            pred.configure_actor(&[0.0]).map_err(str::to_string)?;
            Some(Arsenal::new(&defs, &mut pred)?)
        } else {
            None
        };

        Ok(Views {
            cockpits: cockpits::admit(self.cockpits, bridge, textures).await?,
            anims: self.anims,
            banks: self.banks,
            rigs,
            classes: self.classes,
            weapons,
            by_weapon_id: self.by_weapon_id,
            arsenal,
            controller: Controller::new(),
            enabled: false,
            look: [1.0, 0.0, 0.0, 1.0],
            active_class: None,
            drawn_weapon: NONE,
            hand_world: None,
            flash_weapon: None,
            flash_left: 0.0,
            flash_lit: false,
            epoch: f64::NAN,
            last_event: None,
            flash_tick: -1.0,
            local_pos: [Vector3::default(); MAX_BONES],
            local_rot: [Quaternion::default(); MAX_BONES],
            model_mat: [Matrix4::default(); MAX_BONES],
            world_mat: [Matrix4::default(); MAX_BONES],
            root_world: Matrix4::default(),
            poses: Poses::new(), rendered: false, last_flash: None,
            predicted: false,
            predicted_throw: None,
            stealth_serial: 0,
            last_world_tick: None,
            motion_time: std::array::from_fn(|i| self.camera_motions[i].time.iter().sum()),
            cloak_fade: 0.0,
            fade_blends: std::cell::RefCell::new(crate::characters::near::Blends::default()),
        })
    }
}

type Row = [f64; draw::REC_STRIDE];

fn resolve_view_program_key(material: &Material, skinned: bool) -> Result<(String, bool), String> {
    let has_bump = material.bump.is_some();
    if let Ok(key) = crate::static_scene::actor_key_extended(material, 0, skinned, has_bump, false) {
        return Ok((key, has_bump));
    }
    if has_bump {
        if let Ok(key) = crate::static_scene::actor_key_extended(material, 0, skinned, false, false) {
            return Ok((key, false));
        }
    }
    // Blended, alpha-tested, and scrolled actor programs do not always carry
    // bump or specular permutations in the shader catalog; fall back to the
    // matching extended program while preserving alpha/blend/lit state.
    let mut simplified = Material {
        kind: material.kind,
        blend: material.blend,
        cutout: material.cutout,
        double_sided: material.double_sided,
        flags: material.flags & !0x20,
        far: material.far,
        texture: material.texture,
        bump: None,
        detail: None,
        extended: material.extended.clone(),
        record: material.record.clone(),
    };
    if let Ok(key) = crate::static_scene::actor_key_extended(&simplified, 0, skinned, has_bump, false) {
        return Ok((key, has_bump));
    }
    if has_bump {
        if let Ok(key) = crate::static_scene::actor_key_extended(&simplified, 0, skinned, false, false) {
            return Ok((key, false));
        }
    }
    if let Some(obj) = simplified.record.as_object_mut() {
        obj.remove("scroll");
        if let Some(m) = obj.get_mut("material").and_then(|v| v.as_object_mut()) {
            m.remove("scroll");
        }
    }
    let key = crate::static_scene::actor_key_extended(&simplified, 0, skinned, false, false)?;
    Ok((key, false))
}

fn register_view_part(
    bridge: &mut Bridge,
    textures: &[u32],
    geometry: Geometry,
    material: Material,
    bones: usize,
) -> Result<(Row, bool), String> {
    let skinned = bones != 0 && geometry.attributes.iter().any(|a| a.name == "skinIndex");
    let (key, use_bump) = resolve_view_program_key(&material, skinned)?;
    let program = bridge.add_owned_program(&key)?;
    let geo_id = geometry.register(&mut bridge.r, &key)?;
    bridge.actors.admit(geo_id, &geometry, (&material).into());
    let mut row = [0.0; draw::REC_STRIDE];
    let blended = material.blend != Blend::Opaque;
    row[draw::REC_KIND] = match (skinned, blended) {
        (true, true) => draw::KIND_BLENDED, (true, false) => 1.0,
        (false, true) => draw::KIND_BLENDED_RIGID, (false, false) => 2.0,
    };
    if skinned { row[draw::REC_BONES] = bones as f64; }
    row[draw::REC_PROGRAM] = program as f64;
    row[draw::REC_GEOMETRY] = geo_id as f64;
    row[draw::REC_TEXTURES..draw::REC_TEXTURES + 4].fill(-1.0);
    row[draw::REC_TEXTURES] = material.texture.map_or(-1.0, |id| textures[id] as f64);
    row[draw::REC_GROUPS] = 1.0;
    row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&Matrix4::default().elements);
    row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16]
        .copy_from_slice(&Matrix4::default().elements);
    row[draw::REC_SPHERE + 3] = 4.0;
    row[draw::REC_LOOK] = 1.0;
    row[draw::REC_LOOK + 3] = 1.0;
    row[draw::REC_RECEIVE_SHADOW] = 0.0;
    row[draw::REC_FLAGS] = (8
        | if material.double_sided { 2 } else { 0 }
        | if material.cutout { 4 } else { 0 }) as f64;
    crate::static_scene::model_uv_row(&mut row, &material, textures);
    if use_bump {
        if let Some(id) = material.bump {
            row[draw::REC_BUMP] = (textures[id] + 1) as f64;
        }
    }
    if let Some(scroll) = material.record["scroll"].as_array() {
        for (dst, val) in row[draw::REC_EXTRA..draw::REC_EXTRA + 2]
            .iter_mut()
            .zip(scroll)
        {
            *dst = val.as_f64().unwrap_or(0.0);
        }
    }
    if let Some(s) = material.record["specular"]
        .as_array()
        .filter(|v| v.len() == 4)
    {
        for (d, v) in row[draw::REC_SPECULAR..draw::REC_SPECULAR + 4]
            .iter_mut()
            .zip(s)
        {
            *d = v.as_f64().unwrap_or(0.0);
        }
    }
    if blended {
        let dest = if material.blend == Blend::Additive {
            glow::ONE
        } else {
            glow::ONE_MINUS_SRC_ALPHA
        };
        let blend = [
            1,
            glow::FUNC_ADD,
            glow::FUNC_ADD,
            glow::SRC_ALPHA,
            dest,
            glow::ONE,
            dest,
        ];
        let passes = if material.double_sided {
            vec![program, 1, program, 0]
        } else {
            vec![program, 0]
        };
        row[draw::REC_BLEND] = bridge.inst_add_blend(&blend, 1, glow::LEQUAL, &passes) as f64;
    }
    Ok((row, blended))
}

struct GpuPart {
    bone: usize,
    row: Row,
    blended: bool,
}

struct RigGpu {
    /// What continues the open arm ends in a view wider than the game's own.
    ends: Vec<ArmEnd>,
    closes: bool,
    bones: Vec<Bone>,
    root: Option<usize>,
    hand: usize,
    parts: Vec<GpuPart>,
    offset: Matrix4,
}

struct WeaponGpu {
    channel: usize,
    set: usize,
    thrown: Option<ThrowStyle>,
    repair: bool,
    no_fire_anim: bool,
    offhand: bool,
    reload_time: f64,
    fire_point: Option<[f64; 3]>,
    flash_length: f64,
    flash_color: [f64; 4],
    flash_light: Option<([f64; 3], f64, f64)>,
    parts: Vec<(Row, bool)>,
}

// ---------------------------------------------------------------- controller

/// Per-frame observed simulation state consumed by [`Controller`].
#[derive(Clone, Copy, Default)]
pub struct Observation {
    pub life: (u32, u32, usize),
    pub active: bool,
    pub zoomed: bool,
    pub weapon: usize,
    pub weapon_set: usize,
    pub reloading: bool,
    /// Weapon reload duration in seconds when known (scales reload playback to match authored ReloadTime).
    pub reload_time: f64,
    pub repairing: bool,
    pub preparing_throw: bool,
    pub hand_empty: bool,
    pub velocity: [f64; 3],
    pub posture: usize,
    pub air: u8,
    pub sprint: bool,
    pub rolling: bool,
    pub cue_seconds: f64,
    recovered_phase: Option<(usize, f64)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActionEvent {
    Shoot { weapon: usize, set: usize, no_fire_anim: bool },
    Repair { weapon: usize, set: usize },
    HoldGrenade { weapon: usize, set: usize },
    /// Start of a thrown weapon: a held one winds up (SLOT_CHARGE) until release;
    /// otherwise it enters SLOT_SHOOT (low underhand: mines, detpacks, supplies,
    /// remotes) or SLOT_SHOOT2 (high overhand: grenades, FireAnim=1), or
    /// SLOT_HANDS_DOWN when NoFirstPersonFireAnim is set.
    PrepareThrow { weapon: usize, set: usize, charged: bool, high: bool, no_fire_anim: bool },
    Throw { weapon: usize, set: usize, high: bool, no_fire_anim: bool },
    Reload { weapon: usize, set: usize },
}

/// Zero-allocation first-person animation state machine and pose crossfader.
pub struct Controller {
    life: Option<(u32, u32, usize)>,
    pub slot: usize,
    pub clip: usize,
    pub time: f64,
    pub blend: f64,
    pub holding: usize,
    holding_set: usize,
    pub visible: bool,
    pub was_active: bool,
    action: usize,
    tossing: bool,
    /// Weapon whose throw clip already started at PrepareThrow so the subsequent
    /// release "shot" notice does not restart the clip.
    throw_started: Option<usize>,
    forced_slot: usize,
    forced_left: f64,
    was_air: u8,
    air_time: f64,
    impact_speed: f64,
    repair_was_held: bool,
    action_elapsed: f64,
    aim_lag: Quaternion,
    aim_lag_valid: bool,
    from_pos: [Vector3; MAX_BONES],
    from_rot: [Quaternion; MAX_BONES],
    cur_pos: [Vector3; MAX_BONES],
    cur_rot: [Quaternion; MAX_BONES],
    bone_count: usize,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub fn new() -> Self {
        Self {
            life: None,
            slot: NONE,
            clip: NONE,
            time: 0.0,
            blend: 0.0,
            holding: NONE,
            holding_set: SET_RIFLE,
            visible: false,
            was_active: false,
            action: NONE,
            tossing: false,
            throw_started: None,
            forced_slot: NONE,
            forced_left: 0.0,
            was_air: 0,
            air_time: 0.0,
            impact_speed: 0.0,
            repair_was_held: false,
            action_elapsed: 0.0,
            aim_lag: Quaternion::default(),
            aim_lag_valid: false,
            from_pos: [Vector3::default(); MAX_BONES],
            from_rot: [Quaternion::default(); MAX_BONES],
            cur_pos: [Vector3::default(); MAX_BONES],
            cur_rot: [Quaternion::default(); MAX_BONES],
            bone_count: 0,
        }
    }

    fn reset_for_rig(&mut self, bones: &[Bone]) {
        self.slot = NONE;
        self.clip = NONE;
        self.time = 0.0;
        self.blend = 0.0;
        self.holding = NONE;
        self.holding_set = SET_RIFLE;
        self.visible = false;
        self.was_active = false;
        self.action = NONE;
        self.tossing = false;
        self.throw_started = None;
        self.forced_slot = NONE;
        self.forced_left = 0.0;
        self.was_air = 0;
        self.air_time = 0.0;
        self.impact_speed = 0.0;
        self.repair_was_held = false;
        self.action_elapsed = 0.0;
        self.aim_lag = Quaternion::default();
        self.aim_lag_valid = false;
        self.bone_count = bones.len().min(MAX_BONES);
        for (i, bone) in bones.iter().take(self.bone_count).enumerate() {
            self.from_pos[i] = bone.bind_pos;
            self.from_rot[i] = bone.bind_rot;
            self.cur_pos[i] = bone.bind_pos;
            self.cur_rot[i] = bone.bind_rot;
        }
    }

    fn clip_for(bank: &Bank, set: usize, slot: usize) -> usize {
        let s = bank.forced_set.unwrap_or(set.min(SET_COUNT - 1));
        bank.sets[s][slot.min(SLOT_COUNT - 1)]
    }

    fn start(&mut self, slot: usize, clip: usize, snap: bool) {
        if clip == NONE {
            return;
        }
        if clip != self.clip || snap {
            for i in 0..self.bone_count {
                self.from_pos[i] = self.cur_pos[i];
                self.from_rot[i] = self.cur_rot[i];
            }
            self.clip = clip;
            self.time = 0.0;
            self.blend = if snap { 0.0 } else { 1.0 };
        }
        self.slot = slot;
    }

    fn cue(&mut self, seconds: f64) {
        if !self.was_active || seconds <= 0.0 {
            return;
        }
        self.action = NONE;
        self.tossing = false;
        // The step chooses the clip: a reload under way keeps its own, unbroken, and a roll
        // straight out of another plays its clip again.
        if self.slot == SLOT_JUMP_LAND {
            self.clip = NONE;
        }
        self.forced_slot = SLOT_JUMP_LAND;
        self.forced_left = seconds;
    }

    fn apply_event(&mut self, ev: ActionEvent, bank: &Bank) {
        if !self.was_active {
            return;
        }
        // A throw whose clip already started at PrepareThrow lets go without
        // restarting on the subsequent release "shot" notice.
        if let ActionEvent::Throw { weapon, .. } = ev {
            if self.throw_started == Some(weapon) {
                self.throw_started = None;
                return;
            }
        }
        self.action_elapsed = 0.0;
        self.throw_started = None;
        match ev {
            ActionEvent::HoldGrenade { weapon, set } => {
                self.holding = weapon;
                self.holding_set = set;
                self.tossing = false;
                self.action = NONE;
                self.throw_started = Some(weapon);
            }
            ActionEvent::PrepareThrow { weapon, set, charged: false, high, no_fire_anim } => {
                self.holding = weapon;
                self.holding_set = set;
                self.tossing = true;
                let slot = if no_fire_anim {
                    SLOT_HANDS_DOWN
                } else if high {
                    SLOT_SHOOT2
                } else {
                    SLOT_SHOOT
                };
                self.action = slot;
                self.throw_started = Some(weapon);
                let clip = Self::clip_for(bank, set, slot);
                self.start(slot, clip, !no_fire_anim);
            }
            ActionEvent::PrepareThrow { weapon, set, charged: true, .. } => {
                self.holding = weapon;
                self.holding_set = set;
                self.tossing = true;
                self.action = SLOT_CHARGE;
                let clip = Self::clip_for(bank, set, SLOT_CHARGE);
                self.start(SLOT_CHARGE, clip, false);
            }
            ActionEvent::Throw { weapon, set, high, no_fire_anim } => {
                self.holding = weapon;
                self.holding_set = set;
                self.tossing = true;
                let slot = if no_fire_anim {
                    SLOT_HANDS_DOWN
                } else if high {
                    SLOT_SHOOT2
                } else {
                    SLOT_SHOOT
                };
                self.action = slot;
                let clip = Self::clip_for(bank, set, slot);
                self.start(slot, clip, !no_fire_anim);
            }
            ActionEvent::Repair { weapon, set } => {
                self.holding = weapon;
                self.holding_set = set;
                self.tossing = false;
                self.action = SLOT_REPAIR;
                let clip = Self::clip_for(bank, set, SLOT_REPAIR);
                self.start(SLOT_REPAIR, clip, false);
            }
            ActionEvent::Shoot {
                weapon,
                set,
                no_fire_anim,
            } => {
                if no_fire_anim {
                    // Wrist rockets / NoFirstPersonFireAnim: lower arms instead of firing animation.
                    self.action = SLOT_HANDS_DOWN;
                    let clip = Self::clip_for(bank, self.holding_set, SLOT_HANDS_DOWN);
                    self.start(SLOT_HANDS_DOWN, clip, false);
                    return;
                }
                self.holding = weapon;
                self.holding_set = set;
                self.tossing = false;
                self.action = SLOT_SHOOT;
                let clip = Self::clip_for(bank, set, SLOT_SHOOT);
                self.start(SLOT_SHOOT, clip, true);
            }
            ActionEvent::Reload { weapon, set } => {
                if self.holding == weapon && !self.tossing {
                    self.action = NONE;
                    let clip = Self::clip_for(bank, set, SLOT_RELOAD);
                    self.start(SLOT_RELOAD, clip, false);
                }
            }
        }
    }

    /// Advance clocks by the completed observation interval and evaluate local bone poses into `out_pos`/`out_rot`.
    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        obs: &Observation,
        dt: f64,
        bones: &[Bone],
        root: Option<usize>,
        bank: &Bank,
        anims: &[f32],
        out_pos: &mut [Vector3; MAX_BONES],
        out_rot: &mut [Quaternion; MAX_BONES],
    ) -> usize {
        let dt = dt.max(0.0);
        if self.life != Some(obs.life) {
            self.reset_for_rig(bones);
            self.life = Some(obs.life);
        }
        if !obs.active {
            self.was_active = false;
            self.visible = false;
            return NONE;
        }

        let fresh = !self.was_active;
        self.was_active = true;
        if fresh {
            self.holding = obs.weapon;
            self.holding_set = obs.weapon_set;
            self.action = NONE;
            self.tossing = false;
            self.forced_slot = NONE;
            self.forced_left = 0.0;
            self.was_air = obs.air;
            self.air_time = 0.0;
            self.impact_speed = 0.0;
            self.blend = 0.0;
        }

        if obs.cue_seconds > 0.0 {
            self.cue(obs.cue_seconds);
        }

        // Track airborne duration and touchdown landing cues.
        if obs.air != 0 {
            self.air_time += dt;
            self.impact_speed = self.impact_speed.max(-obs.velocity[1]);
        } else if self.was_air != 0 {
            let hard_flail = self.was_air == 3 || (self.air_time > 0.35 && self.impact_speed >= 8.0);
            if hard_flail {
                self.forced_slot = SLOT_HANDS_DOWN;
                self.forced_left = 1.0;
            } else if self.was_air == 1 || self.air_time > 0.18 || self.impact_speed >= 3.0 {
                self.forced_slot = SLOT_JUMP_LAND;
                self.forced_left = 0.5;
            }
            self.air_time = 0.0;
            self.impact_speed = 0.0;
        }
        if obs.air != 4 {
            self.was_air = obs.air;
        }

        if self.forced_left > 0.0 {
            self.forced_left = (self.forced_left - dt).max(0.0);
            if self.forced_left == 0.0 {
                self.forced_slot = NONE;
            }
        }

        // Weapon switch transition: lower arms via handsdown before swapping the drawn model.
        let switching = !self.tossing && obs.weapon != self.holding && obs.weapon != NONE;
        if switching && self.slot == SLOT_HANDS_DOWN && self.blend <= 0.0 {
            self.holding = obs.weapon;
            self.holding_set = obs.weapon_set;
            self.action = NONE;
        }
        let still_switching = !self.tossing && obs.weapon != self.holding && obs.weapon != NONE;

        // Finish one-shot actions once their clip ends.
        if self.action != NONE && self.clip != NONE {
            self.action_elapsed += dt;
            let dur = bank.clips[self.clip].duration;
            let done = if self.action == SLOT_HANDS_DOWN {
                self.blend <= 0.0 && self.action_elapsed >= 0.28
            } else if !self.tossing && self.action == SLOT_SHOOT && (obs.sprint || matches!(obs.air, 1 | 2)) {
                true
            } else if self.action == SLOT_CHARGE {
                !obs.preparing_throw && self.time >= dur
            } else if self.action == SLOT_REPAIR {
                !obs.repairing && (self.repair_was_held || self.action_elapsed >= dur)
            } else {
                self.time >= dur
            };
            self.repair_was_held = self.action == SLOT_REPAIR && obs.repairing;
            if done {
                self.action = NONE;
                self.tossing = false;
            }
        }
        if self.throw_started.is_some_and(|w| !self.tossing && obs.weapon != w) {
            self.throw_started = None;
        }

        // Choose target slot according to 2005 priority rules.
        let v2 = obs.velocity[0] * obs.velocity[0] + obs.velocity[2] * obs.velocity[2];
        let (target_slot, mut looping, rate) = if let Some((slot, elapsed)) = obs.recovered_phase {
            // A correction can arrive halfway through an action without its start edge.
            self.holding = obs.weapon;
            self.holding_set = obs.weapon_set;
            self.tossing = obs.weapon_set == SET_GRENADE && matches!(slot, SLOT_CHARGE | SLOT_SHOOT | SLOT_SHOOT2);
            self.action = if self.tossing || slot == SLOT_REPAIR || slot == SLOT_HANDS_DOWN { slot } else { NONE };
            self.action_elapsed = elapsed;
            self.repair_was_held = slot == SLOT_REPAIR;
            self.forced_slot = NONE;
            (slot, matches!(slot, SLOT_RELOAD | SLOT_REPAIR | SLOT_JUMP), 1.)
        } else if still_switching && self.action != SLOT_SHOOT {
            // A shot keeps the weapon that fired it until its clip ends: the published
            // arsenal can show no active secondary for the tick between its shot and reload.
            (SLOT_HANDS_DOWN, false, 1.0)
        } else if self.action != NONE {
            (self.action, self.action == SLOT_REPAIR && obs.repairing, 1.0)
        } else if obs.preparing_throw && self.throw_started.is_none() {
            (SLOT_CHARGE, false, 1.0)
        } else if obs.repairing {
            (SLOT_REPAIR, true, 1.0)
        } else if obs.reloading {
            (SLOT_RELOAD, true, 1.0)
        } else if self.forced_slot != NONE {
            (self.forced_slot, false, 1.0)
        } else if obs.air == 4 && self.slot != NONE {
            (self.slot, false, 1.0)
        } else if obs.rolling {
            (SLOT_JUMP, true, 1.0)
        } else if obs.air == 3 || (obs.air == 2 && self.air_time > 0.35) {
            (SLOT_FLAIL, true, 1.0)
        } else if obs.air != 0 {
            (SLOT_JUMP, true, 1.0)
        } else if v2 >= 0.1 {
            // Scale the locomotion clip from the observed horizontal speed.
            let run_rate = if bank.forced_set.is_some() {
                1.0
            } else {
                0.25 * (v2 / 20.0).max(1.0)
            };
            (SLOT_RUN, true, run_rate)
        } else {
            (SLOT_IDLE, true, 1.0)
        };
        if obs.air == 4 {
            looping = false;
        }

        let target_clip = Self::clip_for(bank, self.holding_set, target_slot);
        let reload_dur = if target_slot == SLOT_RELOAD && target_clip != NONE {
            bank.clips[target_clip].duration
        } else {
            0.0
        };
        let scaled_reload = target_slot == SLOT_RELOAD
            && obs.reload_time.is_finite()
            && obs.reload_time > 0.0
            && reload_dur > 0.0;
        let rate = if scaled_reload { reload_dur / obs.reload_time } else { rate };
        if scaled_reload {
            looping = false;
        }
        self.start(target_slot, target_clip, fresh || obs.recovered_phase.is_some());

        // Elapsed time between completed observations.
        if self.clip != NONE {
            let dur = bank.clips[self.clip].duration;
            self.time = match obs.recovered_phase {
                Some((SLOT_RELOAD, elapsed)) if scaled_reload => elapsed * rate,
                Some((_, elapsed)) => elapsed,
                None => self.time + dt * rate,
            };
            if looping && dur > 0.0 {
                self.time = self.time.rem_euclid(dur);
            } else if dur > 0.0 {
                self.time = self.time.min(dur);
            } else {
                self.time = 0.0;
            }
        }
        if self.blend > 0.0 {
            self.blend = (self.blend - dt * BLEND_RATE).max(0.0);
        }

        // Sample active clip into local bone arrays (bind pose for untracked bones).
        let count = bones.len().min(MAX_BONES);
        self.bone_count = count;
        for i in 0..count {
            out_pos[i] = bones[i].bind_pos;
            out_rot[i] = bones[i].bind_rot;
        }
        if self.clip != NONE {
            sample_clip(
                self.clip,
                &bank.clips[self.clip],
                anims,
                self.time,
                looping,
                bones,
                out_pos,
                out_rot,
            );
        }

        // Smoothstep crossfade from captured outgoing pose when blend > 0.
        if self.blend > 0.0 {
            let progress = 1.0 - self.blend;
            let alpha = progress * progress * (3.0 - 2.0 * progress);
            for i in 0..count {
                out_pos[i] = lerp_v3(self.from_pos[i], out_pos[i], alpha);
                out_rot[i] = slerp_q(self.from_rot[i], out_rot[i], alpha);
            }
        }
        if let Some(root_idx) = root.filter(|&r| r < count) {
            out_pos[root_idx] = Vector3::new(0.0, 0.0, 0.0);
        }
        for i in 0..count {
            self.cur_pos[i] = out_pos[i];
            self.cur_rot[i] = out_rot[i];
        }

        self.visible = !obs.zoomed;
        if self.visible && !obs.hand_empty {
            self.holding
        } else {
            NONE
        }
    }
}

fn lerp_v3(a: Vector3, b: Vector3, t: f64) -> Vector3 {
    Vector3::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
    )
}

fn slerp_q(a: Quaternion, mut b: Quaternion, t: f64) -> Quaternion {
    let mut dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    if dot < 0.0 {
        dot = -dot;
        b = Quaternion::new(-b.x, -b.y, -b.z, -b.w);
    }
    let mut out = if dot > 0.9995 {
        Quaternion::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.z + (b.z - a.z) * t,
            a.w + (b.w - a.w) * t,
        )
    } else {
        let theta = dot.clamp(-1.0, 1.0).acos();
        let sin_theta = theta.sin();
        let w0 = ((1.0 - t) * theta).sin() / sin_theta;
        let w1 = (t * theta).sin() / sin_theta;
        Quaternion::new(
            a.x * w0 + b.x * w1,
            a.y * w0 + b.y * w1,
            a.z * w0 + b.z * w1,
            a.w * w0 + b.w * w1,
        )
    };
    if out.length_sq() > 1e-12 {
        out.normalize();
    } else {
        out = Quaternion::default();
    }
    out
}

fn bind_tracks(bones: &mut [Bone], clips: &[Clip]) {
    for bone in bones {
        bone.track_offsets = track_offsets(bone.crc, clips);
    }
}

fn track_offsets(crc: u32, clips: &[Clip]) -> Vec<Option<usize>> {
    clips.iter().map(|clip| {
        clip.tracks.iter().find(|track| track.bone_crc == crc).map(|track| track.offset)
    }).collect()
}

/// A mod's rig can leave out joints its bank keys the next bone under (its
/// droideka arms lack `bone_shoulders`, and the weapon's mount the whole right
/// arm). The bone's keys are in the nearest one's frame, so they are carried
/// through all of them. A chain that is unclear, or does not give the bone's
/// bind again, leaves the bone as it is. A skeleton too large, or one whose
/// bones could stand past what the renderer takes, leaves the rig. `farthest`
/// is the largest number in the samples.
fn bind_omitted(bones: &mut [Bone], joints: &[Value], clips: &[Clip], farthest: f32) {
    if joints.len() > MAX_JOINTS_PER_BANK { return }
    let id = |joint: &Value, key: &str| joint[key].as_str().and_then(|s| parse_u32_hex(s, key).ok());
    // None for a CRC two joints share.
    let mut tree: HashMap<u32, Option<&Value>> = HashMap::new();
    for joint in joints {
        let Some(crc) = id(joint, "crc") else { continue };
        tree.entry(crc).and_modify(|j| *j = None).or_insert(Some(joint));
    }
    let numbers = |joint: &Value, key: &str, n: usize| {
        let list = joint[key].as_array().filter(|list| list.len() == n)?;
        list.iter().map(|v| v.as_f64().filter(|v| (*v as f32).is_finite())).collect::<Option<Vec<_>>>()
    };
    let read = |joint: &Value| {
        let (p, q) = (numbers(joint, "position", 3)?, numbers(joint, "rotation", 4)?);
        let mut turn = Quaternion::new(q[0], q[1], q[2], q[3]);
        ((turn.length_sq() - 1.).abs() < 0.02).then(|| { turn.normalize(); (Vector3::new(p[0], p[1], p[2]), turn) })
    };
    let mut total = bones.len();
    for i in 0..bones.len() {
        let Some(parent) = bones[i].parent.filter(|_| !bones[i].fixed_pivot) else { continue };
        let parent = bones[parent].crc;
        let mut chain: Vec<(u32, Vector3, Quaternion)> = Vec::new();
        let mut up = tree.get(&bones[i].crc).copied().flatten().and_then(|j| id(j, "parentCrc"));
        let clear = loop {
            let Some(crc) = up else { break false };
            if bones.iter().any(|b| b.crc == crc) { break crc == parent }
            let Some(above) = tree.get(&crc).copied().flatten() else { break false };
            let Some((place, turn)) = read(above) else { break false };
            // A ring ends here too.
            if total + chain.len() == MAX_BONES {
                bones.iter_mut().for_each(|b| b.omitted.clear());
                return;
            }
            chain.push((crc, place, turn));
            up = id(above, "parentCrc");
        };
        if !clear || chain.is_empty() { continue }
        // The bone's bind in the nearest joint's frame, for a clip that keys
        // only the joints above it.
        let (mut place, mut turn) = (bones[i].bind_pos, bones[i].bind_rot);
        for (_, p, q) in chain.iter().rev() {
            let mut back = *q;
            back.conjugate();
            place.sub(p).apply_quaternion(&back);
            turn.premultiply(&back);
        }
        let (mut again, bind) = (place, bones[i].bind_pos);
        for (_, p, q) in &chain { again.apply_quaternion(q).add(p); }
        // False for an infinite place too.
        let same = again.distance_to(&bind) < 1e-3;
        if !same { continue }
        total += chain.len();
        bones[i].rest = (place, turn);
        bones[i].omitted = chain.into_iter()
            .map(|(crc, place, turn)| Omitted { track_offsets: track_offsets(crc, clips), place, turn }).collect();
    }
    // How far from the root any clip, or a blend of two, can put each bone,
    // whichever way the joints turn, and how much it can be stretched.
    let mut reach: Vec<(f64, f64)> = Vec::with_capacity(bones.len());
    for bone in bones.iter() {
        let (from, stretch) = bone.parent.map_or((0., 1.), |p| reach[p]);
        let binds = bone.bind_pos.length() + bone.omitted.iter().map(|joint| joint.place.length()).sum::<f64>();
        let keys = 2. * f64::from(farthest) * (1 + bone.omitted.len()) as f64;
        let scale = &bone.bind_scale;
        let most = scale.x.abs().max(scale.y.abs()).max(scale.z.abs());
        reach.push((from + stretch * (binds + keys), stretch * most));
    }
    let limit = f64::from(f32::MAX) / 2.;
    if !reach.iter().all(|(far, stretch)| *far < limit && *stretch < limit) {
        bones.iter_mut().for_each(|b| b.omitted.clear());
    }
}

fn farthest(anims: &[f32]) -> f32 {
    anims.iter().fold(0., |most, v| most.max(v.abs()))
}

#[allow(clippy::too_many_arguments)]
fn sample_clip(
    clip_index: usize,
    clip: &Clip,
    anims: &[f32],
    time: f64,
    looping: bool,
    bones: &[Bone],
    out_pos: &mut [Vector3; MAX_BONES],
    out_rot: &mut [Quaternion; MAX_BONES],
) {
    let span = clip.frames.saturating_sub(1) as f64;
    let f = if looping && span > 0.0 {
        (time * clip.fps).rem_euclid(span)
    } else {
        (time * clip.fps).clamp(0.0, span)
    };
    let f0 = (f.floor() as usize).min(clip.frames.saturating_sub(1));
    let f1 = (f0 + 1).min(clip.frames.saturating_sub(1));
    let frac = (f - f0 as f64).clamp(0.0, 1.0);

    // None past the end of the samples, as for a bone the clip has no keys for.
    let sample = |offset: usize| {
        let frame = |f: usize| anims.get(offset + f * 7..)?.first_chunk::<7>();
        let (s0, s1) = (frame(f0)?, frame(f1)?);
        let q0 = Quaternion::new(s0[0] as f64, s0[1] as f64, s0[2] as f64, s0[3] as f64);
        let q1 = Quaternion::new(s1[0] as f64, s1[1] as f64, s1[2] as f64, s1[3] as f64);
        let p0 = Vector3::new(s0[4] as f64, s0[5] as f64, s0[6] as f64);
        let p1 = Vector3::new(s1[4] as f64, s1[5] as f64, s1[6] as f64);
        Some((lerp_v3(p0, p1, frac), slerp_q(q0, q1, frac)))
    };
    let keys = |tracks: &[Option<usize>]| tracks.get(clip_index).copied().flatten().and_then(sample);
    for (bone_idx, bone) in bones.iter().enumerate() {
        let own = keys(&bone.track_offsets);
        if let Some((place, turn)) = own {
            out_rot[bone_idx] = turn;
            out_pos[bone_idx] = if bone.fixed_pivot { bone.bind_pos } else { place };
        }
        if bone.omitted.is_empty() { continue }
        let mut keyed = own.is_some();
        let (mut at, mut rot) = own.unwrap_or(bone.rest);
        for joint in &bone.omitted {
            let moved = keys(&joint.track_offsets);
            keyed |= moved.is_some();
            let (place, turn) = moved.unwrap_or((joint.place, joint.turn));
            at.apply_quaternion(&turn).add(&place);
            rot.premultiply(&turn);
        }
        if keyed { (out_pos[bone_idx], out_rot[bone_idx]) = (at, rot); }
    }
}

// ---------------------------------------------------------------- runtime

mod observations;
use observations::{Pose, Poses};

/// Live 2005 first-person view manager (zero per-frame heap allocations once warm).
pub struct Views {
    cockpits: Cockpits<Vec<(Row, bool)>>,
    anims: Vec<f32>,
    banks: Vec<Bank>,
    rigs: Vec<RigGpu>,
    classes: Vec<Option<ClassBinding>>,
    weapons: Vec<WeaponGpu>,
    by_weapon_id: Vec<Vec<(usize, usize)>>,
    arsenal: Option<Arsenal>,
    pub controller: Controller,
    pub enabled: bool,
    pub look: [f64; 4],
    active_class: Option<ClassBinding>,
    drawn_weapon: usize,
    hand_world: Option<[f64; 16]>,
    flash_weapon: Option<usize>,
    flash_left: f64,
    flash_lit: bool,
    epoch: f64,
    last_event: Option<(u32, u32, f64)>,
    flash_tick: f64,
    local_pos: [Vector3; MAX_BONES],
    local_rot: [Quaternion; MAX_BONES],
    model_mat: [Matrix4; MAX_BONES],
    world_mat: [Matrix4; MAX_BONES],
    root_world: Matrix4,
    poses: Poses,
    rendered: bool,
    last_flash: Option<(usize, f64)>,
    predicted: bool,
    /// The thrown weapon whose throw is under way in the prediction.
    predicted_throw: Option<usize>,
    /// The last stealth field switched on that the arms have shown (`Replay::stealth_serial`).
    stealth_serial: u32,
    last_world_tick: Option<f64>,
    motion_time: [f64; 7],
    cloak_fade: f64,
    fade_blends: std::cell::RefCell<crate::characters::near::Blends>,
}

fn weapon_for_class(ids: &[Vec<(usize, usize)>], class: usize, wire: usize) -> Option<usize> {
    ids.get(class)?.iter().find_map(|&(id, at)| (id == wire).then_some(at))
}

fn on_foot(own: &super::receiver::Own) -> bool {
    own.alive && !own.dead && !own.removed && own.mount.is_none()
        && own.mount_kind != k::VEHICLE && own.remote.is_none()
}

struct WeaponState {
    shown_weapon: usize,
    weapon_set: usize,
    throwing_weapon: usize,
    reloading: bool,
    reload_time: f64,
    repairing: bool,
    preparing_throw: bool,
    throwing_charging: bool,
    throwing_charge: f64,
    hand_empty: bool,
}

fn weapon_state_from_rows(
    weapons: &[WeaponGpu],
    by_weapon_id: &[Vec<(usize, usize)>],
    binding: ClassBinding,
    rows: &[bfe_sim::gen::Weapon],
    selected: [f64; 2],
    fallback_wire_weapon: usize,
    restored_repair: Option<usize>,
) -> WeaponState {
    let mut primary_weapon = NONE;
    let mut throwing_weapon = NONE;
    let mut secondary_active = NONE;
    let mut reloading = false;
    let mut reload_time = 0.0;
    let mut repairing = false;
    let mut preparing_throw = false;
    let mut throwing_charging = false;
    let mut throwing_charge = 1.0;
    let mut hand_empty = false;

    let sel0 = selected[0] as usize;
    let sel1 = selected[1] as usize;
    let mut ch_counts = [0usize; 2];
    for w in rows {
        let idx = w.def.0.saturating_sub(1) as usize;
        let Some(meta) = weapons.get(idx) else {
            continue;
        };
        if meta.channel == 0 {
            if ch_counts[0] == sel0 {
                primary_weapon = idx;
                repairing = meta.repair && w.firing;
                if w.reload_left > 0.0 {
                    reloading = true;
                    if w.limit.is_finite() && w.limit > 0.0 {
                        reload_time = w.limit;
                    }
                }
                if w.hand_empty() {
                    hand_empty = true;
                }
            }
            ch_counts[0] += 1;
        } else if meta.channel == 1 {
            if meta.thrown.is_some() && (w.charging || w.busy()) {
                preparing_throw = w.charging && !meta.holds_grenade_low();
                throwing_charging = w.charging;
                throwing_charge = w.charge;
                throwing_weapon = idx;
                hand_empty = w.hand_empty();
            } else if meta.thrown.is_none()
                && !meta.offhand
                && ch_counts[1] == sel1
                && (w.firing || w.reload_left > 0.0 || w.busy())
            {
                secondary_active = idx;
                repairing = meta.repair && w.firing;
                reloading = w.reload_left > 0.0;
                if reloading && w.limit.is_finite() && w.limit > 0.0 {
                    reload_time = w.limit;
                }
                hand_empty = w.hand_empty();
            }
            ch_counts[1] += 1;
        }
    }

    if let Some((idx, meta)) = restored_repair.and_then(|idx| Some((idx, weapons.get(idx)?))) {
        if meta.channel == 0 {
            primary_weapon = idx;
            repairing = true;
        } else if throwing_weapon == NONE {
            secondary_active = idx;
            repairing = true;
        }
    }

    if primary_weapon == NONE {
        if let Some(idx) = weapon_for_class(by_weapon_id, binding.registry, fallback_wire_weapon) {
            primary_weapon = idx;
        }
    }

    let shown_weapon = if throwing_weapon != NONE {
        throwing_weapon
    } else if secondary_active != NONE {
        secondary_active
    } else {
        primary_weapon
    };
    let weapon_set = if shown_weapon != NONE && shown_weapon < weapons.len() {
        if reload_time <= 0.0 {
            reload_time = weapons[shown_weapon].reload_time;
        }
        weapons[shown_weapon].set
    } else {
        SET_RIFLE
    };

    WeaponState {
        shown_weapon,
        weapon_set,
        throwing_weapon,
        reloading,
        reload_time,
        repairing,
        preparing_throw,
        throwing_charging,
        throwing_charge,
        hand_empty,
    }
}

impl Views {
    /// Whether `poses` currently tracks the predicted soldier clock rather than delayed world ticks.
    pub(crate) fn is_predicted(&self) -> bool {
        self.predicted
    }

    /// The side roll drawn at the `shown` tick, if any, and the tick the poses are drawn at.
    pub(crate) fn side_roll(&self, shown: f64) -> Option<(Option<SideRoll>, f64)> {
        let (left, right, alpha, shown) = self.poses.bracket(shown)?;
        // A roll's first published tick is one tick into it: the frames before that tick show its start.
        let pose = if alpha >= 1. || left.roll.is_none() { right } else { left };
        let roll = pose.roll.and_then(|roll| {
            let dive = side_roll_dive(Some(roll));
            let start = pose.roll_start.unwrap_or(pose.tick - roll.elapsed * 60.);
            (dive != 0.).then_some(SideRoll { dive, start })
        });
        Some((roll, shown))
    }

    pub(crate) fn class_fov(&self, class: usize) -> Option<f64> {
        self.classes.get(class)?.map(|binding| binding.fov)
    }

    /// Whether the class's arms can be drawn wider than the game's own picture shows them.
    pub(crate) fn arms_close(&self, class: usize) -> bool {
        self.classes.get(class).copied().flatten().is_some_and(|binding| self.rigs[binding.rig].closes)
    }

    /// Whether the weapon in the hand is held like a launcher.
    pub(crate) fn drawn_is_bazooka(&self) -> bool {
        self.weapons.get(self.drawn_weapon).is_some_and(|weapon| weapon.set == SET_BAZOOKA)
    }

    pub fn is_visible(&self) -> bool {
        self.enabled && self.rendered && self.active_class.is_some()
    }

    pub fn hand_world(&self) -> Option<[f64; 16]> {
        self.is_visible().then_some(self.hand_world).flatten()
    }

    pub(crate) fn arc_pose(&self) -> Option<super::lightning::ArmPose> {
        let hand = self.hand_world()?;
        let rig = &self.rigs[self.active_class?.rig];
        if rig.bones.get(rig.hand)?.name != "hp_weapons" {
            return None;
        }
        let wrist = rig.bones.iter().position(|b| b.name.contains("l_wrist") || b.name.contains("l_hand")).map(|i| {
            let e = &self.world_mat[i].elements;
            [e[12], e[13], e[14]]
        });
        let local = self.weapons.get(self.drawn_weapon).filter(|w| !w.parts.is_empty()).and_then(|w| w.fire_point);
        if rig.parts.is_empty() && local.is_none() { return None; }
        super::lightning::ArmPose::new(&hand, wrist, local)
    }

    pub fn fire_point_matrix(&self, registry_weapon: usize) -> Option<Matrix4> {
        self.fire_point_matrix_with_fallback(registry_weapon, None)
    }

    pub fn fire_point_matrix_with_fallback(
        &self,
        registry_weapon: usize,
        fallback: Option<[f64; 3]>,
    ) -> Option<Matrix4> {
        let hand = self.hand_world()?;
        let local = weapon_for_class(&self.by_weapon_id, self.active_class?.registry, registry_weapon)
            .and_then(|w| self.weapons[w].fire_point)
            .or(fallback)?;
        let mut mat = Matrix4 { elements: hand };
        let mut offset = Matrix4::default();
        offset.make_translation(local[0], local[1], local[2]);
        mat.multiply(&offset);
        Some(mat)
    }

    pub fn fire_point_world(&self, registry_weapon: usize) -> Option<[f64; 3]> {
        self.fire_point_world_with_fallback(registry_weapon, None)
    }

    pub fn fire_point_world_with_fallback(
        &self,
        registry_weapon: usize,
        fallback: Option<[f64; 3]>,
    ) -> Option<[f64; 3]> {
        let m = self.fire_point_matrix_with_fallback(registry_weapon, fallback)?;
        Some([m.elements[12], m.elements[13], m.elements[14]])
    }

    fn apply_shot_action(
        &mut self,
        w_idx: usize,
        repair_event: bool,
        wstate: &WeaponState,
        bank_idx: usize,
        flash_tick: f64,
    ) -> Option<(usize, f64)> {
        let meta = self.weapons.get(w_idx)?;
        let thrown = meta.thrown;
        let repair = meta.repair;
        let no_fire_anim = meta.no_fire_anim;
        let offhand = meta.offhand;
        let set = meta.set;
        let has_parts = !meta.parts.is_empty();
        let holds_low = meta.holds_grenade_low();

        let flash = (thrown.is_none() && !repair && !no_fire_anim && !offhand)
            .then_some((w_idx, flash_tick));
        let act = if let Some(style) = thrown {
            let charge = if w_idx == wstate.throwing_weapon { wstate.throwing_charge } else { 1.0 };
            (!holds_low).then_some(ActionEvent::Throw {
                weapon: w_idx,
                set,
                high: style.high(charge),
                no_fire_anim,
            })
        } else if repair_event || repair {
            Some(ActionEvent::Repair { weapon: w_idx, set })
        } else if offhand && !no_fire_anim && !has_parts {
            None
        } else {
            Some(ActionEvent::Shoot {
                weapon: w_idx,
                set,
                no_fire_anim,
            })
        };
        if let Some(act) = act {
            self.controller.apply_event(act, &self.banks[bank_idx]);
        }
        flash
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_world_events(
        &mut self,
        receiver: &Receiver,
        binding: ClassBinding,
        wstate: &WeaponState,
        first: f64,
        skip_ahead_shots: Option<Option<&super::lightning::Guns>>,
        filter_stale_actions: bool,
        flash_tick_override: Option<f64>,
    ) -> Option<(usize, f64)> {
        let own_id = receiver.own.id as u32;
        let own_gen = receiver.own.generation as u32;
        let mut flash_triggered: Option<(usize, f64)> = None;
        let records = || receiver.publications.iter().filter(|field| {
            field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 8.
        });
        let key = |row: &[f64]| (row[r::ID] as u32, row[r::GENERATION] as u32, row[r::TICK]);
        let start = self.last_event.and_then(|cursor| records().position(|f| key(&f.row) == cursor))
            .map_or(0, |i| i + 1);
        for field in records().skip(start) {
            let tick = field.row[r::TICK];
            if !tick.is_finite() || tick > receiver.own.tick {
                continue;
            }
            self.last_event = Some(key(&field.row));
            if tick < first {
                continue;
            }
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct CombatEvent<'a> {
                kind: &'a str,
                #[serde(default)]
                weapon_id: Option<usize>,
                #[serde(default)]
                repair: bool,
                #[serde(default)]
                melee: bool,
                #[serde(default)]
                owner_id: u32,
                #[serde(default)]
                owner_generation: u32,
                #[serde(default)]
                mount_id: u32,
                #[serde(default)]
                action: Option<&'a str>,
                #[serde(default)]
                prepare: bool,
            }
            let Ok(ev) = serde_json::from_slice::<CombatEvent>(&field.bytes[..field.length]) else {
                continue;
            };
            if ev.owner_id != own_id || ev.owner_generation != own_gen || ev.mount_id != 0 {
                continue;
            }
            let w_idx = match ev.weapon_id {
                Some(id) => weapon_for_class(&self.by_weapon_id, binding.registry, id),
                None if ev.kind == "weaponAction" => {
                    if ev.prepare && wstate.throwing_weapon != NONE {
                        Some(wstate.throwing_weapon)
                    } else if (ev.action == Some("reload") && wstate.reloading)
                        || (ev.action == Some("repair") && wstate.repairing)
                    {
                        Some(wstate.shown_weapon)
                    } else {
                        None
                    }
                }
                None => None,
            };
            let Some(w_idx) = w_idx.filter(|&index| index < self.weapons.len()) else { continue };
            if ev.kind == "shot" && !ev.melee {
                // A thrown weapon's gesture began with its predicted throw. Its release, a round
                // trip late, must not play it again.
                let predicted_by_client = (filter_stale_actions && self.weapons[w_idx].thrown.is_some()) || match skip_ahead_shots {
                    Some(Some(guns)) => ev.weapon_id.is_some_and(|id| guns.ahead.get(id).copied().unwrap_or(false)),
                    Some(None) => true,
                    None => false,
                };
                if predicted_by_client {
                    continue;
                }
                let flash_tick = flash_tick_override.unwrap_or(tick);
                if let Some(flash) = self.apply_shot_action(w_idx, ev.repair, wstate, binding.bank, flash_tick) {
                    flash_triggered = Some(flash);
                }
            } else if ev.kind == "weaponAction" {
                let meta = &self.weapons[w_idx];
                let holds_low = meta.holds_grenade_low();
                let thrown = meta.thrown;
                let repair = meta.repair;
                let no_fire_anim = meta.no_fire_anim;
                let set = meta.set;
                let act = if ev.prepare && filter_stale_actions {
                    // The prediction began this throw a round trip ago (`predicted_throw`).
                    None
                } else if ev.prepare && holds_low {
                    Some(ActionEvent::HoldGrenade { weapon: w_idx, set })
                } else if ev.prepare && thrown.is_some() {
                    Some(ActionEvent::PrepareThrow {
                        weapon: w_idx,
                        set,
                        charged: wstate.throwing_charging,
                        high: ev.action.is_some_and(|a| a != "shoot"),
                        no_fire_anim,
                    })
                } else if ev.action == Some("reload") {
                    (!filter_stale_actions || wstate.reloading)
                        .then_some(ActionEvent::Reload { weapon: w_idx, set })
                } else if ev.action == Some("repair") || (repair && ev.action == Some("shoot")) {
                    (!filter_stale_actions || wstate.repairing)
                        .then_some(ActionEvent::Repair { weapon: w_idx, set })
                } else {
                    None
                };
                if let Some(a) = act {
                    self.controller.apply_event(a, &self.banks[binding.bank]);
                }
            }
        }
        flash_triggered
    }

    fn reset_inactive(&mut self) {
        self.poses.clear();
        self.rendered = false;
        self.controller.was_active = false;
        self.controller.life = None;
        self.flash_weapon = None;
        self.last_flash = None;
        self.hand_world = None;
        self.cloak_fade = 0.0;
        self.predicted = false;
        self.last_world_tick = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn push_step_pose(
        &mut self,
        binding: ClassBinding,
        obs: &Observation,
        dt: f64,
        tick: f64,
        feet: [f64; 3],
        aim_yaw: f64,
        aim_pitch: f64,
        roll: Option<bfe_sim::movement::soldier::swbf2::Roll>,
        flash_triggered: Option<(usize, f64)>,
    ) {
        let rig = &self.rigs[binding.rig];
        let bank = &self.banks[binding.bank];
        let weapon = self.controller.step(
            obs,
            dt,
            &rig.bones,
            rig.root,
            bank,
            &self.anims,
            &mut self.local_pos,
            &mut self.local_rot,
        );
        if let Some(flash) = flash_triggered {
            self.last_flash = Some(flash);
        }
        let mut lag = Quaternion::default();
        if binding.aim_tension > 0. {
            use bfe_presentation::cameras::math::{euler, V8};
            let aim = euler::<V8>(aim_pitch, aim_yaw + std::f64::consts::PI, 0., false);
            self.controller.aim_lag = if self.controller.aim_lag_valid {
                slerp_q(self.controller.aim_lag, aim, 1. - (-binding.aim_tension * dt).exp())
            } else {
                aim
            };
            self.controller.aim_lag_valid = true;
            lag = aim;
            lag.conjugate();
            lag.multiply(&self.controller.aim_lag);
        }
        let roll_start = self.poses.next_roll_start(tick, roll);
        self.poses.push(Pose {
            tick,
            feet,
            weapon,
            visible: self.controller.visible,
            pos: self.local_pos,
            rot: self.local_rot,
            lag,
            roll,
            roll_start,
            flash: self.last_flash,
        });
    }

    /// Consume a completed own-player publication once, including publications delivered in a batch.
    pub(crate) fn observe(&mut self, receiver: &Receiver) {
        self.predicted = false;
        let own = &receiver.own;
        let active = on_foot(own);
        self.active_class = self.classes.get(own.class).copied().flatten().filter(|_| active);
        let Some(binding) = self.active_class else {
            self.reset_inactive();
            return;
        };
        let life = (
            receiver.own.id as u32,
            receiver.own.generation as u32,
            receiver.own.class,
        );
        self.cloak_fade = receiver.swbf2_cloak_fade((life.0, life.1), true);

        let previous_tick = self.poses.last_tick();
        let same_subject = self.epoch == receiver.epoch
            && self.controller.life.is_some_and(|(id, generation, _)| id == life.0 && generation == life.1);
        if self.epoch != receiver.epoch {
            self.last_event = None;
        }
        let changed = self.controller.life != Some(life) || self.epoch != receiver.epoch
            || self.poses.discontinuity(own.tick, own.position);
        if changed {
            self.poses.clear();
            self.last_flash = None;
        } else if self.poses.last_tick() == Some(own.tick) {
            return;
        }
        let dt = self.poses.last_tick().map_or(0., |last| (own.tick - last) / 60.);
        let mut checkpoint_received = false;
        let wstate = {
            let (rows, selected): (&[bfe_sim::gen::Weapon], [f64; 2]) = if let Some(arsenal) = &mut self.arsenal {
                if receiver.checkpoint.get(..receiver.checkpoint_length)
                    .is_some_and(|bytes| !bytes.is_empty() && arsenal.restore(bytes).is_ok())
                {
                    checkpoint_received = true;
                    (&arsenal.rows, arsenal.selected)
                } else {
                    (&[], [0.; 2])
                }
            } else {
                (&[], [0.; 2])
            };
            weapon_state_from_rows(
                &self.weapons,
                &self.by_weapon_id,
                binding,
                rows,
                selected,
                receiver.own_fact[r::WEAPON] as usize,
                None,
            )
        };

        let (velocity, posture, air) = (own.velocity, own.posture, own.air);
        let own_id = receiver.own.id as u32;
        let local_inf = receiver
            .infantry
            .filter(|s| s.id == own_id && s.generation == receiver.own.generation);
        let (sprint, roll) = match local_inf {
            Some(s) => (s.sprint, s.roll),
            None => receiver
                .swbf2_display(own_id, receiver.own.generation as u32)
                .map_or((false, None), |d| {
                    let r = d.roll.map(|(direction, start_tick, _)| {
                        bfe_sim::movement::soldier::swbf2::Roll {
                            direction,
                            elapsed: (own.tick - f64::from(start_tick) + 1.).max(0.) / 60.,
                        }
                    });
                    (d.sprint, r)
                }),
        };
        let rolling = roll.is_some();
        let cue = roll.filter(|r| !self.poses.same_roll(*r)).map_or(0., |r| {
            match r.direction {
                RollDirection::Left => self.motion_time[0],
                RollDirection::Right => self.motion_time[1],
                _ => 0.,
            }
        });

        let mut obs = Observation {
            life,
            active,
            zoomed: receiver.own.zoom > 1.0,
            weapon: wstate.shown_weapon,
            weapon_set: wstate.weapon_set,
            reloading: wstate.reloading,
            reload_time: wstate.reload_time,
            repairing: wstate.repairing,
            preparing_throw: wstate.preparing_throw,
            hand_empty: wstate.hand_empty,
            velocity,
            posture,
            air,
            sprint,
            rolling,
            cue_seconds: cue,
            recovered_phase: None,
        };

        if changed {
            let rig = &self.rigs[binding.rig];
            let bank = &self.banks[binding.bank];
            self.controller.reset_for_rig(&rig.bones);
            self.controller.life = Some(life);
            self.epoch = receiver.epoch;
            self.flash_weapon = None;
            self.flash_left = 0.;
            self.flash_lit = false;
            self.flash_tick = -1.;
            self.controller.step(&obs, 0., &rig.bones, rig.root, bank, &self.anims,
                &mut self.local_pos, &mut self.local_rot);
        }

        let first = if changed && same_subject {
            own.tick
        } else if changed {
            own.tick - 1.
        } else {
            previous_tick.unwrap_or(own.tick)
        };
        let flash_triggered = self.ingest_world_events(
            receiver,
            binding,
            &wstate,
            first,
            None,
            false,
            None,
        );
        self.last_world_tick = Some(own.tick);

        if changed || dt > 1. / 60. {
            if checkpoint_received {
                obs.recovered_phase = self.arsenal.as_ref().and_then(|arsenal| {
                    let meta = self.weapons.get(wstate.shown_weapon)?;
                    let row = arsenal.rows.iter().find(|w| w.def.0 as usize == wstate.shown_weapon + 1)?;
                    meta.checkpoint_phase(row)
                });
            }
            if obs.recovered_phase.is_none() && self.controller.action == NONE {
                obs.recovered_phase = roll.map(|r| (SLOT_JUMP, r.elapsed));
            }
        }
        self.push_step_pose(
            binding,
            &obs,
            dt,
            own.tick,
            own.position,
            own.yaw,
            own.pitch,
            roll,
            flash_triggered,
        );
    }

    /// Observe predicted 2005 soldier ticks when prediction is active, falling back to
    /// authoritative `observe` when unpredicted (e.g. local Space hangar or replay playback).
    /// The arms play the field's fire clip as it is switched on. It sends no
    /// round, so it has no muzzle flash. The arms are observed more than once
    /// in a frame; `serial` tells one press from the next.
    fn switch_stealth_on(&mut self, serial: u32, device: Option<super::replay::StealthDevice>) {
        if std::mem::replace(&mut self.stealth_serial, serial) == serial { return; }
        let (Some(device), Some(binding)) = (device, self.active_class) else { return };
        let Some(meta) = self.weapons.get(device.def) else { return };
        let act = ActionEvent::Shoot { weapon: device.def, set: meta.set, no_fire_anim: meta.no_fire_anim };
        self.controller.apply_event(act, &self.banks[binding.bank]);
    }

    pub(crate) fn observe_predicted(
        &mut self,
        receiver: &Receiver,
        replay: &super::replay::Replay,
        guns: Option<&super::lightning::Guns>,
    ) {
        let own = &receiver.own;
        self.switch_stealth_on(replay.stealth_serial(), replay.stealth_cue(receiver, (own.id as u32, own.generation as u32), own.class));
        let Some((pred_tick, _)) = replay.swbf2_predicted_ticks() else {
            if self.predicted {
                self.poses.clear();
                self.last_flash = None;
                self.last_world_tick = None;
                self.predicted = false;
            }
            self.observe(receiver);
            return;
        };
        let fallback_step;
        let steps = if !replay.swbf2_steps().is_empty() {
            replay.swbf2_steps()
        } else if let Some(body) = &replay.body {
            let sw = replay.swbf2_state();
            fallback_step = [bfe_sim::client::Swbf2StepPose {
                tick: pred_tick,
                position: body.position,
                velocity: body.velocity,
                aim_yaw: body.aim_yaw,
                aim_pitch: body.aim_pitch,
                posture: body.posture as usize,
                air: body.air.map_or(0, |a| a as u8 + 1),
                sprint: sw.is_some_and(|s| s.sprint_time.is_some()),
                roll: sw.and_then(|s| s.roll),
                zoomed: replay.display_zoom(&receiver.own) > 1.0,
            }];
            &fallback_step[..]
        } else {
            return;
        };
        let (pred_rows, pred_sel) = replay.swbf2_weapons();
        let shots = if replay.shots_ahead() { &replay.shots[..] } else { &[] };
        self.observe_predicted_steps(
            receiver,
            steps,
            pred_rows,
            pred_sel,
            replay.restored_repair(&receiver.own),
            replay.shots_ahead(),
            shots,
            guns,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_predicted_steps(
        &mut self,
        receiver: &Receiver,
        steps: &[bfe_sim::client::Swbf2StepPose],
        pred_rows: &[bfe_sim::gen::Weapon],
        pred_sel: [f64; 2],
        restored_repair: Option<usize>,
        shots_ahead: bool,
        shots: &[super::replay::Shot],
        guns: Option<&super::lightning::Guns>,
    ) {
        let own = &receiver.own;
        let active = on_foot(own);
        self.active_class = self.classes.get(own.class).copied().flatten().filter(|_| active);
        let Some(binding) = self.active_class else {
            self.reset_inactive();
            return;
        };
        let Some(&newest) = steps.last() else {
            return;
        };
        let life = (own.id as u32, own.generation as u32, own.class);
        self.cloak_fade = receiver.swbf2_cloak_fade((life.0, life.1), true);

        let same_subject = self.epoch == receiver.epoch
            && self.controller.life.is_some_and(|(id, generation, _)| id == life.0 && generation == life.1);
        if self.epoch != receiver.epoch {
            self.last_event = None;
        }
        let changed = !self.predicted
            || self.controller.life != Some(life)
            || self.epoch != receiver.epoch
            || self.poses.discontinuity(newest.tick, newest.position);

        let mut checkpoint_received = false;
        let wstate = {
            let (rows, selected): (&[bfe_sim::gen::Weapon], [f64; 2]) = if !pred_rows.is_empty() {
                checkpoint_received = true;
                (pred_rows, pred_sel)
            } else if let Some(arsenal) = &mut self.arsenal {
                if receiver.checkpoint.get(..receiver.checkpoint_length)
                    .is_some_and(|bytes| !bytes.is_empty() && arsenal.restore(bytes).is_ok())
                {
                    checkpoint_received = true;
                    (&arsenal.rows, arsenal.selected)
                } else {
                    (&[], [0.; 2])
                }
            } else {
                (&[], [0.; 2])
            };
            weapon_state_from_rows(
                &self.weapons,
                &self.by_weapon_id,
                binding,
                rows,
                selected,
                receiver.own_fact[r::WEAPON] as usize,
                restored_repair,
            )
        };

        let mut initial_reset = false;
        if changed {
            self.poses.clear();
            self.last_flash = None;
            self.last_world_tick = None;
            self.predicted = true;
            let first_step = steps[0];
            let init_obs = Observation {
                life,
                active,
                zoomed: first_step.zoomed,
                weapon: wstate.shown_weapon,
                weapon_set: wstate.weapon_set,
                reloading: wstate.reloading,
                reload_time: wstate.reload_time,
                repairing: wstate.repairing,
                preparing_throw: wstate.preparing_throw,
                hand_empty: wstate.hand_empty,
                velocity: first_step.velocity,
                posture: first_step.posture,
                air: first_step.air,
                sprint: first_step.sprint,
                rolling: first_step.roll.is_some(),
                cue_seconds: 0.0,
                recovered_phase: None,
            };
            let rig = &self.rigs[binding.rig];
            let bank = &self.banks[binding.bank];
            self.controller.reset_for_rig(&rig.bones);
            self.controller.life = Some(life);
            self.epoch = receiver.epoch;
            self.flash_weapon = None;
            self.flash_left = 0.;
            self.flash_lit = false;
            self.flash_tick = -1.;
            self.controller.step(
                &init_obs,
                0.,
                &rig.bones,
                rig.root,
                bank,
                &self.anims,
                &mut self.local_pos,
                &mut self.local_rot,
            );
            initial_reset = true;
        }

        let world_first = if changed && same_subject {
            own.tick
        } else if changed {
            own.tick - 1.
        } else {
            self.last_world_tick.unwrap_or(own.tick)
        };
        let skip_ahead = shots_ahead.then_some(guns);
        let world_flash = self.ingest_world_events(
            receiver,
            binding,
            &wstate,
            world_first,
            skip_ahead,
            true,
            Some(newest.tick),
        );
        self.last_world_tick = Some(own.tick);

        // A throw's gesture starts on the tick the prediction starts the throw, as the server's
        // notice starts it for a world tick (that notice comes a round trip later).
        let throwing = pred_rows
            .iter()
            .filter(|w| w.busy())
            .map(|w| (w.def.0.saturating_sub(1) as usize, w.charge))
            .find(|&(weapon, _)| self.weapons.get(weapon).is_some_and(|meta| meta.thrown.is_some()));
        let started = throwing.filter(|&(weapon, _)| !changed && self.predicted_throw != Some(weapon));
        self.predicted_throw = throwing.map(|(weapon, _)| weapon);
        if let Some((weapon, charge)) = started {
            let meta = &self.weapons[weapon];
            let act = if meta.holds_grenade_low() {
                ActionEvent::HoldGrenade { weapon, set: meta.set }
            } else {
                ActionEvent::PrepareThrow {
                    weapon,
                    set: meta.set,
                    charged: false,
                    high: meta.thrown.is_some_and(|style| style.high(charge)),
                    no_fire_anim: meta.no_fire_anim,
                }
            };
            self.controller.apply_event(act, &self.banks[binding.bank]);
        }

        let mut pending_world_flash = world_flash;
        let mut stepped = false;
        for &step in steps {
            if self.poses.last_tick().is_some_and(|last| step.tick <= last) {
                continue;
            }
            stepped = true;
            let dt = self.poses.last_tick().map_or(0., |last| (step.tick - last) / 60.);
            let mut flash_triggered = pending_world_flash.take();
            if shots_ahead {
                for shot in shots {
                    if shot.walker || shot.vehicle.is_some() || shot.recon.is_some() || shot.tick != step.tick {
                        continue;
                    }
                    let ahead = guns.is_none_or(|g| {
                        g.ids
                            .get(shot.weapon)
                            .and_then(|&id| g.ahead.get(id))
                            .copied()
                            .unwrap_or(true)
                    });
                    if !ahead {
                        continue;
                    }
                    if let Some(flash) = self.apply_shot_action(shot.weapon, false, &wstate, binding.bank, step.tick) {
                        flash_triggered = Some(flash);
                    }
                }
            }
            let cue = step.roll.filter(|r| !self.poses.same_roll(*r)).map_or(0., |r| {
                match r.direction {
                    RollDirection::Left => self.motion_time[0],
                    RollDirection::Right => self.motion_time[1],
                    _ => 0.,
                }
            });
            let mut obs = Observation {
                life,
                active,
                zoomed: step.zoomed,
                weapon: wstate.shown_weapon,
                weapon_set: wstate.weapon_set,
                reloading: wstate.reloading,
                reload_time: wstate.reload_time,
                repairing: wstate.repairing,
                preparing_throw: wstate.preparing_throw,
                hand_empty: wstate.hand_empty,
                velocity: step.velocity,
                posture: step.posture,
                air: step.air,
                sprint: step.sprint,
                rolling: step.roll.is_some(),
                cue_seconds: cue,
                recovered_phase: None,
            };
            if initial_reset || dt > 1. / 60. {
                if checkpoint_received {
                    let phase_rows = if !pred_rows.is_empty() {
                        pred_rows
                    } else {
                        self.arsenal.as_ref().map_or(&[][..], |a| &a.rows[..])
                    };
                    obs.recovered_phase = self.weapons.get(wstate.shown_weapon).and_then(|meta| {
                        let row = phase_rows.iter().find(|w| w.def.0 as usize == wstate.shown_weapon + 1)?;
                        meta.checkpoint_phase(row)
                    });
                }
                if obs.recovered_phase.is_none() && self.controller.action == NONE {
                    obs.recovered_phase = step.roll.map(|r| (SLOT_JUMP, r.elapsed));
                }
                initial_reset = false;
            }
            self.push_step_pose(
                binding,
                &obs,
                dt,
                step.tick,
                step.position,
                step.aim_yaw,
                step.aim_pitch,
                step.roll,
                flash_triggered,
            );
        }
        if let Some(flash) = pending_world_flash.filter(|_| !stepped) {
            self.last_flash = Some(flash);
            self.poses.set_last_flash(self.last_flash);
        }
    }

    pub fn frame(&mut self, receiver: &Receiver, displayed: Option<&bfe_sim::gen::Soldier>,
        camera: &[f64; 16], cue: f64, dt: f64) {
        self.frame_zoomed(receiver, displayed, camera, cue, dt, receiver.own.zoom > 1.0);
    }

    pub fn frame_zoomed(&mut self, receiver: &Receiver, _displayed: Option<&bfe_sim::gen::Soldier>,
        camera: &[f64; 16], _cue: f64, _dt: f64, zoomed: bool) {
        self.observe(receiver);
        self.pose_at(receiver.clock.shown, camera, zoomed);
    }

    pub(crate) fn frame_predicted(
        &mut self,
        receiver: &Receiver,
        replay: &super::replay::Replay,
        camera: &[f64; 16],
        _cue: f64,
        _dt: f64,
        zoomed: bool,
    ) {
        self.observe_predicted(receiver, replay, None);
        let shown = replay
            .swbf2_predicted_ticks()
            .map_or(receiver.clock.shown, |(_, s)| s);
        self.pose_at(shown, camera, zoomed);
    }

    fn pose_at(&mut self, shown: f64, camera: &[f64; 16], zoomed: bool) {
        self.hand_world = None;
        self.drawn_weapon = NONE;
        self.rendered = false;
        let Some(binding) = self.active_class.filter(|_| self.enabled) else { return };
        let Some((left, right, alpha, shown)) = self.poses.bracket(shown) else { return };
        let state = if alpha >= 1. { right } else { left };
        self.drawn_weapon = state.weapon;
        self.rendered = state.visible && !zoomed;
        if !self.rendered { return; }
        if let Some((id, tick)) = state.flash {
            if self.flash_tick != tick {
                self.flash_tick = tick;
                self.flash_lit = false;
            }
            self.flash_left = (self.weapons[id].flash_length - (shown - tick).max(0.) / 60.).max(0.);
            self.flash_weapon = (self.flash_left > 0.).then_some(id);
        } else {
            self.flash_weapon = None;
            self.flash_left = 0.;
        }
        let rig = &self.rigs[binding.rig];
        for i in 0..rig.bones.len() {
            self.local_pos[i] = lerp_v3(left.pos[i], right.pos[i], alpha);
            self.local_rot[i] = slerp_q(left.rot[i], right.rot[i], alpha);
        }
        let mut cam_mat = Matrix4 { elements: *camera };
        if binding.aim_tension > 0. {
            let mut delta = Matrix4::default();
            delta.make_rotation_from_quaternion(&slerp_q(left.lag, right.lag, alpha));
            cam_mat.multiply(&delta);
        }
        let mut root_world = Matrix4::default();
        root_world.multiply_matrices(&cam_mat, &rig.offset);
        self.root_world = root_world;

        // Bones are guaranteed topologically ordered (parent < i).
        let count = rig.bones.len().min(MAX_BONES);
        for i in 0..count {
            let bone = &rig.bones[i];
            let mut local = Matrix4::default();
            local.compose(&self.local_pos[i], &self.local_rot[i], &bone.bind_scale);
            self.model_mat[i] = match bone.parent {
                Some(p) => {
                    let mut m = self.model_mat[p];
                    m.multiply(&local);
                    m
                }
                None => local,
            };
            self.world_mat[i].multiply_matrices(&root_world, &self.model_mat[i]);
        }
        if rig.hand < count {
            self.hand_world = Some(self.world_mat[rig.hand].elements);
        }
    }

    /// Emit first-person muzzle flash and dynamic flash light when firing.
    pub fn present_flash(
        &mut self,
        lights: &mut super::lights::SceneLights,
        particles: &mut super::particles::Particles,
        bridge: &mut Bridge,
    ) {
        let Some(w_idx) = self.flash_weapon else {
            return;
        };
        if self.flash_left <= 0.0 || !self.is_visible() {
            return;
        }
        let Some(hand) = self.hand_world else {
            return;
        };
        let meta = &self.weapons[w_idx];
        let Some(point) = meta.fire_point else {
            return;
        };
        let mut mat = Matrix4 { elements: hand };
        let mut local = Matrix4::default();
        local.compose(
            &Vector3::new(point[0], point[1], point[2]),
            &Quaternion::default(),
            &Vector3::new(FLASH_SCALE, FLASH_SCALE, FLASH_SCALE),
        );
        mat.multiply(&local);
        if !self.flash_lit {
            self.flash_lit = true;
            if let Some((rgb, radius, duration)) = meta.flash_light {
                let e = &mat.elements;
                lights.flash([e[12], e[13], e[14]], rgb, radius, duration);
            }
        }
        let opacity = meta.flash_color[3] * (2.0 * self.flash_left / meta.flash_length.max(1e-3)).min(1.0);
        let _ = particles.flash_view(bridge, &mat.elements, &meta.flash_color[..3], opacity);
    }

    /// Submit the active cockpit or infantry arms and weapon to the view pass.
    /// `sleeves`: the view is not the game's own, so the arms' open ends are closed.
    pub fn append(&self, bridge: &mut Bridge, sleeves: bool) -> (usize, usize) {
        let cockpit = self.cockpits.current();
        if cockpit.is_none() && !self.is_visible() {
            return (0, 0);
        }
        begin_parts(bridge);

        let rig = self.active_class.filter(|_| cockpit.is_none()).map(|b| &self.rigs[b.rig]);
        let mut records = 0usize;
        let mut blended_idx = 0usize;

        let mut bones = if let Some(rig) = rig.filter(|r| r.parts.iter().any(|p| p.row[draw::REC_BONES] != 0.)) {
            for (i, m) in self.model_mat[..rig.bones.len()].iter().enumerate() {
                bridge.r.core.bones[i * 16..(i + 1) * 16].copy_from_slice(&m.elements.map(|x| x as f32));
            }
            rig.bones.len()
        } else { 0 };
        let cloak_fade = self.cloak_fade;
        let mut push_part = |bridge: &mut Bridge, template: &Row, blended: bool, matrix: &[f64; 16], part_id: usize| {
            if records >= draw::MAX_RECORDS {
                bridge.r.instances.overflow.note_record_drop(1);
                return;
            }
            let mut row = *template;
            row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(matrix);
            row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&self.look);
            row[draw::REC_MOTION_ID] = 8_589_934_592.0;
            row[draw::REC_MOTION_PART] = part_id as f64;
            let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
            bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
            let index = records;
            records += 1;
            let mut is_blended = blended;
            if cockpit.is_none() && cloak_fade > 0. {
                self.fade_blends.borrow_mut().apply(bridge, index, records, cloak_fade);
                is_blended = true;
            }
            if is_blended {
                blended_part(bridge, blended_idx);
                blended_idx += 1;
            }
        };

        if let Some(parts) = cockpit {
            for (i, (row, blend)) in parts.iter().enumerate() {
                push_part(bridge, row, *blend, &self.cockpits.world.elements, i);
            }
            return (records, 0);
        }
        let Some(rig) = rig else { return (0, 0) };
        for (pi, part) in rig.parts.iter().enumerate() {
            if part.bone < self.world_mat.len() {
                let world = if part.row[draw::REC_BONES] != 0. { &self.root_world } else { &self.world_mat[part.bone] };
                push_part(bridge, &part.row, part.blended, &world.elements, pi);
            }
        }

        let weapon_idx = self.drawn_weapon;
        if let (Some(hand), Some(weapon)) = (self.hand_world, self.weapons.get(weapon_idx)) {
            let base_id = rig.parts.len();
            for (wi, (row, blended)) in weapon.parts.iter().enumerate() {
                push_part(bridge, row, *blended, &hand, base_id + wi);
            }
        }

        // A headset closes the ends itself, from its own tracked shoulders.
        if sleeves && !bridge.actors.stereo() {
            let base_id = rig.parts.len() + self.weapons.get(weapon_idx).map_or(0, |w| w.parts.len());
            for (i, end) in rig.ends.iter().enumerate().filter(|(_, end)| end.at < self.world_mat.len()) {
                if bones + Cuff::JOINTS > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_bone_drop(1);
                    break;
                }
                let part = &self.world_mat[end.at].elements;
                let row = end.place(part, &bridge.r.core.input, &mut bridge.r.core.bones, bones);
                bones += Cuff::JOINTS;
                push_part(bridge, &row, end.blended, part, base_id + i);
            }
        }

        (records, bones)
    }
}


#[cfg(test)]
impl Prepared {
    pub(crate) fn census_class_bound(&self, registry_id: usize) -> bool {
        self.classes.get(registry_id).is_some_and(Option::is_some)
    }

    pub(crate) fn census_weapon_parts(&self, class_registry: usize, weapon_registry: usize) -> Option<(usize, usize)> {
        let (_, idx) = self
            .by_weapon_id
            .get(class_registry)?
            .iter()
            .find(|&&(reg, _)| reg == weapon_registry)?;
        let w = self.weapons.get(*idx)?;
        let textured = w.parts.iter().filter(|(_, m)| m.texture.is_some()).count();
        Some((w.parts.len(), textured))
    }
}

/// A side roll on screen: its `FirstPersonMotion` dive input and the tick it began at.
#[derive(Clone, Copy)]
pub(crate) struct SideRoll {
    dive: f64,
    start: f64,
}

/// The camera motion's input from frame to frame. The motion outlasts the roll,
/// so the roll it belongs to is remembered after the soldier is up again.
#[derive(Default)]
pub(crate) struct RollInput(Option<SideRoll>);

impl RollInput {
    /// This frame's dive input, and the last roll against the displayed battle's time.
    pub(crate) fn frame(&mut self, drawn: Option<(Option<SideRoll>, f64)>) -> (f64, Option<RollClock>) {
        let Some((roll, shown)) = drawn else {
            self.0 = None;
            return (0., None);
        };
        self.0 = roll.or(self.0);
        (roll.map_or(0., |roll| roll.dive), self.0.map(|last| RollClock { dive: last.dive, start: last.start / 60., now: shown / 60. }))
    }
}

/// Helper for 2005 side-roll direction conversion into `FirstPersonMotion` dive input.
pub fn side_roll_dive(roll: Option<bfe_sim::movement::soldier::swbf2::Roll>) -> f64 {
    match roll.map(|r| r.direction) {
        Some(RollDirection::Left) => -1.0,
        Some(RollDirection::Right) => 1.0,
        _ => 0.0,
    }
}

#[cfg(test)]
pub(crate) fn synthetic_views_for_class(class: usize) -> Views {
    let mut views = tests::fixture::admitted();
    // Freeze the idle slot to its first keyframe so latency tests detect the
    // first non-idle arm reaction (run/roll) without idle breathing drift.
    let bank = &views.banks[0];
    for set in &bank.sets {
        let clip_idx = set[SLOT_IDLE];
        if clip_idx == NONE { continue; }
        let clip = &bank.clips[clip_idx];
        for track in &clip.tracks {
            let first: [f32; 7] = views.anims[track.offset..track.offset + 7].try_into().unwrap();
            for frame in 1..clip.frames {
                let at = track.offset + frame * 7;
                views.anims[at..at + 7].copy_from_slice(&first);
            }
        }
    }
    let binding = views.classes[1].take().unwrap();
    if views.classes.len() <= class {
        views.classes.resize(class + 1, None);
    }
    views.classes[class] = Some(ClassBinding { registry: class, ..binding });
    views
}

#[cfg(test)]
pub(crate) fn synthetic_roll_curves() -> Vec<MotionKeys> {
    tests::side_roll_curves()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) mod fixture;
    use fixture::HotPoseDriver;

    impl Views {
        pub(crate) fn without_cockpits() -> Self {
            fixture::admitted()
        }
    }

    fn synthetic_bank_and_anims() -> (Bank, Vec<f32>, Vec<Bone>) {
        let fixture = HotPoseDriver::synthetic();
        (fixture.bank, fixture.anims, fixture.bones)
    }

    #[test]
    fn sbd_wrist_rotates_at_the_mesh_pivot_without_disabling_other_arm_motion() {
        let rig_doc = json!({
            "bones": [
                {"name":"bone_r_forearm", "parent":-1,
                 "matrix":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]},
                {"name":"bone_r_wrist", "parent":0, "crc":"10010002",
                 "matrix":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,-0.25,1]}
            ],
            "parts": []
        });
        let (bank, anims, _) = synthetic_bank_and_anims();
        let clip = &bank.clips[0];
        for (bank_name, expected_z) in [("sbdroidfp", -0.25), ("humanfp", -0.05)] {
            let mut rig = parse_rig(&rig_doc, &[], &[], &HashMap::new(), [0.; 3], bank_name).unwrap();
            bind_tracks(&mut rig.bones, &bank.clips);
            let mut p = [Vector3::default(); MAX_BONES];
            let mut q = [Quaternion::default(); MAX_BONES];
            sample_clip(0, clip, &anims, clip.duration * 0.5, false, &rig.bones, &mut p, &mut q);
            assert!((p[1].z - expected_z).abs() < 1e-6, "{bank_name}");
            assert!(q[1].x > 0.1, "{bank_name} wrist should still rotate");
        }
    }

    // The left arm and the weapon stand where the whole rig's do when a mod's
    // rig leaves out the shoulders and the right arm, which the clip moves.
    #[test]
    fn arms_without_their_shoulders_stand_where_the_whole_rigs_do() {
        let still = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        let names = ["dummyroot", "bone_shoulders", "bone_l_forearm", "bone_r_forearm", "hp_weapons"];
        let up = [names[0], names[0], names[1], names[1], names[3]];
        let crc = |name: &str| format!("{:08x}", bfe_content::zero_hash::crc(name));
        let joints: Vec<_> = (1..5).map(|n| json!({"crc":crc(names[n]), "parentCrc":crc(up[n]),
            "position":[0, 0.3, 0], "rotation":[0, 0, 0, 1]})).collect();
        let mut anims: Vec<f32> = Vec::new();
        for n in [1f32, 2., 3., 4.] {
            anims.extend([0.6, 0., 0., 0.8, 0.1 * n, -0.25, -0.12, 0., 0.6, 0., 0.8, n, 0.1, 0.4 * n]);
        }
        // One clip with all keys, one that does not key the shoulders.
        let clips = [1, 2].map(|from| Clip { name: "idle".into(), frames: 2, fps: 30., duration: 1. / 30.,
            tracks: (from..5).map(|n| ClipTrack { bone_crc: bfe_content::zero_hash::crc(names[n]), offset: (n - 1) * 14 }).collect() });
        let place = |clip: usize, rig: &[(usize, i32)], joints: &[Value]| {
            let bones: Vec<_> = rig.iter().map(|&(n, parent)| {
                let mut at = still;
                if n > 0 { at[13] = 0.3; }
                json!({"name":names[n], "parent":parent, "matrix":at})
            }).collect();
            let mut bones = parse_rig(&json!({"bones":bones, "parts":[]}), &[], &[], &HashMap::new(), [0.; 3], "droidekafp").unwrap().bones;
            bind_tracks(&mut bones, &clips);
            bind_omitted(&mut bones, joints, &clips, farthest(&anims));
            let mut p = [Vector3::default(); MAX_BONES];
            let mut q = [Quaternion::default(); MAX_BONES];
            for (i, bone) in bones.iter().enumerate() { (p[i], q[i]) = (bone.bind_pos, bone.bind_rot); }
            sample_clip(clip, &clips[clip], &anims, 1. / 60., false, &bones, &mut p, &mut q);
            let mut model: Vec<Matrix4> = Vec::new();
            for (i, bone) in bones.iter().enumerate() {
                let mut local = Matrix4::default();
                local.compose(&p[i], &q[i], &bone.bind_scale);
                let mut m = bone.parent.map_or_else(Matrix4::default, |p| model[p]);
                m.multiply(&local);
                model.push(m);
            }
            let omitted = bones.iter().map(|b| b.omitted.len()).sum::<usize>();
            (omitted, ["bone_l_forearm", "hp_weapons"].map(|name| model[bones.iter().position(|b| b.name == name).unwrap()].elements))
        };
        let (whole, part) = ([(0, -1), (1, 0), (2, 1), (3, 1), (4, 3)], [(0, -1), (4, 0), (2, 0)]);
        for clip in 0..2 {
            let (none, a) = place(clip, &whole, &joints);
            let (some, b) = place(clip, &part, &joints);
            assert_eq!((none, some), (0, 3), "only the rig with gaps changes");
            for (a, b) in a.iter().flatten().zip(b.iter().flatten()) {
                assert!((a - b).abs() < 1e-6, "clip {clip}: {a} {b}");
            }
        }
        // A joint named twice, or a ring of them, leaves the rig as it is.
        let twice: Vec<_> = joints.iter().chain(&joints[..1]).cloned().collect();
        assert_eq!(place(0, &part, &twice).0, 0);
        let mut ring = joints.clone();
        ring[0]["parentCrc"] = ring[2]["crc"].clone();
        assert_eq!(place(0, &part, &ring).0, 0);
        // So does a skeleton past the limits, or one with bad numbers.
        let long: Vec<_> = joints.iter().cloned().chain((0..MAX_JOINTS_PER_BANK).map(|n| json!({"crc":format!("{n:08x}")}))).collect();
        assert_eq!(place(0, &part, &long).0, 0);
        let mut deep = joints.clone();
        deep[2]["parentCrc"] = json!("00000000");
        deep.extend((0..MAX_BONES).map(|n| json!({"crc":format!("{n:08x}"), "parentCrc":format!("{:08x}", n + 1),
            "position":[0, 0, 0], "rotation":[0, 0, 0, 1]})));
        assert_eq!(place(0, &part, &deep).0, 0);
        for (key, value) in [("position", json!([0, 1e308, 0])), ("position", json!([0, 0.3])),
            ("position", json!([0, 1e30, 0])), ("rotation", json!([0, 0, 0, 1, 0])), ("rotation", json!([0, 0, 0, 2]))] {
            let mut bad = joints.clone();
            bad[0][key] = value;
            assert_eq!(place(0, &part, &bad).0, 0, "{key}");
        }
    }

    // A joint left out above a weapon's mount, itself under a bone the rig has.
    // The heights the clip keys them at give the mount's own, and its joints put back.
    fn left_out(held: Option<f32>, omitted: f32, own: Option<f32>) -> (f64, usize) {
        left_out_stretched(1., held, omitted, own)
    }

    /// The root stretched along x, and the mount along y.
    fn left_out_stretched(stretch: f64, held: Option<f32>, omitted: f32, own: Option<f32>) -> (f64, usize) {
        let crc = bfe_content::zero_hash::crc;
        let names = ["dummyroot", "bone_ribcage", "bone_shoulders", "hp_weapons"];
        let bone = |name: &str, parent: i32, y: i32| json!({"name":name, "parent":parent, "matrix":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,y,0,1]});
        let rig = json!({"parts":[], "bones":[bone(names[0], -1, 0), bone(names[1], 0, 0), bone(names[3], 1, 3)]});
        let joints = [2, 3].map(|n| json!({"crc":format!("{:08x}", crc(names[n])), "parentCrc":format!("{:08x}", crc(names[n - 1])),
            "position":[0, 1, 0], "rotation":[0, 0, 0, 1]}));
        let keys = [held, Some(omitted), own];
        let anims: Vec<f32> = keys.iter().flat_map(|y| [0., 0., 0., 1., 0., y.unwrap_or(0.), 0.]).collect();
        let clips = [Clip { name: "idle".into(), frames: 1, fps: 30., duration: 0., tracks: (0..3).filter(|n| keys[*n].is_some())
            .map(|n| ClipTrack { bone_crc: crc(names[n + 1]), offset: n * 7 }).collect() }];
        let mut bones = parse_rig(&rig, &[], &[], &HashMap::new(), [0.; 3], "droidekafp").unwrap().bones;
        bind_tracks(&mut bones, &clips);
        (bones[0].bind_scale.x, bones[2].bind_scale.y) = (stretch, stretch);
        bind_omitted(&mut bones, &joints, &clips, farthest(&anims));
        let mut p = [Vector3::default(); MAX_BONES];
        let mut q = [Quaternion::default(); MAX_BONES];
        for (at, bone) in p.iter_mut().zip(&bones) { *at = bone.bind_pos; }
        sample_clip(0, &clips[0], &anims, 0., false, &bones, &mut p, &mut q);
        (p[1].y + p[2].y, bones[2].omitted.len())
    }

    #[test]
    fn a_bone_without_keys_follows_the_left_out_joint_above_it() {
        assert_eq!(left_out(None, 2., None), (4., 1));
        assert_eq!(left_out(None, 2., Some(3.)), (5., 1));
        assert_eq!(left_out(Some(1.), 2., None), (5., 1));
    }

    // Each key is a number the renderer takes, but not their sum.
    #[test]
    fn arms_whose_joints_add_up_past_the_drawable_range_stay_as_they_were() {
        let far = 2e38f32;
        assert_eq!(left_out(Some(far), far, None), (f64::from(far) + 3., 0));
        assert_eq!(left_out(None, far, Some(far)), (f64::from(far), 0));
        // Nor may a joint turn one stretch into another.
        assert_eq!(left_out_stretched(2e20, None, 2., None).1, 0);
        assert_eq!(left_out_stretched(2., None, 2., None).1, 1);
    }

    #[test]
    fn keys_past_the_end_of_the_samples_are_not_read() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let (mut p, mut q) = ([Vector3::default(); MAX_BONES], [Quaternion::default(); MAX_BONES]);
        let clip = Clip { frames: 2, ..bank.clips[0].clone() };
        for samples in [&anims[..7], &[]] {
            sample_clip(0, &clip, samples, 0., false, &bones, &mut p, &mut q);
        }
        sample_clip(bank.clips.len(), &clip, &anims, 0., false, &bones, &mut p, &mut q);
        assert!(p.iter().all(|p| *p == Vector3::default()));
    }

    #[test]
    fn different_joint_orders_resolve_tracks_when_the_rig_is_admitted() {
        let (bank, _, mut bones) = synthetic_bank_and_anims();
        bones.reverse();
        bind_tracks(&mut bones, &bank.clips);
        for (index, clip) in bank.clips.iter().enumerate() {
            assert_eq!(bones[0].track_offsets[index], Some(clip.tracks[0].offset));
            assert_eq!(bones[1].track_offsets[index], None);
        }
    }

    #[test]
    fn hand_interpolates_two_publications_and_holds_the_latest_at_every_display_rate() {
        let camera = Matrix4::default().elements;
        for hz in [5., 60., 144., 500.] {
            let mut view = fixture::admitted();
            let mut r = Receiver::new(json!({}));
            r.own = super::super::receiver::Own { id: 2., generation: 1., class: 1, alive: true,
                tick: 11., ..Default::default() };
            r.own_fact[r::WEAPON] = 5.;
            r.clock.shown = 11.;
            view.frame(&r, None, &camera, 0., 1./hz);
            let first = view.hand_world().unwrap();
            r.own.tick = 12.;
            r.clock.shown = 12.;
            view.frame(&r, None, &camera, 0., 1./hz);
            let latest = view.hand_world().unwrap();
            assert_ne!(first, latest);
            r.clock.shown = 11.5;
            view.frame(&r, None, &camera, 0., 1./hz);
            let middle = view.hand_world().unwrap();
            assert!((middle[12] - (first[12] + latest[12])/2.).abs() < 1e-12);
            for frame in 0..120 {
                r.clock.shown = 12. + frame as f64 * 60./hz;
                view.frame(&r, None, &camera, 0., 1./hz);
                assert_eq!(view.hand_world().unwrap(), latest);
            }
            r.own.position[0] += 40.;
            r.own.tick += 1.;
            r.clock.shown = 11.;
            view.frame(&r, None, &camera, 0., 1./hz);
            assert_eq!(view.poses.bracket(11.).unwrap().0.tick, 13.);
        }
    }

    #[test]
    fn takeoff_keeps_the_hand_and_firing_point_relative_to_the_drawn_eye() {
        for hz in [30., 60., 120.] {
            let mut view = fixture::admitted();
            let mut receiver = Receiver::new(json!({}));
            receiver.own = super::super::receiver::Own {
                id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
            };
            receiver.own_fact[r::WEAPON] = 5.;
            view.observe(&receiver);
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::COMBAT as f64;
            row[r::SCHEMA] = 8.;
            row[r::ID] = 17.;
            row[r::GENERATION] = 1.;
            row[r::TICK] = 40.;
            receiver.publications.push(&row, br#"{"kind":"shot","ownerId":6,"ownerGeneration":3,"weaponId":5}"#);
            receiver.own.tick = 41.;
            receiver.clock.shown = 41.;
            let mut camera = crate::scene::MapCamera::new([0.; 3], [960, 720]).unwrap();
            let mut turn = Matrix4::default();
            turn.make_rotation_x(0.3);
            camera.place_observer([2., 3., 4.], &turn);
            let mut reference = None;
            // Recompose the same firing pose with different draw offsets. The
            // camera, hand and muzzle move together, and the shot never restarts.
            for lift in [0., -0.181, -0.5275, -0.00038, 0.] {
                camera.draw_lifted(lift);
                let mut eye = Matrix4::default();
                eye.elements.copy_from_slice(&camera.snapshot().values[16..32]);
                let mut world = eye;
                world.invert();
                view.frame(&receiver, None, &world.elements, 0., 1. / hz);
                let mut hand = Matrix4 { elements: view.hand_world().unwrap() };
                let mut muzzle = view.fire_point_matrix(5).unwrap();
                hand.premultiply(&eye);
                muzzle.premultiply(&eye);
                let (h, m, flash) = *reference.get_or_insert((hand, muzzle, view.flash_left));
                for (a, b) in [(hand, h), (muzzle, m)] {
                    assert!(a.elements.iter().zip(b.elements).all(|(x, y)| (x - y).abs() < 1e-10));
                }
                assert!(flash > 0. && view.flash_left == flash);
                assert_eq!(view.flash_tick, 40.);
            }
            for (enabled, zoomed) in [(false, false), (true, true)] {
                view.enabled = enabled;
                view.frame_zoomed(&receiver, None, &turn.elements, 0., 1. / hz, zoomed);
                assert!(view.hand_world().is_none() && view.fire_point_world(5).is_none());
            }
        }
    }

    #[test]
    fn a_new_life_starts_with_its_published_weapon_and_no_old_flash_or_recoil() {
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 55., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 8.;
        let camera = Matrix4::default().elements;
        view.frame(&receiver, None, &camera, 0., 1./60.);
        assert_eq!(view.drawn_weapon, 1);
        view.flash_left = 0.1;
        view.flash_weapon = Some(1);
        receiver.own.generation = 4.;
        receiver.own.tick += 1.;
        receiver.own_fact[r::WEAPON] = 5.;
        receiver.own_fact[r::FIRE_COUNTER] = 12.;
        view.frame(&receiver, None, &camera, 0., 1./60.);
        assert_eq!(view.drawn_weapon, 0);
        assert!(view.flash_weapon.is_none());
        receiver.own.tick += 1.;
        view.frame(&receiver, None, &camera, 0., 1./60.);
        assert_eq!(view.controller.slot, SLOT_IDLE);
        receiver.own.mount = Some((3, 4, 0));
        view.frame(&receiver, None, &camera, 0., 0.);
        assert!(!view.is_visible());
        assert!(view.fire_point_world(5).is_none());
        assert!(view.hand_world().is_none());
    }

    #[test]
    fn a_shared_wire_weapon_resolves_to_the_observed_class() {
        let classes = vec![vec![], vec![(6, 12)], vec![(4, 13), (6, 14)]];
        assert_eq!(weapon_for_class(&classes, 1, 6), Some(12));
        assert_eq!(weapon_for_class(&classes, 2, 6), Some(14));
        assert_eq!(weapon_for_class(&classes, 1, 4), None);
    }

    #[test]
    fn a_shot_from_the_step_before_publication_is_consumed_once() {
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        view.observe(&receiver);
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::COMBAT as f64;
        row[r::SCHEMA] = 8.;
        row[r::ID] = 17.;
        row[r::GENERATION] = 1.;
        row[r::TICK] = 40.;
        let shot = br#"{"kind":"shot","ownerId":6,"ownerGeneration":3,"weaponId":5}"#;
        receiver.publications.push(&row, shot);
        receiver.own.tick = 41.;
        view.observe(&receiver);
        assert_eq!(view.controller.slot, SLOT_SHOOT);
        assert_eq!(view.last_flash, Some((0, 40.)));

        // The journal can retain the same packet across several fixed observations.
        let first_time = view.controller.time;
        receiver.own.tick = 42.;
        view.observe(&receiver);
        assert!(view.controller.time > first_time);

        row[r::ID] = 18.;
        row[r::TICK] = 42.;
        receiver.publications.push(&row, shot);
        receiver.own.tick = 43.;
        view.observe(&receiver);
        assert_eq!(view.last_flash, Some((0, 42.)));
        assert!(view.controller.time <= first_time);
    }

    #[test]
    fn two_distinct_records_can_share_the_boundary_between_observations() {
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        view.observe(&receiver);
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::COMBAT as f64;
        row[r::SCHEMA] = 8.;
        row[r::GENERATION] = 1.;
        row[r::TICK] = 41.;
        row[r::ID] = 24.;
        receiver.publications.push(&row, br#"{"kind":"shot","ownerId":6,"ownerGeneration":3,"weaponId":5}"#);
        receiver.own.tick = 41.;
        view.observe(&receiver);
        assert_eq!(view.last_flash, Some((0, 41.)));
        row[r::ID] = 25.;
        receiver.publications.push(&row, br#"{"kind":"shot","ownerId":6,"ownerGeneration":3,"weaponId":8}"#);
        receiver.own.tick = 42.;
        view.observe(&receiver);
        assert_eq!(view.last_flash, Some((1, 41.)));
    }

    #[test]
    fn a_vehicle_or_a_remote_has_no_held_soldier_model() {
        let mut own = super::super::receiver::Own { alive: true, ..Default::default() };
        assert!(on_foot(&own));
        own.mount = Some((8, 3, 1));
        assert!(!on_foot(&own));
        own.mount = None;
        own.mount_kind = k::VEHICLE;
        assert!(!on_foot(&own));
        own.mount_kind = 0;
        own.remote = Some((3, 1, 2));
        assert!(!on_foot(&own));
    }

    #[test]
    fn skin_buffers_follow_each_vertex_including_the_second_corner() {
        let mut geo = Geometry::model(&json!({"vertexOffset":0,"indexOffset":0,"vertexCount":3,"indexCount":3}),
            &[0; 96], &[0,0,0,0, 1,0,0,0, 2,0,0,0]).unwrap();
        assert!(attach_skin(&mut geo, &json!([0, 9, 0]), 2).is_err());
        attach_skin(&mut geo, &json!([0, 1, 0]), 2).unwrap();
        let skin = geo.attributes.iter().find(|a| a.name == "skinIndex").unwrap();
        assert_eq!(geo.buffers[skin.buffer][8..10], 1u16.to_le_bytes());
    }

    #[test]
    fn rejects_malformed_or_out_of_bounds_rig_and_bank_data() {
        // Non-topological bone order (parent >= index) must fail cleanly.
        let bad_rig = json!({
            "bones": [
                {"name": "child", "crc": "00000001", "parent": 1, "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]},
                {"name": "root", "crc": "00000002", "parent": -1, "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]}
            ],
            "parts": []
        });
        assert!(parse_rig(&bad_rig, &[], &[], &HashMap::new(), [0.0; 3], "humanfp").is_err());

        // Non-finite matrix must fail cleanly.
        let nan_rig = json!({
            "bones": [
                {"name": "root", "crc": "00000001", "parent": -1, "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, null,0,0,1]}
            ],
            "parts": []
        });
        assert!(parse_rig(&nan_rig, &[], &[], &HashMap::new(), [0.0; 3], "humanfp").is_err());

        // Truncated clip extent in anims.bin must fail cleanly.
        let bad_manifest = json!({
            "banks": {
                "synth": {
                    "clips": {
                        "synth_idle": {
                            "frames": 10,
                            "fps": 30.0,
                            "offset": 0,
                            "tracks": [{"name": "a", "crc": "00000001"}]
                        }
                    }
                }
            }
        });
        assert!(parse_banks(&bad_manifest, &[0.0; 20]).is_err());
    }

    #[test]
    fn weapon_switch_lowers_via_handsdown_without_popping_and_respawn_snaps_cleanly() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let mut ctrl = Controller::new();
        let mut pos = [Vector3::default(); MAX_BONES];
        let mut rot = [Quaternion::default(); MAX_BONES];

        let mut obs = Observation {
            life: (1, 1, 1),
            active: true,
            weapon: 0,
            weapon_set: SET_RIFLE,
            ..Default::default()
        };
        let drawn = ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(drawn, 0);
        assert_eq!(ctrl.slot, SLOT_IDLE);
        assert_eq!(ctrl.blend, 0.0);
        assert_eq!((pos[0].x, pos[0].y, pos[0].z), (0.0, 0.0, 0.0));

        // Request switch to weapon 1 (bazooka): must enter HANDS_DOWN while still holding weapon 0.
        obs.weapon = 1;
        obs.weapon_set = SET_BAZOOKA;
        let drawn = ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(drawn, 0);
        assert_eq!(ctrl.slot, SLOT_HANDS_DOWN);
        assert!(ctrl.blend > 0.0);

        // Step ~0.4s at 120 Hz until handsdown completes and swaps to weapon 1.
        let mut swapped = false;
        for _ in 0..60 {
            let d = ctrl.step(&obs, 1.0 / 120.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
            if d == 1 {
                swapped = true;
                break;
            }
        }
        assert!(swapped, "weapon switch should complete after handsdown blend");
        assert_eq!(ctrl.holding, 1);

        // Respawn (new generation) must snap cleanly to the new life's weapon with zero blend pop.
        obs.life = (1, 2, 1);
        obs.weapon = 0;
        obs.weapon_set = SET_RIFLE;
        let drawn = ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(drawn, 0);
        assert_eq!(ctrl.holding, 0);
        assert_eq!(ctrl.blend, 0.0);
        assert_eq!(ctrl.slot, SLOT_IDLE);
    }

    #[test]
    fn held_throw_stays_on_the_last_charge_key_until_the_published_release() {
        let mut driver = HotPoseDriver::synthetic();
        let obs = Observation { life: (1, 2, 0), active: true, weapon: 1, weapon_set: SET_GRENADE,
            preparing_throw: true, ..Default::default() };
        let camera = Matrix4::default().elements;
        driver.frame(&obs, 0., &camera);
        driver.apply(ActionEvent::PrepareThrow { weapon: 1, set: SET_GRENADE, charged: true, high: false, no_fire_anim: false });
        for _ in 0..180 { driver.frame(&obs, 1./60., &camera); }
        assert_eq!(driver.controller.slot, SLOT_CHARGE);
        assert_eq!(driver.controller.time, driver.bank.clips[driver.controller.clip].duration);
        driver.apply(ActionEvent::Throw { weapon: 1, set: SET_GRENADE, high: true, no_fire_anim: false });
        driver.frame(&Observation { preparing_throw: false, ..obs }, 1./60., &camera);
        assert_eq!(driver.controller.slot, SLOT_SHOOT2);
    }

    #[test]
    fn hand_thrown_weapons_use_the_grenade_set_and_launchers_keep_their_own_bank() {
        // The recon droid (base remote, no grenade bank in the 2005 data)
        // must take the thrown set like a detonator or a dispenser, or its
        // press never starts a throw and the gun stays in the view.
        for base in ["grenade", "dispenser", "detonator", "remote"] {
            let (set, thrown) = weapon_pose(base, "rifle", None, 0., false);
            assert_eq!(set, SET_GRENADE);
            assert!(thrown.is_some(), "{base} is thrown");
        }
        assert_eq!(weapon_pose("cannon", "grenade", None, 0., false).0, SET_GRENADE);
        assert_eq!(weapon_pose("cannon", "rifle", None, 0., false).0, SET_RIFLE);
        assert_eq!(weapon_pose("launcher", "bazooka", None, 0., false).0, SET_BAZOOKA);
        let (set, thrown) = weapon_pose("remote", "bazooka", Some(0.), 0., false);
        assert_eq!(set, SET_BAZOOKA);
        assert!(thrown.is_none());
        assert_eq!(weapon_pose("repair", "tool", None, 0., false).0, SET_TOOL);
    }

    #[test]
    fn a_grenade_launcher_shoots_from_the_rifle_pose_at_rest_and_on_the_move() {
        for velocity in [[0.; 3], [0., 0., 3.], [2., 0., 0.]] {
            let mut view = fixture::admitted();
            let gun = &mut view.weapons[0];
            (gun.set, gun.thrown) = weapon_pose("grenade", "rifle", Some(0.), 0.6, false);
            let mut receiver = Receiver::new(json!({}));
            receiver.own = super::super::receiver::Own {
                id: 6., generation: 3., class: 1, alive: true, tick: 40., velocity, ..Default::default()
            };
            receiver.own_fact[r::WEAPON] = 5.;
            view.observe(&receiver);
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::COMBAT as f64;
            row[r::SCHEMA] = 8.;
            row[r::ID] = 17.;
            row[r::GENERATION] = 1.;
            row[r::TICK] = 40.;
            receiver.publications.push(&row, br#"{"kind":"shot","ownerId":6,"ownerGeneration":3,"weaponId":5}"#);
            receiver.own.tick += 1.;
            view.observe(&receiver);
            assert_eq!(view.controller.clip, view.banks[0].sets[SET_RIFLE][SLOT_SHOOT]);
            assert!(!view.controller.tossing);
            assert_eq!(view.last_flash, Some((0, 40.)));
        }
    }

    #[test]
    fn an_instant_thermal_detonator_keeps_the_low_hold_in_first_person() {
        let mut driver = fixture::HotPoseDriver::synthetic();
        let camera = Matrix4::default().elements;
        let obs = Observation { active: true, weapon: 1, weapon_set: SET_GRENADE, ..Default::default() };
        driver.frame(&obs, 0., &camera);
        assert!(ThrowStyle::for_weapon("grenade", 0., false) == ThrowStyle::QuickGrenade);
        assert!(ThrowStyle::for_weapon("dispenser", 0., false) == ThrowStyle::Underhand);
        assert!(ThrowStyle::for_weapon("detonator", 0.5, false) == ThrowStyle::Underhand);
        driver.apply(ActionEvent::HoldGrenade { weapon: 1, set: SET_GRENADE });
        for _ in 0..31 {
            driver.frame(&obs, 1. / 60., &camera);
            assert_eq!(driver.controller.slot, SLOT_IDLE);
        }
    }

    #[test]
    fn first_person_throw_selects_low_or_high_slot_from_press_without_restarting_on_release() {
        let camera = Matrix4::default().elements;
        // Low underhand (mine, detpack, supplies, recon droid) uses SLOT_SHOOT and
        // survives jumping/sprinting as well as the subsequent release "shot" event.
        // High overhand (standard grenade) uses SLOT_SHOOT2 without restarting on release.
        for (high, expected_slot) in [(false, SLOT_SHOOT), (true, SLOT_SHOOT2)] {
            let mut driver = HotPoseDriver::synthetic();
            let obs = Observation { life: (1, 2, 0), active: true, weapon: 1, weapon_set: SET_GRENADE,
                ..Default::default() };
            driver.frame(&obs, 0., &camera);
            driver.apply(ActionEvent::PrepareThrow { weapon: 1, set: SET_GRENADE, charged: false, high, no_fire_anim: false });
            for _ in 0..5 {
                driver.frame(&Observation { sprint: true, air: 1, ..obs }, 1./60., &camera);
            }
            assert_eq!(driver.controller.slot, expected_slot, "high={high}");
            assert_eq!(driver.controller.clip, driver.bank.sets[SET_GRENADE][expected_slot]);
            assert_eq!(driver.controller.holding, 1);
            let before_release = driver.controller.time;
            assert!(before_release > 0.0);
            driver.apply(ActionEvent::Throw { weapon: 1, set: SET_GRENADE, high, no_fire_anim: false });
            driver.frame(&obs, 1./60., &camera);
            assert_eq!(driver.controller.slot, expected_slot);
            assert!(driver.controller.time > before_release, "release notice must not restart the throw clip");
        }

        // NoFirstPersonFireAnim lowers arms via SLOT_HANDS_DOWN.
        let mut driver = HotPoseDriver::synthetic();
        let obs = Observation { life: (1, 2, 0), active: true, weapon: 1, weapon_set: SET_GRENADE, ..Default::default() };
        driver.frame(&obs, 0., &camera);
        driver.apply(ActionEvent::PrepareThrow { weapon: 1, set: SET_GRENADE, charged: false, high: false, no_fire_anim: true });
        driver.frame(&obs, 1./60., &camera);
        assert_eq!(driver.controller.slot, SLOT_HANDS_DOWN);
    }

    #[test]
    fn an_active_repair_in_the_first_checkpoint_needs_no_start_event() {
        let mut driver = fixture::HotPoseDriver::synthetic();
        let camera = Matrix4::default().elements;
        let obs = Observation { active: true, weapon: 1, weapon_set: SET_TOOL,
            repairing: true, ..Default::default() };
        driver.frame(&obs, 0., &camera);
        assert_eq!(driver.controller.slot, SLOT_REPAIR);
    }

    #[test]
    fn a_correction_uses_the_elapsed_reload_charge_release_and_repair_clocks() {
        use bfe_sim::combat::defs::{JsObj, WeaponClass, WeaponDefs};
        use bfe_sim::store::DefId;

        let id = DefId(1);
        let mut defs = WeaponDefs::default();
        defs.set(id, WeaponClass::new(std::rc::Rc::new(JsObj::default())));
        let mut row = bfe_sim::gen::Weapon::create(id, &defs, true);
        let mut view = fixture::admitted();
        let meta = &mut view.weapons[0];
        let mut driver = fixture::HotPoseDriver::synthetic();
        let camera = Matrix4::default().elements;
        let mut check = |phase: Option<(usize, f64)>, weapon_set, slot, seconds: f64| {
            let obs = Observation { active: true, weapon: 0, weapon_set,
                recovered_phase: phase, ..Default::default() };
            driver.frame(&obs, 2., &camera);
            assert_eq!(driver.controller.slot, slot);
            assert!((driver.controller.time - seconds).abs() < 1e-12);
        };
        row.limit = 0.94;
        row.reload_left = 0.75;
        check(meta.checkpoint_phase(&row), SET_TOOL, SLOT_RELOAD, 0.19);
        row.reload_left = 0.;
        meta.thrown = Some(ThrowStyle::ChargedGrenade);
        row.charging = true;
        row.held = 0.17;
        check(meta.checkpoint_phase(&row), SET_GRENADE, SLOT_CHARGE, 0.17);
        meta.thrown = Some(ThrowStyle::QuickGrenade);
        assert!(meta.holds_grenade_low());
        assert!(meta.checkpoint_phase(&row).is_none(), "an instant grenade stays low across correction");
        meta.thrown = Some(ThrowStyle::ChargedGrenade);
        // A high-charge grenade recovers SLOT_SHOOT2 from throw_time.
        row.charging = false;
        row.charge = 1.0;
        row.throw_time = 0.26;
        row.released = true;
        check(meta.checkpoint_phase(&row), SET_GRENADE, SLOT_SHOOT2, 0.26);
        // Low-charge grenade (<= 0.4) recovers SLOT_SHOOT.
        row.charge = 0.4;
        check(meta.checkpoint_phase(&row), SET_GRENADE, SLOT_SHOOT, 0.26);
        // Dispenser / detpack / remote with default FireAnim 0 recovers SLOT_SHOOT,
        // and FireAnim 1 recovers SLOT_SHOOT2; NoFirstPersonFireAnim recovers SLOT_HANDS_DOWN.
        meta.thrown = Some(ThrowStyle::QuickGrenade);
        assert!(meta.checkpoint_phase(&row).is_none());
        meta.thrown = Some(ThrowStyle::Underhand);
        row.charge = 1.0;
        check(meta.checkpoint_phase(&row), SET_GRENADE, SLOT_SHOOT, 0.26);
        meta.thrown = Some(ThrowStyle::Overhand);
        check(meta.checkpoint_phase(&row), SET_GRENADE, SLOT_SHOOT2, 0.26);
        meta.no_fire_anim = true;
        assert_eq!(meta.checkpoint_phase(&row), Some((SLOT_HANDS_DOWN, 0.26)));
        check(meta.checkpoint_phase(&row), SET_GRENADE, SLOT_HANDS_DOWN, 0.0);
        meta.no_fire_anim = false;
        row.throw_time = -1.;
        meta.thrown = None;
        meta.repair = true;
        row.firing = true;
        row.timer = 0.23;
        check(meta.checkpoint_phase(&row), SET_TOOL, SLOT_REPAIR, 0.23);
    }

    #[test]
    fn single_frame_lower_and_a_released_repair_return_to_idle() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let mut controller = Controller::new();
        let mut p = [Vector3::default(); MAX_BONES];
        let mut q = [Quaternion::default(); MAX_BONES];
        let mut obs = Observation { active: true, weapon: 0, weapon_set: SET_TOOL, ..Default::default() };
        let advance = |c: &mut Controller, o: &Observation, p: &mut _, q: &mut _| {
            c.step(o, 1.0/60.0, &bones, Some(0), &bank, &anims, p, q);
        };
        advance(&mut controller, &obs, &mut p, &mut q);
        controller.apply_event(ActionEvent::Shoot { weapon: 1, set: SET_TOOL, no_fire_anim: true }, &bank);
        for _ in 0..90 { advance(&mut controller, &obs, &mut p, &mut q); }
        assert_eq!((controller.slot, controller.holding), (SLOT_IDLE, 0));
        obs.repairing = true;
        controller.apply_event(ActionEvent::Repair { weapon: 0, set: SET_TOOL }, &bank);
        for _ in 0..180 { advance(&mut controller, &obs, &mut p, &mut q); }
        assert_eq!(controller.slot, SLOT_REPAIR);
        obs.repairing = false;
        advance(&mut controller, &obs, &mut p, &mut q);
        assert_eq!(controller.slot, SLOT_IDLE);
    }

    #[test]
    fn a_fired_secondary_keeps_its_shot_through_a_tick_without_an_active_secondary() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let mut ctrl = Controller::new();
        let mut pos = [Vector3::default(); MAX_BONES];
        let mut rot = [Quaternion::default(); MAX_BONES];
        let mut obs = Observation { life: (4, 2, 1), active: true, weapon: 1, weapon_set: SET_BAZOOKA,
            ..Default::default() };
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        ctrl.apply_event(ActionEvent::Shoot { weapon: 1, set: SET_BAZOOKA, no_fire_anim: false }, &bank);
        // For one observation the arsenal reports the primary while the fired secondary turns over.
        obs.weapon = 0;
        obs.weapon_set = SET_RIFLE;
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!((ctrl.slot, ctrl.holding), (SLOT_SHOOT, 1));
        obs.weapon = 1;
        obs.weapon_set = SET_BAZOOKA;
        obs.reloading = true;
        let shot_time = ctrl.time;
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_SHOOT);
        assert!(ctrl.time > shot_time, "the shot clip continues instead of restarting");
        // Once the shot ends, a published weapon change still lowers the arms first.
        obs.reloading = false;
        obs.weapon = 0;
        obs.weapon_set = SET_RIFLE;
        for _ in 0..120 {
            ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
            if ctrl.slot == SLOT_HANDS_DOWN { break; }
        }
        assert_eq!((ctrl.slot, ctrl.holding), (SLOT_HANDS_DOWN, 1));
    }

    #[test]
    fn jump_and_fall_end_gun_recoil_but_jet_flight_keeps_it() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let mut pos = [Vector3::default(); MAX_BONES];
        let mut rot = [Quaternion::default(); MAX_BONES];
        for (air, slot) in [(1, SLOT_JUMP), (2, SLOT_JUMP), (4, SLOT_SHOOT)] {
            let mut ctrl = Controller::new();
            let mut obs = Observation { life: (1, 1, 1), active: true, weapon: 0, weapon_set: SET_RIFLE, ..Default::default() };
            ctrl.step(&obs, 1. / 60., &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
            ctrl.apply_event(ActionEvent::Shoot { weapon: 0, set: SET_RIFLE, no_fire_anim: false }, &bank);
            obs.air = air;
            ctrl.step(&obs, 1. / 60., &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
            assert_eq!(ctrl.slot, slot);
        }
    }

    #[test]
    fn covers_sway_sprint_fire_no_fire_anim_reload_repair_grenade_jump_land_roll_and_zoom() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let mut ctrl = Controller::new();
        let mut pos = [Vector3::default(); MAX_BONES];
        let mut rot = [Quaternion::default(); MAX_BONES];

        // Start standing idle.
        let mut obs = Observation {
            life: (1, 1, 1),
            active: true,
            weapon: 0,
            weapon_set: SET_RIFLE,
            ..Default::default()
        };
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_IDLE);

        // Crouch walk vs sprint playback speed scaling (0.25 * max(v2/20, 1)).
        obs.posture = 1;
        obs.velocity = [0.0, 0.0, 2.5];
        ctrl.step(&obs, 0.1, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_RUN);
        let walk_t = ctrl.time;

        obs.posture = 0;
        obs.sprint = true;
        obs.velocity = [0.0, 0.0, 10.0];
        let before_sprint = ctrl.time;
        ctrl.step(&obs, 0.1, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        let sprint_delta = (ctrl.time - before_sprint).rem_euclid(bank.clips[ctrl.clip].duration);
        assert!(sprint_delta > walk_t * 3.5, "sprint rate {sprint_delta} should exceed walk {walk_t}");

        // Fire normal rifle -> SLOT_SHOOT; NoFirstPersonFireAnim -> SLOT_HANDS_DOWN.
        ctrl.apply_event(
            ActionEvent::Shoot { weapon: 0, set: SET_RIFLE, no_fire_anim: false },
            &bank,
        );
        assert_eq!(ctrl.slot, SLOT_SHOOT);
        ctrl.apply_event(
            ActionEvent::Shoot { weapon: 2, set: SET_RIFLE, no_fire_anim: true },
            &bank,
        );
        assert_eq!(ctrl.slot, SLOT_HANDS_DOWN);

        // Reload -> SLOT_RELOAD.
        ctrl.action = NONE;
        obs.reloading = true;
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_RELOAD);
        obs.reloading = false;

        // Fusion cutter repair -> SLOT_REPAIR.
        ctrl.apply_event(ActionEvent::Repair { weapon: 3, set: SET_TOOL }, &bank);
        assert_eq!(ctrl.slot, SLOT_REPAIR);
        ctrl.action = NONE;

        // Held grenade prepare -> SLOT_CHARGE, throw -> SLOT_SHOOT2.
        ctrl.apply_event(ActionEvent::PrepareThrow { weapon: 4, set: SET_GRENADE, charged: true, high: false, no_fire_anim: false }, &bank);
        assert_eq!(ctrl.slot, SLOT_CHARGE);
        ctrl.apply_event(ActionEvent::Throw { weapon: 4, set: SET_GRENADE, high: true, no_fire_anim: false }, &bank);
        assert_eq!(ctrl.slot, SLOT_SHOOT2);
        ctrl.action = NONE;
        ctrl.tossing = false;
        ctrl.holding = 0;
        ctrl.holding_set = SET_RIFLE;

        // Roll stays in first person: plays SLOT_JUMP; side roll cue triggers SLOT_JUMP_LAND.
        obs.velocity = [0.0, 0.0, 0.0];
        obs.rolling = true;
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_JUMP);
        assert!(ctrl.visible);
        obs.cue_seconds = 0.5;
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_JUMP_LAND);
        obs.cue_seconds = 0.0;
        obs.rolling = false;
        ctrl.forced_slot = NONE;
        ctrl.forced_left = 0.0;

        // Jump -> SLOT_JUMP, jetpack hover (air == 4) holds SLOT_JUMP, then landing -> SLOT_JUMP_LAND.
        obs.air = 1;
        ctrl.step(&obs, 0.25, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_JUMP);
        obs.air = 4;
        ctrl.step(&obs, 0.1, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_JUMP);
        obs.air = 0;
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.slot, SLOT_JUMP_LAND);

        // Zoom hides arms & weapon.
        obs.zoomed = true;
        let drawn = ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(drawn, NONE);
        assert!(!ctrl.visible);
    }

    #[test]
    fn smooth_interpolation_at_uncapped_frame_rates_60_144_500_hz() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        for hz in [60.0_f64, 144.0, 500.0] {
            let mut ctrl = Controller::new();
            let mut pos = [Vector3::default(); MAX_BONES];
            let mut rot = [Quaternion::default(); MAX_BONES];
            let obs = Observation {
                life: (1, 1, 1),
                active: true,
                weapon: 0,
                weapon_set: SET_RIFLE,
                velocity: [0.0, 0.0, 6.0],
                ..Default::default()
            };
            let dt = 1.0 / hz;
            let mut prev_y: Option<f64> = None;
            let mut changes = 0usize;
            for _ in 0..((hz * 0.25) as usize) {
                ctrl.step(&obs, dt, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
                let y = pos[1].y;
                if let Some(py) = prev_y {
                    if (y - py).abs() > 1e-7 {
                        changes += 1;
                    }
                    assert!((y - py).abs() < 0.02, "frame jump too large at {hz} Hz");
                }
                prev_y = Some(y);
            }
            assert!(
                changes >= ((hz * 0.2) as usize),
                "expected continuous sub-tick motion at {hz} Hz, saw {changes} changes"
            );
        }
    }

    #[test]
    fn the_same_perspective_rule_accepts_a_number_and_a_string() {
        let rule = |text| is_jedi_or_forced_third(&bfe_content::json::parse(text).unwrap());
        assert!(rule(r#"{"properties":[["ForceMode","1"]]}"#));
        assert!(rule(r#"{"properties":[["ForceMode",1]]}"#));
        assert!(rule(r#"{"ForceMode":1}"#));
        assert!(rule(r#"{"properties":[["9d1f5707",1]]}"#));
        assert!(!rule(r#"{"properties":[["ForceMode",1],["ForceMode","2"]]}"#));
    }

    #[test]
    fn jedi_and_force_mode_classes_are_excluded_from_first_person() {
        let jedi = bfe_content::json::parse(
            r#"{"parents":["com_jedi_default"],"properties":[["FirstPerson","a\\b;c"]]}"#,
        )
        .unwrap();
        assert!(is_jedi_or_forced_third(&jedi));

        let forced = bfe_content::json::parse(
            r#"{"parents":["base_infantry"],"properties":[["ForceMode","1"]]}"#,
        )
        .unwrap();
        assert!(is_jedi_or_forced_third(&forced));

        let soldier = bfe_content::json::parse(
            r#"{"parents":["base_infantry"],"properties":[["FirstPerson","a\\b;c"]]}"#,
        )
        .unwrap();
        assert!(!is_jedi_or_forced_third(&soldier));
    }

    #[test]
    fn side_roll_maps_left_and_right_only() {
        use bfe_sim::movement::soldier::swbf2::Roll;
        assert_eq!(side_roll_dive(None), 0.0);
        assert_eq!(
            side_roll_dive(Some(Roll { direction: RollDirection::Forward, elapsed: 0.1 })),
            0.0
        );
        assert_eq!(
            side_roll_dive(Some(Roll { direction: RollDirection::Left, elapsed: 0.1 })),
            -1.0
        );
        assert_eq!(
            side_roll_dive(Some(Roll { direction: RollDirection::Right, elapsed: 0.1 })),
            1.0
        );
    }

    /// A local battle's published side rolls and the camera motion they drive, frame by frame.
    struct RollDisplay {
        view: Views,
        receiver: Receiver,
        input: RollInput,
        motion: bfe_presentation::cameras::motion::Motion,
        keys: Vec<MotionKeys>,
        direction: RollDirection,
        /// The first tick of each roll.
        rolls: Vec<u32>,
        published: u32,
        speed: f64,
    }

    impl RollDisplay {
        const TICKS: u32 = 24;

        fn new(direction: RollDirection, rolls: &[u32], speed: f64) -> Self {
            let mut receiver = Receiver::new(json!({}));
            receiver.own = super::super::receiver::Own { id: 6., generation: 3., class: 1, alive: true, ..Default::default() };
            Self { view: fixture::admitted(), receiver, input: Default::default(), motion: bfe_presentation::cameras::motion::Motion::new(),
                keys: side_roll_curves(), direction, rolls: rolls.to_vec(), published: 0, speed }
        }

        /// One frame `dt` seconds after the last, showing the battle at the `shown` tick.
        fn frame(&mut self, dt: f64, shown: f64, eyes: bool) -> Vector3 {
            use bfe_sim::{movement::soldier::swbf2::Roll, units::infantry::Sample};
            while f64::from(self.published) < shown {
                self.published += 1;
                let roll = self.rolls.iter().filter_map(|start| self.published.checked_sub(*start)).find(|tick| *tick < Self::TICKS)
                    .map(|tick| Roll { direction: self.direction, elapsed: f64::from(tick + 1) / 60. });
                self.receiver.own.tick = f64::from(self.published);
                self.receiver.own.posture = usize::from(roll.is_some());
                self.receiver.infantry = Some(Sample { jump_count: 0, land_cooldown: 0., tumble: None, tumble_state: None, id: 6,
                    generation: 3., energy: 1., exhausted: false, sprint: false, sprint_time: None, roll, roll_seconds: 0.4,
                    combo: None, state_time: 0., anim_time: 0., blades_off: 0, turn_factor: 1., swing_turn: 0., saber: None,
                    combo_state: None, buttons_armed: 0, saber_locked: false });
                self.view.observe(&self.receiver);
            }
            let (dive, clock) = self.input.frame(self.view.side_roll(shown));
            self.motion.roll = clock;
            // The drawn body takes its posture from the later of the two ticks around the frame.
            let posture = self.receiver.own.posture;
            self.motion.update(dt, posture, 0, dive, Vector3::new(self.speed, 0., 0.), eyes, &self.keys);
            self.motion.offset()
        }
    }

    /// Three seconds of side rolls at `hz` by a soldier who was already moving, so his head
    /// bobs, and who stops after them: each frame's tick and the motion's eye offset.
    fn drawn_side_rolls(direction: RollDirection, rolls: &[u32], hz: f64) -> Vec<(f64, Vector3)> {
        let mut display = RollDisplay::new(direction, rolls, 6.);
        (1..=(3. * hz) as u32)
            .map(|frame| {
                let shown = f64::from(frame) * 60. / hz;
                if shown >= 110. { display.speed = 0.; }
                (shown, display.frame(1. / hz, shown, true))
            })
            .collect()
    }

    /// Invented curves: a side roll's camera motion of 0.6 s, longer than the roll itself, and a
    /// getting-up motion that would show if it played after one.
    pub(super) fn side_roll_curves() -> Vec<MotionKeys> {
        let mut keys: Vec<MotionKeys> = (0..7).map(|_| MotionKeys::default()).collect();
        for (key, side) in [(0, -0.2), (1, 0.2)] {
            keys[key] = MotionKeys {
                position: vec![[side, -0.4, 0.], [0.; 3]],
                slope: vec![[0.; 3]; 2],
                turn: vec![[0.; 3]; 2],
                turn_slope: vec![[0.; 3]; 2],
                time: vec![0.3, 0.3],
            };
        }
        keys[5] = MotionKeys {
            position: vec![[0., 0.9, 0.], [0.; 3]],
            slope: vec![[0.; 3]; 2],
            turn: vec![[0.; 3]; 2],
            turn_slope: vec![[0.; 3]; 2],
            time: vec![0.1, 0.1],
        };
        keys
    }

    #[test]
    fn a_side_roll_plays_its_whole_camera_motion_alone_and_returns_without_a_jump() {
        for (direction, side) in [(RollDirection::Left, -0.2), (RollDirection::Right, 0.2)] {
            for hz in [30.0_f64, 60., 144., 500.] {
                let drawn = drawn_side_rolls(direction, &[30], hz);
                let frame = 60. / hz;
                // These curves, joined from the top of the bob, move the eye less than 3.5 m/s.
                for pair in drawn.windows(2) {
                    let step = pair[0].1.distance_to(&pair[1].1);
                    assert!(step < 3.5 / hz, "{direction:?} at {hz} Hz: {step} m in the frame at tick {}", pair[1].0);
                }
                let at = |tick: f64| drawn.iter().find(|(shown, _)| *shown >= tick - 1e-9).unwrap().1;
                // First key: 0.3 s after the roll's first tick, to a frame. No bob on top of it.
                let low = drawn.iter().map(|(_, eye)| eye.y).fold(f64::INFINITY, f64::min);
                assert!((low + 0.4).abs() < 0.01, "{hz} Hz: lowest {low}");
                assert!((at(46.).x - side).abs() < 0.03, "{hz} Hz: {}", at(46.).x);
                // The roll's last tick is 53. Its motion is still bringing the eye back up.
                let end = at(55. + frame).y;
                assert!(end < -0.1, "{hz} Hz: the motion was cut at the roll's end: {end}");
                // Back at the eye with nothing left over, and never above the bob's 0.1 m.
                assert!(drawn.iter().all(|(_, eye)| eye.y < 0.13), "{hz} Hz: another motion played");
                assert!(drawn.last().unwrap().1.length() < 1e-9);
            }
        }
    }

    #[test]
    fn a_roll_held_into_the_next_restarts_the_camera_motion_at_every_frame_rate() {
        for hz in [24.0_f64, 30., 60., 144., 500.] {
            // One tick between the two rolls, which a slow display can step over.
            let drawn = drawn_side_rolls(RollDirection::Right, &[30, 55], hz);
            let low = |from: f64, to: f64| drawn.iter().filter(|(tick, _)| (from..to).contains(tick)).map(|(_, eye)| eye.y).fold(f64::INFINITY, f64::min);
            assert!((low(30., 55.) + 0.4).abs() < 0.05, "{hz} Hz: {}", low(30., 55.));
            assert!((low(68., 82.) + 0.4).abs() < 0.05, "{hz} Hz: {}", low(68., 82.));
            for pair in drawn.windows(2) {
                assert!(pair[0].1.distance_to(&pair[1].1) < 4. / hz, "{hz} Hz at tick {}", pair[1].0);
            }
        }
    }

    #[test]
    fn a_paused_battle_holds_the_side_rolls_camera_motion_where_it_was() {
        // In the roll (ticks 30 to 53), and in the part of the motion that follows it.
        for hold in [40.0_f64, 58.] {
            for hz in [30.0_f64, 60., 144.] {
                let mut played = RollDisplay::new(RollDirection::Left, &[30], 0.);
                let mut paused = RollDisplay::new(RollDirection::Left, &[30], 0.);
                for frame in 1..=(hz * 1.5) as u32 {
                    let shown = f64::from(frame) * 60. / hz;
                    let want = played.frame(1. / hz, shown, true);
                    let eye = paused.frame(1. / hz, shown, true);
                    assert!(eye.distance_to(&want) < 1e-9, "{hz} Hz, held at {hold}, tick {shown}");
                    if (shown - hold).abs() < 30. / hz {
                        assert!(eye.y < -0.1, "{hz} Hz: held in the motion, not at rest");
                        // Frames go on being drawn for five seconds while the battle stands still.
                        for _ in 0..(5. * hz) as u32 {
                            assert!(paused.frame(1. / hz, shown, true).distance_to(&eye) < 1e-9, "{hz} Hz, held at {hold}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn entering_first_person_during_a_side_roll_joins_its_camera_motion_in_progress() {
        for direction in [RollDirection::Left, RollDirection::Right] {
            for hz in [30.0_f64, 60., 144.] {
                let mut always = RollDisplay::new(direction, &[30], 0.);
                let mut switched = RollDisplay::new(direction, &[30], 0.);
                for frame in 1..=(hz * 1.5) as u32 {
                    let shown = f64::from(frame) * 60. / hz;
                    // His own eyes, the chase view, and his own eyes again within one roll.
                    let eyes = !(20. ..34.).contains(&shown) && !(38. ..44.).contains(&shown);
                    let want = always.frame(1. / hz, shown, true);
                    let eye = switched.frame(1. / hz, shown, eyes);
                    if eyes {
                        assert!(eye.distance_to(&want) < 1e-9, "{direction:?} at {hz} Hz, tick {shown}: {} for {}", eye.y, want.y);
                    } else {
                        assert_eq!(eye.length(), 0.);
                    }
                }
            }
        }
    }

    #[test]
    fn returning_to_first_person_after_a_side_roll_joins_what_is_left_of_its_camera_motion() {
        for direction in [RollDirection::Left, RollDirection::Right] {
            for hz in [30.0_f64, 60., 144.] {
                // The roll is over after tick 53 and its camera motion after tick 65.
                for back in [58.0_f64, 70.] {
                    let mut always = RollDisplay::new(direction, &[30], 0.);
                    let mut switched = RollDisplay::new(direction, &[30], 0.);
                    let mut first = None;
                    for frame in 1..=(hz * 1.5) as u32 {
                        let shown = f64::from(frame) * 60. / hz;
                        let eyes = !(52. ..back).contains(&shown);
                        let want = always.frame(1. / hz, shown, true);
                        let eye = switched.frame(1. / hz, shown, eyes);
                        if eyes {
                            assert!(eye.distance_to(&want) < 1e-9, "{direction:?} at {hz} Hz, tick {shown}: {} for {}", eye.y, want.y);
                            if shown >= back { first.get_or_insert(eye); }
                        } else {
                            assert_eq!(eye.length(), 0.);
                        }
                    }
                    let first = first.unwrap();
                    if back < 65. {
                        assert!(first.y < -0.1 && first.y > -0.15, "{direction:?} at {hz} Hz: joined at {}", first.y);
                        assert_eq!(first.x < 0., matches!(direction, RollDirection::Left), "{direction:?}: the wrong side");
                    } else {
                        assert_eq!(first.length(), 0., "{direction:?} at {hz} Hz: a finished motion played again");
                    }
                }
            }
        }
    }

    #[test]
    fn cross_side_weapon_model_and_missing_texture_fallback_resolve() {
        let empty = bfe_content::json::parse(r#"{}"#).unwrap();
        let primary = SideFiles {
            name: "side_a".into(),
            dir: "/sides/side_a".into(),
            units_file: bfe_content::json::parse(r#"{"textures":{}}"#).unwrap(),
            units: empty.clone(),
            items: empty.clone(),
            fire_points: empty.clone(),
            weapons: bfe_content::json::parse(r#"{"models":{},"firePoints":{}}"#).unwrap(),
            weapon_buf: Vec::new().into(),
            weapon_index_buf: Vec::new().into(),
            fx: None,
        };
        let fallback_side = SideFiles {
            name: "side_b".into(),
            dir: "/sides/side_b".into(),
            units_file: bfe_content::json::parse(r#"{"textures":{"Shared_Tex":"textures/shared_tex.png"}}"#).unwrap(),
            units: empty.clone(),
            items: empty.clone(),
            fire_points: empty,
            weapons: bfe_content::json::parse(r#"{"models":{"Proto_Blaster":[{"vertexCount":3}]},"firePoints":{"Proto_Blaster":[0.1,0.2,0.3]}}"#).unwrap(),
            weapon_buf: Vec::new().into(),
            weapon_index_buf: Vec::new().into(),
            fx: None,
        };
        let all_sides = [primary.clone(), fallback_side];
        let (owner, records) = find_model_records(&all_sides[0], &all_sides, "proto_blaster").unwrap();
        assert_eq!(owner.name, "side_b");
        assert_eq!(records.len(), 1);
        assert_eq!(weapon_fire_point(&all_sides[0], &all_sides, "proto_blaster", ""), Some([0.1, 0.2, 0.3]));
        assert_eq!(texture_in_side(&all_sides[1], "shared_tex").as_deref(), Some("sides/side_b/textures/shared_tex.png"));

        let mut played = primary;
        played.weapons = bfe_content::json::parse(r#"{"models":{"proto_blaster":[{}]},"firePoints":{"proto_blaster":[0.05,0.1,0.15]}}"#).unwrap();
        let sides = [played, all_sides[1].clone()];
        for (names, expected, muzzle) in [
            (r#"{"sides":["SIDE_B","side_a"]}"#, "side_b", [0.1, 0.2, 0.3]),
            (r#"{"sides":["side_a","side_b"]}"#, "side_a", [0.05, 0.1, 0.15]),
        ] {
            let mission = bfe_content::json::parse(names).unwrap();
            let ordered = weapon_sides(&sides, Some(&mission));
            let owner = weapon_owner(&sides[0], &ordered, "proto_blaster", "low");
            assert_eq!(find_model_records(owner, &sides, "proto_blaster").unwrap().0.name, expected);
            assert_eq!(weapon_fire_point(owner, &sides, "proto_blaster", "low"), Some(muzzle));
            for high in ["", "PROTO_BLASTER", "missing"] {
                assert_eq!(weapon_owner(&sides[0], &ordered, high, "proto_blaster").name, "side_a");
            }
        }
    }

    #[test]
    fn arm_looks_require_the_requested_package_and_compatible_loaded_rig() {
        let manifest = serde_json::json!({
            "winter-humanfp": {"source": "army\\snow;winter", "bank": "humanfp"},
            "pilot": {"source": "army\\pod;pilot", "bank": "humanfp", "kind": "cockpit"}
        });
        let rigs = manifest.as_object().unwrap();
        let loaded = ["summer", "winter-humanfp", "pilot"].map(|id| (id.to_owned(), 0));
        let select = |s| arm_look(s, 0, rigs, &loaded);
        assert_eq!(select("ARMY/Snow;Winter"), Some(1));
        assert_eq!(select("other/snow;winter"), None);
        assert_eq!(select("army/pod;pilot"), None);
        assert_eq!(select("winter"), None);
        assert_eq!(arm_look("army/snow;winter", 1, rigs, &loaded), None);
        assert_eq!(arm_look("army/snow;winter", 0, rigs, &[]), None);
    }

    // Two IDs that differ only in case, each with its own bank.
    #[test]
    fn a_class_plays_the_bank_its_own_rig_was_bound_to() {
        let rigs = [("Arms".to_string(), 0), ("arms".to_string(), 1)];
        let classes = json!({"side/one":{"rig":"arms","bank":"droidekafp","fov":70},"side/two":{"rig":"Arms","bank":"sbdroidfp","fov":70}});
        let record = bfe_content::json::parse(r#"{"properties":[["FirstPerson","pack;ARMS"]]}"#).unwrap();
        for (key, expected) in [("side/one", 1), ("side/two", 0), ("side/authored", 0)] {
            let bound = resolve_class_binding(key, 1, &record, classes.as_object().unwrap(), &rigs).unwrap().unwrap();
            assert_eq!((bound.rig, bound.bank), (expected, expected), "{key}");
        }
    }

    #[test]
    fn class_binding_falls_back_to_authored_first_person_rig_when_absent_from_manifest_classes() {
        let classes_obj = serde_json::Map::new();
        let rigs = [("proto_1st_rig".to_string(), 0)];
        let record = bfe_content::json::parse(
            r#"{"properties":[["FirstPersonFOV","65"],["FirstPerson","proto\\rig;Proto_1st_Rig"]]}"#,
        )
        .unwrap();
        let bound = resolve_class_binding(
            "native/proto_soldier",
            7,
            &record,
            &classes_obj,
            &rigs,
        )
        .unwrap()
        .expect("should bind via authored FirstPerson rig");
        assert_eq!((bound.registry, bound.rig, bound.bank), (7, 0, 0));
        assert!((bound.fov - 65.0_f64.to_radians()).abs() < 1e-12);

        let unknown = bfe_content::json::parse(
            r#"{"properties":[["FirstPerson","proto\\rig;missing_rig"]]}"#,
        )
        .unwrap();
        assert!(resolve_class_binding(
            "native/broken",
            8,
            &unknown,
            &classes_obj,
            &rigs,
        )
        .is_err());
        let broken = || resolve_class_binding("native/broken", 8, &unknown, &classes_obj, &rigs);
        let listed = json!({"native/broken": "first-person arms are not in the game or the add-on"});
        assert!(seen_from_behind_unless_bound(broken(), "native/broken", true, &listed).unwrap().is_none());
        assert!(seen_from_behind_unless_bound(broken(), "native/broken", true, &json!({})).is_err());
        assert!(seen_from_behind_unless_bound(broken(), "native/broken", true, &Value::Null).is_err());
        assert!(seen_from_behind_unless_bound(broken(), "native/broken", false, &Value::Null).unwrap().is_none());
    }

    #[test]
    fn first_person_shoot_action_yields_to_sprint_immediately() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let mut ctrl = Controller::new();
        let mut pos = [Vector3::default(); MAX_BONES];
        let mut rot = [Quaternion::default(); MAX_BONES];
        let mut obs = Observation {
            life: (1, 1, 1),
            active: true,
            weapon: 0,
            weapon_set: SET_RIFLE,
            velocity: [0.0, 0.0, 7.0],
            ..Default::default()
        };
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        ctrl.apply_event(
            ActionEvent::Shoot { weapon: 0, set: SET_RIFLE, no_fire_anim: false },
            &bank,
        );
        assert_eq!(ctrl.action, SLOT_SHOOT);
        assert_eq!(ctrl.slot, SLOT_SHOOT);

        obs.sprint = true;
        obs.velocity = [0.0, 0.0, 10.0];
        ctrl.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(ctrl.action, NONE, "sprint must end active 1P shoot action immediately");
        assert_eq!(ctrl.slot, SLOT_RUN, "1P arms must return to sprint run pose immediately");
    }

    #[test]
    fn first_person_reload_scales_to_authored_reload_time_without_looping() {
        let (bank, anims, bones) = synthetic_bank_and_anims();
        let reload_clip = bank.sets[SET_RIFLE][SLOT_RELOAD];
        let dur = bank.clips[reload_clip].duration;
        assert!(dur > 0.0);

        // Slower than authored clip (2.0 s): midpoint at 1.0 s, clamps at end instead of wrapping.
        let mut slow = Controller::new();
        let mut pos = [Vector3::default(); MAX_BONES];
        let mut rot = [Quaternion::default(); MAX_BONES];
        let mut obs = Observation {
            life: (1, 1, 1),
            active: true,
            weapon: 0,
            weapon_set: SET_RIFLE,
            reloading: true,
            reload_time: 2.0,
            ..Default::default()
        };
        slow.step(&obs, 0.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(slow.slot, SLOT_RELOAD);
        slow.step(&obs, 1.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert!((slow.time - dur * 0.5).abs() < 1e-9, "slow reload midpoint: {}", slow.time);
        slow.step(&obs, 1.5, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert!((slow.time - dur).abs() < 1e-9, "slow reload must hold final frame without looping: {}", slow.time);

        // Faster than authored clip (0.25 s): reaches midpoint at 0.125 s.
        let mut fast = Controller::new();
        obs.reload_time = 0.25;
        fast.step(&obs, 0.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        fast.step(&obs, 0.125, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert!((fast.time - dur * 0.5).abs() < 1e-9, "fast reload midpoint: {}", fast.time);

        // Checkpoint recovery scales elapsed seconds into the reload clip using reload_time.
        let mut recovered = Controller::new();
        obs.reload_time = 2.0;
        obs.recovered_phase = Some((SLOT_RELOAD, 1.0));
        recovered.step(&obs, 1.0 / 60.0, &bones, Some(0), &bank, &anims, &mut pos, &mut rot);
        assert_eq!(recovered.slot, SLOT_RELOAD);
        assert!((recovered.time - dur * 0.5).abs() < 1e-9, "recovered reload midpoint: {}", recovered.time);
    }

    fn step_pose(tick: f64, velocity: [f64; 3], air: u8, roll: Option<bfe_sim::movement::soldier::swbf2::Roll>) -> bfe_sim::client::Swbf2StepPose {
        bfe_sim::client::Swbf2StepPose {
            tick,
            position: [0., 0., tick * 0.05],
            velocity,
            aim_yaw: 0.,
            aim_pitch: 0.,
            posture: usize::from(roll.is_some()),
            air,
            sprint: false,
            roll,
            zoomed: false,
        }
    }

    #[test]
    fn predicted_arms_and_side_roll_stay_smooth_at_low_frame_rates_and_through_back_to_back_rolls() {
        use bfe_presentation::cameras::motion::Motion;
        use bfe_sim::movement::soldier::swbf2::Roll;
        let keys = side_roll_curves();
        let roll_at = |tick: u32| -> Option<Roll> {
            for start in [30u32, 55] {
                if (start..start + 24).contains(&tick) {
                    return Some(Roll {
                        direction: RollDirection::Right,
                        elapsed: f64::from(tick - start + 1) / 60.,
                    });
                }
            }
            None
        };
        let identity = Matrix4::default().elements;
        for hz in [24.0_f64, 30., 60., 120., 144.] {
            let mut view = fixture::admitted();
            let mut receiver = Receiver::new(json!({}));
            receiver.own = super::super::receiver::Own {
                id: 6., generation: 3., class: 1, alive: true, tick: 1., ..Default::default()
            };
            receiver.own_fact[r::WEAPON] = 5.;
            let mut input = RollInput::default();
            let mut motion = Motion::new();
            let mut published = 0u32;
            let mut samples = Vec::new();
            let mut saw_roll_cue = false;
            for frame in 1..=(hz * 2.0) as u32 {
                let shown = f64::from(frame) * 60. / hz;
                let newest = (shown.ceil() as u32).max(1);
                let mut steps = Vec::new();
                for tick in published..=newest {
                    steps.push(step_pose(f64::from(tick), [0., 0., 0.], 0, roll_at(tick)));
                }
                published = newest;
                // Keep authoritative world tick trailing by 4 ticks (~67 ms), as in play.
                receiver.own.tick = f64::from(newest.saturating_sub(4)).max(1.);
                receiver.clock.shown = (shown - 4.).max(0.);
                view.observe_predicted_steps(&receiver, &steps, &[], [0.; 2], None, true, &[], None);
                if (30..=36).contains(&newest) && view.controller.forced_slot == SLOT_JUMP_LAND {
                    saw_roll_cue = true;
                }
                let (dive, clock) = input.frame(view.side_roll(shown));
                motion.roll = clock;
                motion.update(1. / hz, 0, 0, dive, Vector3::new(0., 0., 0.), true, &keys);
                view.pose_at(shown, &identity, false);
                assert!(view.hand_world().is_some(), "{hz} Hz frame {frame}: arms missing");
                samples.push((shown, motion.offset()));
            }
            assert!(saw_roll_cue, "{hz} Hz: roll cue was clobbered by multi-tick step");
            let first_peak = samples.iter().filter(|(t, _)| (29. ..54.).contains(t)).map(|(_, o)| o.y).fold(0., f64::min);
            let second_peak = samples.iter().filter(|(t, _)| (54. ..95.).contains(t)).map(|(_, o)| o.y).fold(0., f64::min);
            let settled = samples.last().unwrap().1.length();
            assert!(first_peak < -0.35 && second_peak < -0.35, "{hz} Hz: peaks ({first_peak}, {second_peak})");
            assert!(settled < 1e-9, "{hz} Hz: roll motion did not settle cleanly: {settled}");
            // Check no mid-roll backward jump between consecutive frames after the second roll starts.
            for pair in samples.windows(2) {
                let step = pair[0].1.distance_to(&pair[1].1);
                assert!(step < 0.25, "{hz} Hz jump {step} between ticks {:.2} and {:.2}", pair[0].0, pair[1].0);
            }
        }
    }

    #[test]
    fn predicted_arms_ignore_brief_stair_drops_and_trigger_predicted_landing() {
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 1., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        // Steady run followed by a 2-tick stair step (air=2, small downward speed): no landing cue.
        for tick in 1..=15u32 {
            let (air, vy) = if (10..=11).contains(&tick) { (2, -1.2) } else { (0, 0.) };
            let steps = [step_pose(f64::from(tick - 1), [0., 0., 5.], 0, None), step_pose(f64::from(tick), [0., vy, 5.], air, None)];
            view.observe_predicted_steps(&receiver, &steps, &[], [0.; 2], None, true, &[], None);
            assert_ne!(view.controller.forced_slot, SLOT_JUMP_LAND, "stair drop triggered landing cue at tick {tick}");
        }
        // Real jump (air=1) landing at tick 25 triggers SLOT_JUMP_LAND on the exact predicted tick.
        for tick in 16..=25u32 {
            let (air, vy) = if tick < 25 { (1, -4.5) } else { (0, 0.) };
            let steps = [step_pose(f64::from(tick), [0., vy, 5.], air, None)];
            view.observe_predicted_steps(&receiver, &steps, &[], [0.; 2], None, true, &[], None);
            if tick == 25 {
                assert_eq!(view.controller.forced_slot, SLOT_JUMP_LAND, "predicted landing must cue on touchdown tick");
            }
        }
    }

    #[test]
    fn predicted_arms_tolerate_corrections_and_mid_roll_shifts_without_jitter() {
        use bfe_presentation::cameras::motion::Motion;
        use bfe_sim::movement::soldier::swbf2::Roll;
        let keys = side_roll_curves();
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 1., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        let mut input = RollInput::default();
        let mut motion = Motion::new();
        // Start roll at tick 10 (roll_start = 9.0).
        for tick in 8..=15u32 {
            let roll = (tick >= 10).then(|| Roll {
                direction: RollDirection::Left,
                elapsed: f64::from(tick - 9) / 60.,
            });
            let steps = [step_pose(f64::from(tick), [0., 0., 0.], 0, roll)];
            view.observe_predicted_steps(&receiver, &steps, &[], [0.; 2], None, true, &[], None);
            let (dive, clock) = input.frame(view.side_roll(f64::from(tick)));
            motion.roll = clock;
            motion.update(1. / 60., 0, 0, dive, Vector3::new(0., 0., 0.), true, &keys);
        }
        let before = motion.offset();
        // Simulate an online correction: replays ticks 12..=16 AND shifts roll.elapsed back by 2 ticks.
        let mut corrected = Vec::new();
        for tick in 12..=16u32 {
            let roll = Some(Roll {
                direction: RollDirection::Left,
                elapsed: f64::from(tick - 11) / 60.,
            });
            corrected.push(step_pose(f64::from(tick), [0., 0., 0.], 0, roll));
        }
        view.observe_predicted_steps(&receiver, &corrected, &[], [0.; 2], None, true, &[], None);
        let (roll_after, _) = view.side_roll(16.).unwrap();
        assert_eq!(roll_after.unwrap().start, 9.0, "mid-roll correction shift must preserve roll start");
        let (dive, clock) = input.frame(view.side_roll(16.));
        motion.roll = clock;
        motion.update(1. / 60., 0, 0, dive, Vector3::new(0., 0., 0.), true, &keys);
        assert!(motion.offset().distance_to(&before) < 0.08, "mid-roll correction jumped tilt");
        assert!(motion.offset().y <= before.y + 1e-6, "mid-roll correction restarted roll curve");
    }

    #[test]
    fn a_side_roll_during_a_reload_does_not_start_the_reload_again() {
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        let mut time = 0.;
        for tick in 45..=80u32 {
            let reload_left = if tick < 50 { 0. } else { f64::from(110 - tick) / 60. };
            let rows = [bfe_sim::gen::Weapon {
                def: bfe_sim::store::DefId(1), throw_time: -1., reload_left, limit: 1., ..Default::default()
            }];
            let roll = (tick >= 60).then(|| bfe_sim::movement::soldier::swbf2::Roll {
                direction: RollDirection::Left,
                elapsed: f64::from(tick - 59) / 60.,
            });
            let steps = [step_pose(f64::from(tick), [0.; 3], 0, roll)];
            view.observe_predicted_steps(&receiver, &steps, &rows, [0.; 2], None, true, &[], None);
            if tick >= 50 {
                assert_eq!(view.controller.slot, SLOT_RELOAD, "tick {tick}");
                assert!(view.controller.time > time, "the reload began again at tick {tick}");
                time = view.controller.time;
            }
        }
    }

    /// A held roll goes straight from one roll into the next: each plays the arms' clip.
    #[test]
    fn back_to_back_side_rolls_each_start_the_arms_clip() {
        let mut view = fixture::admitted();
        view.motion_time = [55. / 60.; 7];
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        let rows = [bfe_sim::gen::Weapon { def: bfe_sim::store::DefId(1), throw_time: -1., ..Default::default() }];
        let mut starts = Vec::new();
        let mut time = f64::INFINITY;
        for tick in 45..=200u32 {
            let roll = (tick >= 50).then(|| bfe_sim::movement::soldier::swbf2::Roll {
                direction: RollDirection::Left,
                elapsed: f64::from((tick - 50) % 50) / 60.,
            });
            let steps = [step_pose(f64::from(tick), [0.; 3], 0, roll)];
            view.observe_predicted_steps(&receiver, &steps, &rows, [0.; 2], None, true, &[], None);
            if tick >= 50 {
                assert_eq!(view.controller.slot, SLOT_JUMP_LAND, "tick {tick}");
                if view.controller.time < time { starts.push(tick); }
                time = view.controller.time;
            }
        }
        assert_eq!(starts, [50, 100, 150, 200]);
    }

    /// A mine's throw starts with the prediction, plays once, and neither its release nor the
    /// server's notices of both, a round trip later, begin it again.
    #[test]
    fn a_predicted_throw_starts_on_its_own_tick_and_plays_once() {
        let mut view = fixture::admitted();
        view.weapons[1].thrown = Some(ThrowStyle::Underhand);
        view.weapons[1].set = SET_GRENADE;
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        let gun = |def, throw_time| bfe_sim::gen::Weapon { def: bfe_sim::store::DefId(def), throw_time, ..Default::default() };
        let mut time = 0.;
        for tick in 45..=75u32 {
            // The press is on tick 50; the mine leaves the hand on tick 60 and the throw ends on tick 70.
            let throwing = (50..70).contains(&tick);
            let rows = [gun(1, -1.), gun(2, if throwing { f64::from(tick - 50) / 60. } else { -1. })];
            receiver.own.tick = f64::from(tick - 5);
            for (at, notice) in [
                (62, br#"{"kind":"weaponAction","action":"shoot","prepare":true,"ownerId":6,"ownerGeneration":3}"#.as_slice()),
                (72, br#"{"kind":"shot","ownerId":6,"ownerGeneration":3,"weaponId":8}"#.as_slice()),
            ] {
                if tick == at {
                    let mut row = [0.; r::STRIDE];
                    row[r::KIND] = k::COMBAT as f64;
                    row[r::SCHEMA] = 8.;
                    row[r::ID] = f64::from(at);
                    row[r::GENERATION] = 1.;
                    row[r::TICK] = receiver.own.tick;
                    receiver.publications.push(&row, notice);
                }
            }
            let steps = [step_pose(f64::from(tick), [0.; 3], 0, None)];
            view.observe_predicted_steps(&receiver, &steps, &rows, [0.; 2], None, false, &[], None);
            if throwing {
                assert_eq!((view.controller.slot, view.controller.holding), (SLOT_SHOOT, 1), "tick {tick}");
                assert!(view.controller.time > time, "the throw began again at tick {tick}");
                time = view.controller.time;
            } else if tick >= 70 {
                assert!(view.controller.slot != SLOT_SHOOT || view.controller.time > time, "the throw began again at tick {tick}");
                time = view.controller.time;
            }
        }
    }

    /// The arms are observed twice in a frame, by the camera and as they are drawn.
    #[test]
    fn a_stealth_field_plays_its_devices_fire_clip_once_and_has_no_muzzle_flash() {
        use super::super::replay::StealthDevice;
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        let device = StealthDevice { def: 0, weapon: 5, channel: 0 };
        let mut time = 0.;
        for tick in 45..=52u32 {
            let pressed = tick == 48;
            let serial = u32::from(tick >= 48);
            let steps = [step_pose(f64::from(tick), [0.; 3], 0, None)];
            for _ in 0..2 {
                view.switch_stealth_on(serial, pressed.then_some(device));
                view.observe_predicted_steps(&receiver, &steps, &[], [0.; 2], None, true, &[], None);
            }
            assert_eq!(view.controller.slot == SLOT_SHOOT, tick >= 48, "tick {tick}");
            if tick >= 48 {
                assert!(view.controller.time > time, "the clip began again at tick {tick}");
                time = view.controller.time;
            }
            assert!(view.last_flash.is_none());
        }
    }

    #[test]
    fn predicted_arms_fall_back_cleanly_to_authoritative_observations_when_unpredicted() {
        let mut view = fixture::admitted();
        let mut receiver = Receiver::new(json!({}));
        receiver.own = super::super::receiver::Own {
            id: 6., generation: 3., class: 1, alive: true, tick: 40., ..Default::default()
        };
        receiver.own_fact[r::WEAPON] = 5.;
        let steps = [step_pose(44., [0., 0., 0.], 0, None), step_pose(45., [0., 0., 5.], 0, None)];
        view.observe_predicted_steps(&receiver, &steps, &[], [0.; 2], None, true, &[], None);
        assert!(view.is_predicted());
        assert_eq!(view.poses.last_tick(), Some(45.));
        // Transition to unpredicted (e.g. local Space hangar): resets cleanly to world tick 40.
        receiver.clock.shown = 40.;
        view.observe(&receiver);
        assert!(!view.is_predicted());
        assert_eq!(view.poses.last_tick(), Some(40.));
    }
}
