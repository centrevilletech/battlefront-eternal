//! Measure and verify hover collision impacts on real prepared 2005 and 2004 maps.
use crate::abi::context::Context;
use crate::gen::*;
use crate::store::Ref;
use crate::world::admit::{
    mission::{MissionPreferences, MissionSelection},
    string_text, Bots, Handles, Options,
};
use bfe_content::files::DirFiles;
use bfe_family::GameFamily;
use three::Vector3;

struct TrunkRunway {
    start: [f64; 3],
    hit: [f64; 3],
    normal: [f64; 3],
    yaw: f64,
}

fn admit_battle(family: GameFamily, map: &str, side: &str, era: &str) -> (Context, Handles) {
    let c = Context::new();
    let options = Options {
        family,
        map: map.into(),
        side: side.into(),
        mode: "con".into(),
        seed: 59,
        bots: Bots { fielded: false, ..Default::default() },
        ..Default::default()
    };
    let admission = match family {
        GameFamily::Swbf1 => {
            let files = DirFiles::new(std::env::var_os("BFE_CONTENT_DIR").unwrap(), family);
            c.world_admit(&files, &options).unwrap()
        }
        GameFamily::Swbf2 => {
            let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), family);
            let selection = MissionSelection {
                family,
                map: map.into(),
                era: era.into(),
                mode: "con".into(),
                seed: 59,
            };
            c.world_admit_mission(
                &files,
                &options,
                &selection,
                MissionPreferences { direct_spawn: true, bots_per_team: Some(0), ..Default::default() },
            )
            .unwrap()
        }
    };
    let h = admission.handles;
    c.world_step_init(admission.setup.clone()).unwrap();
    c.world_host_start(None, Default::default()).unwrap();
    c.world_host_client(h.player, h.edges).unwrap();
    (c, h)
}

fn find_trunk_runway(c: &Context, hull: Ref<Vehicle>, want_dist: f64) -> TrunkRunway {
    c.owned(|w| {
        let v = w.sim.store.vehicle.get(hull).unwrap();
        let body = v.body.slot;
        let base_pos = v.position;
        let offsets = [
            (0.0, 0.0), (15.0, 0.0), (-15.0, 0.0), (0.0, 15.0), (0.0, -15.0),
            (30.0, 30.0), (-30.0, 30.0), (30.0, -30.0), (-30.0, -30.0),
            (50.0, 0.0), (-50.0, 0.0), (0.0, 50.0), (0.0, -50.0),
            (80.0, 0.0), (-80.0, 0.0), (0.0, 80.0), (0.0, -80.0),
            (80.0, 80.0), (-80.0, 80.0), (80.0, -80.0), (-80.0, -80.0),
            (-base_pos[0], -base_pos[2]),
        ];
        let coll = w.fleet.collision.as_mut().unwrap();
        for &(ox, oz) in &offsets {
            let sx = base_pos[0] + ox;
            let sz = base_pos[2] + oz;
            let Some(g0) = coll.ground(&mut w.collision.state, sx, sz, base_pos[1] + 20.0) else { continue };
            if g0.normal.y < 0.85 { continue; }
            for deg in (0..360).step_by(5) {
                let yaw0 = (deg as f64).to_radians();
                let dir0 = Vector3::new(v8math::sin(yaw0), 0.0, v8math::cos(yaw0));
                let origin = Vector3::new(sx, g0.height + 1.1, sz);
                let hit = coll.cast_in(&mut w.collision.state, w.movement.flags_mut(), &origin, &dir0, 70.0, Some(body)).flatten();
                let Some(hit) = hit else { continue };
                if hit.terrain || hit.body.is_some() || hit.normal.y.abs() > 0.25 { continue; }
                let alignment = -(hit.normal.x * dir0.x + hit.normal.z * dir0.z);
                if alignment < 0.92 { continue; }
                if hit.distance < want_dist + 4.0 || hit.distance > 65.0 { continue; }
                // Approach directly opposite the horizontal normal for an exact head-on hit.
                let nlen = v8math::hypot(hit.normal.x, hit.normal.z);
                let dir = Vector3::new(-hit.normal.x / nlen, 0.0, -hit.normal.z / nlen);
                let yaw = v8math::atan2(dir.x, dir.z);
                let start_x = hit.point.x - dir.x * want_dist;
                let start_z = hit.point.z - dir.z * want_dist;
                let mut clear = true;
                for step in 0..=((want_dist as i32) - 4) {
                    let t = step as f64;
                    let px = start_x + dir.x * t;
                    let pz = start_z + dir.z * t;
                    let Some(gt) = coll.ground(&mut w.collision.state, px, pz, g0.height + 20.0) else { clear = false; break };
                    if gt.normal.y < 0.82 || (gt.height - g0.height).abs() > 3.0 {
                        clear = false;
                        break;
                    }
                    for lat in [-1.5, 0.0, 1.5] {
                        let o2 = Vector3::new(px + dir.z * lat, gt.height + 1.1, pz - dir.x * lat);
                        if let Some(Some(h2)) = coll.cast_in(&mut w.collision.state, w.movement.flags_mut(), &o2, &dir, 2.5, Some(body)) {
                            if !h2.terrain && t < want_dist - 4.0 {
                                clear = false;
                                break;
                            }
                        }
                    }
                    if !clear { break; }
                }
                if !clear { continue; }
                let Some(gs) = coll.ground(&mut w.collision.state, start_x, start_z, g0.height + 20.0) else { continue };
                return TrunkRunway {
                    start: [start_x, gs.height + 1.0, start_z],
                    hit: [hit.point.x, hit.point.y, hit.point.z],
                    normal: [hit.normal.x, hit.normal.y, hit.normal.z],
                    yaw,
                };
            }
        }
        panic!("expected a vertical obstacle with a clear runway");
    })
    .unwrap()
}

fn find_open_runway(c: &Context, hull: Ref<Vehicle>, want_dist: f64) -> ([f64; 3], f64) {
    c.owned(|w| {
        let v = w.sim.store.vehicle.get(hull).unwrap();
        let body = v.body.slot;
        let base_pos = v.position;
        let coll = w.fleet.collision.as_mut().unwrap();
        let offsets = [(0.0, 0.0), (20.0, 0.0), (-20.0, 0.0), (0.0, 20.0), (0.0, -20.0), (40.0, 40.0), (-40.0, -40.0)];
        for &(ox, oz) in &offsets {
            let sx = base_pos[0] + ox;
            let sz = base_pos[2] + oz;
            let Some(g0) = coll.ground(&mut w.collision.state, sx, sz, base_pos[1] + 20.0) else { continue };
            if g0.normal.y < 0.85 { continue; }
            for deg in (0..360).step_by(10) {
                let yaw = (deg as f64).to_radians();
                let dir = Vector3::new(v8math::sin(yaw), 0.0, v8math::cos(yaw));
                let mut clear = true;
                for step in (0..=(want_dist as i32)).step_by(3) {
                    let t = step as f64;
                    let px = sx + dir.x * t;
                    let pz = sz + dir.z * t;
                    let Some(gt) = coll.ground(&mut w.collision.state, px, pz, g0.height + 20.0) else { clear = false; break };
                    if gt.normal.y < 0.80 || (gt.height - g0.height).abs() > 4.0 {
                        clear = false;
                        break;
                    }
                    for lat in [-2.5, 0.0, 2.5] {
                        for h_off in [0.7, 1.5] {
                            let o = Vector3::new(px + dir.z * lat, gt.height + h_off, pz - dir.x * lat);
                            if let Some(Some(hit)) = coll.cast_in(&mut w.collision.state, w.movement.flags_mut(), &o, &dir, 4.0, Some(body)) {
                                if !hit.terrain && hit.normal.y.abs() < 0.65 {
                                    clear = false;
                                    break;
                                }
                            }
                        }
                        if !clear { break; }
                    }
                    if !clear { break; }
                }
                if clear {
                    return ([sx, g0.height + 1.0, sz], yaw);
                }
            }
        }
        ([base_pos[0], base_pos[1] + 0.5, base_pos[2]], 0.0)
    })
    .unwrap()
}

/// Find a lateral offset from `runway` that gives a glancing scrape on the edge of the trunk.
fn find_glancing_offset(c: &Context, hull: Ref<Vehicle>, runway: &TrunkRunway) -> f64 {
    c.owned(|w| {
        let body = w.sim.store.vehicle.get(hull).unwrap().body.slot;
        let coll = w.fleet.collision.as_mut().unwrap();
        let dir = Vector3::new(v8math::sin(runway.yaw), 0.0, v8math::cos(runway.yaw));
        let right = [dir.z, -dir.x];
        // Prefer the outermost glancing edge where the normal is shallowly oblique (align in 0.15..=0.45)
        // so the hull scrapes past rather than stopping squarely.
        let mut best: Option<(f64, f64)> = None;
        for step in 1..=60 {
            for sign in [1.0, -1.0] {
                let lat = sign * (step as f64) * 0.15;
                let o = Vector3::new(runway.start[0] + right[0] * lat, runway.start[1] + 0.2, runway.start[2] + right[1] * lat);
                if let Some(Some(hit)) = coll.cast_in(&mut w.collision.state, w.movement.flags_mut(), &o, &dir, 45.0, Some(body)) {
                    if !hit.terrain && hit.normal.y.abs() < 0.3 {
                        let align = -(hit.normal.x * dir.x + hit.normal.z * dir.z);
                        if (0.15..=0.55).contains(&align) {
                            // Keep the shallowest glancing alignment.
                            if best.is_none_or(|(_, a)| align < a) {
                                best = Some((lat, align));
                            }
                        }
                    }
                }
            }
        }
        best.map_or(1.8, |(lat, _)| lat)
    })
    .unwrap()
}

struct TrialResult {
    label: String,
    bike_hp_before: f64,
    bike_hp_after: f64,
    bike_alive_after: bool,
    rider_hp_before: f64,
    rider_hp_after: f64,
    rider_alive_after: bool,
    peak_speed: f64,
    speed_before_drop: f64,
    speed_after_drop: f64,
    stopped: bool,
}

impl std::fmt::Debug for TrialResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: bike {:.1}->{:.1} (alive={}), rider {:.1}->{:.1} (alive={}), peak={:.2} m/s, impact={:.2}->{:.2} m/s, stopped={}",
            self.label, self.bike_hp_before, self.bike_hp_after, self.bike_alive_after,
            self.rider_hp_before, self.rider_hp_after, self.rider_alive_after,
            self.peak_speed, self.speed_before_drop, self.speed_after_drop, self.stopped
        )
    }
}

struct Session {
    c: Context,
    h: Handles,
    unit: Ref<Unit>,
    life: f64,
    hull: Ref<Vehicle>,
    clock: WorldClockState,
    tick_n: u32,
}

impl Session {
    fn open(family: GameFamily, map: &str, side: &str, era: &str) -> (Context, Handles, Ref<Unit>, f64) {
        let (c, h) = admit_battle(family, map, side, era);
        let (unit, life) = c.owned(|w| {
            let player = w.input.players.pool.get(h.player as usize).unwrap();
            let view = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, player.character.as_ref().unwrap()).unwrap();
            let unit = view.unit.unwrap();
            (unit, w.sim.store.unit.get(unit).unwrap().generation)
        }).unwrap();
        (c, h, unit, life)
    }

    fn new(family: GameFamily, map: &str, side: &str, era: &str, vehicle_name: &str) -> Self {
        let (c, h, unit, life) = Self::open(family, map, side, era);
        let hull = Self::find_hull(&c, vehicle_name).unwrap_or_else(|| {
            let avail: Vec<_> = c.owned(|w| {
                w.sim.store.vehicles.vehicles.iter()
                    .map(|&r| string_text(w, w.sim.store.vehicle.get(r).unwrap().name))
                    .collect()
            }).unwrap();
            panic!("no living {vehicle_name} on {map} ({family:?}); available: {avail:?}");
        });
        let mut s = Self {
            c, h, unit, life, hull,
            clock: WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() },
            tick_n: 0,
        };
        s.board(hull, vehicle_name);
        s
    }

    fn find_hull(c: &Context, vehicle_name: &str) -> Option<Ref<Vehicle>> {
        c.owned(|w| {
            let want = w.sim.strings.intern_str(vehicle_name);
            w.sim.store.vehicles.vehicles.iter().copied().find(|&r| {
                let v = w.sim.store.vehicle.get(r).unwrap();
                v.alive && v.name == want && v.seats[0].lease.is_none()
            })
        }).unwrap()
    }

    fn board(&mut self, hull: Ref<Vehicle>, label: &str) {
        // Leave current seat if already seated and wait out re-entry cooldown.
        let already = self.c.owned(|w| w.sim.store.unit.get(self.unit).unwrap().seat.is_some()).unwrap();
        if already {
            self.step(&[], true);
            for _ in 0..45 { self.step(&[], false); }
        }
        self.hull = hull;
        // Try standing outside the hull's radius on several sides facing its center.
        for &(dx, dz) in &[(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)] {
            self.c.owned(|w| {
                let v = w.sim.store.vehicle.get(hull).unwrap();
                let mut m = three::Matrix4::default();
                m.from_array(&v.matrix, 0);
                let mut center = Vector3::new(v.center[0], v.center[1], v.center[2]);
                center.apply_matrix4(&m);
                let dist = v8math::max(v.size[0], v.size[2]) * 0.5 + 1.0;
                let px = center.x + dx * dist;
                let pz = center.z + dz * dist;
                let py = w.fleet.collision.as_mut().unwrap()
                    .ground(&mut w.collision.state, px, pz, center.y + 5.0)
                    .map_or(center.y - 1.5, |g| g.height);
                let yaw = v8math::atan2(center.x - px, center.z - pz);
                let pitch = v8math::atan2(center.y - (py + 1.7), dist);
                let UnitBody::Soldier(sol) = &mut w.sim.store.unit.get_mut(self.unit).unwrap().soldier else { panic!() };
                sol.air = None;
                sol.position = [px, py, pz];
                sol.previous = sol.position;
                sol.settled = sol.position;
                sol.aim_yaw = yaw;
                sol.aim_pitch = pitch;
            }).unwrap();
            for i in 1..=8 {
                self.step(&[], i == 3);
            }
            let seated = self.c.owned(|w| w.sim.store.unit.get(self.unit).unwrap().seat.is_some()).unwrap();
            if seated {
                return;
            }
        }
        panic!("player failed to board {label}");
    }

    fn step(&mut self, keys: &[&str], press_use: bool) {
        self.tick_n += 1;
        let tick = f64::from(self.tick_n);
        let at = tick * 1000. / 60.;
        self.c.owned(|w| {
            let entry = ImEntry {
                identity: tick, sequence: tick, tick, generation: self.life, look_total: Some([0.0, 0.0]),
                codes: keys.iter().map(|k| w.sim.strings.intern_str(k)).collect(), ..Default::default()
            };
            let result = w.input.mailboxes.get_mut(self.h.mailbox as usize).unwrap().run(ImInput {
                op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default()
            }, &mut w.sim.strings);
            assert!(result.accepted);
        }).unwrap();
        self.c.players_input(self.h.player, at, 1., 1).unwrap();
        if press_use {
            let id = self.c.owned(|w| w.sim.strings.intern_str("use")).unwrap();
            let result = self.c.players_actions(self.h.player, &PlayerActions {
                same_epoch: true, payload_valid: true, human_valid: true, tick: tick - 1., at,
                entry: IaEntry { id: tick, tick, generation: self.life, actions: vec![id], ..Default::default() },
                ..Default::default()
            }).unwrap().unwrap();
            assert!(result.accepted);
        }
        let result = self.c.world_tick(WorldTickInput {
            dt: 1. / 60., tick, clock: self.clock.clone(), at, units: self.c.world_prepare_units().unwrap(),
            live: true, ai: true, mouse_scale: 1., ..Default::default()
        }).unwrap();
        assert!(result.accepted, "tick {}", self.tick_n);
        self.clock = result.clock;
    }

    fn drive_trial(&mut self, label: &str, start: [f64; 3], yaw: f64, boost: bool, slow: bool, ticks: u32) -> TrialResult {
        self.c.owned(|w| {
            let v = w.sim.store.vehicle.get_mut(self.hull).unwrap();
            assert!(v.alive, "reuse only while hull is alive");
            v.health = v.max_health;
            v.position = start;
            v.previous = start;
            v.velocity = [0.0; 3];
            v.yaw = yaw;
            v.previous_yaw = yaw;
            v.tilt = 0.0;
            v.roll = 0.0;
            v.yaw_rate = 0.0;
            v.tilt_rate = 0.0;
            v.roll_rate = 0.0;
            v.forward_input = 0.0;
            v.right_input = 0.0;
            v.power = None;
            v.boost_exhausted = Some(false);
            v.boosting = Some(false);
            v.sleeping = Some(false);
            v.seats[0].aim_yaw = yaw;
            v.seats[0].look_yaw = Some(yaw);
            v.seats[0].pitch = 0.0;
            v.seats[0].look_pitch = Some(0.0);
            let u = w.sim.store.unit.get_mut(self.unit).unwrap();
            u.combat.health = u.combat.max_health;
        }).unwrap();
        // Settle 4 ticks without input so suspension rests naturally.
        for _ in 0..4 {
            self.step(&[], false);
        }
        let (bike_hp_before, rider_hp_before) = self.c.owned(|w| {
            let v = w.sim.store.vehicle.get(self.hull).unwrap();
            let u = w.sim.store.unit.get(self.unit).unwrap();
            (v.health, u.combat.health)
        }).unwrap();

        let mut peak_speed = 0.0f64;
        let mut prev_speed = 0.0f64;
        let mut speed_before_drop = 0.0f64;
        let mut speed_after_drop = 0.0f64;
        let mut saw_drop = false;

        for _ in 0..ticks {
            let keys: &[&str] = if slow {
                if prev_speed < 2.8 { &["KeyW"] } else { &[] }
            } else if boost {
                &["KeyW", "ShiftLeft"]
            } else {
                &["KeyW"]
            };
            self.step(keys, false);
            let (v_alive, v_hp, v_spd, u_alive) = self.c.owned(|w| {
                let v = w.sim.store.vehicle.get(self.hull).unwrap();
                let u = w.sim.store.unit.get(self.unit).unwrap();
                let spd = v8math::hypot3(v.velocity[0], v.velocity[1], v.velocity[2]);
                (v.alive, v.health, spd, u.alive && !u.combat.dead && !u.dead)
            }).unwrap();
            if v_spd > peak_speed { peak_speed = v_spd; }
            if !saw_drop && prev_speed > 1.5 && (v_spd < prev_speed * 0.5 || !v_alive || v_hp < bike_hp_before) {
                saw_drop = true;
                speed_before_drop = prev_speed;
                speed_after_drop = v_spd;
            }
            prev_speed = v_spd;
            if !v_alive || !u_alive {
                // Step 2 more ticks so crew death / explosion fully completes.
                self.step(&[], false);
                self.step(&[], false);
                break;
            }
        }
        let (bike_hp_after, bike_alive_after, rider_hp_after, rider_alive_after) = self.c.owned(|w| {
            let v = w.sim.store.vehicle.get(self.hull).unwrap();
            let u = w.sim.store.unit.get(self.unit).unwrap();
            (v.health, v.alive, u.combat.health, u.alive && !u.combat.dead && !u.dead)
        }).unwrap();
        TrialResult {
            label: label.into(),
            bike_hp_before, bike_hp_after, bike_alive_after,
            rider_hp_before, rider_hp_after, rider_alive_after,
            peak_speed, speed_before_drop, speed_after_drop, stopped: saw_drop,
        }
    }
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn verify_2005_endor_speederbike_tree_impacts() {
    let mut s = Session::new(GameFamily::Swbf2, "end1", "all", "gcw", "imp_hover_speederbike");
    let runway = find_trunk_runway(&s.c, s.hull, 36.0);
    let glance_lat = find_glancing_offset(&s.c, s.hull, &runway);
    let (open_start, open_yaw) = find_open_runway(&s.c, s.hull, 60.0);
    println!("2005 runway: hit={:?} normal={:?} yaw={:.3} glance_lat={:.2}", runway.hit, runway.normal, runway.yaw, glance_lat);

    let dir = [v8math::sin(runway.yaw), v8math::cos(runway.yaw)];
    let right = [dir[1], -dir[0]];
    let slow_start = [runway.hit[0] - dir[0] * 6.5, runway.start[1], runway.hit[2] - dir[1] * 6.5];
    let glance_start = [runway.start[0] + right[0] * glance_lat, runway.start[1], runway.start[2] + right[1] * glance_lat];

    // Non-lethal trials first so we reuse the same admitted battle!
    let ordinary = s.drive_trial("2005_ordinary_drive", open_start, open_yaw, false, false, 110);
    let slow = s.drive_trial("2005_slow_bump", slow_start, runway.yaw, false, true, 200);
    let glancing = s.drive_trial("2005_glancing", glance_start, runway.yaw, false, false, 150);
    let cruise = s.drive_trial("2005_head_on_cruise", runway.start, runway.yaw, false, false, 150);
    // Boost head-on is lethal -> run last!
    let boost = if cruise.bike_alive_after {
        s.drive_trial("2005_head_on_boost", runway.start, runway.yaw, true, false, 140)
    } else {
        let mut s2 = Session::new(GameFamily::Swbf2, "end1", "all", "gcw", "imp_hover_speederbike");
        s2.drive_trial("2005_head_on_boost", runway.start, runway.yaw, true, false, 140)
    };
    for r in [&ordinary, &slow, &glancing, &cruise, &boost] {
        println!("{r:?}");
    }
    assert_eq!(ordinary.bike_hp_after, ordinary.bike_hp_before, "ordinary driving must deal no damage: {ordinary:?}");
    assert_eq!(slow.bike_hp_after, slow.bike_hp_before, "slow bump below threshold must deal no damage: {slow:?}");
    assert!(slow.stopped, "slow bump must still stop at trunk: {slow:?}");
    assert!(cruise.bike_hp_after < cruise.bike_hp_before - 30.0, "full-speed head-on must deal heavy damage: {cruise:?}");
    assert!(glancing.bike_hp_after > cruise.bike_hp_after, "glancing hit must deal less damage than head-on: glance={glancing:?} vs cruise={cruise:?}");
    assert!(!boost.bike_alive_after && boost.bike_hp_after == 0.0, "boost head-on must destroy bike: {boost:?}");
    assert!(!boost.rider_alive_after, "destroying bike must kill rider: {boost:?}");
}

#[test]
#[ignore = "requires prepared Battlefront 2004 content in BFE_CONTENT_DIR"]
fn verify_2004_endor_speederbike_tree_impacts() {
    let mut s = Session::new(GameFamily::Swbf1, "end1", "all", "gcw", "imp_hover_speederbike");
    let runway = find_trunk_runway(&s.c, s.hull, 36.0);
    let glance_lat = find_glancing_offset(&s.c, s.hull, &runway);
    let (open_start, open_yaw) = find_open_runway(&s.c, s.hull, 60.0);
    let dir = [v8math::sin(runway.yaw), v8math::cos(runway.yaw)];
    let right = [dir[1], -dir[0]];
    let slow_start = [runway.hit[0] - dir[0] * 6.5, runway.start[1], runway.hit[2] - dir[1] * 6.5];
    let glance_start = [runway.start[0] + right[0] * glance_lat, runway.start[1], runway.start[2] + right[1] * glance_lat];

    let ordinary = s.drive_trial("2004_ordinary_drive", open_start, open_yaw, false, false, 80);
    let slow = s.drive_trial("2004_slow_bump", slow_start, runway.yaw, false, true, 200);
    let glancing = s.drive_trial("2004_glancing", glance_start, runway.yaw, false, false, 150);
    let full = if glancing.bike_alive_after {
        s.drive_trial("2004_head_on_full", runway.start, runway.yaw, false, false, 150)
    } else {
        let mut s2 = Session::new(GameFamily::Swbf1, "end1", "all", "gcw", "imp_hover_speederbike");
        s2.drive_trial("2004_head_on_full", runway.start, runway.yaw, false, false, 150)
    };
    for r in [&ordinary, &slow, &glancing, &full] {
        println!("{r:?}");
    }
    assert_eq!(ordinary.bike_hp_after, ordinary.bike_hp_before, "2004 ordinary driving must deal no damage: {ordinary:?}");
    assert_eq!(slow.bike_hp_after, slow.bike_hp_before, "2004 slow bump must deal no damage: {slow:?}");
    assert!(!full.bike_alive_after && full.bike_hp_after == 0.0, "2004 40 m/s head-on must destroy 600 HP bike: {full:?}");
    assert!(!full.rider_alive_after, "2004 bike destruction must kill rider: {full:?}");
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn verify_2005_other_hovers_ordinary_drive_and_wall_hit() {
    // Yavin 4 CW has Republic fighter tank, CIS AAT, STAP and BARC speeder; Geonosis CW has Hailfire.
    let mut tested = 0usize;
    for (map, side, era, classes) in [
        ("yav1", "rep", "cw", &["rep_hover_fightertank", "cis_hover_aat", "cis_hover_stap", "rep_hover_barcspeeder"][..]),
        ("geo1", "cis", "cw", &["cis_tread_hailfire"][..]),
    ] {
        let mut session: Option<Session> = None;
        let mut open_spot: Option<([f64; 3], f64)> = None;
        let mut wall_runway: Option<TrunkRunway> = None;
        for &class in classes {
            let s = match session.as_mut() {
                Some(s) => {
                    let Some(hull) = Session::find_hull(&s.c, class) else { continue };
                    s.board(hull, class);
                    s
                }
                None => {
                    session = Some(Session::new(GameFamily::Swbf2, map, side, era, class));
                    session.as_mut().unwrap()
                }
            };
            let orig_pos = s.c.owned(|w| w.sim.store.vehicle.get(s.hull).unwrap().position).unwrap();
            let (open_start, open_yaw) = *open_spot.get_or_insert_with(|| find_open_runway(&s.c, s.hull, 50.0));
            let runway = wall_runway.get_or_insert_with(|| find_trunk_runway(&s.c, s.hull, 28.0));
            let ordinary = s.drive_trial(&format!("2005_{class}_ordinary"), open_start, open_yaw, false, false, 75);
            let wall = s.drive_trial(&format!("2005_{class}_wall_boost"), runway.start, runway.yaw, true, false, 180);
            // Park surviving hull back at its spawn so it cannot obstruct the shared runway for the next hull.
            s.c.owned(|w| {
                let v = w.sim.store.vehicle.get_mut(s.hull).unwrap();
                if v.alive {
                    v.position = orig_pos;
                    v.previous = orig_pos;
                    v.velocity = [0.0; 3];
                }
            }).unwrap();
            println!("{ordinary:?}");
            println!("{wall:?}");
            assert_eq!(ordinary.bike_hp_after, ordinary.bike_hp_before, "2005 {class} ordinary drive damaged hull: {ordinary:?}");
            assert!(wall.bike_hp_after < wall.bike_hp_before, "2005 {class} boost wall hit should deal collision damage: {wall:?}");
            tested += 1;
        }
    }
    assert!(tested >= 3, "expected at least 3 non-speederbike 2005 hovers, tested {tested}");
}

#[test]
#[ignore = "requires prepared Battlefront 2004 content in BFE_CONTENT_DIR"]
fn verify_2004_other_hovers_ordinary_drive_and_wall_hit() {
    let mut tested = 0usize;
    for (map, side, era, classes) in [
        ("nab1", "rep", "cw", &["rep_hover_fightertank", "cis_hover_aat", "cis_hover_stap"][..]),
        ("geo1", "cis", "cw", &["cis_tread_hailfire"][..]),
        ("tat1", "all", "gcw", &["all_hover_combatspeeder", "tat_hover_skiff"][..]),
    ] {
        let mut session: Option<Session> = None;
        let mut open_spot: Option<([f64; 3], f64)> = None;
        let mut wall_runway: Option<TrunkRunway> = None;
        for &class in classes {
            let s = match session.as_mut() {
                Some(s) => {
                    let Some(hull) = Session::find_hull(&s.c, class) else { continue };
                    s.board(hull, class);
                    s
                }
                None => {
                    session = Some(Session::new(GameFamily::Swbf1, map, side, era, class));
                    session.as_mut().unwrap()
                }
            };
            let orig_pos = s.c.owned(|w| w.sim.store.vehicle.get(s.hull).unwrap().position).unwrap();
            let (open_start, open_yaw) = *open_spot.get_or_insert_with(|| find_open_runway(&s.c, s.hull, 50.0));
            let runway = wall_runway.get_or_insert_with(|| find_trunk_runway(&s.c, s.hull, 28.0));
            let ordinary = s.drive_trial(&format!("2004_{class}_ordinary"), open_start, open_yaw, false, false, 100);
            let wall = s.drive_trial(&format!("2004_{class}_wall_full"), runway.start, runway.yaw, false, false, 220);
            s.c.owned(|w| {
                let v = w.sim.store.vehicle.get_mut(s.hull).unwrap();
                if v.alive {
                    v.position = orig_pos;
                    v.previous = orig_pos;
                    v.velocity = [0.0; 3];
                }
            }).unwrap();
            println!("{ordinary:?}");
            println!("{wall:?}");
            assert_eq!(ordinary.bike_hp_after, ordinary.bike_hp_before, "2004 {class} ordinary drive damaged hull: {ordinary:?}");
            assert!(wall.bike_hp_after < wall.bike_hp_before, "2004 {class} full-speed wall hit should deal collision damage: {wall:?}");
            tested += 1;
        }
    }
    assert!(tested >= 4, "expected at least 4 non-speederbike 2004 hovers, tested {tested}");
}
