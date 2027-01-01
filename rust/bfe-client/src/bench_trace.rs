//! The parts of `BFE_BENCH` the battle's own code reads: its settings, the fixed comparison view
//! and the log of what each drawn frame showed (`drawn=PATH`).
use std::{
    fs::File,
    io::{BufWriter, Write},
};

pub(crate) fn value(key: &str) -> Option<String> {
    let query = std::env::var("BFE_BENCH").ok()?;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, value)| *name == key && !value.is_empty())
        .map(|(_, value)| value.to_string())
}

/// `fx=name,name,...`: effect groups the battle plays ahead of the camera
/// in turn, every 3 s, for side-by-side captures, with an `fx-count` line
/// every 10 s. Present (even empty) turns the count lines on.
pub(crate) fn fx() -> Option<Vec<String>> {
    let query = std::env::var("BFE_BENCH").ok()?;
    let list = query.split('&').filter_map(|pair| pair.split_once('=')).find(|(name, _)| *name == "fx")?.1;
    Some(list.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect())
}

/// A fixed drawn view for map comparisons; simulation and player input stay live.
/// `view=FILE` in BFE_BENCH reads the reference camera's numeric matrices.
pub(crate) fn apply_view(view: &mut crate::scene::View) -> bool {
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let Some(path) = PATH.get_or_init(|| value("view")) else { return false };
    #[derive(serde::Deserialize)]
    struct Shot { projection: [f64; 16], inverse: [f64; 16], position: [f64; 3] }
    let Some(shot) = std::fs::read(path).ok()
        .and_then(|bytes| serde_json::from_slice::<Shot>(&bytes).ok()) else { return false };
    if !shot.projection.iter().chain(&shot.inverse).chain(&shot.position).all(|v| v.is_finite()) { return false; }
    view.values[..16].copy_from_slice(&shot.projection);
    view.values[16..32].copy_from_slice(&shot.inverse);
    let at = bfe_render::shader::FRAME_OFFSETS[bfe_render::shader::FRAME_MEMBERS.iter()
        .position(|(name, _)| *name == "cameraPosition").unwrap()];
    view.values[at..at + 3].copy_from_slice(&shot.position);
    true
}

/// Returns whether a fixed comparison view replaced the camera.
pub(crate) fn apply_camera(camera: &mut crate::scene::MapCamera) -> bool {
    let mut view = *camera.snapshot();
    let fixed = apply_view(&mut view);
    if fixed {
        camera.drawn_view(view);
    }
    fixed
}

/// `drawn=PATH`: what each drawn frame showed, one JSON line per frame, to
/// count how often the picture really changes. `t` is milliseconds since the
/// first line, `tick` the newest simulation tick heard, `own` the player's
/// unit, `mouse` the mouse counts received before the frame began,
/// `cam` a digest of the camera matrices with the eye and the view
/// direction, `rec` every unit, vehicle, turret and other moving model as
/// `[kind, id, part, x, y, z, digest of its matrix and bones]` (kind 2 unit,
/// 3 vehicle, 4 turret, 0 other), `fx` the effect draws, `hud` the reticle,
/// the marker, the minimap's player and a digest of every HUD quad, and
/// `arms` the first person model.
struct Drawn {
    out: BufWriter<File>,
    started: std::time::Instant,
    mouse: [f64; 2],
    tick: f64,
    own: f64,
    own_gen: f64,
}
static DRAWN: std::sync::OnceLock<Option<std::sync::Mutex<Drawn>>> = std::sync::OnceLock::new();

fn drawn_log() -> Option<std::sync::MutexGuard<'static, Drawn>> {
    DRAWN
        .get_or_init(|| {
            let file = File::create(value("drawn")?).ok()?;
            Some(std::sync::Mutex::new(Drawn {
                out: BufWriter::new(file),
                started: std::time::Instant::now(),
                mouse: [0.; 2],
                tick: 0.,
                own: 0.,
                own_gen: 0.,
            }))
        })
        .as_ref()?
        .lock()
        .ok()
}

fn digest(mut hash: u64, bytes: impl Iterator<Item = u64>) -> u64 {
    for word in bytes {
        hash = (hash ^ word).wrapping_mul(0x100_0000_01b3);
    }
    hash
}
const DIGEST: u64 = 0xcbf2_9ce4_8422_2325;

fn record_digest(bridge: &crate::render_bridge::Bridge, record: usize) -> u64 {
    use bfe_render::instances as draw;
    let row = &bridge.r.core.input[draw::IN_RECORDS + record * draw::REC_STRIDE..][..draw::REC_STRIDE];
    let hash = digest(DIGEST, row[draw::REC_WORLD..draw::REC_WORLD + 16].iter().map(|v| v.to_bits()));
    let (at, count) = (row[draw::REC_BONE_AT] as usize, row[draw::REC_BONES] as usize);
    let bones = bridge.r.core.bones.get(at * 16..(at + count) * 16).unwrap_or(&[]);
    digest(hash, bones.iter().map(|v| u64::from(v.to_bits())))
}

/// What the frame about to be drawn began with: the mouse counts received so far, the newest tick
/// heard and the player's unit, in an Instant Action battle or an online one.
pub(crate) fn drawn_note(mouse: [f64; 2], tick: f64, own: f64, own_gen: f64) {
    if let Some(mut log) = drawn_log() {
        log.mouse = mouse;
        log.tick = tick;
        log.own = own;
        log.own_gen = own_gen;
    }
}

/// Ends the frame's line with the first person model's records, digested while they are in the instance list.
pub(crate) fn drawn_arms(bridge: &crate::render_bridge::Bridge, records: usize) {
    let Some(mut log) = drawn_log() else { return };
    let arms = (0..records).fold(DIGEST, |hash, record| digest(hash, [record_digest(bridge, record)].into_iter()));
    let _ = writeln!(log.out, r#","arms":"{arms:x}"}}"#);
}

/// Logs one drawn menu, setup, or battle-pause frame when `BFE_BENCH` has `drawn=PATH`.
pub(crate) fn drawn_menu(phase: &str, screen: &str, leaving: &str, step_ms: f32, present_ms: f32) {
    let Some(mut log) = drawn_log() else { return };
    let t = log.started.elapsed().as_secs_f64() * 1000.;
    let _ = writeln!(
        log.out,
        r#"{{"t":{t:.3},"phase":"{phase}","screen":"{screen}","leaving":"{leaving}","stepMs":{step_ms:.2},"presentMs":{present_ms:.2}}}"#
    );
}

/// One line for the frame being drawn: `first..records` are the instance records of everything that can move.
pub(crate) fn drawn(
    bridge: &crate::render_bridge::Bridge,
    view: &[f64],
    first: usize,
    records: usize,
    characters: Option<&crate::characters::Characters>,
) {
    use bfe_render::{effects as fx, hud_model::layout::HudFrame as h, instances as draw};
    let Some(mut log) = drawn_log() else { return };
    let log = &mut *log;
    let t = log.started.elapsed().as_secs_f64() * 1000.;
    let camera = digest(DIGEST, view[..32].iter().map(|v| v.to_bits()));
    let mut world = three::Matrix4::default();
    world.elements.copy_from_slice(&view[16..32]);
    world.invert();
    let e = world.elements;
    let _ = write!(
        log.out,
        r#"{{"t":{t:.3},"tick":{},"own":{},"mouse":[{},{}],"cam":"{camera:x}","eye":[{},{},{}],"look":[{},{},{}],"rec":["#,
        log.tick, log.own, log.mouse[0], log.mouse[1], e[12], e[13], e[14], -e[8], -e[9], -e[10]
    );
    for record in first..records {
        let row = &bridge.r.core.input[draw::IN_RECORDS + record * draw::REC_STRIDE..][..draw::REC_STRIDE];
        let id = row[draw::REC_MOTION_ID] as u64;
        let _ = write!(
            log.out,
            r#"{}[{},{},{},{:.5},{:.5},{:.5},"{:x}"]"#,
            if record == first { "" } else { "," },
            id >> 32,
            id & 0xffff_ffff,
            row[draw::REC_MOTION_PART],
            row[draw::REC_WORLD + 12],
            row[draw::REC_WORLD + 13],
            row[draw::REC_WORLD + 14],
            record_digest(bridge, record)
        );
    }
    let effects = &bridge.r.effects;
    let draws = (effects.input[fx::IN_DRAWS] as usize).min(fx::MAX_DRAWS);
    let mut particles = digest(DIGEST, effects.input[..fx::DRAW_AT + draws * fx::DRAW_STRIDE].iter().map(|v| v.to_bits()));
    particles = digest(particles, effects.data.iter().map(|v| u64::from(v.to_bits())));
    particles = digest(particles, effects.matrices.iter().map(|v| v.to_bits()));
    let hud = &bridge.hud_model;
    let quads = digest(DIGEST, hud.batch.position[..(hud.batch.count * 12).min(hud.batch.position.len())].iter().map(|v| u64::from(v.to_bits())));
    let x = &hud.input;
    let _ = write!(
        log.out,
        r#"],"fx":"{particles:x}","hud":[{},{},{},{},{},{},{},"{quads:x}"]"#,
        x[h::RETICLE_X], x[h::RETICLE_Y], x[h::MARKER_X], x[h::MARKER_Y], x[h::PLAYER_X], x[h::PLAYER_Z], x[h::PLAYER_YAW]
    );
    if let Some(clip) = characters.and_then(|c| c.own_clip((log.own as u32, log.own_gen as u32))) {
        let _ = write!(
            log.out,
            r#","anim2":{{"clip":"{}","action":"{}","crc":"{:08x}","t":{:.5},"dur":{:.4},"rate":{:.3},"blend":{:.3},"blendP":{:.4},"shown":{:.4}}}"#,
            clip.name, clip.action, clip.crc, clip.time, clip.duration, clip.rate, clip.blend, clip.blend_progress, clip.shown
        );
    }
    if let Some(wp) = characters.and_then(|c| c.own_weapon_pose((log.own as u32, log.own_gen as u32))) {
        let head = wp.head_y.filter(|y| y.is_finite()).map_or_else(|| "null".into(), |y| format!("{y:.4}"));
        let _ = write!(
            log.out,
            r#","weaponBone":{{"pos":[{:.4},{:.4},{:.4}],"dir":[{:.5},{:.5},{:.5}],"headY":{head},"yaw":{:.5},"pitch":{:.5}}}"#,
            wp.position[0], wp.position[1], wp.position[2],
            wp.forward[0], wp.forward[1], wp.forward[2],
            wp.yaw, wp.pitch,
        );
    }
    if let Some(ab) = characters.and_then(|c| c.own_aim_bones((log.own as u32, log.own_gen as u32))) {
        let _ = write_aim_bones(&mut log.out, &ab);
    }
}

pub(crate) fn write_aim_bones<W: Write>(out: &mut W, bones: &crate::characters::AimBones) -> std::io::Result<()> {
    out.write_all(br#","aimBones":["#)?;
    for (idx, quat) in bones.quats.iter().enumerate() {
        if idx != 0 {
            out.write_all(b",")?;
        }
        match quat {
            Some([x, y, z, w]) if x.is_finite() && y.is_finite() && z.is_finite() && w.is_finite() => {
                write!(out, "[{x:.5},{y:.5},{z:.5},{w:.5}]")?;
            }
            _ => out.write_all(b"null")?,
        }
    }
    out.write_all(b"]")
}

