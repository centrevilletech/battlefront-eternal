//! Full-roster 2004 vehicle seat & stationary turret reticle-vs-shot audit.

// A test's own measuring, never part of a battle: the host's math will do (clippy.toml).
#![allow(clippy::disallowed_methods)]

use super::*;
use crate::vehicles::pose::eye_on_hull;
use crate::vehicles::{BodyId, Ground, Hit, Polygon, SpringPolygons, VehicleWorld};
use crate::world::admit::{admit, string_text, Options};
use bfe_content::odf::{num, setting, split_space, to_text};
use bfe_content::value::Value;
use bfe_family::GameFamily;
use bfe_presentation::camera_effects::Gunner;
use bfe_presentation::cameras::math::V8;
use bfe_presentation::cameras::{Cast, Content as CameraContent, Phase as CameraPhase};
use bfe_presentation::layout::{camera_frame as cf, camera_output as co, VERSION as CAM_VERSION};
use bfe_presentation::visual_effects_layout::gunner_frame as gf;
use std::collections::BTreeSet;
use three::{Euler, EulerOrder, Matrix4, Quaternion, Vector3};

const DEG: f64 = std::f64::consts::PI / 180.0;

struct OpenSky;
impl Cast for OpenSky {
    fn cast(&mut self, _origin: Vector3, _direction: Vector3, _far: f64, _static_only: bool) -> Option<f64> {
        None
    }
}

struct PlaneWorld {
    point: Vector3,
    normal: Vector3,
}
impl VehicleWorld for PlaneWorld {
    fn cast(&mut self, origin: &Vector3, dir: &Vector3, max_dist: f64, _ignore: Option<BodyId>) -> Option<Hit> {
        let denom = dir.dot(&self.normal);
        if denom.abs() < 1e-9 {
            return None;
        }
        let mut diff = self.point;
        diff.sub(origin);
        let t = diff.dot(&self.normal) / denom;
        if t > 0.01 && t <= max_dist {
            let mut p = *origin;
            p.add_scaled_vector(dir, t);
            return Some(Hit { distance: t, point: p, normal: self.normal, body: Some(0), terrain: false });
        }
        None
    }
    fn push_walls(&mut self, _: usize, _: &[Vector3], _: f64, _: &Quaternion, _: Option<&Quaternion>, _: &Vector3, _: &mut Vector3, _: &mut Vector3, _: bool, _: Option<([f64; 3], [f64; 3])>) -> (bool, f64) { (false, 0.0) }
    fn ground(&mut self, _x: f64, _z: f64, _top: f64) -> Option<Ground> {
        Some(Ground { height: 0.0, normal: Vector3::new(0.0, 1.0, 0.0) })
    }
    fn spring_polygons<'a>(&'a mut self, _: usize, _: usize, _: &Vector3, _: f64, _: &'a mut Vec<Polygon>) -> SpringPolygons<'a> {
        SpringPolygons::Recorded(&[])
    }
    fn move_body(&mut self, _: BodyId, _: &Matrix4) {}
    fn enable_body(&mut self, _: BodyId, _: bool) {}
    fn body_enabled(&mut self, _: BodyId) -> bool { false }
    fn water_over(&mut self, _: f64, _: f64) -> bool { false }
    fn water_level(&mut self) -> f64 { 0.0 }
    fn has_water(&mut self) -> bool { false }
    fn in_death_region(&mut self, _: &Vector3) -> bool { false }
    fn damaged(&mut self, _: usize, _: f64, _: &crate::gen::OrdnanceOwner) {}
    fn destroyed_crew(&mut self, _: usize) {}
    fn destroyed(&mut self, _: usize) {}
    fn explosion(&mut self, _: usize, _: bool, _: &Vector3) {}
    fn effect(&mut self, _: &str, _: &Vector3) {}
    fn raycast_units(&mut self, _: &Vector3, _: &Vector3, _: f64) -> Option<f64> { None }
    fn clock(&mut self) -> f64 { 0.0 }
    fn tow_released(&mut self, _: usize, _: &str) {}
}

#[derive(Clone, Copy)]
struct SeatCam {
    eye: [f64; 3],
    center: [f64; 3],
    offset: [f64; 3],
    tilt: f64,
    first: f64,
    third: f64,
    rates: [f64; 6],
    aim: f64,
    turret: bool,
}

fn parse_vec(v: Option<&Value>) -> Option<[f64; 3]> {
    let v = v.filter(|x| !x.is_null())?;
    let text = to_text(Some(v));
    let parts: Vec<f64> = split_space(&text)
        .iter()
        .map(|p| bfe_content::js::string_to_number(p))
        .collect();
    (parts.len() >= 3 && parts[..3].iter().all(|x| x.is_finite())).then(|| [parts[0], parts[1], parts[2]])
}

fn seat_cam_from_def(def: &Value, seat_index: usize) -> SeatCam {
    let section = if seat_index == 0 {
        def.get("settings")
    } else {
        def.get("seats")
            .and_then(|s| s.as_array())
            .and_then(|a| a.get(seat_index))
            .and_then(|s| s.get("settings"))
    };
    let key = |k: &str| section.and_then(|s| s.get(k));
    let eye = parse_vec(key("EyePointOffset")).unwrap_or([0.0; 3]);
    let center = parse_vec(key("TrackCenter")).unwrap_or(eye);
    let offset = parse_vec(key("TrackOffset")).unwrap_or([0.0; 3]);
    let rate = |k: &str| num(setting(section, k), 30.0);
    let mut rates = [rate("MoveTension"); 6];
    for (axis, name) in ["MoveTensionX", "MoveTensionY", "MoveTensionZ"].iter().enumerate() {
        if let Some(value) = setting(section, name) {
            let text = to_text(Some(value));
            let values: Vec<f64> = split_space(&text)
                .iter()
                .map(|p| bfe_content::js::string_to_number(p))
                .collect();
            if let Some(&first) = values.first().filter(|v| v.is_finite()) {
                rates[axis * 2] = first;
                rates[axis * 2 + 1] = values.get(1).copied().filter(|v| v.is_finite()).unwrap_or(first);
            }
        }
    }
    let turret = seat_index > 0 && key("TurretNodeName").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty());
    SeatCam {
        eye,
        center,
        offset,
        tilt: num(key("TiltValue"), 0.0) * DEG,
        first: num(key("FirstPersonFOV"), 48.0) * DEG,
        third: num(key("ThirdPersonFOV"), 48.0) * DEG,
        rates,
        aim: rate("AimTension"),
        turret,
    }
}

fn camera_angles(q: &Quaternion, flying: bool) -> Euler {
    let mut e = Euler::default();
    if flying {
        e.set_from_quaternion(q, Some(EulerOrder::XYZ));
    } else {
        e.set_from_quaternion(q, Some(EulerOrder::YXZ));
    }
    e
}

fn mul_mat4_vec4(m: &[f64; 16], v: [f64; 4]) -> [f64; 4] {
    [
        m[0] * v[0] + m[4] * v[1] + m[8] * v[2] + m[12] * v[3],
        m[1] * v[0] + m[5] * v[1] + m[9] * v[2] + m[13] * v[3],
        m[2] * v[0] + m[6] * v[1] + m[10] * v[2] + m[14] * v[3],
        m[3] * v[0] + m[7] * v[1] + m[11] * v[2] + m[15] * v[3],
    ]
}

fn project_and_unproject_reticle(
    out: &[f64],
    aim_point: [f64; 3],
    project_x: bool,
) -> Option<([f64; 2], Vector3, Vector3)> {
    let cam_pos = Vector3::new(out[co::POSITION], out[co::POSITION + 1], out[co::POSITION + 2]);
    let view: [f64; 16] = out[co::INVERSE..co::INVERSE + 16].try_into().unwrap();
    let proj: [f64; 16] = out[co::PROJECTION..co::PROJECTION + 16].try_into().unwrap();
    let cam_mat: [f64; 16] = out[co::MATRIX..co::MATRIX + 16].try_into().unwrap();
    let proj_inv: [f64; 16] = out[co::PROJECTION_INVERSE..co::PROJECTION_INVERSE + 16].try_into().unwrap();

    let v = mul_mat4_vec4(&view, [aim_point[0], aim_point[1], aim_point[2], 1.0]);
    let c = mul_mat4_vec4(&proj, v);
    if c[3] <= 1e-6 {
        return None;
    }
    let ndc_x_raw = c[0] / c[3];
    let ndc_y = c[1] / c[3];
    let ndc_x = if project_x { ndc_x_raw } else { 0.0 };
    let screen = [0.5 * (ndc_x + 1.0), 0.5 * (1.0 - ndc_y)];

    let v_far = mul_mat4_vec4(&proj_inv, [ndc_x, ndc_y, 1.0, 1.0]);
    let v_far = [v_far[0] / v_far[3], v_far[1] / v_far[3], v_far[2] / v_far[3], 1.0];
    let w_far = mul_mat4_vec4(&cam_mat, v_far);
    let mut dir = Vector3::new(w_far[0] - cam_pos.x, w_far[1] - cam_pos.y, w_far[2] - cam_pos.z);
    dir.normalize();
    Some((screen, cam_pos, dir))
}

fn angle_deg(a: &Vector3, b: &Vector3) -> f64 {
    a.dot(b).clamp(-1.0, 1.0).acos().to_degrees()
}

fn miss_distance(origin: &Vector3, dir: &Vector3, target: &Vector3) -> f64 {
    let mut diff = *target;
    diff.sub(origin);
    let along = diff.dot(dir).max(0.0);
    let mut closest = *origin;
    closest.add_scaled_vector(dir, along);
    closest.distance_to(target)
}

/// Per-weapon angular bound (degrees) for shots that actually fire (`!held`).
/// Converging weapons must stay within 0.5 deg; only weapons whose authored
/// aimer/seat limits physically prevent full convergence (fixed-yaw pods,
/// `FireOutsideLimits=1` guns, or split-gun pitch stop on a pitched hull)
/// carry explicit documented bounds. Nothing that fires is ever skipped.
fn max_deg_bound_2004(name: &str, seat: usize, weapon: usize, range: f64) -> f64 {
    match (name, seat, weapon) {
        // Fixed-yaw rocket racks (AimerYawLimits=[0,0], FireOutsideLimits=1):
        ("cis_tread_hailfire", 0, 0) => if range < 60.0 { 19.0 } else { 13.5 },
        // Fixed-forward wing missile pods (AimerYawLimits=[0,0], AimerPitchLimits=[0,0]):
        ("rep_fly_gunship", 0, 1) => if range < 60.0 { 26.5 } else { 8.0 },
        // Wing laser pods (FireOutsideLimits=1, AimerPitchLimits=[-20,20]); 0.00 deg at >=60m:
        ("rep_fly_gunship", 0, 0) => if range < 60.0 { 35.0 } else { 0.5 },
        // Chin guns (FireOutsideLimits=1, close-range 3P stop at R=20m); 0.00 deg at >=60m:
        ("imp_walk_atat", 0, 0) => if range < 60.0 { 34.5 } else { 0.5 },
        // Split main gun fires at its authored [-10,+15] pitch stop on a pitched hull:
        ("rep_walk_atte", 1, 0) => if range < 60.0 { 11.5 } else { 3.5 },
        _ => 0.5,
    }
}

fn clamp_seat_yaw(hull_yaw: f64, want_rel: f64, limits: Option<[f64; 2]>) -> f64 {
    let Some([lo, hi]) = limits else { return hull_yaw + want_rel };
    let mid = 0.5 * (lo + hi);
    let rel = if lo + 0.04 >= hi { mid } else { (mid + want_rel).clamp(lo + 0.02, hi - 0.02) };
    hull_yaw + rel
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn audit_all_2004_vehicle_seats_and_turrets() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    let files = bfe_content::files::DirFiles::new(root, GameFamily::Swbf1);
    let battles = [
        ("tat1", "rep"),
        ("bes1", "all"),
        ("geo1", "rep"),
        ("hot1", "all"),
        ("nab1", "all"),
        ("bes1", "rep"),
        ("end1", "all"),
        ("nab2", "all"),
        ("tat2", "all"),
        ("yav1", "all"),
    ];

    let mut seen_vehicles: BTreeSet<String> = BTreeSet::new();
    let mut seen_turrets: BTreeSet<String> = BTreeSet::new();
    let mut failures: Vec<String> = Vec::new();

    #[derive(Clone, Copy)]
    struct PoseCase {
        name: &'static str,
        yaw: f64,
        tilt: f64,
        roll: f64,
        aim_dy: f64,
        aim_dp: f64,
    }
    let poses = [
        PoseCase { name: "level",    yaw: 0.0, tilt: 0.0,  roll: 0.0,  aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { name: "turned",   yaw: 1.1, tilt: 0.0,  roll: 0.0,  aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { name: "pitched",  yaw: 0.0, tilt: 0.22, roll: 0.0,  aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { name: "banking",  yaw: 0.0, tilt: 0.0,  roll: 0.25, aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { name: "combined", yaw: 1.1, tilt: 0.20, roll: 0.25, aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { name: "aimed",    yaw: 1.1, tilt: 0.20, roll: 0.25, aim_dy: 0.20, aim_dp: 0.12 },
    ];
    let ranges = [20.0_f64, 60.0, 150.0, 300.0];

    println!("=== FULL 2004 VEHICLE SEAT AUDIT ===");
    println!(
        "{:<24} {:<4} {:<3} {:<5} {:<4} {:<6} | {:>7} {:>7} {:>7} {:>7} | {:>7} {:>7} | worst_case & notes",
        "vehicle", "seat", "wpn", "fly", "aims", "muzz",
        "lvl_deg", "trn_deg", "pit_deg", "bnk_deg",
        "max_deg", "max_m"
    );

    for (map, side) in battles {
        let mut world = crate::world::owner::World::new();
        admit(&mut world, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() })
            .unwrap_or_else(|e| panic!("admit {map}/{side}: {e}"));

        let vlist = world.sim.store.vehicles.vehicles.clone();
        for vr in vlist {
            let name = {
                let v = world.sim.store.vehicle.get(vr).unwrap();
                string_text(&world, v.name).to_string()
            };
            if world.fleet.poses[vr.slot as usize].is_none() || world.fleet.firing.as_ref().unwrap().crafts[vr.slot as usize].is_none() {
                continue;
            }
            if !seen_vehicles.insert(name.clone()) {
                continue;
            }
            let def = world.fleet.defs.as_ref().unwrap().get(&name).cloned().unwrap();
            let seat_weapons: Vec<Vec<(WeaponGeometry, String)>> = {
                let f = world.fleet.firing.as_ref().unwrap();
                let craft = f.crafts[vr.slot as usize].as_ref().unwrap();
                craft.seats.iter().enumerate().map(|(si, ws)| {
                    ws.iter().enumerate().map(|(wi, &wr)| {
                        let m = f.weapons.get(wr).unwrap();
                        let wname = def.get("seats")
                            .and_then(|s| s.as_array())
                            .and_then(|a| a.get(si))
                            .and_then(|s| s.get("weapons"))
                            .and_then(|ws| ws.as_array())
                            .and_then(|a| a.get(wi))
                            .and_then(|w| w.get("class"))
                            .and_then(|c| c.as_str())
                            .unwrap_or("?")
                            .to_string();
                        (m.keys.clone(), wname)
                    }).collect()
                }).collect()
            };
            let flying = world.sim.store.vehicle.get(vr).unwrap().flying;
            let walking = world.sim.store.vehicle.get(vr).unwrap().walking;
            let bounds_min = world.sim.store.vehicle.get(vr).unwrap().bounds_min;
            let bounds_max = world.sim.store.vehicle.get(vr).unwrap().bounds_max;

            for (s, weapons) in seat_weapons.iter().enumerate() {
                if weapons.is_empty() {
                    continue;
                }
                let cam_desc = seat_cam_from_def(&def, s);
                for (w, (keys, wname)) in weapons.iter().enumerate() {
                    let mut lvl_deg = 0.0_f64;
                    let mut trn_deg = 0.0_f64;
                    let mut pit_deg = 0.0_f64;
                    let mut bnk_deg = 0.0_f64;
                    let mut max_deg = 0.0_f64;
                    let mut max_deg_60 = 0.0_f64;
                    let mut max_miss = 0.0_f64;
                    let mut max_miss_60 = 0.0_f64;
                    let mut worst_note = String::new();
                    let mut worst_note_60 = String::new();
                    let mut aimer_count = 0usize;
                    let mut muzzle_count = 0usize;
                    let mut any_held = false;
                    let mut any_off_target = false;
                    let mut any_out_limits = false;

                    for &pcase in &poses {
                        for first_person in [false, true] {
                            for &range in &ranges {
                                let res = geometry_in(&mut world, vr, |h, _| {
                                    h.alive = true;
                                    h.sleeping = Some(false);
                                    h.position = Vector3::new(0.0, 200.0, 0.0);
                                    h.velocity = Vector3::default();
                                    h.yaw = pcase.yaw;
                                    h.tilt = pcase.tilt;
                                    h.roll = pcase.roll;
                                    let euler = Euler::new(-pcase.tilt, pcase.yaw, pcase.roll, EulerOrder::YXZ);
                                    let mut q = Quaternion::default();
                                    q.set_from_euler(&euler);
                                    h.quaternion = q;
                                    h.flight.state = Some(crate::flight::FlightState::Flying);
                                    h.flight.gear = 0.0;

                                    let (yaw_lim, pitch_lim) = (
                                        h.seats[s].yaw_limits,
                                        h.seats[s].pitch_limits,
                                    );
                                    let (seat_yaw, seat_pitch) = if flying && s == 0 {
                                        let mut fwd = Vector3::new(0.0, 0.0, 1.0);
                                        fwd.apply_quaternion(&h.quaternion);
                                        (fwd.x.atan2(fwd.z), fwd.y.clamp(-1.0, 1.0).asin())
                                    } else {
                                        let sy = clamp_seat_yaw(h.yaw, pcase.aim_dy, yaw_lim);
                                        let sp_mid = 0.5 * (pitch_lim[0] + pitch_lim[1]);
                                        let sp = if pitch_lim[0] + 0.04 >= pitch_lim[1] {
                                            sp_mid
                                        } else {
                                            (pcase.aim_dp).clamp(pitch_lim[0] + 0.02, pitch_lim[1] - 0.02)
                                        };
                                        (sy, sp)
                                    };
                                    for si in 0..h.seats.len() {
                                        h.seats[si].lease = None;
                                        h.seats[si].aim_yaw = h.yaw;
                                        h.seats[si].pitch = 0.0;
                                    }
                                    h.seat_index = s;
                                    h.seats[s].aim_yaw = seat_yaw;
                                    h.seats[s].pitch = seat_pitch;
                                    h.seats[s].lease = Some(crate::vehicles::hull::Lease {
                                        human: false,
                                        network_human: true,
                                        first_person,
                                        ..Default::default()
                                    });
                                    for sp in &mut h.pose.as_mut().unwrap().seats {
                                        sp.target = None;
                                        for wp in &mut sp.weapons {
                                            for a in &mut wp.aimers {
                                                a.yaw = 0.0;
                                                a.pitch = 0.0;
                                                a.on_target = false;
                                                a.in_limits = None;
                                            }
                                        }
                                    }
                                    // Place root once so root matrix is ready for CameraPhase.
                                    let mut init_pw = PlaneWorld {
                                        point: Vector3::new(0.0, 200.0, 100.0),
                                        normal: Vector3::new(0.0, 0.0, -1.0),
                                    };
                                    h.aim_tick(&mut init_pw, 1.0, 0.0);

                                    let bike = name.contains("speederbike");
                                    let max_speed = h.flight.config.max_speed;
                                    let mut cam = CameraPhase::new(CameraContent::default());
                                    cam.set_authored_pilot_chase(true);
                                    let x = &mut cam.input;
                                    x.fill(0.0);
                                    x[cf::VERSION] = CAM_VERSION as f64;
                                    x[cf::DT] = 1.0 / 60.0;
                                    x[cf::CAMERA_ASPECT] = 16.0 / 9.0;
                                    x[cf::CAMERA_NEAR] = 0.1;
                                    x[cf::CAMERA_FAR] = 2000.0;
                                    x[cf::CAMERA_FOV] = 60.0;
                                    x[cf::FIRST_PERSON] = first_person as u8 as f64;
                                    x[cf::VEHICLE_ACTIVE] = 1.0;
                                    x[cf::VEHICLE_RESET] = 1.0;
                                    x[cf::VEHICLE_ID] = 1.0;
                                    x[cf::VEHICLE_FLYING] = flying as u8 as f64;
                                    x[cf::VEHICLE_WALKING] = walking as u8 as f64;
                                    x[cf::VEHICLE_BIKE] = bike as u8 as f64;
                                    x[cf::VEHICLE_SEAT] = s as f64;
                                    let root = h.pose.as_ref().unwrap().rig.root;
                                    let root_mat = h.pose.as_ref().unwrap().rig.tree.node(root).matrix_world.elements;
                                    let root_q = h.pose.as_ref().unwrap().rig.tree.node(root).quaternion;
                                    let angles = camera_angles(&root_q, flying);
                                    x[cf::VEHICLE_HULL..cf::VEHICLE_HULL + 16].copy_from_slice(&root_mat);
                                    x[cf::VEHICLE_POSITION..cf::VEHICLE_POSITION + 3].copy_from_slice(&root_mat[12..15]);
                                    x[cf::SEAT_POSITION..cf::SEAT_POSITION + 3].copy_from_slice(&root_mat[12..15]);
                                    x[cf::VEHICLE_DRAWN..cf::VEHICLE_DRAWN + 4]
                                        .copy_from_slice(&[root_q.x, root_q.y, root_q.z, root_q.w]);
                                    x[cf::VEHICLE_FLIGHT_FRAME..cf::VEHICLE_FLIGHT_FRAME + 4]
                                        .copy_from_slice(&[h.quaternion.x, h.quaternion.y, h.quaternion.z, h.quaternion.w]);
                                    x[cf::VEHICLE_YAW] = angles.y;
                                    x[cf::VEHICLE_TILT] = -angles.x;
                                    x[cf::VEHICLE_ROLL] = angles.z;
                                    x[cf::VEHICLE_HUMAN] = 1.0;
                                    x[cf::VEHICLE_MAX_SPEED] = max_speed;
                                    x[cf::VEHICLE_HEALTH] = 100.0;
                                    x[cf::VEHICLE_BOUNDS..cf::VEHICLE_BOUNDS + 3].copy_from_slice(&bounds_min);
                                    x[cf::VEHICLE_BOUNDS + 3..cf::VEHICLE_BOUNDS + 6].copy_from_slice(&bounds_max);
                                    for k in 0..3 {
                                        x[cf::VEHICLE_CENTER + k] = (bounds_min[k] + bounds_max[k]) * 0.5;
                                        x[cf::VEHICLE_SIZE + k] = bounds_max[k] - bounds_min[k];
                                    }
                                    x[cf::SEAT_YAW] = seat_yaw;
                                    x[cf::SEAT_PITCH] = seat_pitch;
                                    x[cf::SEAT_EYE..cf::SEAT_EYE + 3].copy_from_slice(&cam_desc.eye);
                                    x[cf::SEAT_CENTER..cf::SEAT_CENTER + 3].copy_from_slice(&cam_desc.center);
                                    x[cf::SEAT_OFFSET..cf::SEAT_OFFSET + 3].copy_from_slice(&cam_desc.offset);
                                    let sp = &h.pose.as_ref().unwrap().seats[s];
                                    x[cf::SEAT_PIVOT..cf::SEAT_PIVOT + 3].copy_from_slice(&[sp.pivot.x, sp.pivot.y, sp.pivot.z]);
                                    x[cf::VEHICLE_EYE_HULL] = eye_on_hull(s, cam_desc.turret, &Vector3::new(cam_desc.eye[0], cam_desc.eye[1], cam_desc.eye[2]), &sp.pivot) as u8 as f64;
                                    x[cf::SEAT_UP..cf::SEAT_UP + 3].copy_from_slice(&[sp.up.x, sp.up.y, sp.up.z]);
                                    x[cf::SEAT_RATES..cf::SEAT_RATES + 6].copy_from_slice(&cam_desc.rates);
                                    x[cf::SEAT_TILT] = cam_desc.tilt;
                                    x[cf::SEAT_FIRST] = cam_desc.first;
                                    x[cf::SEAT_THIRD] = cam_desc.third;
                                    x[cf::SEAT_AIM] = cam_desc.aim;
                                    let mut sky = OpenSky;
                                    cam.frame::<V8, _>(&mut sky);

                                    let pilot = flying && s == 0;
                                    let ret_aim_dir = if pilot {
                                        let mut d = Vector3::new(0.0, 0.0, 1.0);
                                        d.apply_quaternion(&h.quaternion);
                                        d
                                    } else {
                                        crate::vehicles::pose::aim_vector(seat_yaw, seat_pitch)
                                    };
                                    let cam_pos = [
                                        cam.output[co::POSITION],
                                        cam.output[co::POSITION + 1],
                                        cam.output[co::POSITION + 2],
                                    ];
                                    let aim_point = [
                                        cam_pos[0] + 1024.0 * ret_aim_dir.x,
                                        cam_pos[1] + 1024.0 * ret_aim_dir.y,
                                        cam_pos[2] + 1024.0 * ret_aim_dir.z,
                                    ];
                                    let (screen, ret_origin, ret_dir) =
                                        project_and_unproject_reticle(&cam.output, aim_point, !pilot)
                                            .expect("reticle on screen");

                                    let mut seat_pos = h.position;
                                    if s > 0 {
                                        let sp = &h.pose.as_ref().unwrap().seats[s];
                                        let mut p = sp.pivot;
                                        p.apply_matrix4(&h.pose.as_ref().unwrap().rig.tree.node(root).matrix_world);
                                        seat_pos = p;
                                    }
                                    let mut hull_ahead = seat_pos;
                                    hull_ahead.sub(&ret_origin);
                                    let d_hull = hull_ahead.dot(&ret_dir).max(0.0);
                                    let mut target_pt = ret_origin;
                                    target_pt.add_scaled_vector(&ret_dir, d_hull + range);
                                    let mut plane_n = ret_dir;
                                    plane_n.negate();
                                    let mut pworld = PlaneWorld { point: target_pt, normal: plane_n };

                                    // Settle sim aim & pose for 2 seconds (120 ticks at 60 Hz).
                                    for _ in 0..120 {
                                        h.aim_tick(&mut pworld, 1.0, 1.0 / 60.0);
                                    }

                                    let sim_origin = h.aim_origin(s);
                                    let seat_fwd = h.seat_forward(s);
                                    let ray_parallax = miss_distance(&sim_origin, &seat_fwd, &target_pt);
                                    let ray_ang = angle_deg(&ret_dir, &seat_fwd);

                                    let mlen = h.pose.as_ref().unwrap().rig.seats[s].weapons[w].muzzles.len();
                                    let alen = h.pose.as_ref().unwrap().rig.seats[s].weapons[w].aimers.len();
                                    let nbarrels = mlen.max(1);
                                    let mut worst_deg_b = 0.0_f64;
                                    let mut worst_miss_b = 0.0_f64;
                                    let mut held_b = false;
                                    let mut off_t_b = false;
                                    let mut out_l_b = false;
                                    let mut detail = String::new();

                                    for b in 0..nbarrels {
                                        h.pose.as_mut().unwrap().seats[s].weapons[w].barrel = b as f64;
                                        let mut muzzle = Vector3::default();
                                        let m = h.muzzle_of(s, w, keys, |_| 0.0, &mut muzzle);
                                        let held = h.held_by_limits(s, w, m.aimer, keys);
                                        let target = h.pose.as_ref().unwrap().seats[s].target;
                                        let fallback = h.bot_aim(s);
                                        let shot_dir = h.shot_direction(
                                            s, w, m.aimer, keys, &muzzle, target.as_ref(), Some(&fallback),
                                        );
                                        let mut ideal = target_pt;
                                        ideal.sub(&muzzle);
                                        ideal.normalize();
                                        let deg = angle_deg(&shot_dir, &ideal);
                                        let miss = miss_distance(&muzzle, &shot_dir, &target_pt);
                                        let (on_t, in_l) = m.aimer.map_or((true, Some(true)), |ai| {
                                            let a = &h.pose.as_ref().unwrap().seats[s].weapons[w].aimers[ai];
                                            (a.on_target, a.in_limits)
                                        });
                                        if ray_parallax > 0.05 || ray_ang > 0.05 {
                                            failures.push(format!(
                                                "{name} s{s} w{w} b={b} {} {} R={range:.0}m: reticle ray parallax {ray_parallax:.3}m / {ray_ang:.3}d",
                                                pcase.name, if first_person { "1P" } else { "3P" }
                                            ));
                                        }
                                        let bound = max_deg_bound_2004(&name, s, w, range);
                                        if !held && deg > bound {
                                            failures.push(format!(
                                                "{name} s{s} w{w} b={b} {} {} R={range:.0}m: firing aim error {deg:.2}d > bound {bound:.2}d / {miss:.2}m (on_t={on_t} in_l={in_l:?} aimer={:?})",
                                                pcase.name, if first_person { "1P" } else { "3P" }, m.aimer
                                            ));
                                        }
                                        if held { held_b = true; }
                                        if !on_t { off_t_b = true; }
                                        if in_l == Some(false) { out_l_b = true; }
                                        if deg > worst_deg_b || (deg == worst_deg_b && miss > worst_miss_b) {
                                            worst_deg_b = deg;
                                            worst_miss_b = miss;
                                            detail = format!(
                                                "{} {} R={:.0}m b={b} scr=({:.2},{:.2}) ray_par={:.2}m/{:.2}d on_t={} in_l={:?} held={} aimer={:?}",
                                                pcase.name, if first_person { "1P" } else { "3P" }, range,
                                                screen[0], screen[1], ray_parallax, ray_ang, on_t, in_l, held, m.aimer
                                            );
                                        }
                                    }
                                    (alen, mlen, worst_deg_b, worst_miss_b, held_b, off_t_b, out_l_b, detail)
                                });

                                aimer_count = res.0;
                                muzzle_count = res.1;
                                if pcase.name == "level" { lvl_deg = lvl_deg.max(res.2); }
                                if pcase.name == "turned" { trn_deg = trn_deg.max(res.2); }
                                if pcase.name == "pitched" { pit_deg = pit_deg.max(res.2); }
                                if pcase.name == "banking" { bnk_deg = bnk_deg.max(res.2); }
                                if res.4 { any_held = true; }
                                if res.5 { any_off_target = true; }
                                if res.6 { any_out_limits = true; }
                                if res.2 > max_deg || (res.2 == max_deg && res.3 > max_miss) {
                                    max_deg = res.2;
                                    max_miss = res.3;
                                    worst_note = format!("w={wname} {}", res.7);
                                }
                                if range >= 60.0 && (res.2 > max_deg_60 || (res.2 == max_deg_60 && res.3 > max_miss_60)) {
                                    max_deg_60 = res.2;
                                    max_miss_60 = res.3;
                                    worst_note_60 = format!("w={wname} {}", res.7);
                                }
                            }
                        }
                    }
                    let flag = if max_deg > 1.0 || max_miss > 1.0 || any_held {
                        format!(
                            "{}{}{}{} || >=60m:{:.2}d/{:.2}m {}",
                            if any_held { "HELD " } else { "" },
                            if any_off_target { "OFF_T " } else { "" },
                            if any_out_limits { "OUT_LIM " } else { "" },
                            worst_note,
                            max_deg_60, max_miss_60,
                            if max_deg_60 > 1.0 { worst_note_60.as_str() } else { "OK" }
                        )
                    } else {
                        "OK".to_string()
                    };
                    println!(
                        "{:<24} s{:<3} w{:<2} {:<5} {:<4} {:<6} | {:>6.2}d {:>6.2}d {:>6.2}d {:>6.2}d | {:>6.2}d {:>6.2}m | {}",
                        name, s, w, if flying { "fly" } else { "gnd" }, aimer_count, muzzle_count,
                        lvl_deg, trn_deg, pit_deg, bnk_deg, max_deg, max_miss, flag
                    );
                }
            }
        }

        // Also audit any vehicle classes admitted in world.fleet.defs that had no
        // spawned slot on start (e.g. bes_fly_cloudcar on neutral bes1 pads).
        let extra_names: Vec<String> = world.fleet.defs.as_ref()
            .map(|d| d.keys().filter(|k| !seen_vehicles.contains(*k)).cloned().collect())
            .unwrap_or_default();
        for name in extra_names {
            let def = match world.fleet.defs.as_ref().and_then(|d| d.get(&name)) {
                Some(d) => d.clone(),
                None => continue,
            };
            let model_name = def.get("settings")
                .and_then(|s| s.get("GeometryName"))
                .and_then(|v| v.as_str())
                .or_else(|| def.get("model").and_then(|v| v.as_str()))
                .unwrap_or(&name)
                .to_lowercase();
            let template = match world.fleet.templates.as_ref().and_then(|t| t.get(&model_name)) {
                Some(t) => t,
                None => continue,
            };
            let has_weapons = def.get("seats")
                .and_then(|s| s.as_array())
                .is_some_and(|seats| seats.iter().any(|s| s.get("weapons").and_then(|w| w.as_array()).is_some_and(|w| !w.is_empty())));
            if !has_weapons {
                continue;
            }
            if !seen_vehicles.insert(name.clone()) {
                continue;
            }
            let src = crate::vehicles::build::HullSource {
                name: &name,
                def: &def,
                template,
                slot: 0,
                slot_matrix: &Matrix4::default().elements,
                swbf2: false,
            };
            let (mut h, _) = crate::vehicles::build::build(&src, 0, Default::default(), 0);
            let flying = h.flying;
            let walking = h.walking;
            let bounds_min = [h.bounds_min.x, h.bounds_min.y, h.bounds_min.z];
            let bounds_max = [h.bounds_max.x, h.bounds_max.y, h.bounds_max.z];
            let seats_json = def.get("seats").and_then(|s| s.as_array()).map(|a| a.to_vec()).unwrap_or_default();
            for (s, seat_val) in seats_json.iter().enumerate() {
                let ws = seat_val.get("weapons").and_then(|w| w.as_array()).map(|a| a.to_vec()).unwrap_or_default();
                if ws.is_empty() {
                    continue;
                }
                let cam_desc = seat_cam_from_def(&def, s);
                for (w, wval) in ws.iter().enumerate() {
                    let wname = wval.get("class").and_then(|c| c.as_str()).unwrap_or("?").to_string();
                    let rig = &h.pose.as_ref().unwrap().rig;
                    let aimers_json = wval.get("aimers").and_then(|a| a.as_array()).map(|a| a.to_vec()).unwrap_or_default();
                    let seat_out = num(seat_val.get("settings").and_then(|st| st.get("FireOutsideLimits")), 0.0);
                    let weapon_node = rig.named(wval.get("FirePointName").and_then(|v| v.as_str()));
                    let first_node = aimers_json.first().and_then(|a| {
                        rig.named(a.get("FirePointName").and_then(|v| v.as_str()))
                            .or_else(|| rig.named(a.get("node").and_then(|v| v.as_str())))
                    });
                    let direction_nodes = aimers_json.iter().map(|a| {
                        rig.named(a.get("FirePointName").and_then(|v| v.as_str()))
                            .or_else(|| rig.named(a.get("node").and_then(|v| v.as_str())))
                    }).collect();
                    let outside_limits = aimers_json.iter().map(|a| {
                        num(a.get("FireOutsideLimits"), seat_out)
                    }).collect();
                    let keys = WeaponGeometry {
                        weapon_node,
                        fallback_node: first_node.or(weapon_node),
                        direction_nodes,
                        outside_limits,
                    };

                    let mut lvl_deg = 0.0_f64;
                    let mut trn_deg = 0.0_f64;
                    let mut pit_deg = 0.0_f64;
                    let mut bnk_deg = 0.0_f64;
                    let mut max_deg = 0.0_f64;
                    let mut max_deg_60 = 0.0_f64;
                    let mut max_miss = 0.0_f64;
                    let mut max_miss_60 = 0.0_f64;
                    let mut worst_note = String::new();
                    let mut worst_note_60 = String::new();
                    let mut aimer_count = 0usize;
                    let mut muzzle_count = 0usize;
                    let mut any_held = false;
                    let mut any_off_target = false;
                    let mut any_out_limits = false;

                    for &pcase in &poses {
                        for first_person in [false, true] {
                            for &range in &ranges {
                                h.alive = true;
                                h.sleeping = Some(false);
                                h.position = Vector3::new(0.0, 200.0, 0.0);
                                h.previous = h.position;
                                h.velocity = Vector3::default();
                                h.yaw = pcase.yaw;
                                h.tilt = pcase.tilt;
                                h.roll = pcase.roll;
                                let euler = Euler::new(-pcase.tilt, pcase.yaw, pcase.roll, EulerOrder::YXZ);
                                let mut q = Quaternion::default();
                                q.set_from_euler(&euler);
                                h.quaternion = q;
                                h.flight.state = Some(crate::flight::FlightState::Flying);
                                h.flight.gear = 0.0;

                                let (yaw_lim, pitch_lim) = (
                                    h.seats[s].yaw_limits,
                                    h.seats[s].pitch_limits,
                                );
                                let (seat_yaw, seat_pitch) = if flying && s == 0 {
                                    let mut fwd = Vector3::new(0.0, 0.0, 1.0);
                                    fwd.apply_quaternion(&h.quaternion);
                                    (fwd.x.atan2(fwd.z), fwd.y.clamp(-1.0, 1.0).asin())
                                } else {
                                    let sy = clamp_seat_yaw(h.yaw, pcase.aim_dy, yaw_lim);
                                    let sp_mid = 0.5 * (pitch_lim[0] + pitch_lim[1]);
                                    let sp = if pitch_lim[0] + 0.04 >= pitch_lim[1] {
                                        sp_mid
                                    } else {
                                        (pcase.aim_dp).clamp(pitch_lim[0] + 0.02, pitch_lim[1] - 0.02)
                                    };
                                    (sy, sp)
                                };
                                for si in 0..h.seats.len() {
                                    h.seats[si].lease = None;
                                    h.seats[si].aim_yaw = h.yaw;
                                    h.seats[si].pitch = 0.0;
                                }
                                h.seat_index = s;
                                h.seats[s].aim_yaw = seat_yaw;
                                h.seats[s].pitch = seat_pitch;
                                h.seats[s].lease = Some(crate::vehicles::hull::Lease {
                                    human: false,
                                    network_human: true,
                                    first_person,
                                    ..Default::default()
                                });
                                for sp in &mut h.pose.as_mut().unwrap().seats {
                                    sp.target = None;
                                    for wp in &mut sp.weapons {
                                        for a in &mut wp.aimers {
                                            a.yaw = 0.0;
                                            a.pitch = 0.0;
                                            a.on_target = false;
                                            a.in_limits = None;
                                        }
                                    }
                                }
                                let mut init_pw = PlaneWorld {
                                    point: Vector3::new(0.0, 200.0, 100.0),
                                    normal: Vector3::new(0.0, 0.0, -1.0),
                                };
                                h.aim_tick(&mut init_pw, 1.0, 0.0);

                                let bike = name.contains("speederbike");
                                let max_speed = h.flight.config.max_speed;
                                let mut cam = CameraPhase::new(CameraContent::default());
                                cam.set_authored_pilot_chase(true);
                                let x = &mut cam.input;
                                x.fill(0.0);
                                x[cf::VERSION] = CAM_VERSION as f64;
                                x[cf::DT] = 1.0 / 60.0;
                                x[cf::CAMERA_ASPECT] = 16.0 / 9.0;
                                x[cf::CAMERA_NEAR] = 0.1;
                                x[cf::CAMERA_FAR] = 2000.0;
                                x[cf::CAMERA_FOV] = 60.0;
                                x[cf::FIRST_PERSON] = first_person as u8 as f64;
                                x[cf::VEHICLE_ACTIVE] = 1.0;
                                x[cf::VEHICLE_RESET] = 1.0;
                                x[cf::VEHICLE_ID] = 1.0;
                                x[cf::VEHICLE_FLYING] = flying as u8 as f64;
                                x[cf::VEHICLE_WALKING] = walking as u8 as f64;
                                x[cf::VEHICLE_BIKE] = bike as u8 as f64;
                                x[cf::VEHICLE_SEAT] = s as f64;
                                let root = h.pose.as_ref().unwrap().rig.root;
                                let root_mat = h.pose.as_ref().unwrap().rig.tree.node(root).matrix_world.elements;
                                let root_q = h.pose.as_ref().unwrap().rig.tree.node(root).quaternion;
                                let angles = camera_angles(&root_q, flying);
                                x[cf::VEHICLE_HULL..cf::VEHICLE_HULL + 16].copy_from_slice(&root_mat);
                                x[cf::VEHICLE_POSITION..cf::VEHICLE_POSITION + 3].copy_from_slice(&root_mat[12..15]);
                                x[cf::SEAT_POSITION..cf::SEAT_POSITION + 3].copy_from_slice(&root_mat[12..15]);
                                x[cf::VEHICLE_DRAWN..cf::VEHICLE_DRAWN + 4]
                                    .copy_from_slice(&[root_q.x, root_q.y, root_q.z, root_q.w]);
                                x[cf::VEHICLE_FLIGHT_FRAME..cf::VEHICLE_FLIGHT_FRAME + 4]
                                    .copy_from_slice(&[h.quaternion.x, h.quaternion.y, h.quaternion.z, h.quaternion.w]);
                                x[cf::VEHICLE_YAW] = angles.y;
                                x[cf::VEHICLE_TILT] = -angles.x;
                                x[cf::VEHICLE_ROLL] = angles.z;
                                x[cf::VEHICLE_HUMAN] = 1.0;
                                x[cf::VEHICLE_MAX_SPEED] = max_speed;
                                x[cf::VEHICLE_HEALTH] = 100.0;
                                x[cf::VEHICLE_BOUNDS..cf::VEHICLE_BOUNDS + 3].copy_from_slice(&bounds_min);
                                x[cf::VEHICLE_BOUNDS + 3..cf::VEHICLE_BOUNDS + 6].copy_from_slice(&bounds_max);
                                for k in 0..3 {
                                    x[cf::VEHICLE_CENTER + k] = (bounds_min[k] + bounds_max[k]) * 0.5;
                                    x[cf::VEHICLE_SIZE + k] = bounds_max[k] - bounds_min[k];
                                }
                                x[cf::SEAT_YAW] = seat_yaw;
                                x[cf::SEAT_PITCH] = seat_pitch;
                                x[cf::SEAT_EYE..cf::SEAT_EYE + 3].copy_from_slice(&cam_desc.eye);
                                x[cf::SEAT_CENTER..cf::SEAT_CENTER + 3].copy_from_slice(&cam_desc.center);
                                x[cf::SEAT_OFFSET..cf::SEAT_OFFSET + 3].copy_from_slice(&cam_desc.offset);
                                let sp = &h.pose.as_ref().unwrap().seats[s];
                                x[cf::SEAT_PIVOT..cf::SEAT_PIVOT + 3].copy_from_slice(&[sp.pivot.x, sp.pivot.y, sp.pivot.z]);
                                x[cf::VEHICLE_EYE_HULL] = eye_on_hull(s, cam_desc.turret, &Vector3::new(cam_desc.eye[0], cam_desc.eye[1], cam_desc.eye[2]), &sp.pivot) as u8 as f64;
                                x[cf::SEAT_UP..cf::SEAT_UP + 3].copy_from_slice(&[sp.up.x, sp.up.y, sp.up.z]);
                                x[cf::SEAT_RATES..cf::SEAT_RATES + 6].copy_from_slice(&cam_desc.rates);
                                x[cf::SEAT_TILT] = cam_desc.tilt;
                                x[cf::SEAT_FIRST] = cam_desc.first;
                                x[cf::SEAT_THIRD] = cam_desc.third;
                                x[cf::SEAT_AIM] = cam_desc.aim;
                                let mut sky = OpenSky;
                                cam.frame::<V8, _>(&mut sky);

                                let pilot = flying && s == 0;
                                let ret_aim_dir = if pilot {
                                    let mut d = Vector3::new(0.0, 0.0, 1.0);
                                    d.apply_quaternion(&h.quaternion);
                                    d
                                } else {
                                    crate::vehicles::pose::aim_vector(seat_yaw, seat_pitch)
                                };
                                let cam_pos = [
                                    cam.output[co::POSITION],
                                    cam.output[co::POSITION + 1],
                                    cam.output[co::POSITION + 2],
                                ];
                                let aim_point = [
                                    cam_pos[0] + 1024.0 * ret_aim_dir.x,
                                    cam_pos[1] + 1024.0 * ret_aim_dir.y,
                                    cam_pos[2] + 1024.0 * ret_aim_dir.z,
                                ];
                                let (screen, ret_origin, ret_dir) =
                                    project_and_unproject_reticle(&cam.output, aim_point, !pilot)
                                        .expect("reticle on screen");

                                let mut seat_pos = h.position;
                                if s > 0 {
                                    let sp = &h.pose.as_ref().unwrap().seats[s];
                                    let mut p = sp.pivot;
                                    p.apply_matrix4(&h.pose.as_ref().unwrap().rig.tree.node(root).matrix_world);
                                    seat_pos = p;
                                }
                                let mut hull_ahead = seat_pos;
                                hull_ahead.sub(&ret_origin);
                                let d_hull = hull_ahead.dot(&ret_dir).max(0.0);
                                let mut target_pt = ret_origin;
                                target_pt.add_scaled_vector(&ret_dir, d_hull + range);
                                let mut plane_n = ret_dir;
                                plane_n.negate();
                                let mut pworld = PlaneWorld { point: target_pt, normal: plane_n };

                                for _ in 0..120 {
                                    h.aim_tick(&mut pworld, 1.0, 1.0 / 60.0);
                                }

                                let sim_origin = h.aim_origin(s);
                                let seat_fwd = h.seat_forward(s);
                                let ray_parallax = miss_distance(&sim_origin, &seat_fwd, &target_pt);
                                let ray_ang = angle_deg(&ret_dir, &seat_fwd);

                                let mlen = h.pose.as_ref().unwrap().rig.seats[s].weapons[w].muzzles.len();
                                let alen = h.pose.as_ref().unwrap().rig.seats[s].weapons[w].aimers.len();
                                let nbarrels = mlen.max(1);
                                let mut worst_deg_b = 0.0_f64;
                                let mut worst_miss_b = 0.0_f64;
                                let mut held_b = false;
                                let mut off_t_b = false;
                                let mut out_l_b = false;
                                let mut detail = String::new();

                                for b in 0..nbarrels {
                                    h.pose.as_mut().unwrap().seats[s].weapons[w].barrel = b as f64;
                                    let mut muzzle = Vector3::default();
                                    let m = h.muzzle_of(s, w, &keys, |_| 0.0, &mut muzzle);
                                    let held = h.held_by_limits(s, w, m.aimer, &keys);
                                    let target = h.pose.as_ref().unwrap().seats[s].target;
                                    let fallback = h.bot_aim(s);
                                    let shot_dir = h.shot_direction(
                                        s, w, m.aimer, &keys, &muzzle, target.as_ref(), Some(&fallback),
                                    );
                                    let mut ideal = target_pt;
                                    ideal.sub(&muzzle);
                                    ideal.normalize();
                                    let deg = angle_deg(&shot_dir, &ideal);
                                    let miss = miss_distance(&muzzle, &shot_dir, &target_pt);
                                    let (on_t, in_l) = m.aimer.map_or((true, Some(true)), |ai| {
                                        let a = &h.pose.as_ref().unwrap().seats[s].weapons[w].aimers[ai];
                                        (a.on_target, a.in_limits)
                                    });
                                    if ray_parallax > 0.05 || ray_ang > 0.05 {
                                        failures.push(format!(
                                            "{name} s{s} w{w} b={b} {} {} R={range:.0}m: reticle ray parallax {ray_parallax:.3}m / {ray_ang:.3}d",
                                            pcase.name, if first_person { "1P" } else { "3P" }
                                        ));
                                    }
                                    let bound = max_deg_bound_2004(&name, s, w, range);
                                    if !held && deg > bound {
                                        failures.push(format!(
                                            "{name} s{s} w{w} b={b} {} {} R={range:.0}m: firing aim error {deg:.2}d > bound {bound:.2}d / {miss:.2}m (on_t={on_t} in_l={in_l:?} aimer={:?})",
                                            pcase.name, if first_person { "1P" } else { "3P" }, m.aimer
                                        ));
                                    }
                                    if held { held_b = true; }
                                    if !on_t { off_t_b = true; }
                                    if in_l == Some(false) { out_l_b = true; }
                                    if deg > worst_deg_b || (deg == worst_deg_b && miss > worst_miss_b) {
                                        worst_deg_b = deg;
                                        worst_miss_b = miss;
                                        detail = format!(
                                            "{} {} R={:.0}m b={b} scr=({:.2},{:.2}) ray_par={:.2}m/{:.2}d on_t={} in_l={:?} held={} aimer={:?}",
                                            pcase.name, if first_person { "1P" } else { "3P" }, range,
                                            screen[0], screen[1], ray_parallax, ray_ang, on_t, in_l, held, m.aimer
                                        );
                                    }
                                }
                                aimer_count = alen;
                                muzzle_count = mlen;
                                if pcase.name == "level" { lvl_deg = lvl_deg.max(worst_deg_b); }
                                if pcase.name == "turned" { trn_deg = trn_deg.max(worst_deg_b); }
                                if pcase.name == "pitched" { pit_deg = pit_deg.max(worst_deg_b); }
                                if pcase.name == "banking" { bnk_deg = bnk_deg.max(worst_deg_b); }
                                if held_b { any_held = true; }
                                if off_t_b { any_off_target = true; }
                                if out_l_b { any_out_limits = true; }
                                if worst_deg_b > max_deg || (worst_deg_b == max_deg && worst_miss_b > max_miss) {
                                    max_deg = worst_deg_b;
                                    max_miss = worst_miss_b;
                                    worst_note = format!("w={wname} {}", detail);
                                }
                                if range >= 60.0 && (worst_deg_b > max_deg_60 || (worst_deg_b == max_deg_60 && worst_miss_b > max_miss_60)) {
                                    max_deg_60 = worst_deg_b;
                                    max_miss_60 = worst_miss_b;
                                    worst_note_60 = format!("w={wname} {}", detail);
                                }
                            }
                        }
                    }
                    let flag = if max_deg > 1.0 || max_miss > 1.0 || any_held {
                        format!(
                            "{}{}{}{} || >=60m:{:.2}d/{:.2}m {}",
                            if any_held { "HELD " } else { "" },
                            if any_off_target { "OFF_T " } else { "" },
                            if any_out_limits { "OUT_LIM " } else { "" },
                            worst_note,
                            max_deg_60, max_miss_60,
                            if max_deg_60 > 1.0 { worst_note_60.as_str() } else { "OK" }
                        )
                    } else {
                        "OK".to_string()
                    };
                    println!(
                        "{:<24} s{:<3} w{:<2} {:<5} {:<4} {:<6} | {:>6.2}d {:>6.2}d {:>6.2}d {:>6.2}d | {:>6.2}d {:>6.2}m | {}",
                        name, s, w, if flying { "fly" } else { "gnd" }, aimer_count, muzzle_count,
                        lvl_deg, trn_deg, pit_deg, bnk_deg, max_deg, max_miss, flag
                    );
                }
            }
        }

        // Audit stationary turrets on this map.
        let tclasses = world.fleet.turret_classes.clone();
        if world.fleet.seats.is_some() {
            let crews = &mut crate::vehicles::module::f2::live_seats::seats_owner(&mut world.fleet).crews;
            for (ti, turret) in crews.turrets.iter_mut().enumerate() {
                let tname = tclasses.get(ti).cloned().unwrap_or_else(|| format!("turret_{ti}"));
                if !seen_turrets.insert(tname.clone()) {
                    continue;
                }
                let mut max_deg = 0.0_f64;
                let mut max_miss = 0.0_f64;
                let mut worst = String::new();
                for &dy in &[0.0_f64, 0.35, -0.35] {
                    for &dp in &[0.0_f64, 0.15, -0.15] {
                        let yaw = if let Some([lo, hi]) = turret.desc.yaw_limits {
                            (0.5 * (lo + hi) + dy).clamp(lo + 0.02, hi - 0.02)
                        } else {
                            dy
                        };
                        let pitch = dp.clamp(turret.desc.pitch_limits[0] + 0.02, turret.desc.pitch_limits[1] - 0.02);
                        turret.yaw = yaw;
                        turret.pitch = pitch;
                        turret.gun_yaw = 0.0;
                        turret.gun_pitch = 0.0;
                        turret.present();
                        for first_person in [false, true] {
                            for &range in &ranges {
                                let mut cam = CameraPhase::new(CameraContent::default());
                                let x = &mut cam.input;
                                x.fill(0.0);
                                x[cf::VERSION] = CAM_VERSION as f64;
                                x[cf::DT] = 1.0 / 60.0;
                                x[cf::CAMERA_ASPECT] = 16.0 / 9.0;
                                x[cf::CAMERA_NEAR] = 0.1;
                                x[cf::CAMERA_FAR] = 2000.0;
                                x[cf::CAMERA_FOV] = 60.0;
                                x[cf::FIRST_PERSON] = first_person as u8 as f64;
                                x[cf::TURRET_ACTIVE] = 1.0;
                                x[cf::TURRET_ID] = 1.0;
                                x[cf::TURRET_ROOT..cf::TURRET_ROOT + 16].copy_from_slice(&turret.desc.matrix);
                                x[cf::TURRET_PIVOT..cf::TURRET_PIVOT + 3]
                                    .copy_from_slice(&[turret.desc.pivot.x, turret.desc.pivot.y, turret.desc.pivot.z]);
                                x[cf::TURRET_UP..cf::TURRET_UP + 3]
                                    .copy_from_slice(&[turret.desc.up.x, turret.desc.up.y, turret.desc.up.z]);
                                x[cf::TURRET_EYE..cf::TURRET_EYE + 3]
                                    .copy_from_slice(&[turret.desc.camera_eye.x, turret.desc.camera_eye.y, turret.desc.camera_eye.z]);
                                x[cf::TURRET_CENTER..cf::TURRET_CENTER + 3]
                                    .copy_from_slice(&[turret.desc.camera_center.x, turret.desc.camera_center.y, turret.desc.camera_center.z]);
                                x[cf::TURRET_OFFSET..cf::TURRET_OFFSET + 3]
                                    .copy_from_slice(&[turret.desc.camera_offset.x, turret.desc.camera_offset.y, turret.desc.camera_offset.z]);
                                x[cf::TURRET_RATES..cf::TURRET_RATES + 6].fill(30.0);
                                x[cf::TURRET_FACING] = turret.desc.facing;
                                x[cf::TURRET_FIRST] = 48.0 * DEG;
                                x[cf::TURRET_THIRD] = 48.0 * DEG;
                                x[cf::TURRET_TILT] = turret.desc.camera_tilt;
                                x[cf::TURRET_AIM] = 30.0;
                                x[cf::TURRET_YAW] = yaw;
                                x[cf::TURRET_PITCH] = pitch;
                                let mut sky = OpenSky;
                                cam.frame::<V8, _>(&mut sky);

                                let mut gunner = Gunner::default();
                                {
                                    let gx = &mut gunner.input;
                                    gx.fill(0.0);
                                    gx[gf::ACTIVE] = 1.0;
                                    gx[gf::YAW] = turret.desc.facing + yaw;
                                    gx[gf::PITCH] = pitch;
                                    gx[gf::FACING] = turret.desc.facing;
                                    gx[gf::FIRST] = first_person as u8 as f64;
                                    gx[gf::TILT] = turret.desc.camera_tilt;
                                    gx[gf::CAMERA..gf::CAMERA + 3].copy_from_slice(&cam.output[co::POSITION..co::POSITION + 3]);
                                    gx[gf::ROOT..gf::ROOT + 16].copy_from_slice(&turret.desc.matrix);
                                    gx[gf::PIVOT..gf::PIVOT + 3].copy_from_slice(&[turret.desc.pivot.x, turret.desc.pivot.y, turret.desc.pivot.z]);
                                    gx[gf::UP..gf::UP + 3].copy_from_slice(&[turret.desc.up.x, turret.desc.up.y, turret.desc.up.z]);
                                    gx[gf::EYE_OFFSET..gf::EYE_OFFSET + 3].copy_from_slice(&[turret.desc.camera_eye.x, turret.desc.camera_eye.y, turret.desc.camera_eye.z]);
                                    gx[gf::CENTER_OFFSET..gf::CENTER_OFFSET + 3].copy_from_slice(&[turret.desc.camera_center.x, turret.desc.camera_center.y, turret.desc.camera_center.z]);
                                    gx[gf::TRACK_OFFSET..gf::TRACK_OFFSET + 3].copy_from_slice(&[turret.desc.camera_offset.x, turret.desc.camera_offset.y, turret.desc.camera_offset.z]);
                                }
                                gunner.frame();
                                gunner.input[gf::WALL] = 1.0;
                                gunner.input[gf::WALL_DISTANCE] = range + 10.0;
                                gunner.wall();
                                gunner.resolve();
                                let rdir = &gunner.input[gf::RETICLE..gf::RETICLE + 3];
                                let aim_pt = [
                                    cam.output[co::POSITION] + 1024.0 * rdir[0],
                                    cam.output[co::POSITION + 1] + 1024.0 * rdir[1],
                                    cam.output[co::POSITION + 2] + 1024.0 * rdir[2],
                                ];
                                let (_scr, ret_o, ret_d) =
                                    project_and_unproject_reticle(&cam.output, aim_pt, false).unwrap();
                                let mut turret_ahead = turret.desc.position;
                                turret_ahead.sub(&ret_o);
                                let d_tur = turret_ahead.dot(&ret_d).max(0.0);
                                let mut target_pt = ret_o;
                                target_pt.add_scaled_vector(&ret_d, d_tur + range);

                                let sim_eye = turret.aim_origin(first_person, yaw, pitch);
                                let sim_dir = turret.view_direction(yaw, pitch);
                                let mut plane_n = ret_d;
                                plane_n.negate();
                                let mut pw = PlaneWorld { point: target_pt, normal: plane_n };
                                let sim_target = pw.cast(&sim_eye, &sim_dir, 400.0, None)
                                    .map(|h| h.point)
                                    .unwrap_or_else(|| {
                                        let mut p = sim_eye;
                                        p.add_scaled_vector(&sim_dir, 400.0);
                                        p
                                    });
                                for _ in 0..120 {
                                    turret.pose(1.0 / 60.0, Some(&sim_target));
                                }
                                let mut gun_dir = Vector3::default();
                                let muzzle = turret.muzzle(false, Some(&mut gun_dir));
                                let mut shot_dir = gun_dir;
                                turret.fire_direction(&muzzle, &sim_target, &mut shot_dir);
                                let mut ideal = target_pt;
                                ideal.sub(&muzzle);
                                ideal.normalize();
                                let deg = angle_deg(&shot_dir, &ideal);
                                let miss = miss_distance(&muzzle, &shot_dir, &target_pt);
                                if deg > max_deg || (deg == max_deg && miss > max_miss) {
                                    max_deg = deg;
                                    max_miss = miss;
                                    worst = format!(
                                        "dy={dy:.2} dp={dp:.2} {} R={range:.0}m sim_eye_par={:.2}m",
                                        if first_person { "1P" } else { "3P" },
                                        miss_distance(&sim_eye, &sim_dir, &target_pt)
                                    );
                                }
                            }
                        }
                    }
                }
                println!(
                    "TURRET {:<24} | max={:>6.2}d {:>6.2}m | {}",
                    tname, max_deg, max_miss, if max_deg > 0.5 { worst } else { "OK".into() }
                );
                if max_deg > 0.1 || max_miss > 0.05 {
                    failures.push(format!("TURRET {tname}: max={max_deg:.2}d / {max_miss:.2}m"));
                }
            }
        }
    }
    println!("=== AUDITED {} VEHICLES, {} TURRETS ===", seen_vehicles.len(), seen_turrets.len());
    assert!(seen_vehicles.len() >= 26, "expected >= 26 vehicles, got {}", seen_vehicles.len());
    assert_eq!(seen_turrets.len(), 7, "expected 7 turrets, got {}", seen_turrets.len());
    assert!(failures.is_empty(), "vehicle aim audit failures ({}):\n{}", failures.len(), failures.join("\n"));
}

/// Measure 1P exposed-rider head position (+0.1 m up) vs `EyePointOffset` across
/// every 2004 vehicle seat that shows a rider (`rider.node.is_some()` and shootable).
#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn audit_2004_exposed_rider_1p_eye_offset() {
    use crate::rig::rider::{RiderPoints, RiderSample};
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    let files = bfe_content::files::DirFiles::new(root, GameFamily::Swbf1);
    let battles = [
        ("tat1", "rep"), ("bes1", "all"), ("geo1", "rep"), ("hot1", "all"),
        ("nab1", "all"), ("bes1", "rep"), ("end1", "all"), ("nab2", "all"),
        ("tat2", "all"), ("yav1", "all"),
    ];
    let mut seen: BTreeSet<(String, usize)> = BTreeSet::new();
    println!("=== 2004 EXPOSED-RIDER 1P HEAD+0.1m vs EyePointOffset ===");
    println!(
        "{:<24} {:<4} {:<18} | {:>22} | {:>22} | {:>7} | {:>7} {:>7}",
        "vehicle", "seat", "pilot_anim", "head+0.1_local", "eye_offset_local", "dist_m", "err@20m", "err@60m"
    );
    for (map, side) in battles {
        let mut world = crate::world::owner::World::new();
        admit(&mut world, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() }).unwrap();
        let vlist = world.sim.store.vehicles.vehicles.clone();
        for vr in vlist {
            let name = string_text(&world, world.sim.store.vehicle.get(vr).unwrap().name).to_string();
            if world.fleet.poses[vr.slot as usize].is_none() { continue; }
            let nseats = world.fleet.poses[vr.slot as usize].as_ref().unwrap().pose.seats.len();
            for s in 0..nseats {
                let (rider_node, anim_name, clip_idx, nine, eye_local, animal) = {
                    let p = world.fleet.poses[vr.slot as usize].as_mut().unwrap();
                    let h_eye = p.pose.seats[s].eye;
                    let r = p.pose.rig.seats[s].rider.as_ref();
                    let Some(r) = r else { continue };
                    if !r.shootable { continue; }
                    let Some(node) = r.node else { continue };
                    let anim = r.anim.clone();
                    let clip = r.clip.clone();
                    let nine_pose = r.nine_pose;
                    let animal = crate::vehicles::module::f2::live_seats::animal_in(&mut world.fleet, vr);
                    (node, anim, clip, nine_pose, h_eye, animal)
                };
                if !seen.insert((name.clone(), s)) { continue; }
                // Place hull at origin, identity orientation, read rider node world matrix.
                let node_m = {
                    let p = world.fleet.poses[vr.slot as usize].as_mut().unwrap();
                    let root_id = p.pose.rig.root;
                    p.pose.rig.tree.node_mut(root_id).position.set(0.0, 0.0, 0.0);
                    p.pose.rig.tree.node_mut(root_id).copy_quaternion(&Quaternion::default());
                    p.pose.rig.tree.update_matrix_world(root_id, true);
                    p.pose.rig.tree.node(rider_node).matrix_world
                };
                // Sample the real bound riding clip for this vehicle seat on a soldier skeleton.
                let mut pts = RiderPoints::default();
                let mut head_world = Vector3::new(node_m.elements[12], node_m.elements[13] + 1.5, node_m.elements[14]);
                let mut used_clip = false;
                if let Some((bound_unit, clip_id, bound_nine, bound_time)) = world.fleet.riders.clip_for_seat(vr, s) {
                    if let Some(clip) = world.pose.clips.get(clip_id) {
                        let sample = RiderSample {
                            clip,
                            pitch: 0.0,
                            turn: 0.0,
                            time: bound_time.or_else(|| (!bound_nine).then_some(0.0)),
                        };
                        if crate::units::live_pose::rider_points_in(&mut world.units, bound_unit, &sample, &mut pts) {
                            let mut frame = node_m;
                            if animal {
                                let mut origin = Vector3::new(node_m.elements[12], node_m.elements[13], node_m.elements[14]);
                                origin.sub(&pts.pelvis);
                                frame.compose(&origin, &Quaternion::default(), &Vector3::new(1.0, 1.0, 1.0));
                            }
                            head_world = pts.head;
                            head_world.apply_matrix4(&frame);
                            used_clip = true;
                        }
                    }
                }
                let _ = (clip_idx, nine);
                let cam_eye = Vector3::new(head_world.x, head_world.y + 0.1, head_world.z);
                let sim_eye = if s == 0 {
                    eye_local
                } else {
                    let p = world.fleet.poses[vr.slot as usize].as_ref().unwrap();
                    let sp = &p.pose.seats[s];
                    let mut e = eye_local;
                    e.add(&sp.pivot);
                    e
                };
                let mut diff = cam_eye;
                diff.sub(&sim_eye);
                let dist = diff.length();
                let err20 = (diff.x.hypot(diff.y)).atan2(20.0) / DEG;
                let err60 = (diff.x.hypot(diff.y)).atan2(60.0) / DEG;
                println!(
                    "{:<24} s{:<3} {:<18} | ({:>5.2},{:>5.2},{:>5.2}) | ({:>5.2},{:>5.2},{:>5.2}) | {:>6.2}m | {:>6.2}d {:>6.2}d (clip={})",
                    name, s, anim_name,
                    cam_eye.x, cam_eye.y, cam_eye.z,
                    sim_eye.x, sim_eye.y, sim_eye.z,
                    dist, err20, err60, used_clip
                );
            }
        }
    }
}

/// Audit all Battlefront II (2005) vehicle seats BEFORE (seat_eye, no 0-aimer convergence)
/// vs AFTER (shared camera aim_origin, human 0-aimer convergence) and verify 2005 walker
/// camera keys match between sim `SeatPose` and the client's `WALKERSECTION` overlay.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn audit_all_2005_vehicle_seats() {
    use crate::world::admit::mission::{admit_developer_mission, MissionPreferences, MissionSelection};
    use crate::world::admit::Bots;

    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let files = bfe_content::files::DirFiles::from_resolved_root(root, GameFamily::Swbf2);
    let missions = [
        ("geo1", "cw", "con"), ("hot1", "gcw", "con"), ("kas2", "cw", "con"), ("myg1", "cw", "con"),
        ("fel1", "cw", "con"), ("nab2", "cw", "con"), ("tat2", "gcw", "con"), ("end1", "gcw", "con"),
        ("uta1", "cw", "con"), ("yav1", "gcw", "con"), ("pol1", "cw", "con"), ("cor1", "cw", "con"),
        ("spa1", "gcw", "ass"), ("spa3", "cw", "ass"),
    ];

    #[derive(Clone, Copy)]
    struct PoseCase { yaw: f64, tilt: f64, roll: f64, aim_dy: f64, aim_dp: f64 }
    let poses = [
        PoseCase { yaw: 0.0, tilt: 0.0,  roll: 0.0,  aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { yaw: 1.1, tilt: 0.0,  roll: 0.0,  aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { yaw: 0.0, tilt: 0.22, roll: 0.0,  aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { yaw: 0.0, tilt: 0.0,  roll: 0.25, aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { yaw: 1.1, tilt: 0.20, roll: 0.25, aim_dy: 0.0,  aim_dp: 0.0 },
        PoseCase { yaw: 1.1, tilt: 0.20, roll: 0.25, aim_dy: 0.20, aim_dp: 0.12 },
    ];
    let ranges = [20.0_f64, 60.0, 150.0, 300.0];
    let mut seen_vehicles: BTreeSet<String> = BTreeSet::new();
    let mut regressed: Vec<String> = Vec::new();
    let mut walker_mismatches: Vec<String> = Vec::new();

    println!("=== BATTLEFRONT II (2005) VEHICLE SEAT AUDIT (OLD vs NEW) ===");
    println!(
        "{:<28} {:<4} {:<3} {:<5} {:<4} | {:>10} {:>10} | {:>10} {:>10} | verdict",
        "vehicle", "seat", "wpn", "fly", "aims",
        "old_max", "new_max", "old_>=60m", "new_>=60m"
    );

    for (map, era, mode) in missions {
        let mut world = crate::world::owner::World::new();
        let options = Options {
            family: GameFamily::Swbf2,
            map: map.into(),
            side: if era == "cw" { "rep" } else { "all" }.into(),
            mode: mode.into(),
            seed: 1,
            bots: Bots { fielded: false, ..Default::default() },
            ..Default::default()
        };
        let selection = MissionSelection {
            family: GameFamily::Swbf2,
            map: map.into(),
            era: era.into(),
            mode: mode.into(),
            seed: 1,
        };
        if admit_developer_mission(
            &mut world,
            &files,
            &options,
            &selection,
            MissionPreferences { direct_spawn: true, bots_per_team: Some(0), ..Default::default() },
        ).is_err() {
            continue;
        }
        let vlist = world.sim.store.vehicles.vehicles.clone();
        for vr in vlist {
            let name = string_text(&world, world.sim.store.vehicle.get(vr).unwrap().name).to_string();
            if world.fleet.poses[vr.slot as usize].is_none() || world.fleet.firing.as_ref().unwrap().crafts[vr.slot as usize].is_none() {
                continue;
            }
            if !seen_vehicles.insert(name.clone()) {
                continue;
            }
            let def = world.fleet.defs.as_ref().unwrap().get(&name).cloned().unwrap();
            let seat_weapons: Vec<Vec<(WeaponGeometry, String)>> = {
                let f = world.fleet.firing.as_ref().unwrap();
                let craft = f.crafts[vr.slot as usize].as_ref().unwrap();
                craft.seats.iter().enumerate().map(|(si, ws)| {
                    ws.iter().enumerate().map(|(wi, &wr)| {
                        let m = f.weapons.get(wr).unwrap();
                        let wname = def.get("seats")
                            .and_then(|s| s.as_array())
                            .and_then(|a| a.get(si))
                            .and_then(|s| s.get("weapons"))
                            .and_then(|ws| ws.as_array())
                            .and_then(|a| a.get(wi))
                            .and_then(|w| w.get("class"))
                            .and_then(|c| c.as_str())
                            .unwrap_or("?")
                            .to_string();
                        (m.keys.clone(), wname)
                    }).collect()
                }).collect()
            };
            let flying = world.sim.store.vehicle.get(vr).unwrap().flying;
            let walking = world.sim.store.vehicle.get(vr).unwrap().walking;
            let bounds_min = world.sim.store.vehicle.get(vr).unwrap().bounds_min;
            let bounds_max = world.sim.store.vehicle.get(vr).unwrap().bounds_max;

            // 2005 walkers: check that SeatPose camera keys match the seat_cam_from_def JSON.
            if walking {
                let nseats = world.fleet.poses[vr.slot as usize].as_ref().unwrap().pose.seats.len();
                for s in 0..nseats {
                    let cam_desc = seat_cam_from_def(&def, s);
                    let sp = &world.fleet.poses[vr.slot as usize].as_ref().unwrap().pose.seats[s];
                    let eq3 = |a: Vector3, b: [f64; 3]| (a.x - b[0]).abs() < 1e-6 && (a.y - b[1]).abs() < 1e-6 && (a.z - b[2]).abs() < 1e-6;
                    if !eq3(sp.eye, cam_desc.eye) || !eq3(sp.center, cam_desc.center) || !eq3(sp.offset, cam_desc.offset) || (sp.tilt - cam_desc.tilt).abs() > 1e-6 {
                        walker_mismatches.push(format!("{name} s{s}: sim({:?},{:?},{:?},{:.4}) != def({:?},{:?},{:?},{:.4})",
                            sp.eye, sp.center, sp.offset, sp.tilt, cam_desc.eye, cam_desc.center, cam_desc.offset, cam_desc.tilt));
                    }
                }
            }

            for (s, wlist) in seat_weapons.iter().enumerate() {
                let cam_desc = seat_cam_from_def(&def, s);
                for (w, (keys, wname)) in wlist.iter().enumerate() {
                    let mut old_max = 0.0_f64;
                    let mut new_max = 0.0_f64;
                    let mut old_60 = 0.0_f64;
                    let mut new_60 = 0.0_f64;
                    let mut aimer_count = 0usize;

                    for &human_rule in &[false, true] {
                        let mut cur_max = 0.0_f64;
                        let mut cur_60 = 0.0_f64;
                        for &pcase in &poses {
                            for first_person in [false, true] {
                                for &range in &ranges {
                                    let res = geometry_in(&mut world, vr, |h, _| {
                                        h.alive = true;
                                        h.sleeping = Some(false);
                                        h.position = Vector3::new(0.0, 200.0, 0.0);
                                        h.velocity = Vector3::default();
                                        h.yaw = pcase.yaw;
                                        h.tilt = pcase.tilt;
                                        h.roll = pcase.roll;
                                        let euler = Euler::new(-pcase.tilt, pcase.yaw, pcase.roll, EulerOrder::YXZ);
                                        let mut q = Quaternion::default();
                                        q.set_from_euler(&euler);
                                        h.quaternion = q;
                                        h.flight.state = Some(crate::flight::FlightState::Flying);
                                        h.flight.gear = 0.0;
                                        let (yaw_lim, pitch_lim) = (
                                            h.seats[s].yaw_limits,
                                            h.seats[s].pitch_limits,
                                        );
                                        let (seat_yaw, seat_pitch) = if flying && s == 0 {
                                            let mut fwd = Vector3::new(0.0, 0.0, 1.0);
                                            fwd.apply_quaternion(&h.quaternion);
                                            (fwd.x.atan2(fwd.z), fwd.y.clamp(-1.0, 1.0).asin())
                                        } else {
                                            let sy = clamp_seat_yaw(h.yaw, pcase.aim_dy, yaw_lim);
                                            let sp_mid = 0.5 * (pitch_lim[0] + pitch_lim[1]);
                                            let sp = if pitch_lim[0] + 0.04 >= pitch_lim[1] {
                                                sp_mid
                                            } else {
                                                (pcase.aim_dp).clamp(pitch_lim[0] + 0.02, pitch_lim[1] - 0.02)
                                            };
                                            (sy, sp)
                                        };
                                        for si in 0..h.seats.len() {
                                            h.seats[si].lease = None;
                                            h.seats[si].aim_yaw = h.yaw;
                                            h.seats[si].pitch = 0.0;
                                        }
                                        h.seat_index = s;
                                        h.seats[s].aim_yaw = seat_yaw;
                                        h.seats[s].pitch = seat_pitch;
                                        h.seats[s].lease = Some(crate::vehicles::hull::Lease {
                                            human: false,
                                            network_human: human_rule,
                                            first_person,
                                            ..Default::default()
                                        });
                                        for sp in &mut h.pose.as_mut().unwrap().seats {
                                            sp.target = None;
                                            sp.aiming = false;
                                            sp.ring_corr = 0.0;
                                            for wp in &mut sp.weapons {
                                                for a in &mut wp.aimers {
                                                    a.yaw = 0.0;
                                                    a.pitch = 0.0;
                                                }
                                            }
                                        }
                                        let mut init_pw = PlaneWorld {
                                            point: Vector3::new(0.0, 40.0, 200.0),
                                            normal: Vector3::new(0.0, 0.0, -1.0),
                                        };
                                        h.aim_tick(&mut init_pw, 1.0, 0.0);

                                        let mut cam = CameraPhase::new(CameraContent::default());
                                        cam.set_authored_pilot_chase(true);
                                        let x = &mut cam.input;
                                        x.fill(0.0);
                                        x[cf::VERSION] = CAM_VERSION as f64;
                                        x[cf::DT] = 1.0 / 60.0;
                                        x[cf::CAMERA_ASPECT] = 16.0 / 9.0;
                                        x[cf::CAMERA_NEAR] = 0.1;
                                        x[cf::CAMERA_FAR] = 2000.0;
                                        x[cf::CAMERA_FOV] = 60.0;
                                        x[cf::FIRST_PERSON] = first_person as u8 as f64;
                                        x[cf::VEHICLE_ACTIVE] = 1.0;
                                        x[cf::VEHICLE_RESET] = 1.0;
                                        x[cf::VEHICLE_ID] = 1.0;
                                        x[cf::VEHICLE_FLYING] = flying as u8 as f64;
                                        x[cf::VEHICLE_WALKING] = walking as u8 as f64;
                                        x[cf::VEHICLE_SEAT] = s as f64;
                                        let root = h.pose.as_ref().unwrap().rig.root;
                                        let root_mat = h.pose.as_ref().unwrap().rig.tree.node(root).matrix_world.elements;
                                        let root_q = h.pose.as_ref().unwrap().rig.tree.node(root).quaternion;
                                        let angles = camera_angles(&root_q, flying);
                                        x[cf::VEHICLE_HULL..cf::VEHICLE_HULL + 16].copy_from_slice(&root_mat);
                                        x[cf::VEHICLE_POSITION..cf::VEHICLE_POSITION + 3].copy_from_slice(&root_mat[12..15]);
                                        x[cf::SEAT_POSITION..cf::SEAT_POSITION + 3].copy_from_slice(&root_mat[12..15]);
                                        x[cf::VEHICLE_DRAWN..cf::VEHICLE_DRAWN + 4]
                                            .copy_from_slice(&[root_q.x, root_q.y, root_q.z, root_q.w]);
                                        x[cf::VEHICLE_FLIGHT_FRAME..cf::VEHICLE_FLIGHT_FRAME + 4]
                                            .copy_from_slice(&[h.quaternion.x, h.quaternion.y, h.quaternion.z, h.quaternion.w]);
                                        x[cf::VEHICLE_YAW] = angles.y;
                                        x[cf::VEHICLE_TILT] = -angles.x;
                                        x[cf::VEHICLE_ROLL] = angles.z;
                                        x[cf::VEHICLE_HUMAN] = 1.0;
                                        x[cf::VEHICLE_MAX_SPEED] = h.flight.config.max_speed;
                                        x[cf::VEHICLE_HEALTH] = 100.0;
                                        x[cf::VEHICLE_BOUNDS..cf::VEHICLE_BOUNDS + 3].copy_from_slice(&bounds_min);
                                        x[cf::VEHICLE_BOUNDS + 3..cf::VEHICLE_BOUNDS + 6].copy_from_slice(&bounds_max);
                                        for k in 0..3 {
                                            x[cf::VEHICLE_CENTER + k] = (bounds_min[k] + bounds_max[k]) * 0.5;
                                            x[cf::VEHICLE_SIZE + k] = bounds_max[k] - bounds_min[k];
                                        }
                                        x[cf::SEAT_YAW] = seat_yaw;
                                        x[cf::SEAT_PITCH] = seat_pitch;
                                        x[cf::SEAT_EYE..cf::SEAT_EYE + 3].copy_from_slice(&cam_desc.eye);
                                        x[cf::SEAT_CENTER..cf::SEAT_CENTER + 3].copy_from_slice(&cam_desc.center);
                                        x[cf::SEAT_OFFSET..cf::SEAT_OFFSET + 3].copy_from_slice(&cam_desc.offset);
                                        let sp = &h.pose.as_ref().unwrap().seats[s];
                                        x[cf::SEAT_PIVOT..cf::SEAT_PIVOT + 3].copy_from_slice(&[sp.pivot.x, sp.pivot.y, sp.pivot.z]);
                                        x[cf::VEHICLE_EYE_HULL] = eye_on_hull(s, cam_desc.turret, &Vector3::new(cam_desc.eye[0], cam_desc.eye[1], cam_desc.eye[2]), &sp.pivot) as u8 as f64;
                                        x[cf::SEAT_UP..cf::SEAT_UP + 3].copy_from_slice(&[sp.up.x, sp.up.y, sp.up.z]);
                                        x[cf::SEAT_RATES..cf::SEAT_RATES + 6].copy_from_slice(&cam_desc.rates);
                                        x[cf::SEAT_TILT] = cam_desc.tilt;
                                        x[cf::SEAT_FIRST] = cam_desc.first;
                                        x[cf::SEAT_THIRD] = cam_desc.third;
                                        x[cf::SEAT_AIM] = cam_desc.aim;
                                        let mut sky = OpenSky;
                                        cam.frame::<V8, _>(&mut sky);

                                        let pilot = flying && s == 0;
                                        let ret_aim_dir = if pilot {
                                            let mut d = Vector3::new(0.0, 0.0, 1.0);
                                            d.apply_quaternion(&h.quaternion);
                                            d
                                        } else {
                                            crate::vehicles::pose::aim_vector(seat_yaw, seat_pitch)
                                        };
                                        let cam_pos = [cam.output[co::POSITION], cam.output[co::POSITION + 1], cam.output[co::POSITION + 2]];
                                        let aim_point = [
                                            cam_pos[0] + 1024.0 * ret_aim_dir.x,
                                            cam_pos[1] + 1024.0 * ret_aim_dir.y,
                                            cam_pos[2] + 1024.0 * ret_aim_dir.z,
                                        ];
                                        let Some((_screen, ret_origin, ret_dir)) =
                                            project_and_unproject_reticle(&cam.output, aim_point, !pilot)
                                        else {
                                            return (0usize, 0.0_f64);
                                        };
                                        let mut seat_pos = h.position;
                                        if s > 0 {
                                            let sp = &h.pose.as_ref().unwrap().seats[s];
                                            let mut p = sp.pivot;
                                            p.apply_matrix4(&h.pose.as_ref().unwrap().rig.tree.node(root).matrix_world);
                                            seat_pos = p;
                                        }
                                        let mut hull_ahead = seat_pos;
                                        hull_ahead.sub(&ret_origin);
                                        let d_hull = hull_ahead.dot(&ret_dir).max(0.0);
                                        let mut target_pt = ret_origin;
                                        target_pt.add_scaled_vector(&ret_dir, d_hull + range);
                                        let mut plane_n = ret_dir;
                                        plane_n.negate();
                                        let mut pworld = PlaneWorld { point: target_pt, normal: plane_n };
                                        for _ in 0..120 {
                                            h.aim_tick(&mut pworld, 1.0, 1.0 / 60.0);
                                        }
                                        let mlen = h.pose.as_ref().unwrap().rig.seats[s].weapons[w].muzzles.len();
                                        let alen = h.pose.as_ref().unwrap().rig.seats[s].weapons[w].aimers.len();
                                        let mut worst_deg = 0.0_f64;
                                        for b in 0..mlen.max(1) {
                                            h.pose.as_mut().unwrap().seats[s].weapons[w].barrel = b as f64;
                                            let mut muzzle = Vector3::default();
                                            let m = h.muzzle_of(s, w, keys, |_| 0.0, &mut muzzle);
                                            if h.held_by_limits(s, w, m.aimer, keys) { continue; }
                                            let target = h.pose.as_ref().unwrap().seats[s].target;
                                            let fallback = h.bot_aim(s);
                                            let shot_dir = h.shot_direction(s, w, m.aimer, keys, &muzzle, target.as_ref(), Some(&fallback));
                                            let mut ideal = target_pt;
                                            ideal.sub(&muzzle);
                                            ideal.normalize();
                                            worst_deg = worst_deg.max(angle_deg(&shot_dir, &ideal));
                                        }
                                        (alen, worst_deg)
                                    });
                                    aimer_count = res.0;
                                    cur_max = cur_max.max(res.1);
                                    if range >= 60.0 { cur_60 = cur_60.max(res.1); }
                                }
                            }
                        }
                        if human_rule { new_max = cur_max; new_60 = cur_60; } else { old_max = cur_max; old_60 = cur_60; }
                    }
                    let verdict = if new_max > old_max + 0.15 {
                        regressed.push(format!("{name} s{s} w{w} ({wname}): old={old_max:.2}d -> new={new_max:.2}d"));
                        "WORSE"
                    } else if old_max - new_max > 0.15 {
                        "BETTER"
                    } else {
                        "SAME"
                    };
                    println!(
                        "{:<28} s{:<3} w{:<2} {:<5} {:<4} | {:>9.2}d {:>9.2}d | {:>9.2}d {:>9.2}d | {} ({})",
                        name, s, w, if flying { "fly" } else { "gnd" }, aimer_count,
                        old_max, new_max, old_60, new_60, verdict, wname
                    );
                }
            }
        }
    }
    println!("=== AUDITED {} 2005 VEHICLES, {} WALKER MISMATCHES, {} REGRESSIONS ===",
        seen_vehicles.len(), walker_mismatches.len(), regressed.len());
    for m in &walker_mismatches { println!("WALKER MISMATCH: {m}"); }
    for r in &regressed { println!("REGRESSION: {r}"); }
    assert!(walker_mismatches.is_empty(), "2005 walker camera mismatches:\n{}", walker_mismatches.join("\n"));
    assert!(regressed.is_empty(), "2005 vehicle seat regressions:\n{}", regressed.join("\n"));
}
