//! The client's hull frame: a ground hull, a walker asking for its leg rays,
//! a dying walker, records at and past their limits, forged offsets, and no
//! allocation once its rigs are registered; a craft's gear clock following
//! its replicated flight state.
use bfe_presentation::{
    layout::{
        self, cast_ray as cr, vehicle_aimer_output as ao, vehicle_entry as ve, vehicle_entry_output as eo,
        vehicle_flight_state as fs, vehicle_frame as vf, vehicle_header as vh, vehicle_mode as mode, vehicle_node as vn, vehicle_root as vr,
        vehicle_seat_input as si,
    },
    vehicles::{RiderSeat, RigInput, Vehicles},
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
struct Count;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}
fn tracking() -> bool {
    TRACK.try_with(Cell::get).unwrap_or(false)
}
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if tracking() {
            ALLOCS.with(|n| n.set(n.get() + 1));
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if tracking() {
            ALLOCS.with(|n| n.set(n.get() + 1));
        }
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static ALLOCATOR: Count = Count;

// A two-bone clip: bone 1 turns about z, a rising to pi/4 over 31 frames.
fn clip(v: &mut Vehicles) -> u32 {
    let frames = 31;
    let mut data = Vec::new();
    for bone in 0..2 {
        for f in 0..frames {
            let a = if bone == 1 { f as f64 / 30.0 * std::f64::consts::FRAC_PI_4 } else { 0.0 };
            data.extend_from_slice(&[0.0, 0.0, a.sin() as f32, a.cos() as f32, 0.0, bone as f32, 0.0]);
        }
    }
    v.load_clip(frames, 30.0, false, vec![0, 1], data)
}
// A hull of three bones: a body, a turret on it (an aimer's bone, seat 1's
// turret) and a barrel on the turret.
fn rig(walker: bool, c: u32) -> serde_json::Value {
    let bone = |parent: i32, y: f64| {
        serde_json::json!({ "parent": parent, "position": [0.0, y, 0.0], "quaternion": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0], "bind": [0.0, 0.0, 0.0, 1.0, 0.0, y, 0.0] })
    };
    let clip = serde_json::json!({ "handle": c, "duration": 1.0 });
    let aimer = serde_json::json!({ "bone": 1, "owner": -1, "yawRate": 2.0, "pitchRate": 1.0, "yawLimits": [-1.0, 1.0], "pitchLimits": [-0.5, 0.5], "wrapYaw": false, "yaw": 0.0, "pitch": 0.0 });
    serde_json::json!({
        "bones": [bone(-1, 0.0), bone(0, 1.0), bone(1, 0.5)],
        "yxz": true, "hasPose": walker, "poseRoot": -1, "flying": false, "creature": false,
        "idle": if walker { clip.clone() } else { serde_json::Value::Null },
        "left": if walker { clip.clone() } else { serde_json::Value::Null },
        "right": if walker { clip.clone() } else { serde_json::Value::Null },
        "liftLeft": if walker { clip.clone() } else { serde_json::Value::Null },
        "liftRight": if walker { clip.clone() } else { serde_json::Value::Null },
        "death": if walker { clip.clone() } else { serde_json::Value::Null },
        "takeoff": null, "gearRoot": -1,
        "legs": if walker { serde_json::json!({ "rayLength": 4.0, "at": [[[1.0, 0.0, 1.0], [-1.0, 0.0, 1.0]]], "bones": [[1, 2]] }) } else { serde_json::Value::Null },
        "seats": [
            { "turret": -1, "up": [0.0, 1.0, 0.0], "yawFactor": 1.0, "pitchFactor": 1.0, "weapons": [[aimer]], "muzzles": [{ "barrel": 2, "rest": [0.0, 0.5, 0.0], "recoil": 0.3 }] },
            { "turret": 1, "up": [0.0, 1.0, 0.0], "yawFactor": 1.0, "pitchFactor": 1.0, "weapons": [], "muzzles": [] }
        ],
        "wheels": [[2, [1.0, 0.0, 0.0]]],
        // A marker on the barrel and a skinned mesh on the root.
        "nodes": [{ "parent": 3, "position": [0.0, 0.0, 2.0], "quaternion": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0], "skinned": false },
                  { "parent": 0, "position": [0.0, 0.0, 0.0], "quaternion": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0], "skinned": true }],
        "deathSpan": if walker { 2.0 } else { 0.0 }
    })
}
fn add(v: &mut Vehicles, walker: bool, c: u32) -> usize {
    v.add_rig(serde_json::from_value(rig(walker, c)).unwrap())
}
// An entry for `rig`'s slot 0, alive at the tick (alpha 1), dt seconds on.
fn entry(v: &mut Vehicles, e: usize, rig: usize, m: u32, dt: f64) -> usize {
    let (input, output) = (v.slot_input(rig, 0), v.slot_output(rig, 0));
    let at = vf::STRIDE + e * ve::STRIDE;
    let x = &mut v.input[at..at + ve::STRIDE];
    x.fill(0.0);
    x[ve::RIG] = rig as f64;
    x[ve::MODE] = m as f64;
    x[ve::ALPHA] = 1.0;
    x[ve::DT] = dt;
    x[ve::FRAME_DT] = dt;
    x[ve::POSITION..ve::POSITION + 3].copy_from_slice(&[5.0, 1.0, -2.0]);
    x[ve::QUATERNION + 3] = 1.0;
    x[ve::TICK_QUATERNION + 3] = 1.0;
    x[ve::TICK_FROM..ve::TICK_FROM + 3].copy_from_slice(&[5.0, 1.0, -2.0]);
    x[ve::YAW] = 0.5;
    x[ve::TICK_YAW] = 0.5;
    x[ve::WALK_FROM_PHASE] = f64::NAN;
    x[ve::GEAR] = f64::NAN;
    x[ve::GEAR_FOLLOW] = -1.0;
    x[ve::BODY] = 7.0;
    x[ve::DYING] = 1.0;
    x[ve::INPUT] = input as f64;
    x[ve::OUTPUT] = output as f64;
    output
}
fn frame(v: &mut Vehicles, entries: usize) {
    v.input[vf::VERSION] = layout::VERSION as f64;
    v.input[vf::ENTRIES] = entries as f64;
    v.place();
    v.pose();
}

#[test]
fn a_ground_hull_is_placed_and_its_held_seat_turned() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let r = add(&mut v, false, c);
    let o = entry(&mut v, 0, r, mode::ALIVE, 1.0 / 60.0);
    // Seat 0 held, aiming at a point to the hull's left.
    let seats = v.slot_input(r, 0); // no legs: the seats come first
    v.stream_in[seats + si::HELD] = 1.0;
    v.stream_in[seats + si::POSE] = 1.0;
    v.stream_in[seats + si::TARGET] = 1.0;
    v.stream_in[seats + si::TARGET_POINT..seats + si::TARGET_POINT + 3].copy_from_slice(&[50.0, 2.0, -2.0]);
    frame(&mut v, 1);
    assert_eq!(v.header[vh::STATUS], 0.0);
    assert_eq!(v.stream_out[o + eo::ROOT_MODE], vr::EULER as f64);
    assert_eq!(&v.stream_out[o + eo::POSITION..o + eo::POSITION + 3], &[5.0, 1.0, -2.0]);
    assert_eq!(v.stream_out[o + eo::ROTATION + 1], 0.5, "the heading between equal ticks");
    // Its aimer turned toward the target by its rate over the frame.
    let a = o + eo::STRIDE;
    assert_eq!(v.stream_out[a + ao::WRITTEN], 1.0);
    assert_eq!(v.stream_out[a + ao::POSED], 1.0);
    // Turned 2/60 rad off the hull's heading (0.5) about its up.
    let (fx, fz) = (v.stream_out[a + ao::FACING], v.stream_out[a + ao::FACING + 2]);
    assert!(((fx.atan2(fz) - 0.5).abs() - 2.0 / 60.0).abs() < 1e-9, "{}", fx.atan2(fz));
    // The nodes: the root's world matrix at its place, the marker 2 m along
    // the barrel, the mesh's bind inverse undoing the root's.
    let n = o + eo::STRIDE + ao::STRIDE;
    assert_eq!(&v.stream_out[n + vn::WORLD + 12..n + vn::WORLD + 15], &[5.0, 1.0, -2.0]);
    let marker = n + 4 * vn::STRIDE;
    assert!((v.stream_out[marker + vn::WORLD + 13] - 2.5).abs() < 1e-12);
    let skin = n + 6 * vn::STRIDE;
    let w = &v.stream_out[n + vn::WORLD..n + vn::WORLD + 16];
    assert!((v.stream_out[skin + 12] + (w[0] * w[12] + w[1] * w[13] + w[2] * w[14])).abs() < 1e-9);
}

// Both games' AT-TE mount the gun and rider separately under a yaw-only
// turret. The child gun has zero limits on both axes and the seat sets pitch.
fn walker_gunner(v: &mut Vehicles, depression: f64) -> RigInput {
    let mut d: RigInput = serde_json::from_value(rig(true, clip(v))).unwrap();
    d.wheels.clear();
    d.legs = None;
    d.seats[0].muzzles.clear();
    let mut gun = d.seats[0].weapons.pop().unwrap();
    gun[0].bone = 2;
    gun[0].yaw_limits = [-0., 0.];
    gun[0].pitch_limits = [-0., 0.];
    d.seats[1].weapons.push(gun);
    d.seats[1].pitch_factor = 0.;
    d.nodes[0].position = [0., 0., 8.5]; // muzzle on the gun
    d.nodes[1].parent = 2; // rider on the turret
    d.nodes[1].skinned = false;
    d.nodes[1].position = [0., 0., -1.];
    d.seats[1].rider = Some(RiderSeat {
        node: 5, turn_rate: 2., pitch_limits: [-depression.to_radians(), 15_f64.to_radians()], ..Default::default()
    });
    d
}

fn pose_gunner(v: &mut Vehicles, r: usize, yaw: f64, pitch: f64, network: bool) {
    // A fresh replicated angle can arrive without any time for independent aim.
    entry(v, 0, r, mode::ALIVE, if network { 0. } else { 0.1 });
    v.input[vf::STRIDE + ve::NETWORK] = f64::from(network);
    let at = v.slot_seats(r, 0) + si::STRIDE;
    v.stream_in[at + si::HELD] = 1.;
    v.stream_in[at + si::POSE] = 1.;
    v.stream_in[at + si::AIM_YAW] = yaw;
    v.stream_in[at + si::PITCH] = pitch;
    frame(v, 1);
    assert_eq!(v.header[vh::STATUS], 0.);
}

#[test]
fn walker_main_gun_tracks_the_seat_while_the_rider_stays_level() {
    for depression in [10_f64, 15.] {
        let mut v = Vehicles::new();
        let d = walker_gunner(&mut v, depression);
        let r = v.add_rig(d);
        for network in [false, true] {
            for (yaw, pitch) in [(-0.8, -depression.to_radians()), (1.2, 15_f64.to_radians())] {
                pose_gunner(&mut v, r, yaw, pitch, network);
                let nodes = v.slot_nodes(r, 0).unwrap();
                let gun = &nodes[3 * vn::STRIDE + vn::WORLD..];
                let muzzle = &nodes[4 * vn::STRIDE + vn::WORLD..];
                let aim = [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()];
                for (i, dir) in aim.into_iter().enumerate() {
                    assert!((muzzle[12 + i] - gun[12 + i] - 8.5 * dir).abs() < 1e-8, "axis {i}, aim {aim:?}");
                    assert!((muzzle[8 + i] - dir).abs() < 1e-8);
                }
                let sources = v.sources.borrow();
                let rider = sources.get(r as f64, 1., sources.epoch).unwrap();
                assert_eq!((rider.yaw, rider.pitch), (yaw, pitch));
                assert!((rider.position.y - 2.).abs() < 1e-8 && rider.frame.elements[9].abs() < 1e-8);
                assert!((rider.frame.elements[8] - yaw.sin()).abs() < 1e-8);
            }
        }
    }
}

#[test]
fn independent_and_single_axis_guns_keep_their_authored_pitch_limits() {
    for (parent, yaw, pitch, expected) in [
        (0, [0., 0.], [0., 0.], 0.), // fixed to the hull
        (1, [-0.5, 0.5], [0., 0.], 0.), // yaw only
        (1, [0., 0.], [-0.05, 0.05], 0.05), // independent elevation
    ] {
        let mut v = Vehicles::new();
        let mut d = walker_gunner(&mut v, 10.);
        d.bones[2].parent = parent;
        let gun = &mut d.seats[1].weapons[0][0];
        gun.yaw_limits = yaw;
        gun.pitch_limits = pitch;
        let r = v.add_rig(d);
        pose_gunner(&mut v, r, 0.8, 0.2, false);
        assert_eq!(v.aimer_angles(r).next().unwrap()[4], expected);
    }
}

#[test]
fn a_free_camera_or_geared_turret_does_not_elevate_a_fixed_barrel() {
    for factor in [1., 0.5] {
        let mut v = Vehicles::new();
        let mut d = walker_gunner(&mut v, 10.);
        if factor == 1. {
            d.seats[1].rider.as_mut().unwrap().pitch_limits = [-1.5, 1.5];
        }
        d.seats[1].yaw_factor = factor;
        let r = v.add_rig(d);
        pose_gunner(&mut v, r, 0.8, 0.2, false);
        assert_eq!(v.aimer_angles(r).next().unwrap()[4], 0.);
    }
}

#[test]
fn walker_ground_rays_preserve_seat_aim() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let r = add(&mut v, true, c);
    entry(&mut v, 0, r, mode::ALIVE, 1.0 / 60.0);
    let seats = v.slot_seats(r, 0);
    v.stream_in[seats + si::HELD] = 1.0;
    v.stream_in[seats + si::POSE] = 1.0;
    v.stream_in[seats + si::AIM_YAW] = 2.3;
    v.stream_in[seats + si::PITCH] = -0.12;
    v.input[vf::VERSION] = layout::VERSION as f64;
    v.input[vf::ENTRIES] = 1.0;
    v.place();
    for (k, distance) in [3.0, 2.0].into_iter().enumerate() {
        v.rays[k * cr::STRIDE + cr::HIT] = 1.0;
        v.rays[k * cr::STRIDE + cr::DISTANCE] = distance;
    }
    v.pose();
    let input = v.slot_input(r, 0);
    assert_eq!(&v.stream_in[input + 1..input + 3], &[1.0, 2.0]);
    assert_eq!(&v.stream_in[seats + si::AIM_YAW..seats + si::PITCH + 1], &[2.3, -0.12]);
}

#[test]
fn a_walker_asks_for_its_leg_rays_and_a_dying_one_plays_its_death() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let r = add(&mut v, true, c);
    let o = entry(&mut v, 0, r, mode::ALIVE, 1.0 / 60.0);
    v.input[vf::VERSION] = layout::VERSION as f64;
    v.input[vf::ENTRIES] = 1.0;
    v.place();
    assert_eq!(v.header[vh::RAYS], 2.0);
    assert_eq!(v.stream_out[o + eo::RAYS], 2.0);
    // Each foot's ray from L (4 m) above it, 2L down, past the hull's body.
    let ray = &v.rays[..cr::STRIDE];
    assert_eq!(&ray[cr::DIRECTION..cr::DIRECTION + 3], &[0.0, -1.0, 0.0]);
    assert_eq!((ray[cr::FAR], ray[cr::HYPOT], ray[cr::IGNORE]), (8.0, 0.0, 7.0));
    assert!((ray[cr::ORIGIN + 1] - 5.0).abs() < 1e-12);
    // The host's casts: the left foot's ground 1 m higher.
    for (k, d) in [3.0, 4.0].into_iter().enumerate() {
        v.rays[k * cr::STRIDE + cr::HIT] = 1.0;
        v.rays[k * cr::STRIDE + cr::DISTANCE] = d;
    }
    v.pose();
    let i = v.slot_input(r, 0);
    assert_eq!((v.stream_in[i + 1], v.stream_in[i + 2]), (1.0, 0.0), "L - distance");
    assert_eq!(v.stream_out[o + eo::LEG_SIDES], 1.0);
    assert!(v.stream_out[o + eo::STRIDE] < 0.0, "the left foot lifted");
    entry(&mut v, 0, r, mode::DYING, 0.0);
    frame(&mut v, 1);
    assert_eq!(v.stream_out[o + eo::ROOT_MODE], vr::EULER as f64);
}

#[test]
fn records_past_their_limits_and_forged_offsets_pose_nothing() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let a = add(&mut v, true, c);
    let b = add(&mut v, false, c);
    // More entries than the records hold: the count clamps.
    for e in 0..v.entries_capacity() {
        entry(&mut v, e, if e.is_multiple_of(2) { a } else { b }, mode::ALIVE, 1.0 / 60.0);
    }
    v.input[vf::VERSION] = layout::VERSION as f64;
    v.input[vf::ENTRIES] = 1e9;
    v.place();
    v.pose();
    v.input[vf::ENTRIES] = f64::NAN;
    v.place();
    v.pose();
    // A rig past the registered ones, a negative one, and offsets that are
    // not a slot's: skipped and counted.
    entry(&mut v, 0, a, mode::ALIVE, 0.0);
    v.input[vf::STRIDE + ve::RIG] = 99.0;
    entry(&mut v, 1, b, mode::ALIVE, 0.0);
    v.input[vf::STRIDE + ve::STRIDE + ve::OUTPUT] += 3.0;
    entry(&mut v, 2, b, mode::ALIVE, 0.0);
    v.input[vf::STRIDE + 2 * ve::STRIDE + ve::RIG] = -1.0;
    frame(&mut v, 3);
    assert_eq!(v.header[vh::SKIPPED], 3.0);
    // NaN state and an unknown mode: no panic.
    let o = entry(&mut v, 0, a, mode::ALIVE, f64::NAN);
    v.input[vf::STRIDE + ve::ALPHA] = f64::NAN;
    v.input[vf::STRIDE + ve::WALK_PHASE] = f64::INFINITY;
    entry(&mut v, 1, b, 77, 0.0);
    frame(&mut v, 2);
    let _ = o;
    v.input[vf::VERSION] = 0.0;
    v.place();
    v.pose();
    assert_eq!(v.header[vh::STATUS], layout::status::VERSION_MISMATCH as f64);
}


// A craft with the two-bone clip as its takeoff clip, landing over 2 s and
// stowing over 1 s once 3 m (2 + 1 landed) up.
fn craft(v: &mut Vehicles, c: u32) -> usize {
    let mut d = rig(false, c);
    d["flying"] = serde_json::json!(true);
    d["takeoff"] = serde_json::json!({ "handle": c, "duration": 1.0 });
    d["flight"] = serde_json::json!({ "takeoffTime": 1.0, "landingTime": 2.0, "takeoffHeight": 2.0, "landedHeight": 1.0 });
    v.add_rig(serde_json::from_value(d).unwrap())
}
// One frame of a craft's gear: its own gear, whose records it follows (and
// their life), its flight state and the ground height under it.
#[allow(clippy::too_many_arguments)]
fn gear(v: &mut Vehicles, r: usize, dt: f64, own: f64, follow: f64, generation: f64, state: u32, height: f64) -> f64 {
    let o = entry(v, 0, r, mode::ALIVE, dt);
    let x = &mut v.input[vf::STRIDE..vf::STRIDE + ve::STRIDE];
    x[ve::GEAR] = own;
    x[ve::GEAR_FOLLOW] = follow;
    x[ve::GEAR_GENERATION] = generation;
    x[ve::FLIGHT_STATE] = state as f64;
    x[ve::GROUND_FROM..ve::GROUND_FROM + 3].copy_from_slice(&[0.0, 9.0, 0.0]);
    v.input[vf::VERSION] = layout::VERSION as f64;
    v.input[vf::ENTRIES] = 1.0;
    v.place();
    // The ground under a lifting craft is cast only while its gear follows
    // its records and the frame has time: from where it is, 1024 m down.
    let asked = v.header[vh::RAYS];
    if asked > 0.0 {
        assert_eq!(asked, 1.0);
        assert_eq!((v.rays[cr::ORIGIN + 1], v.rays[cr::FAR], v.rays[cr::IGNORE]), (9.0, 1024.0, 7.0));
        v.rays[cr::HIT] = (!height.is_nan()) as u8 as f64;
        v.rays[cr::DISTANCE] = height;
    } else {
        assert!(height.is_nan() || dt.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || state != fs::TAKING_OFF || follow <= 0.0, "a lifting craft asks for its ground");
    }
    v.pose();
    v.stream_out[o + eo::GEAR]
}

#[test]
fn a_craft_drawn_from_its_records_follows_its_flight_state() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let r = craft(&mut v, c);
    let dt = 1.0 / 60.0;
    // Without records this life: its own gear (none: down).
    assert_eq!(gear(&mut v, r, dt, 0.4, -1.0, 1.0, fs::FLYING, f64::NAN), 0.4);
    assert_eq!(gear(&mut v, r, dt, f64::NAN, -1.0, 1.0, fs::FLYING, f64::NAN), 1.0);
    // First seen in flight: stowed at once; a landing brings it down over
    // LandingTime, and it stays down landed.
    assert_eq!(gear(&mut v, r, dt, 1.0, 1.0, 1.0, fs::FLYING, f64::NAN), 0.0);
    // Stowed: the takeoff clip's last frame (bone 1 a quarter turn about z),
    // as the gear's bones are drawn.
    let bone1 = v.slot_output(r, 0) + eo::STRIDE + ao::STRIDE + 2 * vn::STRIDE;
    assert!((v.stream_out[bone1 + vn::MATRIX + 1] - 1.0).abs() < 1e-6);
    let mut g = 0.0;
    for _ in 0..60 {
        g = gear(&mut v, r, dt, 1.0, 1.0, 1.0, fs::LANDING, f64::NAN);
    }
    assert!((g - 0.5).abs() < 1e-9, "half way down half way through the landing ({g})");
    for _ in 0..90 {
        g = gear(&mut v, r, dt, 1.0, 1.0, 1.0, fs::LANDING, f64::NAN);
    }
    assert_eq!(g, 1.0);
    assert!(v.stream_out[bone1 + vn::MATRIX + 1].abs() < 1e-6, "down: the clip's first frame");
    // The lift: held down under TakeoffHeight, stowing once above it.
    for _ in 0..30 {
        g = gear(&mut v, r, dt, 1.0, 1.0, 1.0, fs::TAKING_OFF, 0.5);
    }
    assert_eq!(g, 1.0, "held down while the craft is under TakeoffHeight");
    for _ in 0..30 {
        g = gear(&mut v, r, dt, 1.0, 1.0, 1.0, fs::TAKING_OFF, 3.5);
    }
    assert!((g - (1.0 - 30.0 * dt)).abs() < 1e-9, "stows at 1/TakeoffTime once up ({g})");
    assert_eq!(gear(&mut v, r, 0.0, 1.0, 1.0, 1.0, fs::TAKING_OFF, f64::NAN), g, "no time, no height read, no change");
    // No ground within reach reads as 1024 m up.
    assert!(gear(&mut v, r, dt, 1.0, 1.0, 1.0, fs::TAKING_OFF, f64::NAN) < g);
    // A new life starts from its state; his own craft draws its replayed
    // gear; given back to its records it starts where his replay left it.
    assert_eq!(gear(&mut v, r, dt, 1.0, 1.0, 2.0, fs::LANDED, f64::NAN), 1.0);
    assert_eq!(gear(&mut v, r, dt, 0.3, 0.0, 2.0, fs::FLYING, f64::NAN), 0.3);
    assert_eq!(gear(&mut v, r, 0.0, 0.3, 1.0, 2.0, fs::FLYING, f64::NAN), 0.3);
    assert!(gear(&mut v, r, dt, 0.3, 1.0, 2.0, fs::FLYING, f64::NAN) < 0.3);
    // Unknown states hold; NaN clocks never panic.
    let held = gear(&mut v, r, dt, 0.3, 1.0, 2.0, fs::OTHER, f64::NAN);
    assert_eq!(gear(&mut v, r, dt, 0.3, 1.0, 2.0, fs::OTHER, f64::NAN), held);
    let _ = gear(&mut v, r, f64::NAN, f64::NAN, 1.0, f64::NAN, 99, f64::NAN);
}

#[test]
fn published_nodes_follow_leg_sides_and_aimers_in_both_slots() {
    for pairs in 0..=2 {
        let mut v = Vehicles::new();
        let c = clip(&mut v);
        let _preceding_rig = add(&mut v, false, c);
        let mut descriptor = rig(pairs != 0, c);
        if pairs != 0 {
            descriptor["legs"] = serde_json::json!({
                "rayLength": 4.0,
                "at": vec![[[1.0, 0.0, 1.0], [-1.0, 0.0, 1.0]]; pairs],
                "bones": vec![vec![1, 2]; pairs],
            });
        }
        let rig = v.add_rig(serde_json::from_value(descriptor).unwrap());
        entry(&mut v, 0, rig, mode::ALIVE, 1.0 / 60.0);
        frame(&mut v, 1);
        entry(&mut v, 0, rig, mode::ALIVE, 1.0 / 60.0);
        let input = v.slot_input(rig, 1);
        let output = v.slot_output(rig, 1);
        let x = &mut v.input[vf::STRIDE..][..ve::STRIDE];
        x[ve::INPUT] = input as f64;
        x[ve::OUTPUT] = output as f64;
        x[ve::POSITION..ve::POSITION + 3].copy_from_slice(&[17., 3., -4.]);
        x[ve::TICK_FROM..ve::TICK_FROM + 3].copy_from_slice(&[17., 3., -4.]);
        frame(&mut v, 1);
        for (slot, position) in [[5., 1., -2.], [17., 3., -4.]].iter().enumerate() {
            let nodes = v.slot_nodes(rig, slot).unwrap();
            assert_eq!(nodes.len(), 6 * vn::STRIDE);
            let root = &nodes[vn::WORLD..vn::WORLD + 16];
            assert_eq!(&root[12..15], position, "{pairs} leg pairs, slot {slot}");
            assert_eq!(root[15], 1., "the root remains an affine transform");
            // The first bone starts at the root. Reading a leg-side or aimer
            // value as matrix data would corrupt this skinning input too.
            let bone = &nodes[vn::STRIDE + vn::WORLD..][..16];
            assert_eq!(&bone[12..15], position);
            assert_eq!(bone[15], 1.);
        }
        assert!(v.slot_nodes(usize::MAX, 0).is_none());
    }
}

#[test]
fn leaving_the_pilot_seat_keeps_the_last_predicted_gear() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let r = craft(&mut v, c);
    for (state, last) in [(fs::LANDED, 1.), (fs::FLYING, 0.), (fs::TAKING_OFF, 0.25)] {
        assert_eq!(gear(&mut v, r, 0., last, 0., 1., state, f64::NAN), last);
        // A passenger or observer no longer has the private flight sample.
        assert_eq!(gear(&mut v, r, 0., f64::NAN, 1., 1., state, f64::NAN), last);
    }
    assert_eq!(gear(&mut v, r, 0.125, f64::NAN, 1., 1., fs::FLYING, f64::NAN), 0.125);
}

#[test]
fn a_reused_rig_starts_at_the_new_hulls_gear_even_for_the_same_generation() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let r = craft(&mut v, c);
    for (state, expected) in [(fs::FLYING, 0.), (fs::LANDED, 1.), (fs::FLYING, 0.)] {
        assert_eq!(gear(&mut v, r, 0., f64::NAN, 1., 1., state, f64::NAN), expected);
        v.unbind_rig(r);
    }
}

#[test]
fn a_rig_reused_after_a_walkers_death_has_its_guns_at_rest_until_they_are_aimed() {
    let mut v = Vehicles::new();
    // The clips leave the turret and barrel to the aim: only the body's track is bound.
    let c = v.load_clip(2, 30.0, false, vec![0, -1, -1], [[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]; 6].concat());
    let mut d: RigInput = serde_json::from_value(rig(true, c)).unwrap();
    d.wheels.clear();
    d.legs = None;
    d.seats[0].muzzles.clear();
    let r = v.add_rig(d);
    let local = |v: &Vehicles, o: usize, bone: usize| -> Vec<f64> {
        // Undo the hull's own place and heading: the marker 2 m down the barrel.
        let w = &v.stream_out[o + eo::STRIDE + ao::STRIDE + bone * vn::STRIDE + vn::WORLD..][..16];
        let (x, y, z) = (w[12] - 5.0, w[13] - 1.0, w[14] + 2.0);
        let (sin, cos) = 0.5_f64.sin_cos();
        vec![x * cos - z * sin, y, x * sin + z * cos]
    };
    let near = |a: &[f64], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9);
    let mut fresh = Vec::new();
    for life in 0..3 {
        let o = entry(&mut v, 0, r, mode::ALIVE, 1.0 / 60.0);
        let seats = v.slot_seats(r, 0);
        v.stream_in[seats..seats + 2 * si::STRIDE].fill(0.0);
        frame(&mut v, 1);
        let empty = local(&v, o, 4);
        if life == 0 {
            fresh = empty.clone();
        }
        assert!(near(&empty, [0.0, 1.5, 2.0]) && empty == fresh, "life {life}: {empty:?}");
        // A gunner turns it well off, then it is destroyed; the second one leaves mid-blend.
        for _ in 0..30 {
            entry(&mut v, 0, r, mode::ALIVE, 1.0 / 60.0);
            let at = seats + si::STRIDE;
            v.stream_in[at + si::HELD] = 1.0;
            v.stream_in[at + si::POSE] = 1.0;
            v.stream_in[at + si::AIM_YAW] = 1.7;
            v.stream_in[at + si::PITCH] = 0.3;
            frame(&mut v, 1);
        }
        assert!(!near(&local(&v, o, 4), [0.0, 1.5, 2.0]));
        assert!(near(&local(&v, o, 2), [0.0, 1.0, 0.0]), "the turret stays on its mount");
        entry(&mut v, 0, r, mode::DYING, 1.0 / 60.0);
        v.input[vf::STRIDE + ve::DYING] = if life == 1 { 1.95 } else { 0.5 };
        frame(&mut v, 1);
        v.unbind_rig(r);
    }
}

#[test]
fn barrel_recoil_travels_authored_distance_over_quarter_second_and_resets_on_unbind() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let mut d: RigInput = serde_json::from_value(rig(false, c)).unwrap();
    d.wheels.clear();
    let r = v.add_rig(d);
    let barrel_pos = |v: &Vehicles, node: usize| -> [f64; 3] {
        let nodes = v.slot_nodes(r, 0).unwrap();
        let w = &nodes[node * vn::STRIDE + vn::WORLD..][..16];
        [w[12], w[13], w[14]]
    };
    let barrel_fwd = |v: &Vehicles, node: usize| -> [f64; 3] {
        let nodes = v.slot_nodes(r, 0).unwrap();
        let w = &nodes[node * vn::STRIDE + vn::WORLD..][..16];
        [w[8], w[9], w[10]]
    };
    let pose_at = |v: &mut Vehicles, now: f64| {
        entry(v, 0, r, mode::ALIVE, 1.0 / 60.0);
        v.input[vf::STRIDE + ve::NOW] = now;
        frame(v, 1);
    };
    // Before any shot, even at NOW = 0.0, the barrel rests at its authored position.
    pose_at(&mut v, 0.0);
    let rest_barrel = barrel_pos(&v, 3);
    let rest_marker = barrel_pos(&v, 4);
    let fwd = barrel_fwd(&v, 3);
    // Check that NOW = 0.0 did not falsely kick the barrel.
    pose_at(&mut v, 5.0);
    assert_eq!(barrel_pos(&v, 3), rest_barrel, "barrel must rest before firing at NOW = 0");
    assert_eq!(barrel_pos(&v, 4), rest_marker, "fire marker must rest before firing at NOW = 0");

    // Stamp a shot at t0 = 5.0 and measure barrel travel along -forward over 0.30 s
    // against authored BarrelRecoil = 0.3 and 0.25 s decay time.
    let kicks = v.slot_kicks(r, 0);
    v.stream_in[kicks] = 5.0;
    let travel = |p: [f64; 3]| -> f64 {
        -((p[0] - rest_barrel[0]) * fwd[0] + (p[1] - rest_barrel[1]) * fwd[1] + (p[2] - rest_barrel[2]) * fwd[2])
    };
    // A future kick (now < at) must not over-recoil or move early.
    pose_at(&mut v, 4.95);
    assert!(travel(barrel_pos(&v, 3)).abs() < 1e-12, "future kick must not move early");

    for (dt, expected) in [
        (0.0, 0.3),
        (0.05, 0.3 * 0.8),
        (0.125, 0.3 * 0.5),
        (0.20, 0.3 * 0.2),
        (0.25, 0.0),
        (0.30, 0.0),
    ] {
        pose_at(&mut v, 5.0 + dt);
        let got = travel(barrel_pos(&v, 3));
        assert!((got - expected).abs() < 1e-9, "dt={dt}: got {got}, expected {expected}");
        // Child fire marker travels with the barrel.
        let m = barrel_pos(&v, 4);
        let marker_travel = -((m[0] - rest_marker[0]) * fwd[0] + (m[1] - rest_marker[1]) * fwd[1] + (m[2] - rest_marker[2]) * fwd[2]);
        assert!((marker_travel - expected).abs() < 1e-9, "marker dt={dt}: got {marker_travel}, expected {expected}");
    }

    // recoil_slot updates an already-posed rig with zero heap allocations.
    pose_at(&mut v, 10.0);
    assert!(travel(barrel_pos(&v, 3)).abs() < 1e-12);
    v.stream_in[kicks] = 10.0;
    ALLOCS.with(|n| n.set(0));
    TRACK.with(|t| t.set(true));
    v.recoil_slot(r, 0, 10.0);
    TRACK.with(|t| t.set(false));
    assert_eq!(ALLOCS.with(Cell::get), 0, "recoil_slot must not allocate");
    assert!((travel(barrel_pos(&v, 3)) - 0.3).abs() < 1e-9);

    // Unbinding resets kicks so a newly bound hull starts at rest.
    v.unbind_rig(r);
    pose_at(&mut v, 10.0);
    assert!(travel(barrel_pos(&v, 3)).abs() < 1e-12, "unbind_rig must clear kicks");
}

#[test]
fn a_craft_shot_down_mid_kick_finishes_its_recoil_and_fires_from_its_resting_muzzle() {
    let mut v = Vehicles::new();
    let c = clip(&mut v);
    let mut d: RigInput = serde_json::from_value(rig(false, c)).unwrap();
    d.wheels.clear();
    let r = v.add_rig(d);
    let marker = |v: &Vehicles| -> [f64; 3] {
        v.slot_nodes(r, 0).unwrap()[4 * vn::STRIDE + vn::WORLD + 12..][..3].try_into().unwrap()
    };
    let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9);
    let step = |v: &mut Vehicles, m: u32, now: f64| {
        entry(v, 0, r, m, 1.0 / 60.0);
        v.input[vf::STRIDE + ve::NOW] = now;
        frame(v, 1);
    };
    step(&mut v, mode::ALIVE, 5.0);
    let rest = marker(&v);
    assert!(v.unkicked(r, 4).is_none(), "nothing is kicked");
    let kicks = v.slot_kicks(r, 0);
    v.stream_in[kicks] = 5.0;
    step(&mut v, mode::ALIVE, 5.0);
    assert!(!near(marker(&v), rest), "the drawn muzzle moves with its barrel");
    assert!(near(v.unkicked(r, 4).unwrap(), rest), "{:?} is not {rest:?}", v.unkicked(r, 4));
    // A wreck without a death clip: before, its barrel stayed where the kick had it.
    step(&mut v, mode::DYING, 6.0);
    assert!(v.unkicked(r, 4).is_none(), "the barrel is back at rest");
}

#[test]
fn an_empty_gun_has_the_same_pose_for_watchers_late_joiners_and_reused_rigs() {
    let mut v = Vehicles::new();
    let mut d = walker_gunner(&mut v, 10.);
    let gun = &mut d.seats[1].weapons[0][0];
    (gun.yaw_limits, gun.pitch_limits) = ([-0.5, 0.5], [-0.5, 0.5]);
    let r = v.add_rig(d);
    let empty = |v: &mut Vehicles| {
        entry(v, 0, r, mode::ALIVE, 0.);
        let at = v.slot_seats(r, 0) + si::STRIDE;
        v.stream_in[at + si::HELD] = 0.;
        v.stream_in[at + si::POSE] = 1.;
        v.stream_in[at + si::AIM_YAW] = 1.3;
        v.stream_in[at + si::PITCH] = 0.2;
        v.stream_in[at + si::TARGET] = 0.;
        frame(v, 1);
        let nodes = v.slot_nodes(r, 0).unwrap();
        let gun = &nodes[3 * vn::STRIDE + vn::WORLD..];
        assert!((gun[8].atan2(gun[10]) - 1.3).abs() < 1e-8);
        assert!((gun[9].asin() - 0.2).abs() < 1e-8, "pitch {}", gun[9].asin());
    };
    empty(&mut v);
    for _ in 0..30 { pose_gunner(&mut v, r, 1.3, 0.2, false); }
    empty(&mut v);
    // The last frame seen before going out of sight had a different target.
    let at = v.slot_seats(r, 0) + si::STRIDE;
    v.stream_in[at + si::TARGET] = 1.;
    v.stream_in[at + si::TARGET_POINT..][..3].copy_from_slice(&[2., -8., 10.]);
    pose_gunner(&mut v, r, -0.6, -0.1, false);
    frame(&mut v, 0);
    empty(&mut v);
    v.unbind_rig(r);
    empty(&mut v);
    pose_gunner(&mut v, r, 1.3, 0.2, true);
    assert!((v.aimer_angles(r).next().unwrap()[4] - 0.2).abs() < 1e-8);
}

#[test]
fn a_hover_blends_the_fin_grid_while_moving_turning_and_stopping() {
    // A bank can hold its last pose twice.
    for frames in [9, 10] { fin_grid(frames); }
}

fn fin_grid(frames: usize) {
    let mut v = Vehicles::new();
    // The local height of a single unarmed fin identifies the sampled frame.
    let data = (0..frames).flat_map(|i| [0., 0., 0., 1., 0., i.min(8) as f32, 0.]).collect();
    let handle = v.load_clip(frames, 30., false, vec![1], data);
    let mut d = rig(false, 0);
    d["fins"] = serde_json::json!({"handle":handle,"forward":10.,"reverse":5.,"strafe":4.,"turn":1.});
    d["seats"] = serde_json::json!([]);
    d["wheels"] = serde_json::json!([]);
    let r = v.add_rig(serde_json::from_value(d).unwrap());
    let show = |v: &mut Vehicles, yaw, x, z, want: f64| {
        entry(v, 0, r, mode::ALIVE, 0.1);
        let a = &mut v.input[vf::STRIDE..];
        a[ve::YAW] = yaw;
        a[ve::VELOCITY..][..3].copy_from_slice(&[x, 0., z]);
        frame(v, 1);
        let y = v.slot_nodes(r, 0).unwrap()[2 * vn::STRIDE + vn::MATRIX + 13];
        assert!((y - want).abs() < 1e-5, "fin height {y}, expected {want}");
    };
    show(&mut v, 0., 0., 0., 4.);
    show(&mut v, 0., 0., 10., 1.);
    // Half the strafe and all of the turn, half of the way there in a tenth of a second.
    show(&mut v, 0., 2., -2.5, 5.375);
    show(&mut v, -0.1, 0., 0., 4.4375);
    show(&mut v, 0., 0., 0., 3.71875);
    v.unbind_rig(r);
    show(&mut v, 3., 0., 0., 4.);
}
