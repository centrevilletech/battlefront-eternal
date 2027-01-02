//! Unit tests for 2005 navigation loading, validation, dynamic `plnp` arc
//! groups, barrier toggles, 2005 hint types, boundary polygons, collision-aware
//! routing, jump/jet-jump arc execution, stuck recovery, and deterministic
//! reachability/distance queries. Fixtures are invented unless marked as
//! requiring prepared content.

use crate::ai::nav::route::MapNavigation;
use super::super::goto::{GotoMode, GotoWorld, Resolved};
use super::super::math::Vec3;
use super::super::units::{kind, Air, ClassDef, JetView, NavUnit, SizeType, SoldierView, UnitRef};
use super::super::{Nav, PlannerOptions};
use super::goto::{DropCheck, Swbf2GotoWorld, Swbf2GroundGoto};
use super::graph::{RouteQuery, ARC_JET_JUMP, ARC_JUMP, ARC_ONE_WAY};
use super::ProbeKind;
use super::load::{boundary_edges_from_swbf2, HINT_BIT_TYPE7, HINT_BIT_TYPE8};
use crate::ai::random::{ClassicRandom, Random};
use bfe_content::{json, zero_hash};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;

/// Deterministic test harness world with optional horizontal wall segments
/// (blocking `line_of_walk`).
pub(in crate::ai::nav) struct TestWorld {
    time: f64,
    ra: ClassicRandom,
    rb: ClassicRandom,
    /// Horizontal wall segments `[x0, z0, x1, z1]` that block walking.
    walls: Vec<[f64; 4]>,
    flat: bool,
    drives: usize,
    /// Kinds of checks that find no work left in this tick.
    no_work: Vec<ProbeKind>,
    /// Minimum `from.y` required for `clear_above` to report open sky.
    min_clear_above_y: f64,
    /// Every walk goes into the soldier's own objective area.
    objective: bool,
    enhanced_post_walk: bool,
    exit_rays: Option<u32>,
    exit_ramp: bool,
    upper_exit: bool,
    /// The drop check finds no rays left in the tick (it cannot tell unless forced); the forced checks made.
    no_drop_rays: bool,
    forced_drops: usize,
    /// How many more forced checks the held rays cover (none left: a forced check cannot tell either).
    forced_left: usize,
    /// The drop check never looks (as for a walk past its reach, a line that is not finite, or no probe).
    unseen_drops: bool,
    /// Pits `[x0, z0, x1, z1]`: a checked line across one finds a drop.
    pits: Vec<[f64; 4]>,
    /// A deck `[x0, z0, x1, z1]` at y = 0: with one, the floor queries find no floor off it or over a pit.
    deck: Option<[f64; 4]>,
    /// The drop check samples as the walk's does (no ray on a walk up to 1.5 m, then every 1.5 m short of the
    /// end), each sample a drop off the deck or over a pit.
    walk_drops: bool,
    ledge: Option<f64>,
    /// The soldier carries a flag.
    flag: bool,
    shut_arcs: bool,
    /// Whether a rim too high to step onto stands to the north and to the south, for a walker who keeps off ledges.
    rims: Option<[bool; 2]>,
    carrier: bool,
    landing: Option<f64>,
    pursuit: bool,
    /// Stairs lead down from behind the ledge.
    stairs: bool,
    /// Optional unit returned by `GotoWorld::resolve`.
    resolved: Option<Resolved>,
}

impl TestWorld {
    pub(in crate::ai::nav) fn new(seed: u32) -> Self {
        Self {
            time: 0.0,
            ra: ClassicRandom::new(f64::from(seed)),
            rb: ClassicRandom::new(f64::from(seed ^ 0x9e37_79b9)),
            walls: Vec::new(),
            flat: false,
            drives: 0,
            no_work: Vec::new(),
            min_clear_above_y: f64::NEG_INFINITY,
            objective: false,
            enhanced_post_walk: false,
            exit_rays: None,
            exit_ramp: false,
            upper_exit: false,
            no_drop_rays: false,
            forced_drops: 0,
            forced_left: usize::MAX,
            unseen_drops: false,
            pits: Vec::new(),
            deck: None,
            walk_drops: false,
            ledge: None,
            flag: false,
            shut_arcs: false,
            rims: None,
            carrier: false,
            landing: None,
            pursuit: false,
            stairs: false,
            resolved: None,
        }
    }

    /// Whether a deck world has floor at (x, z): on the deck and over no pit.
    fn on_deck(&self, x: f64, z: f64) -> bool {
        let inside = |&[x0, z0, x1, z1]: &[f64; 4]| x > x0 && x < x1 && z > z0 && z < z1;
        self.deck.as_ref().is_none_or(inside) && !self.pits.iter().any(inside)
    }

    fn over_pit(&self, a: Vec3, b: Vec3) -> bool {
        (0..=40).any(|i| {
            let t = f64::from(i) / 40.;
            let (x, z) = (a.x + (b.x - a.x) * t, a.z + (b.z - a.z) * t);
            self.pits.iter().any(|&[x0, z0, x1, z1]| x > x0 && x < x1 && z > z0 && z < z1)
        })
    }

    fn with_wall(mut self, x0: f64, z0: f64, x1: f64, z1: f64) -> Self {
        self.walls.push([x0, z0, x1, z1]);
        self
    }

    fn segment_clear(&self, a: Vec3, b: Vec3) -> bool {
        for &[x0, z0, x1, z1] in &self.walls {
            if segments_intersect_2d(a.x, a.z, b.x, b.z, x0, z0, x1, z1) {
                return false;
            }
        }
        true
    }
}

fn orient_2d(ax: f64, az: f64, bx: f64, bz: f64, cx: f64, cz: f64) -> f64 {
    (bx - ax) * (cz - az) - (bz - az) * (cx - ax)
}

#[allow(clippy::too_many_arguments)]
fn segments_intersect_2d(
    ax: f64,
    az: f64,
    bx: f64,
    bz: f64,
    cx: f64,
    cz: f64,
    dx: f64,
    dz: f64,
) -> bool {
    let o1 = orient_2d(ax, az, bx, bz, cx, cz);
    let o2 = orient_2d(ax, az, bx, bz, dx, dz);
    let o3 = orient_2d(cx, cz, dx, dz, ax, az);
    let o4 = orient_2d(cx, cz, dx, dz, bx, bz);
    let overlaps = |a, b, c, d| v8math::min(a, b) <= v8math::max(c, d) && v8math::min(c, d) <= v8math::max(a, b);
    overlaps(ax,bx,cx,dx) && overlaps(az,bz,cz,dz) && o1 * o2 <= 0. && o3 * o4 <= 0.
}

impl GotoWorld for TestWorld {
    fn time(&self) -> f64 {
        self.time
    }
    fn random_a(&mut self) -> &mut dyn Random {
        &mut self.ra
    }
    fn random_b(&mut self) -> &mut dyn Random {
        &mut self.rb
    }
    fn resolve(&mut self, r: UnitRef) -> Option<Resolved> {
        self.resolved.filter(|a| a.id == r.unit)
    }
    fn leader(&mut self, _r: UnitRef) -> Option<NavUnit> {
        None
    }
    fn remembered(&mut self, _target: u64) -> Option<Vec3> {
        None
    }
    fn clear_above(&mut self, from: Vec3, _unit: &NavUnit) -> bool {
        from.y >= self.min_clear_above_y
    }
    fn follow_far(&mut self) -> f64 {
        15.0
    }
}

impl Swbf2GotoWorld for TestWorld {
    fn enhanced_post_walk(&self, _unit: &NavUnit, _point: Vec3) -> bool {
        self.enhanced_post_walk
    }
    fn objective_area(&self, _unit: &NavUnit, _point: Vec3) -> bool {
        self.objective
    }
    fn drop_between(&mut self, from: Vec3, to: Vec3, forced: bool) -> DropCheck {
        if self.unseen_drops {
            return DropCheck::Unseen;
        }
        let forced = forced && self.forced_left > 0;
        if forced {
            self.forced_drops += 1;
            self.forced_left -= 1;
        }
        if !forced && self.no_drop_rays {
            DropCheck::Wait
        } else if self.walk_drops {
            let length = v8math::hypot(to.x - from.x, to.z - from.z);
            let steps = if length <= 1.5 { 0 } else { v8math::trunc(length / 1.5) as u32 };
            let drop = (1..=steps).any(|i| {
                let t = f64::from(i) * 1.5 / length;
                !self.on_deck(from.x + (to.x - from.x) * t, from.z + (to.z - from.z) * t)
            });
            if drop { DropCheck::Drop } else { DropCheck::Clear }
        } else if self.over_pit(from, to) {
            DropCheck::Drop
        } else {
            DropCheck::Clear
        }
    }
    fn edge_between(&mut self, from: Vec3, to: Vec3) -> bool {
        self.over_pit(from, to) || (self.deck.is_some() && !self.on_deck(to.x, to.z))
    }
    fn foot(&mut self, p: Vec3) -> Option<Vec3> {
        if let Some(y) = self.landing.filter(|_| p.x >= 5.0) {
            return (p.x >= 8.0 && self.on_deck(p.x, p.z)).then_some(Vec3::new(p.x, y, p.z));
        }
        if self.deck.is_some() {
            return self.on_deck(p.x, p.z).then_some(Vec3::new(p.x, 0., p.z));
        }
        if self.flat {
            (-0.32..=1.25).contains(&p.y).then_some(Vec3::new(p.x, 0., p.z))
        } else { Some(p) }
    }
    fn enemy_has_flag(&self, _unit: &NavUnit) -> bool {
        self.pursuit
    }
    fn avoids_shut_arcs(&self, _unit: &NavUnit) -> bool {
        self.shut_arcs
    }
    fn keeps_off_ledges(&self, _unit: &NavUnit) -> bool {
        self.rims.is_some()
    }
    fn can_jump_ledge(&self, _unit: &NavUnit) -> bool {
        self.carrier
    }
    fn corner_room(&mut self, rays: u32) -> bool {
        self.exit_rays.is_none_or(|left| left >= rays)
    }
    fn leg_floor_below(&mut self, p: Vec3) -> Option<Vec3> {
        if let Some(left) = &mut self.exit_rays { *left -= 1; }
        if self.upper_exit && p.y + 0.5 >= 1.2 {
            return Some(Vec3::new(p.x, 1.2, p.z));
        }
        if self.exit_ramp {
            let height = ((p.z + 5.) * 0.95).clamp(0., 1.8);
            return (height <= p.y + 0.5).then_some(Vec3::new(p.x, height, p.z));
        }
        self.corner_floor_below(p)
    }
    fn corner_wall(&mut self, from: Vec3, to: Vec3, within: f64) -> bool {
        if let Some(left) = &mut self.exit_rays { *left -= 1; }
        self.wall_between(from, to, within)
    }
    fn character(&self, _unit: &NavUnit) -> Option<crate::store::Ref<crate::gen::Character>> {
        self.flag.then(|| crate::store::Ref::new(0, 0))
    }
    fn corner_floor(&mut self, p: Vec3) -> Option<Vec3> {
        if let Some([north, south]) = self.rims {
            // This rim is within the ray's 0.65 m reach but above a soldier's step.
            let y = if north && p.z > 1.5 || south && p.z < -1.5 { 0.6 } else { 0. };
            return (self.on_deck(p.x, p.z) && y - p.y <= 0.65 && p.y - y <= 0.75)
                .then_some(Vec3::new(p.x, y, p.z));
        }
        if let Some(height) = self.ledge {
            let down = if self.stairs { v8math::max(p.x - 2.5, 0.0) * 0.6 } else { 0.0 };
            let y = if p.x > 0.7 { height - down } else { 0.0 };
            return (self.on_deck(p.x, p.z) && y - p.y <= 0.65 && p.y - y <= 0.75)
                .then_some(Vec3::new(p.x, y, p.z));
        }
        self.step_floor(p)
    }
    fn ledge_floor(&mut self, p: Vec3) -> Option<Vec3> {
        if let Some(height) = self.ledge {
            let down = if self.stairs { v8math::max(p.x - 2.5, 0.0) * 0.6 } else { 0.0 };
            let y = if p.x > 0.7 { height - down } else { 0.0 };
            return (self.on_deck(p.x, p.z) && y - p.y <= 1.25 && p.y - y <= 0.75)
                .then_some(Vec3::new(p.x, y, p.z));
        }
        self.corner_floor(p)
    }
    fn step_floor(&mut self, p: Vec3) -> Option<Vec3> {
        if self.landing.is_some() && p.x > 5.0 {
            return (p.x < 6.0).then_some(Vec3::new(p.x, 0.55, p.z));
        }
        self.foot(p)
    }
    fn corner_floor_below(&mut self, p: Vec3) -> Option<Vec3> {
        let pit = self.pits.iter().any(|&[x0, z0, x1, z1]| p.x > x0 && p.x < x1 && p.z > z0 && p.z < z1);
        if pit { None } else { self.foot(p) }
    }
    fn combat_floor(&mut self, p: Vec3) -> Option<Vec3> {
        self.foot(p)
    }
    fn column_floor(&mut self, p: Vec3) -> Option<Vec3> {
        (self.flat && p.y >= 0.).then_some(Vec3::new(p.x, 0., p.z))
    }
    fn approach_floor(&mut self, p: Vec3) -> Option<Vec3> {
        self.foot(p)
    }
    fn as_goto_world_mut(&mut self) -> &mut dyn GotoWorld {
        self
    }
    fn crosses(&mut self, from: Vec3, to: Vec3, unit: &NavUnit, _movement: u8) -> bool {
        self.line_of_walk(from, to, unit)
    }
    fn line_of_walk(&mut self, from: Vec3, to: Vec3, _unit: &NavUnit) -> bool {
        self.drives += 1;
        self.segment_clear(from, to)
    }
    fn wall_between(&mut self, from: Vec3, to: Vec3, within: f64) -> bool {
        let d = v8math::hypot(to.x - from.x, to.z - from.z);
        let s = if d > within { within / d } else { 1. };
        !self.segment_clear(from, Vec3::new(from.x + (to.x - from.x) * s, to.y, from.z + (to.z - from.z) * s))
    }
    fn try_crosses(
        &mut self,
        from: Vec3,
        to: Vec3,
        unit: &NavUnit,
        movement: u8,
        kind: ProbeKind,
    ) -> Option<bool> {
        (!self.no_work.contains(&kind)).then(|| self.crosses(from, to, unit, movement))
    }
}

fn make_soldier(id: u64, pos: Vec3, jetpack: bool) -> NavUnit {
    let mut u = NavUnit::new(id, kind::SOLDIER, pos);
    u.generation = Some(1.0);
    u.nav_radius = Some(0.5);
    u.class_def = Some(ClassDef {
        ai_size_type: SizeType::Number(1.0),
        max_speed: Some(6.0),
        max_strafe_speed: Some(4.0),
        max_turn_speed: Some(6.0),
        max_pitch_speed: Some(4.0),
        jet_fuel_min_border: if jetpack { Some(0.1) } else { None },
        jet_fuel_recharge_rate: if jetpack { Some(0.2) } else { None },
        ..ClassDef::default()
    });
    u.soldier = Some(SoldierView {
        aim_yaw: Some(0.0),
        aim_pitch: Some(0.0),
        max_speed: Some(6.0),
        max_strafe: Some(4.0),
        max_turn: Some(6.0),
        max_pitch: Some(4.0),
        fuel: if jetpack { 1.0 } else { 0.0 },
        jet: if jetpack {
            Some(JetView { min_border: Some(0.1), recharge: Some(0.2) })
        } else {
            None
        },
        ..SoldierView::default()
    });
    u
}

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn pack_byte(slot: u8, weight: u8) -> u8 {
    ((weight & 31) << 3) | (slot & 7)
}

/// Build an invented 4-hub diamond graph with a `plnp` group blocking the top
/// arc (`arc_top`: hub 0 <-> hub 1, shorter than bottom hub 0 <-> hub 2 <-> hub 3).
fn diamond_plnp_nav() -> MapNavigation {
    // Hub 0 at (0,0,0), Hub 1 at (20,0,10), Hub 2 at (20,0,-20), Hub 3 at (40,0,0).
    // Arcs:
    //  0: "arc_top_a" (0 <-> 1, ~22.36 m) -- in plnp group 0
    //  1: "arc_top_b" (1 <-> 3, ~22.36 m)
    //  2: "arc_bot_a" (0 <-> 2, ~28.28 m)
    //  3: "arc_bot_b" (2 <-> 3, ~28.28 m)
    let top_hash = format!("{:08x}", zero_hash::fnv1a("arc_top_a"));

    // Base weights for hub 0 (table 0, weightCount = 1, 4 destinations):
    // dest 0 -> 0, dest 1 -> slot 0 (arc 0, w=31), dest 2 -> slot 1 (arc 2, w=31), dest 3 -> slot 0 (arc 0, w=31).
    let base_h0_t0 = [0u8, pack_byte(0, 31), pack_byte(1, 31), pack_byte(0, 31)];
    // When group 0 is blocked, hub 0 -> dest 3 switches from slot 0 (arc 0) to slot 1 (arc 2),
    // and hub 0 -> dest 1 switches from slot 0 (arc 0) to slot 1 (arc 2).
    let blocked_h0_t0 = [0u8, pack_byte(1, 31), pack_byte(1, 31), pack_byte(1, 31)];
    let xor_h0_t0: Vec<u8> = base_h0_t0
        .iter()
        .zip(blocked_h0_t0.iter())
        .map(|(a, b)| a ^ b)
        .collect();

    // Block 0 = all zeros (no groups blocked), Block 1 = group 0 blocked.
    let block0_raw = vec![0u8, 0, 0, 0];
    let mut block1_raw = Vec::new();
    // Hub 0 changed = 1: 5 tables, table 0 has 1 row (4 bytes), tables 1..4 have 0 rows.
    block1_raw.push(1);
    block1_raw.push(1);
    block1_raw.extend_from_slice(&xor_h0_t0);
    block1_raw.extend_from_slice(&[0, 0, 0, 0]);
    // Hubs 1, 2, 3 unchanged.
    block1_raw.extend_from_slice(&[0, 0, 0]);

    let c0 = zlib_compress(&block0_raw);
    let c1 = zlib_compress(&block1_raw);
    let mut bin = Vec::new();
    let off0 = 0usize;
    bin.extend_from_slice(&c0);
    let off1 = bin.len();
    bin.extend_from_slice(&c1);

    let payload = format!(
        r#"{{
            "schema": 2,
            "map": "invented_diamond",
            "plan": {{
                "branchCount": 5,
                "hubs": [
                    {{"name":"h0","position":[0,0,0],"radius":4,"slots":[0,2,255,255,255,255,255,255],"weightCounts":[1,0,0,0,0],"weights":[{},{},{},{}]}},
                    {{"name":"h1","position":[20,0,10],"radius":4,"slots":[0,1,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}},
                    {{"name":"h2","position":[20,0,-20],"radius":4,"slots":[2,3,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}},
                    {{"name":"h3","position":[40,0,0],"radius":4,"slots":[1,3,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}}
                ],
                "arcs": [
                    {{"name":"arc_top_a","start":0,"end":1,"filterFlags":1,"typeFlags":0}},
                    {{"name":"arc_top_b","start":1,"end":3,"filterFlags":1,"typeFlags":0}},
                    {{"name":"arc_bot_a","start":0,"end":2,"filterFlags":1,"typeFlags":0}},
                    {{"name":"arc_bot_b","start":2,"end":3,"filterFlags":1,"typeFlags":0}}
                ]
            }},
            "planningGroups": {{
                "groupCounts": [1],
                "connectionHashes": ["{top_hash}"],
                "blocks": [
                    {{"offset":{off0},"size":{},"unpackedSize":{}}},
                    {{"offset":{off1},"size":{},"unpackedSize":{}}}
                ]
            }}
        }}"#,
        base_h0_t0[0],
        base_h0_t0[1],
        base_h0_t0[2],
        base_h0_t0[3],
        c0.len(),
        block0_raw.len(),
        c1.len(),
        block1_raw.len(),
    );
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    MapNavigation::new_swbf2(&parsed, Some(&bin), None, PlannerOptions::default()).unwrap()
}

#[test]
fn validates_malformed_graph_without_panicking() {
    let payload = r#"{
        "schema": 2,
        "map": "invented_broken",
        "plan": {
            "branchCount": 5,
            "hubs": [
                {"name":"ok0","position":[0,0,0],"radius":3,"slots":[0,99,255,255,255,255,255,255],"weightCounts":[1,0,0,0,0],"weights":[1]},
                {"name":"ok1","position":[10,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"nan_hub","position":[null,0,0],"radius":-2,"slots":[255,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"island","position":[100,0,0],"radius":3,"slots":[3,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"island2","position":[110,0,0],"radius":3,"slots":[3,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
            ],
            "arcs": [
                {"name":"a0","start":0,"end":1,"filterFlags":1,"typeFlags":0},
                {"name":"dangling","start":0,"end":99,"filterFlags":1,"typeFlags":0},
                {"name":"zero_len","start":0,"end":0,"filterFlags":1,"typeFlags":0},
                {"name":"island_arc","start":3,"end":4,"filterFlags":1,"typeFlags":0}
            ]
        },
        "planningGroups": {
            "groupCounts": [1],
            "connectionHashes": ["deadbeef"],
            "blocks": [
                {"offset":0,"size":10,"unpackedSize":10},
                {"offset":999,"size":10,"unpackedSize":10}
            ]
        }
    }"#;
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let nav = MapNavigation::new_swbf2(&parsed, Some(b"not-valid-zlib"), None, PlannerOptions::default()).unwrap();
    let g = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap();
    assert_eq!(g.validation.dangling_arcs, vec![1]);
    assert_eq!(g.validation.zero_length_arcs, vec![2]);
    assert_eq!(g.validation.bad_hub_slots, vec![(0, 1)]);
    assert_eq!(g.validation.non_finite_hubs, vec![2]);
    assert_eq!(g.validation.weight_mismatches, vec![0]);
    assert_eq!(g.validation.bad_delta_blocks, vec![0, 1]);
    // Two separate soldier components: {0,1} and {3,4}.
    assert_eq!(g.validation.components_by_table[0].len(), 2);
    assert_eq!(g.validation.isolated_hubs_by_table[0], 2);
    assert!(!g.hub_route_distance(0, 3, 1, false).reachable);
    assert!(g.hub_route_distance(0, 1, 1, false).reachable);
}

#[test]
fn plnp_xor_delta_and_manual_arc_blocking_round_trip() {
    let mut nav = diamond_plnp_nav();
    let mut rng = ClassicRandom::new(7.0);

    // Initially, shortest and weighted route 0 -> 3 uses arc 0 (top, ~44.72 m).
    let d_open = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().hub_route_distance(0, 3, 1, false);
    assert!(d_open.reachable);
    assert_eq!(d_open.hops, 2);
    assert!(d_open.distance < 46.0, "expected short top path, got {}", d_open.distance);
    let first_open = nav
        .swbf2
        .as_mut()
        .unwrap()
        .graph
        .as_mut()
        .unwrap()
        .next_arc(None, None, 0, 3, 1, false, false, &mut rng);
    assert_eq!(first_open, Some(0));

    // Block via plnp group member name (case-insensitive).
    assert!(nav.block_planning_arcs("ARC_TOP_A"));
    let d_blocked = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().hub_route_distance(0, 3, 1, false);
    assert!(d_blocked.reachable);
    assert_eq!(d_blocked.hops, 2);
    assert!(d_blocked.distance > 55.0, "expected bottom detour ~56.57m, got {}", d_blocked.distance);
    let first_blocked = nav
        .swbf2
        .as_mut()
        .unwrap()
        .graph
        .as_mut()
        .unwrap()
        .next_arc(None, None, 0, 3, 1, false, false, &mut rng);
    assert_eq!(first_blocked, Some(2));

    // Unblock restores original XOR weights and shortest path.
    assert!(nav.unblock_planning_arcs("arc_top_a"));
    let d_restored = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().hub_route_distance(0, 3, 1, false);
    assert_eq!(d_restored.distance.to_bits(), d_open.distance.to_bits());
    let first_restored = nav
        .swbf2
        .as_mut()
        .unwrap()
        .graph
        .as_mut()
        .unwrap()
        .next_arc(None, None, 0, 3, 1, false, false, &mut rng);
    assert_eq!(first_restored, Some(0));

    // Toggle blocks again; blocking manual bottom arc makes 0 -> 3 unreachable.
    assert!(nav.toggle_planning_arcs("arc_top_a"));
    assert!(nav.block_planning_arcs("arc_bot_a"));
    assert!(!nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().hub_route_distance(0, 3, 1, false).reachable);
    assert!(nav.unblock_planning_arcs("arc_bot_a"));
    assert!(nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().hub_route_distance(0, 3, 1, false).reachable);
}

#[test]
fn arc_flags_one_way_jump_jet_jump_and_filter_mask() {
    let payload = r#"{
        "schema": 2,
        "map": "invented_flags",
        "plan": {
            "branchCount": 5,
            "hubs": [
                {"name":"h0","position":[0,-73,0],"radius":4,"slots":[0,1,2,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"h1","position":[15,-73,0],"radius":4,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"h2","position":[0,-73,15],"radius":4,"slots":[1,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"h3","position":[0,-73,-15],"radius":4,"slots":[2,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
            ],
            "arcs": [
                {"name":"oneway_jump","start":0,"end":1,"filterFlags":1,"oneWay":true,"jump":true},
                {"name":"jet_bridge","start":0,"end":2,"filterFlags":1,"jetJump":true},
                {"name":"hover_only","start":0,"end":3,"filterFlags":4,"typeFlags":0}
            ]
        }
    }"#;
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, PlannerOptions::default()).unwrap();
    // The planning plane and the supported deck have independent heights.
    struct Deck;
    impl super::walk::Survey for Deck {
        fn floors(&mut self, h: &super::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(h.x, 0., h.z));
        }
        fn floor(&mut self, p: Vec3) -> Option<Vec3> { Some(Vec3::new(p.x, 0., p.z)) }
        fn crosses(&mut self, _: Vec3, _: Vec3, _: u8) -> bool { true }
    }
    let state = nav.swbf2.as_mut().unwrap();
    state.floors = super::walk::Floors::build(state.graph.as_ref().unwrap(), &mut nav.common.barriers, &mut Deck).unwrap();
    let g = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap();

    // 2D XZ containment succeeds even when unit Y is 0 and hub Y is -73.
    assert!(g.contains_hub_2d(0, Vec3::new(1.0, 0.0, 1.0)));

    // One-way jump: 0 -> 1 allowed, 1 -> 0 blocked.
    assert_eq!(g.arcs[0].type_flags, ARC_ONE_WAY | ARC_JUMP);
    assert!(g.hub_route_distance(0, 1, 1, false).reachable);
    assert!(!g.hub_route_distance(1, 0, 1, false).reachable);

    // Jet-jump bridge: blocked without jetpack, allowed with jetpack.
    assert_eq!(g.arcs[1].type_flags, ARC_JET_JUMP);
    assert!(!g.hub_route_distance(0, 2, 1, false).reachable);
    assert!(g.hub_route_distance(0, 2, 1, true).reachable);

    // Filter flags: soldier (mask=1) cannot use hover_only (mask=4), hover (mask=4) can.
    assert!(!g.hub_route_distance(0, 3, 1, false).reachable);
    assert!(g.hub_route_distance(0, 3, 4, false).reachable);

    // Execute a jump arc with a soldier and confirm intent.jump fires at the mid node.
    let ctrl = nav.new_control();
    let mut helper = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(11).with_wall(7.5, -5.0, 7.5, 5.0);
    // Wall separates direct walk (0,0,0) -> (15,0,0), forcing the jump arc 0->1.
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, Vec3::new(15.0, 0.0, 0.0), GotoMode::Route);
    nav.service(1.0);
    let mut jumped = false;
    for _ in 0..180 {
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1.0 / 60.0);
        nav.service(1.0);
        let intent = nav.swbf2_navigation_input(ctrl, &mut unit, 1.0 / 60.0, None, true, &mut world);
        if intent.jump {
            jumped = true;
            break;
        }
        // Advance unit along its steering request.
        let req = nav.controls[ctrl].request;
        let dx = req.steering_target.x - unit.position.x;
        let dz = req.steering_target.z - unit.position.z;
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(6.0f64 / 60.0, len);
            unit.position.x += dx / len * step;
            unit.position.z += dz / len * step;
        }
    }
    assert!(jumped, "expected 2005 jump arc to trigger intent.jump");

    // Execute a jet-jump arc with a jetpack soldier and confirm jet intent fires.
    let ctrl2 = nav.new_control();
    let mut helper2 = Swbf2GroundGoto::new(ctrl2);
    let mut world2 = TestWorld::new(13).with_wall(-5.0, 7.5, 5.0, 7.5);
    let mut jet_unit = make_soldier(2, Vec3::new(0.0, 0.0, 0.0), true);
    nav.swbf2_ground_goto(&mut helper2, &mut jet_unit, &mut world2, Vec3::new(0.0, 0.0, 15.0), GotoMode::Route);
    nav.service(1.0);
    let mut jetted = false;
    for _ in 0..180 {
        world2.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut helper2, &mut jet_unit, &mut world2, 1.0 / 60.0);
        nav.service(1.0);
        let intent = nav.swbf2_navigation_input(ctrl2, &mut jet_unit, 1.0 / 60.0, None, true, &mut world2);
        if intent.jump {
            // Mirror soldier physics: jumping puts the soldier into Air::Jump
            // so the next tick lights the jetpack with jet_direction.
            jet_unit.soldier.as_mut().unwrap().air = Air::Jump;
        }
        if intent.jet_direction.flatten().is_some() {
            jetted = true;
            break;
        }
        let req = nav.controls[ctrl2].request;
        let dx = req.steering_target.x - jet_unit.position.x;
        let dz = req.steering_target.z - jet_unit.position.z;
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(6.0f64 / 60.0, len);
            jet_unit.position.x += dx / len * step;
            jet_unit.position.z += dz / len * step;
        }
    }
    assert!(jetted, "expected 2005 jetJump arc to trigger jet_direction");
}

#[test]
fn dynamic_barriers_2005_hints_and_boundary_paths() {
    let payload = r#"{
        "schema": 2,
        "map": "invented_extras",
        "barriers": [
            {"sourceIndex":0,"enabled":true,"name":"GateWall","xfrm":[1,0,0, 0,1,0, 0,0,1, 10,0,0],"size":[1,4,10],"flags":31}
        ],
        "hints": [
            {"sourceIndex":0,"name":"snipe0","type":"0","xfrm":[1,0,0, 0,1,0, 0,0,1, 2,0,0],"properties":[]},
            {"sourceIndex":1,"name":"extra7","type":"7","xfrm":[1,0,0, 0,1,0, 0,0,1, 4,0,0],"properties":[]},
            {"sourceIndex":2,"name":"extra8","type":"8","xfrm":[1,0,0, 0,1,0, 0,0,1, 6,0,0],"properties":[]}
        ],
        "paths": [
            {"name":"boundary1","nodes":[
                {"position":[-50,0,-50]},
                {"position":[-50,0,50]},
                {"position":[50,0,50]},
                {"position":[50,0,-50]}
            ]}
        ],
        "boundaryPaths": ["BOUNDARY1"]
    }"#;
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, PlannerOptions::default()).unwrap();

    // Barrier initially blocks segment across x = 10.
    assert!(nav.barriers.segment_blocked(Vec3::new(0.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0), 0.5, 1, None));
    assert!(nav.set_barriers_enabled("gatewall", false));
    assert!(!nav.barriers.segment_blocked(Vec3::new(0.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0), 0.5, 1, None));
    assert!(nav.toggle_barriers("GATEWALL"));
    assert!(nav.barriers.segment_blocked(Vec3::new(0.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0), 0.5, 1, None));

    // Hints include standard snipe (bit 1) plus 2005 types 7 and 8.
    let h7 = nav.query_hints(HINT_BIT_TYPE7, Vec3::new(4.0, 0.0, 0.0), 5.0, 4.0, None, 0.0);
    let h8 = nav.query_hints(HINT_BIT_TYPE8, Vec3::new(6.0, 0.0, 0.0), 5.0, 4.0, None, 0.0);
    assert_eq!(h7.len(), 1);
    assert_eq!(h8.len(), 1);

    // Boundary polygon check and F4Tail boundary edge extraction.
    assert!(!nav.outside(Vec3::new(0.0, 0.0, 0.0)));
    assert!(nav.outside(Vec3::new(80.0, 0.0, 0.0)));
    let paths = parsed.get("paths").unwrap().as_array().unwrap();
    let edges = boundary_edges_from_swbf2(parsed.get("boundaryPaths"), paths);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].len(), 4);
}

fn bunker_navigation(grazing_corner: bool) -> MapNavigation {
    // An indoor hub and a door to the north. The broad corridor from the door to
    // the yard also covers a spawn inside the room. The joined panels between
    // the spawn and yard exceed the local search's allowance.
    // The first panel overlaps the others at the window. Its inner edge lies
    // inside their clearance margin and its far edge is across the wall.
    let mut panels = vec![crate::test_json(r#"{
        "sourceIndex": 0, "enabled": true, "flags": 1,
        "xfrm": [1,0,0,0,1,0,0,0,-1,9.4,0,-3], "size": [0.8,2,4]
    }"#)];
    panels.extend((-12..4).map(|i| serde_json::json!({
        "sourceIndex": i + 13, "enabled": true, "flags": 1,
        "xfrm": [1,0,0,0,1,0,0,0,-1,9,0,-(2*i + 1)], "size": [0.5,2,1.1]
    })));
    if grazing_corner {
        // The straight approach clears the solid corner at (3.5, 1.18)
        // by 8.7 cm, less than the controller's 15 cm lookahead margin.
        panels.push(crate::test_json(r#"{
            "sourceIndex": 17, "enabled": true, "flags": 1,
            "xfrm": [1,0,0,0,1,0,0,0,-1,4,0,-0.68], "size": [0.5,2,0.5]
        }"#));
    }
    panel_navigation(panels)
}

fn panel_navigation(panels: Vec<serde_json::Value>) -> MapNavigation {
    let data = serde_json::json!({"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":1}, {"position":[0,0,18],"radius":1},
                {"position":[24,0,0],"radius":14}, {"position":[50,0,0],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1}, {"start":1,"end":2,"filterFlags":1},
                {"start":2,"end":3,"filterFlags":1}]
    },"barriers":panels});
    let parsed = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap()
}

fn check_bunker_route(
    nav: &mut MapNavigation,
    start: Vec3,
    goal: Vec3,
    seed: u32,
    outside: impl Fn(Vec3) -> bool,
) {
    let mut world = TestWorld::new(seed);
    let mut unit = make_soldier(1, start, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    let first = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(!nav.barriers.segment_blocked(start, first, 0., 1, None), "first waypoint crosses the wall, seed {seed}");
    for tick in 1..900 {
        let dt = 1. / 60.;
        world.time += dt;
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, dt);
        if nav.swbf2_ground_arrived(&h) || outside(unit.position) {
            return;
        }
        assert!(!h.failed, "stalled inside the room, seed {seed}");
        nav.swbf2_navigation_input(h.control, &mut unit, dt, None, true, &mut world);
        let p = unit.position;
        let target = nav.controls[h.control].request.steering_target;
        let (dx, dz) = (target.x - p.x, target.z - p.z);
        let scale = 0.1 / v8math::max(0.1, v8math::hypot(dx, dz));
        unit.position = Vec3::new(p.x + dx * scale, p.y, p.z + dz * scale);
        assert!(nav.barriers.point_clear(unit.position, 0., 1).0, "entered the wall at tick {tick}, seed {seed}");
    }
    panic!("did not leave the room, seed {seed}");
}

#[test]
fn a_bunker_spawn_in_an_outdoor_corridor_routes_through_the_door() {
    for (start, kind, goal_x) in [
        (Vec3::new(6., 0., 6.), 2, 24.),
        (Vec3::new(6., 0., 6.), 2, 50.),
        (Vec3::new(6., 0., 3.), 0, 50.),
        (Vec3::new(8.25, 0., 3.), 2, 24.),
        (Vec3::new(8.25, 0., 3.), 2, 50.),
    ] {
        let goal = Vec3::new(goal_x, 0., 0.);
        let mut nav = bunker_navigation(false);
        let graph = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap();
        let plain = graph.best_hub_route_2d(start, goal, 1, false).unwrap();
        assert_eq!((plain.0, plain.3.kind, plain.3.arc), (2, kind, Some(1)));
        check_bunker_route(&mut nav, start, goal, 5, |_| false);
    }
}

#[test]
fn bunker_entry_keeps_clearance_at_an_interior_corner() {
    let mut nav = bunker_navigation(true);
    let start = Vec3::new(8.25, 0., 3.);
    let goal = Vec3::new(50., 0., 0.);
    let mut unit = make_soldier(1, start, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    let mut world = TestWorld::new(5);
    let hub = Vec3::default();
    assert!(!nav.barriers.segment_blocked(start, hub, 0., 1, None));
    assert!(nav.barriers.segment_blocked(start, hub, 0.15, 1, None));
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    let first = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(!nav.barriers.segment_blocked(start, first, 0.15, 1, None));
    check_bunker_route(&mut bunker_navigation(true), start, goal, 5, |_| false);
}

#[test]
fn a_short_bunker_exit_cannot_cut_through_a_thin_panel() {
    // The neighbour's margin blocks the near ejection point. In the first
    // layout the indoor hub is straight ahead. In the second, the soldier
    // must go around the neighbour before turning toward that same hub.
    for z in [-4.3, 0.] {
        let mut nav = panel_navigation(vec![
            crate::test_json(r#"{"sourceIndex": 0, "enabled": true, "flags": 1,
                "xfrm": [1,0,0,0,1,0,0,0,-1,9,0,0], "size": [0.15,2,10]}"#),
            serde_json::json!({"sourceIndex": 1, "enabled": true, "flags": 1,
                "xfrm": [1,0,0,0,1,0,0,0,-1,8.4,0,z], "size": [0.2,2,4]}),
        ]);
        check_bunker_route(&mut nav, Vec3::new(8.8, 0., 0.), Vec3::new(24., 0., 0.), 5, |_| false);
    }
}

#[test]
#[ignore = "requires prepared 2005 Hoth content in BFE_SWBF2_PREPARED"]
fn prepared_hoth_bunker_window_spawns_route_to_forward_camp() {
    // HUD post 2 is cp3 in the map. Its two eastern spawns lie by the
    // windows. Follow steering on the authored plan and barriers until
    // clear of the bunker via the steps at either end.
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 family root");
    let dir = std::path::PathBuf::from(root).join("maps/hot1");
    let map: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("map.json")).unwrap()).unwrap();
    let binary = std::fs::read(dir.join("planning.bin")).unwrap();
    let data = serde_json::json!({
        "schema":2, "plan":map["plan"], "planningGroups":map["planningGroups"], "barriers":map["barriers"]
    });
    let parsed = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    let position = |p: &serde_json::Value| Vec3::new(p[0].as_f64().unwrap(), p[1].as_f64().unwrap(), p[2].as_f64().unwrap());
    let posts = map["layers"]["hoth_conquest"]["commandPosts"].as_array().unwrap();
    let post = |name: &str| position(&posts.iter().find(|p| p["name"] == name).unwrap()["position"]);
    let (room, goal) = (post("cp3"), post("cp6"));
    let mut spawns: Vec<_> = map["spawns"]["CP3_SpawnPath"].as_array().unwrap().iter().map(position).collect();
    spawns.sort_by(|a, b| b.x.total_cmp(&a.x));
    for start in &spawns[..2] {
        for seed in 0..8 {
            let mut nav = MapNavigation::new_swbf2(&parsed, Some(&binary), None, Default::default()).unwrap();
            check_bunker_route(&mut nav, Vec3::new(start.x, room.y, start.z), goal, seed,
                |p| (p.z - room.z).abs() > 15.);
        }
    }
}

#[test]
fn a_bunker_detour_cannot_cross_a_pit_or_an_unmarked_wall() {
    let start = Vec3::new(6., 0., 3.);
    let goal = Vec3::new(50., 0., 0.);
    let mut pit = TestWorld::new(5);
    pit.deck = Some([-30., -30., 80., 50.]);
    pit.pits.push([2., 0., 4., 3.]);
    for mut world in [pit, TestWorld::new(5).with_wall(3., 0., 3., 3.)] {
        let mut nav = bunker_navigation(false);
        let mut unit = make_soldier(1, start, false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        if let Some(first) = nav.controls[h.control].executor.as_ref().map(|e| e.waypoint) {
            assert!(world.segment_clear(start, first) && !world.over_pit(start, first), "unsafe detour to {first:?}");
        }
    }
}

#[test]
fn detours_around_a_wall_and_cancels_a_stalled_leg() {
    // Wall along x = 10 from z = -20 to z = 12 blocks direct walk (0,0,0) -> (20,0,0) (only 20m < 50m!).
    // Street hubs route around the north end of the wall: h0(0,0,0) -> h1(0,0,16) -> h2(20,0,16) -> h3(20,0,0).
    let payload = r#"{
        "schema": 2,
        "map": "invented_wall_detour",
        "plan": {
            "branchCount": 5,
            "hubs": [
                {"name":"h0","position":[0,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"h1","position":[0,0,16],"radius":3,"slots":[0,1,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"h2","position":[20,0,16],"radius":3,"slots":[1,2,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"h3","position":[20,0,0],"radius":3,"slots":[2,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
            ],
            "arcs": [
                {"name":"a0","start":0,"end":1,"filterFlags":1,"typeFlags":0},
                {"name":"a1","start":1,"end":2,"filterFlags":1,"typeFlags":0},
                {"name":"a2","start":2,"end":3,"filterFlags":1,"typeFlags":0}
            ]
        }
    }"#;
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, PlannerOptions::default()).unwrap();
    let ctrl = nav.new_control();
    let mut helper = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(23).with_wall(10.0, -20.0, 10.0, 12.0);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);

    // 20 m is below the 50 m long-range threshold, yet line_of_walk is blocked,
    // so 2005 routing must attach a graph cursor and detour around the wall.
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, Vec3::new(20.0, 0.0, 0.0), GotoMode::Route);
    assert!(helper.cursor.is_some(), "expected short-range blocked route to use graph cursor");
    nav.service(1.0);

    let mut max_z = 0.0f64;
    for _ in 0..900 {
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1.0 / 60.0);
        nav.service(1.0);
        let _ = nav.swbf2_navigation_input(ctrl, &mut unit, 1.0 / 60.0, None, true, &mut world);
        if nav.swbf2_ground_arrived(&helper) {
            break;
        }
        let req = nav.controls[ctrl].request;
        let dx = req.steering_target.x - unit.position.x;
        let dz = req.steering_target.z - unit.position.z;
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(6.0f64 / 60.0, len);
            let next = Vec3::new(unit.position.x + dx / len * step, 0.0, unit.position.z + dz / len * step);
            assert!(world.segment_clear(unit.position, next), "bot tried to walk through wall!");
            unit.position = next;
            max_z = v8math::max(max_z, unit.position.z);
        }
    }
    assert!(nav.swbf2_ground_arrived(&helper), "bot should arrive around the wall");
    assert!(max_z > 12.0, "expected route to go north of wall (z > 12), max_z = {max_z}");

    // A stalled mover must release its steering request.
    let mut stuck_unit = make_soldier(2, Vec3::new(0.0, 0.0, 0.0), false);
    nav.swbf2_ground_goto(&mut helper, &mut stuck_unit, &mut world, Vec3::new(20.0, 0.0, 0.0), GotoMode::Route);
    nav.service(1.0);
    for _ in 0..600 {
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut helper, &mut stuck_unit, &mut world, 1.0 / 60.0);
        nav.service(1.0);
        let _ = nav.swbf2_navigation_input(ctrl, &mut stuck_unit, 1.0 / 60.0, None, true, &mut world);
        if helper.failed {
            break;
        }
    }
    assert!(helper.failed);
    assert!(nav.controls[ctrl].executor.is_none());
    assert!(!nav.controls[ctrl].request.valid);
}

#[test]
fn route_distance_works_across_2005_2004_and_graphless_arenas() {
    // 1. 2005 graph with separating building wall + sealed off pocket.
    let mut swbf2_nav = diamond_plnp_nav();
    let wall_world = TestWorld::new(1).with_wall(20.0, -5.0, 20.0, 5.0);
    // Direct (0,0,0) -> (40,0,0) hits wall at x=20, so route_distance routes through h0 -> h1 -> h3 (~44.72 m).
    let q_open = swbf2_nav.route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(40.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |a, b| wall_world.segment_clear(a, b),
    );
    assert!(q_open.reachable);
    assert_eq!(q_open.hops, 2);
    assert!(q_open.distance > 44.0 && q_open.distance < 46.0);
    // Deterministic repeat returns bit-identical result.
    let q_repeat = swbf2_nav.route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(40.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |a, b| wall_world.segment_clear(a, b),
    );
    assert_eq!(q_open.distance.to_bits(), q_repeat.distance.to_bits());
    assert_eq!(q_open.hops, q_repeat.hops);

    // Block top arc via plnp: route_distance switches to ~56.57 m immediately.
    assert!(swbf2_nav.block_planning_arcs("arc_top_a"));
    let q_detour = swbf2_nav.route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(40.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |a, b| wall_world.segment_clear(a, b),
    );
    assert!(q_detour.reachable);
    assert!(q_detour.distance > 55.0);

    // Planning graph query stays O(1) on hubs/arcs without collision probes.
    let q_graph = swbf2_nav.route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(100.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |_, _| false,
    );
    assert!(q_graph.reachable);

    // 2. Graphless arena with a barrier wall.
    let barrier_payload = r#"{
        "schema": 2,
        "map": "invented_graphless",
        "barriers": [
            {"sourceIndex":0,"enabled":true,"name":"MidWall","xfrm":[1,0,0, 0,1,0, 0,0,1, 10,0,0],"size":[1,4,20],"flags":31}
        ]
    }"#;
    let parsed_gl = json::parse_bytes(barrier_payload.as_bytes()).unwrap();
    let mut nav_gl = MapNavigation::new_swbf2(&parsed_gl, None, None, PlannerOptions::default()).unwrap();
    let q_clear = nav_gl.route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(5.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |_, _| true,
    );
    assert!(q_clear.reachable);
    assert_eq!(q_clear.hops, 0);
    let q_wall = nav_gl.route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(20.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |_, _| true,
    );
    assert_eq!(q_wall, RouteQuery::UNKNOWN);

    // 3. 2004 graph (schema 1) read-only route_distance.
    let w01 = u32::from(pack_byte(0, 31));
    let w10 = u32::from(pack_byte(0, 31));
    let mut words = vec![0u32; 2 * 5 * 2];
    words[1] = w01; // hub 0 -> hub 1, table 0
    words[5 * 2] = w10; // hub 1 -> hub 0, table 0
    let mut bin_2004 = Vec::with_capacity(words.len() * 4);
    for w in &words {
        bin_2004.extend_from_slice(&w.to_le_bytes());
    }
    let payload_2004 = r#"{
        "schema": 1,
        "map": "invented_2004",
        "graph": {
            "info": [2, 1, 5],
            "hubs": [
                {"name":"h0","position":[0,0,0],"radius":4,"arcs":[0,255,255,255,255,255,255,255]},
                {"name":"h1","position":[60,0,0],"radius":4,"arcs":[0,255,255,255,255,255,255,255]}
            ],
            "arcs": [
                {"name":"a0","hubs":[0,1],"mask":1}
            ],
            "routes": {"byteOffset":0,"count":20,"tables":5}
        }
    }"#;
    let parsed_2004 = json::parse_bytes(payload_2004.as_bytes()).unwrap();
    let nav_2004 = Nav::new(&parsed_2004, Some(&bin_2004), None, None, PlannerOptions::default()).unwrap();
    let q_2004 = MapNavigation::from(nav_2004).route_distance(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(60.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |_, _| true,
    );
    assert!(q_2004.reachable);
    assert_eq!(q_2004.hops, 1);
    assert!((q_2004.distance - 60.0).abs() < 0.01);
}

#[test]
fn disconnected_destinations_stop_before_publishing_a_leg() {
    let payload = r#"{
        "schema": 2,
        "map": "invented_two_islands",
        "plan": {
            "hubs": [
                {"name":"deck_a","position":[0,-200,0],"radius":4,"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"bay_exit","position":[40,-200,0],"radius":4,"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"other_ship","position":[400,-200,0],"radius":4,"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"other_core","position":[440,-200,0],"radius":4,"weightCounts":[0,0,0,0,0],"weights":[]}
            ],
            "arcs": [
                {"name":"corridor_a","start":0,"end":1,"filterFlags":1,"typeFlags":0},
                {"name":"corridor_b","start":2,"end":3,"filterFlags":1,"typeFlags":0}
            ]
        }
    }"#;
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, PlannerOptions::default()).unwrap();
    nav.prepare_owned();

    // Reachability query across disconnected islands must still report UNREACHABLE.
    let q = nav.route_distance(
        Vec3::new(0.0, -100.0, 0.0),
        Vec3::new(400.0, 0.0, 0.0),
        0.5,
        1,
        false,
        |_, _| true,
    );
    assert_eq!(q, RouteQuery::UNREACHABLE);

    let mut world = TestWorld::new(77);
    let mut unit = make_soldier(1, Vec3::new(0.0, -100.0, 0.0), false);
    let ctrl = nav.new_control();
    let mut helper = Swbf2GroundGoto::new(ctrl);
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, Vec3::new(400.0, 0.0, 0.0), GotoMode::Route);
    assert!(helper.failed);
    assert!(nav.controls[ctrl].executor.is_none());
    assert!(!nav.controls[ctrl].request.valid);
}

#[test]
fn barrier_enable_is_separate_from_traversal_and_hint_order_precedes_expansion() {
    let mut barriers = Vec::new();
    for bit in [1, 2, 4, 8, 16, 31] {
        barriers.push(serde_json::json!({"sourceIndex":barriers.len(),"name":format!("panel{bit}"),"flags":bit|32,
            "enabled":false,"xfrm":[1,0,0,0,1,0,0,0,-1,4,1,2],"size":[1,2,3]}));
    }
    let frame = [1,0,0,0,1,0,0,0,1,7,4,2];
    let payload = serde_json::json!({"schema":2, "barriers":barriers, "hints":[
        {"sourceIndex":0,"type":"unknown","xfrm":frame},{"sourceIndex":1,"type":"8","xfrm":frame,"properties":[["bf0f1cd1",null,"6"]]},
        {"sourceIndex":2,"type":"7","xfrm":frame},{"sourceIndex":3,"type":"2","xfrm":frame}
    ]});
    let parsed = json::parse_bytes(payload.to_string().as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, Some(2.), PlannerOptions::default()).unwrap();
    for (index, mask) in [1,2,4,8,16,31].into_iter().enumerate() {
        let name = format!("panel{mask}");
        assert_eq!(nav.barriers.list[index].flags, 0);
        assert!(nav.toggle_barriers(&name));
        assert_eq!(nav.barriers.list[index].flags, mask);
    }
    assert_eq!(nav.hints.list.len(), 2);
    assert_eq!((nav.hints.list[0].source, nav.hints.list[0].bit, nav.hints.list[0].primary_mask), (1,128,6));
    assert_eq!((nav.hints.list[1].source, nav.hints.list[1].bit), (2,64));
}

#[test]
fn directed_chain_finishes_every_leg_and_revokes_active_steering() {
    let n = 193;
    let hubs = (0..n).map(|i| format!(r#"{{"position":[{},0,0],"radius":1}}"#, i*3))
        .collect::<Vec<_>>().join(",");
    let arcs = (1..n).map(|i| format!(r#"{{"start":{},"end":{i},"name":"gate{i}","oneWay":true,"filterFlags":1}}"#, i-1))
        .collect::<Vec<_>>().join(",");
    let data = format!(r#"{{"schema":2,"plan":{{"hubs":[{hubs}],"arcs":[{arcs}]}}}}"#);
    let json = json::parse_bytes(data.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&json, None, None, Default::default()).unwrap();
    let start = Vec3::default();
    let end = Vec3::new(3. * (n-1) as f64, 0., 0.);
    let first = Vec3::new(3., 0., 0.);
    let mut world = TestWorld::new(2);
    let mut unit = make_soldier(1, start, false);
    let ctrl = nav.new_control();
    let mut helper = Swbf2GroundGoto::new(ctrl);
    let distance = nav.route_distance(start, end, 0.5, 1, false, |_, _| true);
    assert_eq!(distance.hops, n-1);
    assert_eq!(distance.distance, end.x);
    assert!(!nav.route_distance(first, start, 0.5, 1, false, |_, _| true).reachable);
    assert!(!nav.route_distance(start, first, 0.5, 4, false, |_, _| true).reachable);

    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, end, GotoMode::Route);
    for _ in 0..8 {
        nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1./60.);
        nav.swbf2_navigation_input(ctrl, &mut unit, 1./60., None, true, &mut world);
    }
    assert!(nav.controls[ctrl].request.valid);
    assert!(nav.controls[ctrl].request.steering_target.x > 0.);
    assert!(nav.block_planning_arcs("gate2"));
    assert!(nav.controls[ctrl].request.valid);
    assert!(nav.unblock_planning_arcs("gate2"));
    assert!(nav.block_planning_arcs("gate1"));
    assert!(!nav.controls[ctrl].request.valid);
    assert!(nav.controls[ctrl].executor.is_none());
    nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1./60.);
    assert!(helper.failed);
    assert!(nav.unblock_planning_arcs("gate1"));
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, end, GotoMode::Route);
    for tick in 1..=n * 4 {
        // Each tick brings its own search allowance.
        nav.swbf2.as_mut().unwrap().begin_tick(tick as _);
        nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1./60.);
        nav.swbf2_navigation_input(ctrl, &mut unit, 1./60., None, true, &mut world);
        let request = nav.controls[ctrl].request;
        if request.valid { unit.position = request.waypoint; }
        if nav.swbf2_ground_arrived(&helper) { break; }
    }
    assert!(nav.swbf2_ground_arrived(&helper), "at {:?} with {helper:?}", unit.position);
    assert_eq!(unit.position.x, end.x);
}

#[test]
fn oversized_barrier_grid_is_refused_at_load() {
    let data=json::parse_bytes(br#"{"schema":2,"barriers":[{"sourceIndex":0,"enabled":true,"xfrm":[1,0,0,0,1,0,0,0,1,0,0,0],"size":[100000,2,100000],"flags":1}]}"#).unwrap();
    assert!(MapNavigation::new_swbf2(&data,None,None,Default::default()).is_err());
}

#[test]
fn a_one_way_arc_routes_only_its_way_and_its_corridor_takes_no_point() {
    let data=json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,3,0],"radius":4},{"position":[23,3,0],"radius":4}],
        "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true}]}}"#).unwrap();
    let mut nav=MapNavigation::new_swbf2(&data,None,None,Default::default()).unwrap();
    // Inside the hubs' discs the route keeps the arc's direction.
    let a=Vec3::new(1.,3.,0.5);
    let b=Vec3::new(22.,3.,0.5);
    assert!(nav.route_distance(a,b,0.5,1,false,|_,_|true).reachable);
    assert!(!nav.route_distance(b,a,0.5,1,false,|_,_|true).reachable);
    // Between the discs, inside the one-way corridor, the game attaches no point: only a plain arc takes a point by
    // its corridor, and the nearest-arc fallback skips one-way arcs.
    assert!(!nav.route_distance(Vec3::new(4.,3.,0.5),Vec3::new(19.,3.,0.5),0.5,1,false,|_,_|true).reachable);
}

#[test]
fn a_soldier_does_not_start_a_route_at_a_hub_behind_a_wall() {
    // A rule of ours, not the game's: a soldier outside every hub disc starts its route at the nearest hub it can
    // reach in a straight line. Here the nearest arc is a narrow passage behind a thin wall (as at Mos Eisley's
    // Hub142-145): the route starts at the open hub east of the soldier, which reaches the passage by its south end.
    // With no wall, or with every start walled, the plain choice stands.
    let plan = |arcs: &str| {
        let text = format!(r#"{{"schema":2,"plan":{{
            "hubs":[{{"position":[-1,0,0],"radius":0.5}},{{"position":[-1,0,10],"radius":0.5}},
                    {{"position":[-1,0,40],"radius":0.5}},{{"position":[8,0,5],"radius":1}}],
            "arcs":[{arcs}]}}}}"#);
        MapNavigation::new_swbf2(&json::parse_bytes(text.as_bytes()).unwrap(), None, None, Default::default()).unwrap()
    };
    let passage = r#"{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}"#;
    let mut nav = plan(&format!(r#"{passage},{{"start":3,"end":0,"filterFlags":1}}"#));
    let graph = nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap();
    let (bot, goal) = (Vec3::new(1., 0., 5.), Vec3::new(-1., 0., 40.));
    let wall = |p: Vec3| segments_intersect_2d(bot.x, bot.z, p.x, p.z, 0., -5., 0., 15.);
    let plain = graph.best_hub_route_2d(bot, goal, 1, false).unwrap();
    assert_eq!(plain.0, 1, "the nearest arc is the passage");
    let ours = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |p, _| wall(p)).unwrap().0;
    assert_eq!(ours.0, 3, "the route starts at the open hub east of the wall");
    assert!(ours.2.reachable);
    let open = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |_, _| false).unwrap().0;
    assert_eq!(open.0, plain.0, "no wall: the plain choice stands");
    let shut = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |_, _| true).unwrap().0;
    assert_eq!(shut.0, plain.0, "every start walled: the plain choice stands");
    // When the open hub's arc runs straight back to the walled hub (through the wall, as on Kamino's lower deck,
    // whose graph is drawn for the deck above), it would only lead the soldier back: the next hub is taken.
    let mut nav = plan(&format!(r#"{passage},{{"start":3,"end":1,"filterFlags":1}}"#));
    let graph = nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap();
    let back = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |p, _| wall(p)).unwrap().0;
    assert_eq!(back.0, 2, "the open hub leading back is passed over for the far hub north");
    // The plain start hub is refused only for a wall the soldier is pressed on (within NEAR_WALL in front of him).
    let mut world = TestWorld::new(1).with_wall(0., -5., 0., 15.);
    let hub = Vec3::new(-1., 0., 5.);
    assert!(world.wall_between(Vec3::new(1., 0., 5.), hub, super::graph::NEAR_WALL), "a wall a metre in front");
    assert!(!world.wall_between(Vec3::new(4., 0., 5.), hub, super::graph::NEAR_WALL), "a wall four metres on");
    assert!(world.wall_between(Vec3::new(4., 0., 5.), hub, f64::INFINITY), "anywhere on the way");
}

#[test]
fn a_start_hub_whose_route_runs_back_past_the_soldier_is_passed_over() {
    // The soldier stands by the arc A-B, his plain start B walled. The nearest other hub, C, reaches the goal only
    // through A and B: its route runs back past him (Jabba's flag carrier, sent 8 m behind him and turned round by
    // his next plan). A is passed over as leading back to B; D, with its own way to the goal, is taken.
    let text = r#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":1},{"position":[10,0,0],"radius":1},{"position":[30,0,0],"radius":2},
                {"position":[5,0,-3],"radius":1},{"position":[5,0,8],"radius":1}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1},
                {"start":3,"end":0,"filterFlags":1},{"start":4,"end":2,"filterFlags":1}]}}"#;
    let mut nav = MapNavigation::new_swbf2(&json::parse_bytes(text.as_bytes()).unwrap(), None, None, Default::default()).unwrap();
    let graph = nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap();
    let (bot, goal) = (Vec3::new(6., 0., 0.3), Vec3::new(30., 0., 0.));
    let plain = graph.best_hub_route_2d(bot, goal, 1, false).unwrap();
    assert_eq!((plain.0, plain.3.kind, plain.3.arc), (1, 2, Some(0)), "in the corridor of A-B, starting at B");
    let walled = |p: Vec3| v8math::hypot(p.x - 10., p.z) < 0.5;
    let (ours, detour) = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |p, _| walled(p)).unwrap();
    assert!(detour);
    assert_eq!(ours.0, 4, "C (whose route runs back along A-B) and A are passed over for D");
    // With a wall between the soldier and the arc's nearest point, the arc is reached round the wall, not past him:
    // C, the nearest other hub, is not passed over for running along it.
    let hidden = |p: Vec3| walled(p) || v8math::hypot(p.x - 6., p.z) < 0.5;
    let (ours, detour) = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |p, _| hidden(p)).unwrap();
    assert!(detour);
    assert_eq!(ours.0, 3, "the arc out of sight: C is taken");
}

#[test]
fn a_way_that_clips_a_walls_corner_is_stepped_round_and_the_route_kept() {
    // The way from the soldier to his start hub H1 meets a short wall's end a metre in front of him. The only other
    // hub leads straight back to H1. He steps aside, square to the way, to the nearest point whose way on is clear,
    // and walks on to H1.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":1},{"position":[0,0,20],"radius":1},{"position":[0,0,40],"radius":1}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}]}}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(81).with_wall(2.5, 2.0, 6.0, 2.0);
    let start = Vec3::new(3.0, 0.0, 1.0);
    assert!(world.wall_between(start, Vec3::new(0.0, 0.0, 20.0), super::graph::NEAR_WALL), "the corner is in the way");
    let mut unit = make_soldier(1, start, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(0.0, 0.0, 40.0), GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));
    // The walk heads for the step (1.5 m aside: at 0.75 m the way on grazes the wall's end, with no room for his
    // body): the point it steers by lies on the way from the soldier to it.
    let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    let (dx, dz) = (-3.0 / 19.235, 19.0 / 19.235);
    let step = Vec3::new(3.0 - dz * 1.5, 0.0, 1.0 + dx * 1.5);
    let (ax, az, bx, bz) = (wp.x - start.x, wp.z - start.z, step.x - start.x, step.z - start.z);
    let along = (ax * bx + az * bz) / v8math::hypot(bx, bz);
    assert!((ax * bz - az * bx).abs() < 0.08 && along > 0.0 && along <= 1.51, "toward the step round the corner: {wp:?}, step {step:?}");
    assert!(!world.wall_between(step, Vec3::new(0.0, 0.0, 20.0), 4.0), "the way on from the step is clear");
    let cursor = h.cursor.as_ref().unwrap();
    assert_eq!(cursor.current, Some(1), "the route still starts at H1");
}

#[test]
fn a_short_walk_after_wall_contact_rounds_a_prop_inside_the_hub() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":5},{"position":[0,0,20],"radius":1}],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]}}"#).unwrap();
    for kind in [kind::SOLDIER, kind::DROIDEKA] {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(81).with_wall(-0.45, 0.8, 0.45, 0.8);
        let mut unit = make_soldier(1, Vec3::default(), false);
        unit.kind = kind;
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        let goal = Vec3::new(0.0, 0.0, 2.4);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(0., 0., -1.));
        nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
        assert!(nav.swbf2.as_ref().unwrap().wall_normal(h.control).is_some());
        nav.swbf2_ground_stop(&mut h, &mut unit, &mut world);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
        assert!(wp.x.abs() > 0.1 && wp.z.abs() < 0.1, "step beside the prop: {wp:?}, kind {kind}");
    }
}

/// A soldier at the origin bound north for his first point 20 m on. A wall's end 1 m ahead clips his way; a wall
/// beside him to the east closes every step that side; the wall's end reaches far enough west that each step west
/// nearer than `d` still clips it on the way on, so the first step tried that clears it is `d` to the west.
fn corner_at(d: f64) -> TestWorld {
    TestWorld::new(7).with_wall(-0.95 * d + 0.75, 1.0, 0.3, 1.0).with_wall(0.3, -1.0, 0.3, 1.0)
}

#[test]
fn a_corner_step_never_leaves_a_bridge_at_any_of_its_lengths() {
    // The soldier stands on a bridge whose west edge lies 0.3 m short of the step `d` west of him. The walk's own
    // drop check casts no ray on a walk up to 1.5 m and samples every 1.5 m short of the end, so it passes the step
    // off the bridge at 0.75, 1.5 and 2.25 m: the step's floor is checked under the step itself and at least every
    // body width on the way there. On a wider bridge the same step is taken.
    let (start, first) = (Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 20.0));
    let mut off = Vec::new();
    for d in [0.75, 1.5, 2.25] {
        let mut world = corner_at(d);
        world.walk_drops = true;
        world.deck = Some([-d + 0.3, -5.0, 4.0, 45.0]);
        assert_eq!(world.drop_between(start, Vec3::new(-d, 0.0, 0.0), false), DropCheck::Clear, "the walk's check misses it at {d}");
        if let Some(step) = super::goto::corner_step(&mut world, &mut |_, _| false, start, first, false, false) {
            off.push((d, step.x));
        }
        world.deck = Some([-d - 1.0, -5.0, 4.0, 45.0]);
        let step = super::goto::corner_step(&mut world, &mut |_, _| false, start, first, false, false);
        assert_eq!(step.map(|s| (s.x, s.y, s.z)), Some((-d, 0.0, 0.0)), "the step on a bridge wide enough, at {d} m");
    }
    assert!(off.is_empty(), "steps off the bridge (edge 0.3 m short of the step at d; d, step x): {off:?}");
}

#[test]
fn a_corner_step_whose_way_on_crosses_a_gap_is_passed_over() {
    // The step 1.5 m west lands on the deck, but the way on from it to the first point crosses a gap a metre and a
    // half ahead, which the straight way from the soldier misses: the step 2.25 m west, whose way on passes the gap's
    // end, is taken.
    let (start, first) = (Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 20.0));
    let mut world = corner_at(1.5);
    world.walk_drops = true;
    world.deck = Some([-2.5, -5.0, 4.0, 45.0]);
    world.pits.push([-1.4, 1.5, -0.2, 2.5]);
    let step = super::goto::corner_step(&mut world, &mut |_, _| false, start, first, false, false);
    assert_eq!(step.map(|s| (s.x, s.z)), Some((-2.25, 0.0)));
    // A check that has to wait counts as a drop: no step.
    assert_eq!(super::goto::corner_step(&mut world, &mut |_, _| false, start, first, true, false), None);
}

#[test]
fn a_walled_direct_walk_on_one_arc_is_refused_like_a_walled_start_hub() {
    // Both ends fall back to the same nearest arc, so the plan is a direct walk with no hop: the route-start rule
    // must still refuse a first point behind the wall the soldier is pressed on.
    use super::cursor::Swbf2Cursor;
    let text = r#"{"schema":2,"plan":{
        "hubs":[{"position":[-1,0,0],"radius":0.5},{"position":[-1,0,10],"radius":0.5},
                {"position":[-1,0,40],"radius":0.5},{"position":[8,0,5],"radius":1}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1},
                {"start":3,"end":0,"filterFlags":1}]}}"#;
    let mut nav = MapNavigation::new_swbf2(&json::parse_bytes(text.as_bytes()).unwrap(), None, None, Default::default()).unwrap();
    let graph = nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap();
    let (bot, goal) = (Vec3::new(1., 0., 5.), Vec3::new(-3., 0., 5.));
    let wall = |p: Vec3| segments_intersect_2d(bot.x, bot.z, p.x, p.z, 0., -5., 0., 15.);
    assert!(wall(goal), "the goal lies behind the wall");
    let plain = graph.best_hub_route_2d(bot, goal, 1, false).unwrap();
    assert_eq!(plain.2.hops, 0, "both ends take the passage arc: a direct walk");
    let cursor = Swbf2Cursor::init_graph(graph, None, bot, goal, 1, false, 0., 0, &mut |p, _| wall(p)).unwrap();
    let first = cursor.current.expect("not a direct walk through the wall");
    assert!(!wall(graph.hubs[first].pos()), "the route starts at a hub reached without meeting the wall");
}

#[test]
fn a_detour_hub_that_holds_the_goal_is_walked_to_first() {
    // The open hub taken instead of a walled start hub is also the goal's hub. The plan then has no hop; it must
    // still lead the soldier to that hub first, not straight to the goal back through the wall.
    use super::cursor::Swbf2Cursor;
    let text = r#"{"schema":2,"plan":{
        "hubs":[{"position":[-1,0,0],"radius":0.5},{"position":[-1,0,10],"radius":0.5},{"position":[2,0,20],"radius":4}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}]}}"#;
    let mut nav = MapNavigation::new_swbf2(&json::parse_bytes(text.as_bytes()).unwrap(), None, None, Default::default()).unwrap();
    let graph = nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap();
    let (bot, goal) = (Vec3::new(0.5, 0., 5.), Vec3::new(-1., 0., 20.));
    let wall = |p: Vec3| segments_intersect_2d(bot.x, bot.z, p.x, p.z, 0., -5., 0., 25.);
    assert!(wall(goal) && wall(graph.hubs[1].pos()) && !wall(graph.hubs[2].pos()));
    let (ours, detour) = graph.best_hub_route_2d_unwalled(bot, goal, 1, false, &mut |p, _| wall(p)).unwrap();
    assert!(detour);
    assert_eq!(ours.0, 2, "the open hub holding the goal replaces the walled start hub");
    let cursor = Swbf2Cursor::init_graph(graph, None, bot, goal, 1, false, 0., 0, &mut |p, _| wall(p)).unwrap();
    assert_eq!(cursor.current, Some(2), "the soldier walks to the open hub first, not straight to the goal");
}

#[test]
fn a_nearly_full_node_pool_never_cuts_a_streamed_path_short() {
    // Corner rounding rewrites the streamed tail and can need more path nodes than the pool has left: the rewrite
    // must keep every streamed segment's end (and so the destination), or not happen.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[30,0,0],"radius":2},
                {"position":[30,0,30],"radius":2},{"position":[60,0,30],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1},{"start":2,"end":3,"filterFlags":1}]
    }}"#).unwrap();
    let mut streamed = 0;
    for free in 1..=24u32 {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(71);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        let capacity = nav.common.store.pools.nodes.capacity;
        nav.common.store.pools.nodes.used = capacity - f64::from(free);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60.0, 0.0, 30.0), GotoMode::Route);
        let Some(path) = nav.common.controls[ctrl].executor.as_ref().map(|e| e.path) else { continue };
        let ends = nav.common.store.paths[path].nodes.iter().filter(|n| n.flag & 1 != 0).count();
        let segments = nav.common.controls[ctrl].segments as usize;
        streamed += usize::from(segments >= 2);
        assert_eq!(ends, segments, "{free} nodes free: every streamed segment keeps its end node");
    }
    assert!(streamed > 0, "some pool sizes stream the second leg");
}

#[test]
fn a_blocked_lookahead_final_leg_is_forgotten_and_never_reads_as_arrival() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[30,0,0],"radius":2},{"position":[30,0,30],"radius":2}],
        "arcs":[{"name":"first","start":0,"end":1,"filterFlags":1},{"name":"last","start":1,"end":2,"filterFlags":1}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(73);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let goal = Vec3::new(30.0, 0.0, 30.0);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    let leg = nav.swbf2.as_ref().unwrap().legs[ctrl].expect("active leg");
    assert!(leg.queued_arc.is_some() && leg.queued_final, "the final leg is streamed ahead");
    assert!(nav.block_planning_arcs("last"));
    let leg = nav.swbf2.as_ref().unwrap().legs[ctrl].expect("the leg being walked stays");
    assert!(leg.queued_arc.is_none(), "the blocked lookahead leg is dropped");
    assert!(!leg.queued_final, "and its promise to be the final leg with it");
    let dt = 1.0 / 60.0;
    for _ in 0..(30 * 60) {
        world.time += dt;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, dt);
        if nav.swbf2_ground_arrived(&h) {
            let off = v8math::hypot(unit.position.x - goal.x, unit.position.z - goal.z);
            assert!(off < 2.0, "arrival reported {off} m from the goal at {:?}", unit.position);
            break;
        }
        if h.failed {
            break;
        }
        let _ = nav.swbf2_navigation_input(ctrl, &mut unit, dt, None, true, &mut world);
        let target = nav.common.controls[ctrl].request.steering_target;
        let (dx, dz) = (target.x - unit.position.x, target.z - unit.position.z);
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(6.5 * dt, len);
            unit.position = Vec3::new(unit.position.x + dx / len * step, 0.0, unit.position.z + dz / len * step);
        }
    }
}

#[test]
fn hostile_plan_numbers_and_indices_neither_panic_nor_poison_the_graph() {
    // A mod map is untrusted input: a hub past the float range the graph keeps is refused like a non-finite one,
    // and a corridor lookup with an index the map never had, or of a dangling arc, answers "no corridor".
    let text = r#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":1},{"position":[1e39,0,0],"radius":1},{"position":[10,0,0],"radius":1e39},
                {"position":[20,0,0],"radius":1}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":0,"end":2,"filterFlags":1},{"start":0,"end":9,"filterFlags":1},
                {"start":0,"end":3,"filterFlags":1}]}}"#;
    let nav = MapNavigation::new_swbf2(&json::parse_bytes(text.as_bytes()).unwrap(), None, None, Default::default()).unwrap();
    let graph = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap();
    assert!(!graph.hubs[1].valid, "a coordinate past the float range is no hub");
    assert!(!graph.hubs[2].valid, "nor is a radius past it");
    let p = Vec3::new(1., 0., 1.);
    assert_eq!(graph.corridor_gap_2d(graph.arcs.len() + 3, p), f64::INFINITY);
    assert_eq!(graph.corridor_gap_2d(2, p), f64::INFINITY, "a dangling arc has no corridor");
    let route = graph.best_hub_route_2d(p, Vec3::new(20., 0., 0.), 1, false).expect("the sound hubs still route");
    assert!(route.2.distance.is_finite(), "a sound route has a finite length");
}

#[test]
fn a_point_outside_its_disc_can_enter_a_nearer_directed_route() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":1},{"position":[9,0,0],"radius":1},
                {"position":[9,0,14],"radius":1}],
        "arcs":[{"name":"gallery","start":0,"end":1,"filterFlags":1},
                {"name":"bend","start":1,"end":2,"filterFlags":1,"oneWay":true}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let point = Vec3::new(4.,0.,3.);
    let goal = Vec3::new(9.,0.,14.);
    let clear = |a: Vec3,b: Vec3| (a.z <= 4. && b.z <= 4.) || (a.x == 9. && b.x == 9.);
    let route = nav.route_distance(point,goal,0.5,1,false,clear);
    assert_eq!(route.hops,1);
    assert!((route.distance - (v8math::sqrt(34.) + 14.)).abs() < 1e-9);
    assert!(!nav.route_distance(goal,point,0.5,1,false,clear).reachable);
    assert!(nav.block_planning_arcs("bend"));
    assert!(!nav.route_distance(point,goal,0.5,1,false,clear).reachable);
}

#[test]
fn a_held_corridor_route_streams_ahead_and_resumes_when_released() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[2,3,1],"radius":2},{"position":[13,3,1],"radius":2},
                {"position":[13,3,15],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut helper = Swbf2GroundGoto::new(nav.new_control());
    let mut unit = make_soldier(3, Vec3::new(2., 3., 1.), false);
    let mut world = TestWorld::new(8);
    let exit = Vec3::new(13., 3., 15.);
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, exit, GotoMode::Route);
    assert!(nav.control_following(helper.control));

    nav.swbf2_ground_hold_path(&helper, true);
    let held_wp = nav.controls[helper.control].executor.as_ref().unwrap().waypoint;
    nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1. / 60.);
    nav.swbf2_control_update(helper.control, 1. / 60., &mut unit, &mut world);
    assert_eq!(nav.controls[helper.control].executor.as_ref().unwrap().waypoint, held_wp);
    nav.swbf2_ground_hold_path(&helper, false);
    for target in [held_wp, exit] {
        unit.position = target;
        for _ in 0..8 {
            nav.swbf2_control_update(helper.control, 1. / 60., &mut unit, &mut world);
            nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1. / 60.);
            if nav.swbf2_ground_arrived(&helper) {
                break;
            }
        }
    }
    assert!(nav.swbf2_ground_arrived(&helper));
}

#[test]
fn a_soldier_beside_a_barrier_is_an_uncertain_start() {
    let data = json::parse_bytes(br#"{"schema":2,"barriers":[{"sourceIndex":0,"name":"panel","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,1,0,0,0],"size":[1,3,2],"flags":1}]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let near = Vec3::new(1.2, 0., 0.);
    let free = Vec3::new(4., 0., 0.);
    assert!(nav.common.barriers.point_clear(near, 0., 1).0);
    assert!(!nav.common.barriers.point_clear(near, 0.5, 1).0);
    let ask = |nav: &mut MapNavigation, a, b| nav.route_distance(a, b, 0.5, 1, false, |_, _| true);
    assert_eq!(ask(&mut nav, near, near), RouteQuery::UNKNOWN);
    assert_eq!(ask(&mut nav, near, free), RouteQuery::UNKNOWN);
    assert_eq!(
        ask(&mut nav, free, Vec3::default()),
        RouteQuery::UNREACHABLE
    );
}

#[test]
fn doors_in_one_weight_group_switch_independently_by_name() {
    let mut nav = diamond_plnp_nav();
    let graph = nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap();
    graph.groups[0].arc_indices.push(2);
    graph.groups[0].arc_hashes.push(graph.arcs[2].name_hash);
    assert!(graph.set_arcs_blocked("arc_top_a", true));
    assert!(graph.arcs[0].is_blocked() && !graph.arcs[2].is_blocked());
    assert!(graph.toggle_arcs("arc_bot_a"));
    assert!(graph.set_arcs_blocked("arc_top_a", false));
    assert!(!graph.arcs[0].is_blocked() && graph.arcs[2].is_blocked());
    assert!(graph.toggle_arcs("arc_bot_a"));
    assert!(!graph.arcs[2].is_blocked());
}

#[test]
fn a_jump_can_touch_down_beyond_an_overhang_then_walk_back() {
    struct Ledge;
    impl super::walk::Survey for Ledge {
        fn floors(&mut self, h: &super::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(h.pos());
        }
        fn floor(&mut self, p: Vec3) -> Option<Vec3> {
            Some(p)
        }
        fn open_landing(&mut self, _: Vec3, b: Vec3) -> bool {
            b.x >= 6.
        }
        fn crosses(&mut self, a: Vec3, b: Vec3, m: u8) -> bool {
            if a.y - b.y > 2. {
                m == super::ARC_JUMP && b.x >= 6.
            } else {
                a.y == b.y
            }
        }
    }
    let data=json::parse_bytes(br#"{"schema":2,"plan":{"hubs":[{"position":[0,4,0],"radius":1},{"position":[4,0,0],"radius":1}],"arcs":[{"start":0,"end":1,"jump":true,"oneWay":true,"filterFlags":1}]}}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let state = nav.swbf2.as_mut().unwrap();
    let graph = state.graph.as_ref().unwrap();
    state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Ledge).unwrap();
    let (_, bends, move_type, _, after) = state
        .floors
        .next(
            graph,
            &mut nav.common.barriers,
            0,
            1,
            0.45,
            1,
            false,
            &mut super::walk::SearchBudget::new(),
            &mut |_, _, _| Some(true),
        )
        .unwrap();
    assert_eq!((move_type, after), (super::ARC_JUMP, 1));
    assert!(bends.points()[0].x >= 6.);
    state.floors.changed_bodies(&[[-1., -2., -1., 8., 8., 1.]]);
    assert!(state
        .floors
        .next(
            graph,
            &mut nav.common.barriers,
            0,
            1,
            0.45,
            1,
            false,
            &mut super::walk::SearchBudget::new(),
            &mut |_, _, _| Some(true),
        )
        .is_none());
}

#[test]
fn a_reachable_entrance_can_share_a_disc_with_a_dead_end() {
    struct SplitFloor;
    impl super::walk::Survey for SplitFloor {
        fn floors(&mut self, hub: &super::Swbf2Hub, points: &mut Vec<Vec3>) {
            points.push(hub.pos());
            if hub.index == 0 {
                points.push(Vec3::new(0., 0., 2.));
            }
        }

        fn floor(&mut self, point: Vec3) -> Option<Vec3> {
            Some(point)
        }

        fn crosses(&mut self, a: Vec3, b: Vec3, _: u8) -> bool {
            a.z >= 2. && b.z >= 2.
        }
    }

    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":3},{"position":[16,0,2],"radius":3}],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let state = nav.swbf2.as_mut().unwrap();
    state.floors = super::walk::Floors::build(
        state.graph.as_ref().unwrap(),
        &mut nav.common.barriers,
        &mut SplitFloor,
    )
    .unwrap();
    let result = nav.route_distance(
        Vec3::new(0., 0., 0.5),
        Vec3::new(16., 0., 2.),
        0.45,
        1,
        false,
        |a, b| (a.x - b.x).abs() < 3. || (a.z >= 2. && b.z >= 2.),
    );
    assert!(result.reachable);
}

#[test]
fn spent_route_work_leaves_a_straight_recovery_move() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let destination = Vec3::new(4., 0., 0.);
    let mut unit = make_soldier(1, Vec3::default(), false);
    let mut helper = Swbf2GroundGoto::new(nav.new_control());
    let mut world = TestWorld::new(2);
    world.no_work.push(ProbeKind::Plan);
    nav.swbf2_ground_goto(
        &mut helper,
        &mut unit,
        &mut world,
        destination,
        GotoMode::Straight,
    );
    assert!(!helper.failed);
    assert_eq!(helper.destination.x, destination.x);
}


#[test]
fn live_barrier_lookahead_flags_blocked_leg_and_replans_on_next_tick() {
    let data = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"gate","enabled":false,
             "xfrm":[1,0,0,0,1,0,0,0,-1,3,0,0],"size":[0.5,3,2],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut unit = make_soldier(1, Vec3::default(), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    let mut world = TestWorld::new(2);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(6., 0., 0.), GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));
    // Toggle the barrier on inside the 5 m lookahead window without bumping revision.
    nav.common.barriers.list[0].flags = 1;
    nav.swbf2_control_update(h.control, 1. / 60., &mut unit, &mut world);
    assert!(nav.swbf2.as_ref().unwrap().legs[h.control].unwrap().barrier_blocked);
    world.time += 1. / 60.;
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
    assert!(!h.failed && nav.control_following(h.control));
    let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(
        !nav.common.barriers.segment_blocked(unit.position, wp, 0.45, 1, None),
        "replan must detour around the newly enabled barrier, wp={wp:?}"
    );
}

/// Two hubs in a row and an order along them that has to plan.
fn corridor_order() -> (MapNavigation, NavUnit, Swbf2GroundGoto, TestWorld, Vec3) {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":4},{"position":[22,0,0],"radius":4}],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.swbf2.as_mut().unwrap().clearance.prepare();
    assert!(nav.observe_collision((1, 1), &[]));
    let unit = make_soldier(1, Vec3::new(1., 0., 1.), false);
    let h = Swbf2GroundGoto::new(nav.new_control());
    (nav, unit, h, TestWorld::new(9), Vec3::new(20., 0., -1.))
}

#[test]
fn soldiers_share_the_exit_allowance_until_the_next_tick() {
    let (mut nav, unit, _, _, to) = corridor_order();
    let state = nav.swbf2.as_mut().unwrap();
    state.begin_tick(1);
    assert_eq!(state.exit_work.cap, 1536.);
    // A difficult exit used the rest of this tick's work. A later soldier
    // must not get a fresh allowance by entering the same tick again.
    state.exit_work.count = state.exit_work.cap;
    state.begin_tick(1);
    let barriers = &mut nav.common.barriers;
    assert!(state.barrier_search.begin_local(barriers, unit.position, to, 0.45, 1));
    state.barrier_search.step(barriers, &mut state.exit_work);
    assert!(!state.barrier_search.finished);

    state.begin_tick(2);
    assert_eq!(state.exit_work.count, 0.);
    state.barrier_search.step(barriers, &mut state.exit_work);
    assert!(state.barrier_search.finished && state.barrier_search.success);
}

#[path = "../../../../tests/support/walled_room.rs"]
mod walled_room;
#[path = "streamed_exit_tests.rs"]
mod streamed_exit_tests;

#[test]
fn a_queued_post_walk_needs_both_eligibility_and_exit_work() {
    let parsed = json::parse_bytes(&walled_room::streamed_route()).unwrap();
    for (eligible, spent) in [(false, false), (true, true), (true, false)] {
        let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
        nav.prepare_owned();
        nav.store.reserve_paths(8);
        let mut world = TestWorld::new(7);
        world.enhanced_post_walk = eligible;
        let mut unit = make_soldier(1, Vec3::new(0., 0., -5.), false);
        let mut walk = Swbf2GroundGoto::new(nav.new_control());
        let state = nav.swbf2.as_mut().unwrap();
        state.begin_tick(1);
        if spent {
            state.exit_work.count = state.exit_work.cap;
        }
        let before = state.exit_work.count;
        let goal = Vec3::new(0., 0., 60.);
        nav.swbf2_ground_goto(&mut walk, &mut unit, &mut world, goal, GotoMode::Route);
        let state = nav.swbf2.as_ref().unwrap();
        assert_eq!(state.legs[walk.control].unwrap().queued_arc, Some(1));
        if eligible {
            if spent {
                assert_eq!(state.exit_work.count, before);
                assert_eq!(nav.controls[walk.control].segments, 1);
                assert!(!nav.controls[walk.control].request.valid);
                nav.swbf2.as_mut().unwrap().begin_tick(2);
                nav.swbf2_ground_tick(&mut walk, &mut unit, &mut world, 1. / 60.);
                assert_eq!(nav.swbf2.as_ref().unwrap().route_starts[2], 1);
            } else {
                assert!(state.exit_work.count > before);
            }
            let state = nav.swbf2.as_ref().unwrap();
            assert!(state.barrier_search.finished && state.barrier_search.success);
            // Follow the path actually handed to the soldier, including the
            // join and the final turn outside the room.
            let common = &mut nav.common;
            let exec = common.controls[walk.control].executor.as_ref().unwrap();
            let mut from = exec.prev;
            for node in &common.store.paths[exec.path].nodes[exec.index..] {
                let to = Vec3::new(node.x, node.y, node.z);
                assert!(!common.barriers.segment_blocked(from, to, 0.5, 1, None),
                    "installed segment crosses a wall {from:?} -> {to:?}");
                from = to;
            }
            assert_eq!(from, goal);
            continue;
        }
        assert_eq!(state.exit_work.count, before);
        assert!(!state.barrier_search.finished);
        // The original line stays queued. Live lookahead must stop it and
        // request another route as the soldier approaches the front wall.
        let dt = 1. / 60.;
        for step in 0..=90 {
            unit.position.z = -5. + f64::from(step) * 0.1;
            nav.swbf2_control_update(walk.control, dt, &mut unit, &mut world);
            if nav.swbf2.as_ref().unwrap().legs[walk.control].unwrap().barrier_blocked {
                break;
            }
        }
        assert!(nav.swbf2.as_ref().unwrap().legs[walk.control].unwrap().barrier_blocked);
        nav.swbf2.as_mut().unwrap().begin_tick(2);
        nav.swbf2_ground_tick(&mut walk, &mut unit, &mut world, dt);
        assert_eq!(nav.swbf2.as_ref().unwrap().route_starts[2], 2);
    }
}

/// A soldier walks to the middle of a room whose only door is on the far side of it. Whether he gets
/// there within twenty seconds, and whether he stayed on the floor.
fn walks_into_the_room(world: &mut TestWorld) -> (bool, bool) {
    let mut panels = Vec::new();
    let mut panel = |x: f64, z: f64, hx: f64, hz: f64| {
        panels.push(serde_json::json!({"sourceIndex": panels.len(), "enabled": true, "flags": 1,
            "xfrm": [1,0,0,0,1,0,0,0,-1,x,0,-z], "size": [hx,2,hz]}));
    };
    // Every wall is four panels, so the search has many corners to try.
    for side in [1., -1.] {
        for near in [2., 6.] {
            panel(side * near, 8., 2.1, 0.6);
            panel(side * 8., near, 0.6, 2.1);
            panel(side * 8., -near, 0.6, 2.1);
        }
        panel(side * 3.5, -8., 1.6, 0.6);
        panel(side * 6.5, -8., 1.6, 0.6);
    }
    let data = serde_json::json!({"schema": 2, "plan": {
        "hubs": [{"position":[0,0,60],"radius":3}, {"position":[0,0,36],"radius":3}, {"position":[0,0,0],"radius":16}],
        "arcs": [{"start":0,"end":1,"filterFlags":1}, {"start":1,"end":2,"filterFlags":1}]
    }, "barriers": panels});
    let data = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    nav.swbf2.as_mut().unwrap().carriers.push(crate::store::Ref::new(0, 0));
    let mut unit = make_soldier(1, Vec3::new(0., 0., 60.), false);
    let mut walk = Swbf2GroundGoto::new(nav.new_control());
    let dt = 1. / 60.;
    let mut on_floor = true;
    for tick in 1..1200 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        world.time += dt;
        if walk.cursor.is_none() {
            nav.swbf2_ground_goto(&mut walk, &mut unit, world, Vec3::default(), GotoMode::Route);
        }
        nav.swbf2_ground_tick(&mut walk, &mut unit, world, dt);
        nav.swbf2_navigation_input(walk.control, &mut unit, dt, None, true, world);
        let (p, target) = (unit.position, nav.controls[walk.control].request.steering_target);
        let (dx, dz) = (target.x - p.x, target.z - p.z);
        let scale = 0.1 / v8math::max(0.1, v8math::hypot(dx, dz));
        let next = Vec3::new(p.x + dx * scale, 0., p.z + dz * scale);
        // The panels stand for walls: a body does not enter one.
        if nav.barriers.point_clear(next, 0.3, 1).0 {
            unit.position = next;
        }
        on_floor &= !world.over_pit(p, unit.position);
        if v8math::hypot(unit.position.x, unit.position.z) < 2. {
            return (true, on_floor);
        }
    }
    (false, on_floor)
}

#[test]
fn a_flag_carrier_finds_the_door_on_the_far_side_of_a_room() {
    let mut world = TestWorld::new(7);
    world.deck = Some([-70., -70., 70., 70.]);
    assert!(!walks_into_the_room(&mut world).0, "one leg's allowance finds the door: the room tests nothing");
    world.flag = true;
    assert_eq!(walks_into_the_room(&mut world), (true, true));
}

#[test]
fn a_flag_carrier_does_not_take_a_way_over_a_drop() {
    let mut world = TestWorld::new(7);
    world.deck = Some([-70., -70., 70., 70.]);
    world.flag = true;
    world.pits.push([-30., -30., 30., -8.7]);
    assert_eq!(walks_into_the_room(&mut world), (false, true));
}

/// Four hubs in a row, the last two in a room of barriers. The arc into it crosses the barrier over its gate. `side`
/// leaves out the wall on one side, and `round` adds the way by a fifth hub, from where a jump leads into the room. The
/// authored weights know only the gate.
fn gate(side: bool, round: bool) -> MapNavigation {
    let walls: &[[f64; 4]] = &[[0., 30., 23., 3.], [-20., -15., 3., 48.], [0., -60., 23., 3.], [20., -15., 3., 48.]];
    let walls: Vec<_> = walls[..if side { 3 } else { 4 }].iter().enumerate().map(|(i, [x, z, hx, hz])| serde_json::json!({
        "sourceIndex": i, "name": if i == 0 { "gate" } else { "wall" }, "enabled": true, "flags": 1,
        "xfrm": [1,0,0,0,1,0,0,0,-1,x,0,-z], "size": [hx,2,hz]})).collect();
    let mut arcs = vec![crate::test_json(r#"{"start":0,"end":1,"filterFlags":1}"#), crate::test_json(r#"{"start":2,"end":0,"filterFlags":1}"#),
        crate::test_json(r#"{"start":1,"end":3,"filterFlags":1}"#)];
    if round {
        arcs.push(crate::test_json(r#"{"start":0,"end":4,"filterFlags":1}"#));
        arcs.push(crate::test_json(r#"{"start":4,"end":1,"filterFlags":1,"jump":true}"#));
    }
    let hub = |x: i32, z: i32, slots: [u8; 3], weights: [u8; 5]| serde_json::json!({"position":[x,0,z],"radius":3,
        "slots":[slots[0],slots[1],slots[2],255,255,255,255,255], "weightCounts":[1,0,0,0,0], "weights":weights});
    let ahead = pack_byte(0, 10);
    let data = serde_json::json!({"schema": 2, "plan": {
        "hubs": [hub(0, 60, [0, 1, 3], [0, ahead, 0, ahead, 0]), hub(0, 0, [0, 2, 4], [0; 5]),
            hub(0, 90, [1, 255, 255], [ahead, ahead, 0, ahead, 0]), hub(0, -30, [2, 255, 255], [0; 5]),
            hub(-40, 60, [3, 4, 255], [0; 5])],
        "arcs": arcs
    }, "barriers": walls});
    let data = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    nav
}

/// Whether a soldier walks from the first hub to the last of [`gate`], and whether he crossed the barrier of its gate.
fn walks_into_the_gated_room(world: &mut TestWorld, mut nav: MapNavigation, flags: bool) -> (bool, bool) {
    nav.swbf2.as_mut().unwrap().flag_battle = flags;
    let mut unit = make_soldier(1, Vec3::new(1., 0., 89.), false);
    let mut walk = Swbf2GroundGoto::new(nav.new_control());
    let dt = 1. / 60.;
    let mut crossed = false;
    nav.swbf2_ground_goto(&mut walk, &mut unit, world, Vec3::new(0., 0., -30.), GotoMode::Route);
    for tick in 1..3600 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        world.time += dt;
        nav.swbf2_ground_tick(&mut walk, &mut unit, world, dt);
        nav.swbf2_navigation_input(walk.control, &mut unit, dt, None, true, world);
        let (p, target) = (unit.position, nav.controls[walk.control].request.steering_target);
        let (dx, dz) = (target.x - p.x, target.z - p.z);
        let scale = 0.1 / v8math::max(0.1, v8math::hypot(dx, dz));
        unit.position = Vec3::new(p.x + dx * scale, 0., p.z + dz * scale);
        crossed |= v8math::abs(unit.position.x) < 17. && v8math::abs(unit.position.z - 30.) < 3.;
        if walk.failed || nav.swbf2_ground_arrived(&walk) {
            break;
        }
    }
    (nav.swbf2_ground_arrived(&walk) && v8math::hypot(unit.position.x, unit.position.z + 30.) < 2., crossed)
}

#[test]
fn a_soldier_takes_the_other_way_when_barriers_shut_an_open_arc() {
    let mut world = TestWorld::new(7);
    assert_eq!(walks_into_the_gated_room(&mut world, gate(false, true), true), (false, false), "Classic: turned back, as in the original game");
    world.shut_arcs = true;
    assert_eq!(walks_into_the_gated_room(&mut world, gate(false, true), true), (true, false));
    assert_eq!(walks_into_the_gated_room(&mut world, gate(false, true), false), (false, false), "no flags in the battle");
    assert_eq!(walks_into_the_gated_room(&mut world, gate(false, false), true), (false, false), "no other way: the barrier still holds");
}

#[test]
fn an_approach_to_a_jump_cannot_close_the_jump_to_other_walkers() {
    let mut nav = gate(false, true);
    let state = nav.swbf2.as_mut().unwrap();
    let graph = state.graph.as_ref().unwrap();
    // The nearest arc outside the graph is the jump over the gate. Walking to
    // its end has no jump flag, even though crossing the arc itself does.
    let arc = graph.nearest_arc_2d(Vec3::new(-20., 0., 30.), 1, false).unwrap();
    assert_eq!(arc, 4);
    assert!(graph.arcs[arc].jump());
    assert!(!state.shuts_arc(&mut nav.common.barriers, arc, 1));
    assert!(state.graph.as_ref().unwrap().arc_traversable(arc, 4, 1, false));
}

#[test]
fn a_shut_choice_marks_the_whole_weighted_cycle_and_its_approach() {
    let mut nav = gate(false, true);
    let state = nav.swbf2.as_mut().unwrap();
    let graph = state.graph.as_mut().unwrap();
    let cell = |from: usize, to: usize| from * super::graph::TABLE_COUNT * 5 + to;
    // 4 -> 0 -> 2 -> 0, with a second choice from 0 across the gate.
    let ahead = pack_byte(0, 10);
    graph.words[cell(4, 3)] = u32::from(ahead);
    graph.words[cell(0, 3)] = u32::from_le_bytes([pack_byte(1, 10), ahead, 0, 0]);
    graph.words[cell(1, 3)] = u32::from(pack_byte(1, 10));
    assert!(state.shuts_arc(&mut nav.common.barriers, 0, 1));
    let graph = state.graph.as_ref().unwrap();
    assert_eq!([0, 1, 2, 3, 4].map(|from| graph.past_shut[cell(from, 3)]), [true, false, true, false, true]);
    assert!(!graph.past_shut[cell(2, 0)], "the route stops before the gate");
}

#[test]
fn only_a_shut_arc_with_another_way_leaves_the_routes() {
    let shuts = |nav: &mut MapNavigation| nav.swbf2.as_mut().unwrap().shuts_arc(&mut nav.common.barriers, 0, 1);
    // The arc a walker takes next from a hub toward the last one, by the authored weights where they still count.
    let next = |nav: &mut MapNavigation, from: usize| nav.swbf2.as_mut().unwrap().graph.as_mut().unwrap()
        .next_arc(None, None, from, 3, 1, false, false, &mut ClassicRandom::new(7.0));
    assert!(!shuts(&mut gate(true, true)), "a search finds the way in at the side");
    let mut nav = gate(false, false);
    assert!(!shuts(&mut nav), "no other way");
    assert_eq!(next(&mut nav, 0), Some(0));
    let mut nav = gate(false, true);
    assert_eq!([2, 0].map(|hub| next(&mut nav, hub)), [Some(1), Some(0)]);
    assert!(shuts(&mut nav));
    assert!(!shuts(&mut nav), "asked once");
    assert_eq!([2, 0, 4].map(|hub| next(&mut nav, hub)), [Some(1), Some(3), Some(4)]);
    let graph = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap();
    assert!(graph.arc_traversable(1, 2, 1, false) && !graph.arc_traversable(0, 0, 1, false));
    // A mission can switch the barrier off, and on again.
    assert!(nav.set_barriers_enabled("gate", false));
    assert_eq!(next(&mut nav, 0), Some(0));
    assert!(!shuts(&mut nav));
    assert!(nav.set_barriers_enabled("gate", true));
    assert!(shuts(&mut nav));
}

#[test]
fn corridor_order_plans_immediately_without_waiting_on_collision_budget() {
    let (mut nav, mut unit, mut h, mut world, to) = corridor_order();
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    world.no_work.push(ProbeKind::Plan);
    world.no_work.push(ProbeKind::Leg);
    world.no_work.push(ProbeKind::Step);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, to, GotoMode::Route);
    assert!(!h.failed && h.cursor.is_some() && nav.control_following(h.control));
    assert!(!nav.swbf2_ground_waiting(&h));
    assert!(nav.swbf2_ground_place(0, &h).is_none());
}

#[test]
fn local_segment_fails_when_a_barrier_leaves_no_room_to_step() {
    let data = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"pillar","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,1,2,0,0],"size":[0.5,3,2],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(7);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    // Standing right beside the inflated barrier (x = 1.0 is the boundary for r = 0.5):
    // a straight step into the barrier has no walkable progress and must fail so
    // recovery retries immediately instead of installing a zero-length leg.
    let mut blocked = make_soldier(1, Vec3::new(0.85, 0., 0.), false);
    nav.swbf2_ground_goto(
        &mut h,
        &mut blocked,
        &mut world,
        Vec3::new(10., 0., 0.),
        GotoMode::Straight,
    );
    assert!(h.failed && !nav.control_following(h.control));
    assert!(nav.swbf2.as_ref().unwrap().legs[h.control].is_none());
    // Standing 0.9 m clear of the inflated face still allows a short step up to
    // the barrier margin rather than collapsing to zero length.
    let mut gap = make_soldier(1, Vec3::new(0.1, 0., 0.), false);
    nav.swbf2_ground_goto(
        &mut h,
        &mut gap,
        &mut world,
        Vec3::new(10., 0., 0.),
        GotoMode::Straight,
    );
    assert!(!h.failed && nav.control_following(h.control));
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert!(leg.end.x > 0.6 && leg.end.x < 1.0);
}

#[test]
fn floors_certify_a_ramp_near_one_end_of_a_long_arc() {
    struct EndRamp;
    impl super::walk::Survey for EndRamp {
        fn floors(&mut self, hub: &super::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(hub.pos());
        }

        fn floor(&mut self, p: Vec3) -> Option<Vec3> {
            // A narrow ramp sits around x = 10 (fraction 0.125 of an 80 m arc),
            // offset laterally at z = 5, joining the upper floor (y = 4) and
            // lower deck (y = 0).
            if (p.x - 10.).abs() <= 1.5 && (p.z - 5.).abs() <= 1.5 && p.y >= 1.5 {
                Some(Vec3::new(p.x, 2., p.z))
            } else {
                None
            }
        }

        fn crosses(&mut self, a: Vec3, b: Vec3, _: u8) -> bool {
            let on_ramp = |p: Vec3| (p.x - 10.).abs() <= 1.5 && (p.z - 5.).abs() <= 1.5;
            (on_ramp(a) || on_ramp(b)) && (a.y - b.y).abs() <= 2.5
        }
    }

    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,4,0],"radius":4},{"position":[80,0,0],"radius":4}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let state = nav.swbf2.as_mut().unwrap();
    state.floors = super::walk::Floors::build(
        state.graph.as_ref().unwrap(),
        &mut nav.common.barriers,
        &mut EndRamp,
    )
    .unwrap();
    let upper = Vec3::new(0., 4., 0.);
    let lower = Vec3::new(80., 0., 0.);
    assert!(nav.route_distance(upper, lower, 0.45, 1, false, |_, _| true).reachable);
    assert!(nav.route_distance(lower, upper, 0.45, 1, false, |_, _| true).reachable);
}

#[test]
fn doorway_walks_straight_through_when_barrier_disabled_and_detours_when_enabled() {
    let data = json::parse_bytes(
        br#"{"schema":2,
            "barriers":[{"sourceIndex":0,"name":"gate","enabled":false,
                         "xfrm":[1,0,0,0,1,0,0,0,1,10,0,0],"size":[0.5,3,2],"flags":1}],
            "plan":{
                "hubs":[{"position":[0,0,0],"radius":3},{"position":[20,0,0],"radius":3}],
                "arcs":[{"start":0,"end":1,"filterFlags":1}]
            }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    let (from, to) = (Vec3::new(0., 0., 0.), Vec3::new(20., 0., 0.));
    let mut world = TestWorld::new(5).with_wall(10., -4., 10., 4.);
    let mut unit = make_soldier(1, from, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());

    // Proximity door with disabled barrier: bot walks straight toward the
    // doorway (entering its trigger sphere) without stopping or waiting short.
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, to, GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));
    assert_eq!(nav.swbf2.as_ref().unwrap().legs[h.control].unwrap().end, to);

    // Collision flag changes (door opening/closing) never halt the active walk.
    assert!(!nav.observe_collision((1, 1), &[1]));
    assert!(!nav.observe_collision((1, 1), &[0]));
    nav.swbf2_control_update(h.control, 1. / 60., &mut unit, &mut world);
    assert!(nav.controls[h.control].request.valid);

    // Enabling the doorway barrier revokes the straight leg and routes around it.
    assert!(nav.set_barriers_enabled("gate", true));
    assert!(!nav.controls[h.control].request.valid);
    let mut detoured = make_soldier(2, from, false);
    let mut hd = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut hd, &mut detoured, &mut world, to, GotoMode::Route);
    assert!(!hd.failed && nav.control_following(hd.control));
    let exec = nav.controls[hd.control].executor.as_ref().unwrap();
    let nodes = &nav.common.store.paths[exec.path].nodes;
    assert!(
        nodes.iter().any(|n| v8math::abs(n.z) > 1.5),
        "enabled doorway barrier must route around the barrier corners: {nodes:?}"
    );
}

#[test]
fn point_attachments_skip_isolated_nodes_join_ramp_bends_and_clear_wide_obstacles() {
    // Hub 0 is a wide upper room with a wide central barrier (half-width 9.5 m);
    // Hub 1 sits on a balcony (y = 4) directly above an isolated overhang floor
    // (y = 0.5) with no edges; a single-bend ramp connects Hub 1 (4, 4, 0) via
    // bend (14, 1.5, 5) down to Hub 2 (84, 0, 0) on the lower deck.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[-2,4,0],"radius":14},
                {"position":[4,4,0],"radius":3},
                {"position":[84,0,0],"radius":35}
            ],
            "arcs":[
                {"start":0,"end":1,"filterFlags":1},
                {"start":1,"end":2,"filterFlags":1}
            ]
        },"barriers":[
            {"sourceIndex":0,"enabled":true,"name":"ring","xfrm":[1,0,0, 0,1,0, 0,0,1, -10,4,0],"size":[1.0,2.0,7.0],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();

    struct OverhangRampSurvey;
    impl super::walk::Survey for OverhangRampSurvey {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            match hub.index {
                0 => out.push(Vec3::new(-2., 4., 0.)),
                1 => {
                    // Upper balcony floor (connected) + isolated floor underneath (no edges).
                    out.push(Vec3::new(4., 4., 0.));
                    out.push(Vec3::new(4., 0.5, 0.));
                }
                2 => out.push(Vec3::new(84., 0., 0.)),
                _ => {}
            }
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            // Expose the ramp bottom near (14, 1.5, 5) for Hub 1 -> Hub 2.
            if (near.x - 14.).abs() < 4. && (near.z - 5.).abs() < 3. && near.y < 3.5 {
                Some(Vec3::new(14., 1.5, 5.))
            } else {
                None
            }
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            let isolated = |p: Vec3| {
                (p.x - 4.).abs() < 0.2 && (p.y - 0.5).abs() < 0.2 && (p.z - 0.).abs() < 0.2
            };
            if isolated(from) || isolated(to) {
                return false;
            }
            // Straight balcony-to-deck drop without the ramp bend is blocked.
            if ((from.y - 4.).abs() < 0.2 && (to.y - 0.).abs() < 0.2)
                || ((from.y - 0.).abs() < 0.2 && (to.y - 4.).abs() < 0.2)
            {
                return false;
            }
            true
        }
    }

    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors =
            super::walk::Floors::build(graph, &mut nav.common.barriers, &mut OverhangRampSurvey)
                .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }

    // Start at (-18, 4, 0), separated from Hub 0 (-2, 4, 0) by the 19 m-wide barrier
    // (requires the +-11.5 m wide room bend). Target sits on the lower deck at (22, 0, 12),
    // which is 63 m from Hub 2 (outside node_reach = 47 m), within node_reach of the isolated
    // overhang node (4, 0.5, 0), and within CORRIDOR_REACH of the ramp bend (14, 1.5, 5).
    let from = Vec3::new(-18., 4., 0.);
    let to = Vec3::new(22., 0., 12.);
    // The 2005 query answers from the planning graph's route table: no physical check of any floor, so the
    // isolated overhang node (or any other) is never probed. Count every probe rather than only the isolated
    // node's, so the assertion holds the planner to that.
    let mut probes = 0;
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let q = nav.try_distance_with_clearance(from, to, 0.45, 1, false, true, |a, b, _| {
        probes += 1;
        let direct_drop = ((a.y - 4.).abs() < 0.2 && (b.y - 0.).abs() < 0.2)
            || ((a.y - 0.).abs() < 0.2 && (b.y - 4.).abs() < 0.2);
        Some(!direct_drop)
    });
    assert_eq!(probes, 0, "the route table answers with zero physical checks");
    assert!(
        q.reachable,
        "route must detour around the wide room barrier, skip the isolated overhang floor, and join the ramp bend: {q:?}"
    );
}

#[test]
fn point_attachments_skip_isolated_start_nodes_and_snap_bent_ramp_exits() {
    // Hub 0 (0, 4, 0) has a real upper floor plus 4 isolated ceiling/overhang nodes
    // that are closer to a soldier at (20, 4, 0) than Hub 0's connected floor is.
    // Hub 0 connects via a downward bent ramp (bend at (20, 1.5, 6)) to Hub 1 (80, 0, 0).
    // A target on the lower deck at (50, 0, 6) is beyond node_reach (27 m) from both hubs
    // and sits next to the lower half (bend -> Hub 1) where the linear chord floats at y = 0.75.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[0,4,0],"radius":3},
                {"position":[80,0,0],"radius":3}
            ],
            "arcs":[
                {"start":0,"end":1,"filterFlags":1}
            ]
        },"barriers":[]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();

    struct IsolatedAndBentSurvey;
    impl super::walk::Survey for IsolatedAndBentSurvey {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            match hub.index {
                0 => {
                    out.push(Vec3::new(0., 4., 0.));
                    // Four closer disconnected ceiling/lip floor samples at the same hub.
                    out.push(Vec3::new(14., 4.1, 0.));
                    out.push(Vec3::new(15., 4.2, 0.));
                    out.push(Vec3::new(16., 4.3, 0.));
                    out.push(Vec3::new(17., 4.4, 0.));
                }
                1 => out.push(Vec3::new(80., 0., 0.)),
                _ => {}
            }
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            ((near.x - 20.).abs() < 1.5 && (near.z - 6.).abs() < 2.5)
                .then_some(Vec3::new(20., 1.5, 6.))
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            let isolated = |p: Vec3| p.x >= 13.5 && p.x <= 17.5 && p.y >= 4.05;
            if isolated(from) || isolated(to) {
                return false;
            }
            !((from.y - to.y).abs() > 2.6 && from.z.abs() < 1.0 && to.z.abs() < 1.0)
        }
    }

    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(
            graph,
            &mut nav.common.barriers,
            &mut IsolatedAndBentSurvey,
        )
        .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }

    struct DeckSnapWorld {
        base: TestWorld,
        probed_isolated: bool,
    }
    impl GotoWorld for DeckSnapWorld {
        fn time(&self) -> f64 { self.base.time() }
        fn random_a(&mut self) -> &mut dyn crate::ai::random::Random { self.base.random_a() }
        fn random_b(&mut self) -> &mut dyn crate::ai::random::Random { self.base.random_b() }
        fn resolve(&mut self, r: UnitRef) -> Option<Resolved> { self.base.resolve(r) }
        fn leader(&mut self, r: UnitRef) -> Option<NavUnit> { self.base.leader(r) }
        fn remembered(&mut self, target: u64) -> Option<Vec3> { self.base.remembered(target) }
        fn clear_above(&mut self, from: Vec3, unit: &NavUnit) -> bool { self.base.clear_above(from, unit) }
        fn follow_far(&mut self) -> f64 { self.base.follow_far() }
    }
    impl Swbf2GotoWorld for DeckSnapWorld {
        fn as_goto_world_mut(&mut self) -> &mut dyn GotoWorld { self }
        fn foot(&mut self, p: Vec3) -> Option<Vec3> {
            // The flat deck under the lower half of the bent ramp sits at y = 0.
            if p.x > 25. && p.y >= -0.5 && p.y <= 1.25 {
                Some(Vec3::new(p.x, 0., p.z))
            } else {
                Some(p)
            }
        }
        fn line_of_walk(&mut self, a: Vec3, b: Vec3, _unit: &NavUnit) -> bool {
            let isolated = |p: Vec3| p.x >= 13.5 && p.x <= 17.5 && p.y >= 4.05;
            if isolated(a) || isolated(b) {
                self.probed_isolated = true;
                return false;
            }
            // Reject any floating deck waypoint whose y was not snapped to y = 0.
            if (a.x > 25. && a.y.abs() > 0.25) || (b.x > 25. && b.y.abs() > 0.25) {
                return false;
            }
            // Block any direct balcony-to-deck drop that skips the intermediate ramp bend.
            (a.y - b.y).abs() <= 2.6
        }
    }

    let mut world = DeckSnapWorld {
        base: TestWorld::new(3),
        probed_isolated: false,
    };
    let mut unit = make_soldier(1, Vec3::new(19., 4., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let target = Vec3::new(50., 0., 6.);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, target, GotoMode::Route);
    assert!(
        !world.probed_isolated,
        "isolated start nodes outside target component must be skipped"
    );
    assert!(
        !h.failed && nav.control_following(h.control),
        "route must attach and follow the graph to the lower deck target"
    );
}

#[test]
fn long_rising_corridor_detours_around_a_parked_obstacle_near_start() {
    // A 42 m rising corridor from (0, 0, 0) to (42, 3, 0) has a parked craft
    // blocking the straight line 6 m ahead of start (spanning z in [-3.5, 3.5]).
    // Near-start bypass candidates must clear the obstacle within the first few probes
    // rather than burning the leg budget on small crease shifts.
    let from = Vec3::new(0., 0., 0.);
    let to = Vec3::new(42., 3., 0.);
    let blocked = |a: Vec3, b: Vec3| {
        // Segment crosses x = 6 with |z| <= 3.5.
        let min_x = v8math::min(a.x, b.x);
        let max_x = v8math::max(a.x, b.x);
        if min_x <= 6. && max_x >= 6. && (b.x - a.x).abs() > 1e-6 {
            let t = (6. - a.x) / (b.x - a.x);
            let z = a.z + t * (b.z - a.z);
            z.abs() <= 3.5
        } else {
            false
        }
    };
    let found = super::walk::handoff_bends(from, to)
        .take(16)
        .position(|mid| !blocked(from, mid) && !blocked(mid, to));
    assert!(
        found.is_some(),
        "long rising corridor must bypass a near-start obstacle within 16 probes"
    );
}

#[test]
fn local_segment_exits_overlapping_barriers_onto_walkable_floor() {
    // Three overlapping barriers cover the soldier at (0, 0, 0) so every single-barrier
    // ejection candidate of barrier 0 lies inside another barrier (barriers.correct fails),
    // while clear walkable ground begins beyond x = 3.0.
    let data = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"b0","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,0,0,0],"size":[1.0,3,1.0],"flags":1},
            {"sourceIndex":1,"name":"b1","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,0.5,0,0],"size":[2.0,3,3.0],"flags":1},
            {"sourceIndex":2,"name":"b2","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,-1.5,0,0],"size":[1.5,3,3.0],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut probe = Vec3::new(0., 0., 0.);
    assert!(
        !nav.common.barriers.correct(&mut probe, 0.5, 1),
        "test setup must have barriers.correct fail inside overlapping barriers"
    );

    let mut world = TestWorld::new(9);
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(6., 0., 0.), GotoMode::Straight);
    assert!(
        !h.failed && nav.control_following(h.control),
        "soldier inside overlapping barriers must walk out onto clear floor"
    );
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert!(
        nav.common.barriers.point_clear(leg.end, 0.5, 1).0 && leg.end.x >= 3.0,
        "exit leg must land clear of all overlapping barriers: {:?}",
        leg.end
    );
}

#[test]
fn local_segment_jets_when_stranded_by_barriers_under_open_sky() {
    // Four surrounding barriers seal a jet-capable soldier at (0, 8, 0) under open sky:
    // repeated Straight failures keep stranded_for advancing, and after 3 s the next
    // failed Straight triggers a jet recovery instead of starving random_behave forever.
    let data = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"n","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,0,0,1.0],"size":[3.0,3,0.4],"flags":1},
            {"sourceIndex":1,"name":"s","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,0,0,-1.0],"size":[3.0,3,0.4],"flags":1},
            {"sourceIndex":2,"name":"e","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,1.0,0,0],"size":[0.4,3,3.0],"flags":1},
            {"sourceIndex":3,"name":"w","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,-1.0,0,0],"size":[0.4,3,3.0],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(11);
    let mut jet_unit = make_soldier(2, Vec3::new(0., 8.0, 0.), true);
    let mut h2 = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h2, &mut jet_unit, &mut world, Vec3::new(5., 8.0, 0.), GotoMode::Straight);
    assert!(h2.failed && !nav.controls[h2.control].jet.pending);
    for _ in 0..186 {
        nav.swbf2_control_update(h2.control, 1. / 60., &mut jet_unit, &mut world);
    }
    nav.swbf2_ground_goto(&mut h2, &mut jet_unit, &mut world, Vec3::new(-5., 8.0, 0.), GotoMode::Straight);
    assert!(h2.failed && nav.swbf2.as_ref().unwrap().legs[h2.control].is_none());
    assert!(
        nav.controls[h2.control].jet.pending,
        "stranded jet-capable unit must request a jet recovery when Straight fails repeatedly"
    );
    assert_eq!(nav.controls[h2.control].stranded_for, 0.0);
}

#[test]
fn point_attachments_route_a_soldier_between_chairs_and_pillar_and_along_multi_bend_passages() {
    // Part A: An invented command room with a central pillar and flanking console
    // barriers surrounding a soldier at (0, 0, -5.5), while the room's hub N0 sits
    // on the far side at (0, 0, 7.5). Every straight line and single perpendicular
    // offset clips either the pillar or a flanking barrier; only a 2-corner detour
    // around the barriers reaches N0.
    // Part B: A multi-bend indoor doorway passage connects Hub 0 (0, 0, 7.5) to
    // Hub 1 (40, 0, 7.5) through an offset zig-zag vestibule; a soldier standing
    // beside an interior segment of that passage (screened from both hubs by walls)
    // must match may_connect and attach onto that interior segment.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[0,0,7.5],"radius":12},
                {"position":[40,0,7.5],"radius":6}
            ],
            "arcs":[
                {"start":0,"end":1,"filterFlags":1}
            ]
        },"barriers":[
            {"sourceIndex":0,"name":"pillar","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,0,0,0],"size":[1.6,3,1.6],"flags":1},
            {"sourceIndex":1,"name":"chair_nw","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,-5.0,0,-1.5],"size":[1.5,3,1.5],"flags":1},
            {"sourceIndex":2,"name":"chair_ne","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,5.0,0,-1.5],"size":[1.5,3,1.5],"flags":1},
            {"sourceIndex":3,"name":"chair_sw","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,-5.0,0,3.5],"size":[1.5,3,1.5],"flags":1},
            {"sourceIndex":4,"name":"chair_se","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,5.0,0,3.5],"size":[1.5,3,1.5],"flags":1},
            {"sourceIndex":5,"name":"wing_l","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,-9.5,0,1.0],"size":[2.5,3,6.0],"flags":1},
            {"sourceIndex":6,"name":"wing_r","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,9.5,0,1.0],"size":[2.5,3,6.0],"flags":1},
            {"sourceIndex":7,"name":"door_wall_a","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,16,0,5.5],"size":[1.0,3,6.5],"flags":1},
            {"sourceIndex":8,"name":"door_wall_b","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,28,0,13.5],"size":[1.0,3,6.5],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();

    struct RoomAndPassageSurvey;
    impl super::walk::Survey for RoomAndPassageSurvey {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            match hub.index {
                0 => out.push(Vec3::new(0., 0., 7.5)),
                1 => out.push(Vec3::new(40., 0., 7.5)),
                _ => {}
            }
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(Vec3::new(near.x, 0., near.z))
        }
        fn crosses(&mut self, _from: Vec3, _to: Vec3, _flags: u8) -> bool {
            true
        }
        fn doorway(&self, _from: Vec3, _to: Vec3) -> Option<Vec3> {
            Some(Vec3::new(22., 0., 16.))
        }
    }

    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors =
            super::walk::Floors::build(graph, &mut nav.common.barriers, &mut RoomAndPassageSurvey)
                .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }

    let walk = |_a: Vec3, _b: Vec3, _: u8| Some(true);
    let goal = Vec3::new(40., 0., 7.5);
    nav.swbf2.as_mut().unwrap().begin_tick(1);

    // Part A: soldier wedged behind the pillar and chair ring attaches via 2-corner barrier detour.
    let behind_pillar = Vec3::new(0., 0., -5.5);
    let r_pillar = nav.try_distance_with_clearance(behind_pillar, goal, 0.45, 1, false, true, walk);
    assert!(
        r_pillar.reachable,
        "soldier wedged between chairs and central pillar must attach and route out: {r_pillar:?}"
    );

    // Part B: soldier standing in the vestibule beside the interior passage segment
    // (screened from Hub 0 by door_wall_a and from Hub 1 by door_wall_b).
    let in_vestibule = Vec3::new(22., 0., 15.5);
    let r_vestibule =
        nav.try_distance_with_clearance(in_vestibule, goal, 0.45, 1, false, true, walk);
    assert!(
        r_vestibule.reachable,
        "soldier beside an interior multi-bend passage segment must attach and route out: {r_vestibule:?}"
    );
}

#[test]
fn local_segment_never_crosses_solid_barrier_body_from_inside_a_margin() {
    // Case A: soldier stands in barrier A's margin only (outside body r = 0,
    // inside inflated r = 0.5) and receives a Straight order through A's body.
    // The installed correction leg must never cross A's solid body.
    let data_a = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"wall_a","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,0,0,0],"size":[1.0,3,2.0],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav_a = MapNavigation::new_swbf2(&data_a, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(13);
    let mut unit = make_soldier(1, Vec3::new(-1.25, 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav_a.new_control());
    nav_a.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(4., 0., 0.), GotoMode::Straight);
    assert!(
        !h.failed && nav_a.control_following(h.control),
        "margin-trapped soldier should still eject outward onto clear floor"
    );
    let leg_a = nav_a.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert!(
        leg_a.end.x < -1.0,
        "correction leg from margin must eject away from barrier body, not cross it: {:?}",
        leg_a.end
    );

    // Case B: soldier starts inside barrier A's body and receives a Straight
    // order straight across a distinct solid barrier B's body.
    let data_b = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"box_a","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,0,0,0],"size":[0.8,3,0.8],"flags":1},
            {"sourceIndex":1,"name":"wall_b","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,2.5,0,0],"size":[1.0,3,3.0],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav_b = MapNavigation::new_swbf2(&data_b, None, None, Default::default()).unwrap();
    let mut unit_b = make_soldier(2, Vec3::new(0., 0., 0.), false);
    let mut h_b = Swbf2GroundGoto::new(nav_b.new_control());
    nav_b.swbf2_ground_goto(
        &mut h_b,
        &mut unit_b,
        &mut world,
        Vec3::new(6., 0., 0.),
        GotoMode::Straight,
    );
    if let Some(leg_b) = nav_b.swbf2.as_ref().unwrap().legs[h_b.control] {
        assert!(
            leg_b.end.x < 1.5,
            "correction leg must never cross another solid barrier's body: {:?}",
            leg_b.end
        );
    }
}

#[test]
fn local_segment_uses_checked_barrier_ejection_when_requested_ray_stays_blocked() {
    // Long north-south wall barrier (body x in [-1, 1], z in [-20, 20]; inflated
    // x in [-1.5, 1.5] for r = 0.5). A soldier in its east margin at (1.25, 0, 0)
    // ordered Straight north to (1.25, 0, 6) stays inside the margin along the
    // entire requested ray, so only the checked barrier-ejection branch can step
    // east onto clear floor.
    let data = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"long_wall","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,0,0,0],"size":[1.0,3,20.0],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(17);
    let mut unit = make_soldier(1, Vec3::new(1.25, 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(
        &mut h,
        &mut unit,
        &mut world,
        Vec3::new(1.25, 0., 6.),
        GotoMode::Straight,
    );
    assert!(
        !h.failed && nav.control_following(h.control),
        "checked barrier ejection must rescue a soldier whose requested ray stays in the margin"
    );
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert!(
        nav.common.barriers.point_clear(leg.end, 0.5, 1).0
            && leg.end.x >= 1.5
            && leg.end.z.abs() < 0.05,
        "ejection leg must step directly out to clear east floor: {:?}",
        leg.end
    );
}

#[test]
fn route_order_from_inside_barrier_steps_out_instead_of_freezing() {
    // A soldier standing inside a barrier (such as a hero who landed on a
    // barrier-covered roof or wedged into an L-corner margin) receiving a
    // Route order cannot attach directly to the planning graph. Instead of
    // freezing in place with no leg, continue_walk must hand off to
    // local_segment so the soldier steps onto clear floor first.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[0,0,8],"radius":12},
                {"position":[30,0,8],"radius":12}
            ],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        },"barriers":[
            {"sourceIndex":0,"name":"wall_e","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,1.0,0,-2.0],"size":[0.3,3,4.0],"flags":1},
            {"sourceIndex":1,"name":"wall_n","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,-2.0,0,1.0],"size":[3.0,3,0.2],"flags":1}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    struct FlatSurvey;
    impl super::walk::Survey for FlatSurvey {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(hub.x, hub.y, hub.z));
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(Vec3::new(near.x, 0., near.z))
        }
        fn crosses(&mut self, _from: Vec3, _to: Vec3, _flags: u8) -> bool {
            true
        }
    }
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors =
            super::walk::Floors::build(graph, &mut nav.common.barriers, &mut FlatSurvey).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }

    let mut world = TestWorld::new(29);
    let mut unit = make_soldier(1, Vec3::new(0.45, 0., 0.45), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(
        &mut h,
        &mut unit,
        &mut world,
        Vec3::new(30., 0., 8.),
        GotoMode::Route,
    );
    assert!(
        nav.control_following(h.control) && nav.swbf2.as_ref().unwrap().legs[h.control].is_some(),
        "Route order from inside a barrier margin must install a checked exit leg instead of freezing"
    );
    let first = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(
        nav.common.barriers.point_clear(first, 0.5, 1).0
            && !nav
                .common
                .barriers
                .segment_crosses_solid_body_outside_start(Vec3::new(0.45, 0., 0.45), first, 1),
        "installed exit waypoint must land clear without crossing any solid barrier body: {:?}",
        first
    );
}

#[test]
fn an_airborne_bot_keeps_its_leg_and_steers_to_come_down_on_its_waypoint() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut unit = make_soldier(1, Vec3::default(), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    let mut world = TestWorld::new(3);
    world.flat = true;
    let waypoint = Vec3::new(0., 0., 3.);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, waypoint, GotoMode::Straight);
    assert!(!h.failed);
    let ground = nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
    assert!(ground.forward > 0.9);
    let planned = nav.controls[h.control].request.waypoint;
    assert_eq!((planned.x, planned.z), (waypoint.x, waypoint.z));

    // Leaving the ground at 9 m/s toward a waypoint 3 m ahead, 11 m/s upward:
    // it would come down about 10 m past it. The stick brakes from the start.
    unit.soldier.as_mut().unwrap().air = Air::Jump;
    unit.position.y = 0.2;
    unit.velocity = Vec3::new(0., 11., 9.);
    let intent = nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
    assert!(intent.forward < -0.9, "brakes for the landing: {}", intent.forward);

    // An order given in the air changes nothing until the soldier lands.
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10., 0., 0.), GotoMode::Straight);
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
    let kept = nav.controls[h.control].request;
    assert!(kept.valid && (kept.waypoint.x, kept.waypoint.z) == (waypoint.x, waypoint.z));
    assert!(!h.failed && !nav.swbf2_ground_arrived(&h));

    // Slow and short of it, the stick pushes on toward the waypoint.
    unit.velocity = Vec3::new(0., 2., 0.5);
    let intent = nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
    assert!(intent.forward > 0.9, "carries on to the landing: {}", intent.forward);

    // On landing the order given in the air is planned from where it stands.
    unit.soldier.as_mut().unwrap().air = Air::None;
    unit.position = Vec3::new(0., 0., 2.);
    unit.velocity = Vec3::default();
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
    assert!(!h.failed && h.destination.x > 5., "the new order runs: {:?}", h.destination);
}

#[test]
fn a_2005_jet_request_jumps_along_its_vector_lights_in_the_jump_and_ends_on_request() {
    use super::super::analogs::Intent;
    use super::goto::apply_jet_and_posture_swbf2;
    let mut unit = make_soldier(7, Vec3::new(0., 0., 0.), true);
    let set_air = |unit: &mut NavUnit, air: Air| unit.soldier.as_mut().unwrap().air = air;
    let vector = Vec3::new(0.5, 0.5, 0.25);
    // The take-off press carries the vector.
    let mut intent = Intent::default();
    let (pending, jetting, end) = apply_jet_and_posture_swbf2(&unit, &mut intent, true, false, vector, 0., false);
    assert!(intent.jump && !pending && jetting && !end);
    assert_eq!(intent.jet_direction, Some(Some(vector)));
    // A zero request clears a vector left from an earlier jet.
    let mut intent = Intent::default();
    apply_jet_and_posture_swbf2(&unit, &mut intent, true, false, Vec3::default(), 0., false);
    assert_eq!(intent.jet_direction, Some(None));
    // In the jump: the second press, with the vector.
    set_air(&mut unit, Air::Jump);
    let mut intent = Intent::default();
    let (_, jetting, _) = apply_jet_and_posture_swbf2(&unit, &mut intent, false, true, vector, 0., false);
    assert!(intent.jump && jetting);
    assert_eq!(intent.jet_direction, Some(Some(vector)));
    // In the jet: no press, until an end request, which presses once and is consumed.
    set_air(&mut unit, Air::Jet);
    let mut intent = Intent::default();
    let (_, jetting, _) = apply_jet_and_posture_swbf2(&unit, &mut intent, false, true, vector, 0., false);
    assert!(!intent.jump && jetting);
    let mut intent = Intent::default();
    let (_, jetting, end) = apply_jet_and_posture_swbf2(&unit, &mut intent, false, true, vector, 0., true);
    assert!(intent.jump && jetting && !end);
    // Out of the jet the sequence is over; an end request while the body is in its jump
    // presses nothing of its own (the jump's press lights the jet, as the game's does).
    set_air(&mut unit, Air::Other);
    let (_, jetting, _) = apply_jet_and_posture_swbf2(&unit, &mut Intent::default(), false, true, vector, 0., false);
    assert!(!jetting);
    set_air(&mut unit, Air::Jump);
    let mut intent = Intent::default();
    let (_, _, end) = apply_jet_and_posture_swbf2(&unit, &mut intent, false, true, vector, 0., true);
    assert!(intent.jump && !end);
    // With no sequence running the request waits.
    set_air(&mut unit, Air::None);
    let (_, jetting, end) = apply_jet_and_posture_swbf2(&unit, &mut Intent::default(), false, false, vector, 0., true);
    assert!(!jetting && end);
}

#[test]
fn a_2005_droideka_never_emits_crouch_from_posture_control() {
    use super::super::analogs::Intent;
    use super::goto::apply_jet_and_posture_swbf2;
    let mut unit = make_soldier(9, Vec3::new(0., 0., 0.), true);
    unit.kind = crate::ai::nav::units::kind::DROIDEKA;
    // Rolled (reported as Crouch) with standing stance: must not press crouch.
    unit.soldier.as_mut().unwrap().posture = crate::ai::nav::units::Posture::Crouch;
    let mut intent = Intent::default();
    apply_jet_and_posture_swbf2(&unit, &mut intent, false, false, Vec3::default(), 0., false);
    assert!(!intent.crouch && !intent.prone);
    // Deployed (Stand) with crouching combat stance: must not press crouch.
    unit.soldier.as_mut().unwrap().posture = crate::ai::nav::units::Posture::Stand;
    let mut intent = Intent::default();
    apply_jet_and_posture_swbf2(&unit, &mut intent, false, false, Vec3::default(), 1., false);
    assert!(!intent.crouch && !intent.prone);
}

#[test]
fn a_body_jetting_at_a_target_steers_its_stick_at_the_target_and_only_in_the_jet() {
    use super::goto::jet_stick;
    let mut unit = make_soldier(8, Vec3::new(0., 5., 0.), true);
    assert_eq!(jet_stick(&unit, Vec3::new(0., 0., 10.)), None, "on foot the order's own steering stands");
    unit.soldier.as_mut().unwrap().air = Air::Jet;
    let (forward, right) = jet_stick(&unit, Vec3::new(0., 0., 10.)).unwrap();
    assert!((forward - 1.).abs() < 1e-9 && right.abs() < 1e-9, "ahead: full forward");
    let (forward, right) = jet_stick(&unit, Vec3::new(-10., 0., 0.)).unwrap();
    assert!(forward.abs() < 1e-9 && (right - 1.).abs() < 1e-9, "to the right of a body facing +z: full right");
    let (forward, _) = jet_stick(&unit, Vec3::new(0., 0., -10.)).unwrap();
    assert!((forward + 1.).abs() < 1e-9, "behind: full back");
}

#[test]
fn a_2005_melee_leap_is_one_jump_along_its_vector_and_never_a_jet() {
    use super::super::analogs::Intent;
    use super::goto::leap_swbf2;
    let mut unit = make_soldier(9, Vec3::new(0., 0., 0.), true);
    let vector = Vec3::new(0.6, 0.7, 0.3);
    let mut intent = Intent::default();
    assert!(leap_swbf2(&unit, &mut intent, vector));
    assert!(intent.jump);
    assert_eq!(intent.jet_direction, Some(Some(vector)));
    // In the air the leap is spent with no press (no second press: no jet, no double jump).
    unit.soldier.as_mut().unwrap().air = Air::Jump;
    let mut intent = Intent::default();
    assert!(leap_swbf2(&unit, &mut intent, vector));
    assert!(!intent.jump && intent.jet_direction.is_none());
}

#[test]
fn a_start_on_a_corridor_goes_on_to_its_far_node_instead_of_walking_back() {
    // A straight corridor A (0) -> B (20) -> C (40). The soldier stands 6 m past A on the way
    // to B, inside A's hub, so A attaches directly; the route to C must not walk back to A.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[0,0,0],"radius":8},
                {"position":[20,0,0],"radius":3},
                {"position":[40,0,0],"radius":3}
            ],
            "arcs":[
                {"start":0,"end":1,"filterFlags":1},
                {"start":1,"end":2,"filterFlags":1}
            ]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    struct Line;
    impl super::walk::Survey for Line {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(20. * hub.index as f64, 0., 0.));
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(Vec3::new(near.x, 0., near.z))
        }
        fn crosses(&mut self, _from: Vec3, _to: Vec3, _flags: u8) -> bool {
            true
        }
    }
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Line).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let from = Vec3::new(6., 0., 0.3);
    let to = Vec3::new(40.5, 0., 0.2);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    // The straight line from the soldier to the goal is closed, so the trip uses the graph.
    let q = nav.try_distance_with_clearance(from, to, 0.45, 1, false, true, |a, b, _| {
        Some(!(super::super::math::d2(a, from) < 0.01 && super::super::math::d2(b, to) < 0.01))
    });
    assert!(q.reachable, "{q:?}");
    assert!(q.distance < 40., "the trip goes on toward B (about 34.5 m), not back to A (about 46.5 m): {q:?}");
}

/// The game's planner routes along every arc of its graph. An arc that the
/// floor survey cannot walk stays a route, and the soldier walks it.
#[test]
fn an_arc_the_survey_cannot_walk_still_carries_the_route_as_the_games_planner_does() {
    let payload = r#"{
        "schema": 2,
        "map": "invented_gap",
        "plan": {
            "branchCount": 5,
            "hubs": [
                {"name":"west","position":[0,0,0],"radius":4,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"middle","position":[20,0,0],"radius":4,"slots":[0,1,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"east","position":[40,0,0],"radius":4,"slots":[1,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
            ],
            "arcs": [
                {"name":"west_middle","start":0,"end":1,"filterFlags":1,"typeFlags":0},
                {"name":"middle_east","start":1,"end":2,"filterFlags":1,"typeFlags":0}
            ]
        }
    }"#;
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, PlannerOptions::default()).unwrap();
    // The survey finds no walk across x = 30 (its test fails there); the
    // floor is flat everywhere.
    struct Gap;
    impl super::walk::Survey for Gap {
        fn floors(&mut self, h: &super::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(h.x, 0., h.z));
        }
        fn floor(&mut self, p: Vec3) -> Option<Vec3> { Some(Vec3::new(p.x, 0., p.z)) }
        fn crosses(&mut self, a: Vec3, b: Vec3, _: u8) -> bool {
            !(a.x.min(b.x) <= 30. && a.x.max(b.x) >= 30.)
        }
    }
    let state = nav.swbf2.as_mut().unwrap();
    state.floors = super::walk::Floors::build(state.graph.as_ref().unwrap(), &mut nav.common.barriers, &mut Gap).unwrap();
    let graph = state.graph.as_ref().unwrap();
    let (west, east) = (Vec3::new(0., 0., 0.), Vec3::new(40., 0., 0.));
    assert!(state.floors.may_connect(graph, west, east, 0., 1), "the arc joins the two ends");

    // The world's own walk test fails across x = 30 too; the body walks there.
    let ctrl = nav.new_control();
    let mut helper = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(12).with_wall(30.0, -5.0, 30.0, 5.0);
    let mut unit = make_soldier(1, west, false);
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, east, GotoMode::Route);
    nav.service(1.0);
    for _ in 0..600 {
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut helper, &mut unit, &mut world, 1.0 / 60.0);
        nav.service(1.0);
        nav.swbf2_navigation_input(ctrl, &mut unit, 1.0 / 60.0, None, true, &mut world);
        let req = nav.controls[ctrl].request;
        let dx = req.steering_target.x - unit.position.x;
        let dz = req.steering_target.z - unit.position.z;
        let len = v8math::hypot(dx, dz);
        if req.valid && len > 1e-4 {
            let step = v8math::min(6.0f64 / 60.0, len);
            unit.position.x += dx / len * step;
            unit.position.z += dz / len * step;
        }
    }
    assert!(unit.position.x > 35., "the soldier walks the arc to the east hub: {:?}", unit.position);
}

/// An objective walk's route (the soldier's own post area), as the planner asks it.
fn objective_trip(nav: &mut MapNavigation, start: Vec3, goal: Vec3, objective: bool) -> Option<f64> {
    struct Level;
    impl super::walk::PointProbe for Level {
        fn foot(&mut self, p: Vec3) -> Option<Vec3> {
            Some(p)
        }
        fn walk(&mut self, a: Vec3, b: Vec3, _m: u8) -> Option<bool> {
            Some((a.y - b.y).abs() < 0.5)
        }
    }
    let mut budget = super::walk::SearchBudget::new();
    budget.objective = objective;
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let state = nav.swbf2.as_mut().unwrap();
    state
        .point_trip(&mut nav.common.barriers, start, goal, 0.45, 1, false, true, &mut budget, &mut None, 0., &mut Level)
        .map(|t| t.result.distance)
}

#[test]
fn an_objective_on_a_storey_the_start_cannot_reach_is_reached_on_another_storey_of_its_hub() {
    // Hubs A (0, 0, 0), B (25, 0, 0) and C (50, 0, 0). A and B join on the ground both ways. C has only
    // a deck 4 m up, joined to B's deck by an arc one-way from C to B and to A by an arc one-way from
    // C to A. B's deck is thus entered only from C, which nothing from A enters: a soldier on A's
    // ground cannot reach B's deck, though our floor groups join everything. His post stands on B's
    // deck. The game's hub is one place: it routes him to B and walks him from there.
    struct Decks;
    impl super::walk::Survey for Decks {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            let x = 25. * hub.index as f64;
            if hub.index < 2 {
                out.push(Vec3::new(x, 0., 0.));
            }
            if hub.index > 0 {
                out.push(Vec3::new(x, 4., 0.));
            }
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(near)
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            (from.y - to.y).abs() < 0.5
        }
    }
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":4},{"position":[25,0,0],"radius":4},{"position":[50,0,0],"radius":4}],
            "arcs":[{"start":0,"end":1,"filterFlags":1},
                    {"start":2,"end":1,"filterFlags":1,"typeFlags":1},
                    {"start":2,"end":0,"filterFlags":1,"typeFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Decks).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let start = Vec3::new(0.5, 0., 0.);
    let deck = Vec3::new(25.5, 4., 0.5);
    assert_eq!(objective_trip(&mut nav, start, deck, false), None, "any other walk is refused as before");
    let distance = objective_trip(&mut nav, start, deck, true).expect("the post on B's deck is reached by way of B's ground");
    assert!(distance < 31., "by way of B: {distance}");
}

#[test]
fn an_objective_goal_whose_every_line_crosses_a_barrier_attaches_as_the_game_does() {
    // Hub A at (0, 0, 0), hub B at (30, 0, 0), radius 5 each. The soldier stands by A; the goal
    // (a post's capture area) stands inside B's disc in a small room of four thin barriers, so the
    // line from it to every node crosses a barrier and no checked goal attaches. The game attaches
    // a goal by geometry alone (B's disc), as it does a start: the route goes through B.
    struct Ground;
    impl super::walk::Survey for Ground {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(30. * hub.index as f64, 0., 0.));
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(Vec3::new(near.x, 0., near.z))
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            (from.y - to.y).abs() < 0.5
        }
    }
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":5},{"position":[30,0,0],"radius":5}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        },"barriers":[
            {"sourceIndex":0,"name":"a","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,32,0,-1.25],"size":[1.6,3,0.1],"flags":1},
            {"sourceIndex":1,"name":"b","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,32,0,-3.75],"size":[1.6,3,0.1],"flags":1},
            {"sourceIndex":2,"name":"c","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,30.5,0,-2.5],"size":[0.1,3,1.35],"flags":1},
            {"sourceIndex":3,"name":"d","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,33.5,0,-2.5],"size":[0.1,3,1.35],"flags":1}]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Ground).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let start = Vec3::new(0.5, 0., 0.);
    let goal = Vec3::new(32., 0., 2.5);
    assert!(nav.common.barriers.point_clear(goal, 0.45, 1).0, "the goal is clear of barriers");
    assert!(
        nav.common.barriers.segment_blocked(goal, Vec3::default(), 0.45, 1, None)
            && nav.common.barriers.segment_blocked(goal, Vec3::new(30., 0., 0.), 0.45, 1, None),
        "the room's walls stand between the goal and both nodes"
    );
    assert_eq!(objective_trip(&mut nav, start, goal, false), None, "any other walk is refused as before");
    let distance = objective_trip(&mut nav, start, goal, true).expect("the game's goal attaches by B's disc");
    let want = 29.5 + (2.0f64 * 2.0 + 2.5 * 2.5).sqrt();
    assert!((distance - want).abs() < 0.05, "through B: {distance} vs {want}");
}

#[test]
fn an_objective_over_an_island_storey_of_a_hub_is_reached_from_the_storey_the_route_reaches() {
    // Hub A at (0, 0, 0) and hub B at (30, 0, 0), radius 6. B has two storeys: the ground, joined to
    // A, and a deck 4 m up that no walk joins to anything. A post's area stands on the deck. The
    // game's hub is one place, not storeys: it routes to B and walks from there.
    struct Decks;
    impl super::walk::Survey for Decks {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(30. * hub.index as f64, 0., 0.));
            if hub.index == 1 {
                out.push(Vec3::new(30., 4., 0.));
            }
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(Vec3::new(near.x, if near.y > 3. && near.x > 26. { 4. } else { 0. }, near.z))
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            (from.y - to.y).abs() < 0.5
        }
    }
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":6},{"position":[30,0,0],"radius":6}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Decks).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let start = Vec3::new(0.5, 0., 0.);
    // The area's centre, 2.5 m up: nearer the deck than the ground.
    let goal = Vec3::new(31., 2.5, 1.);
    let distance = objective_trip(&mut nav, start, goal, true).expect("the deck goal is routed to through B's ground storey");
    assert!(distance < 36., "by way of B: {distance}");
    // A centre just under the deck, nearer no floor but the island's.
    let high = Vec3::new(31., 3.9, 1.);
    let distance = objective_trip(&mut nav, start, high, true).expect("so is a goal whose only nearby floor is the island");
    assert!(distance < 36., "by way of B: {distance}");
}

/// The game attaches a start outside every hub's disc and every arc's
/// corridor to the nearest arc that is not one-way, however far.
#[test]
fn a_start_far_from_every_hub_attaches_to_the_nearest_arc_as_the_game_does() {
    struct Ground;
    impl super::walk::Survey for Ground {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            out.push(Vec3::new(20. * hub.index as f64, 0., 0.));
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(Vec3::new(near.x, 0., near.z))
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            (from.y - to.y).abs() < 0.5
        }
    }
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":4},{"position":[20,0,0],"radius":3}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Ground).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    // 70 m south of hub A: far outside every disc and corridor.
    let start = Vec3::new(0., 0., 70.);
    let goal = Vec3::new(20.2, 0., 0.);
    let walk = |a: Vec3, b: Vec3, _m: u8| Some((a.y - b.y).abs() < 0.5);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let q = nav.try_distance_with_clearance(start, goal, 0.45, 1, false, true, walk);
    assert!(q.reachable, "the start attaches to the arc A-B: {q:?}");
    assert!(q.distance < 75., "it heads for the nearer way to the goal, B (about 73 m): {q:?}");
}

#[test]
fn barrier_crossed_planning_arc_routes_and_detours_live_around_barrier() {
    let data = json::parse_bytes(
        br#"{"schema":2,
            "barriers":[{"sourceIndex":0,"name":"pillar","enabled":true,
                         "xfrm":[1,0,0,0,1,0,0,0,1,10,0,0],"size":[1.0,3.0,1.5],"flags":1}],
            "plan":{
                "hubs":[{"position":[0,0,0],"radius":3},{"position":[20,0,0],"radius":3}],
                "arcs":[{"start":0,"end":1,"filterFlags":1}]
            }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(
            graph,
            &mut nav.common.barriers,
            &mut super::walk::Authored,
        )
        .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let from = Vec3::new(0., 0., 0.);
    let to = Vec3::new(20., 0., 0.);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    assert!(
        nav.route_distance(from, to, 0.45, 1, false, |_, _| true).reachable,
        "planning table must route across a barrier-crossed arc"
    );

    let mut world = TestWorld::new(7);
    let mut unit = make_soldier(1, from, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, to, GotoMode::Route);
    assert!(
        !h.failed && nav.control_following(h.control),
        "live walk must detour around barrier on planning arc instead of refusing: {h:?}"
    );
    let exec = nav.controls[h.control].executor.as_ref().unwrap();
    let nodes = &nav.common.store.paths[exec.path].nodes;
    assert!(
        nodes.iter().any(|n| v8math::abs(n.z) > 1.5),
        "live path must detour around the barrier corner: {nodes:?}"
    );
    let mut prev = from;
    for n in nodes {
        let p = Vec3::new(n.x, n.y, n.z);
        assert!(
            super::walk::clear(&mut nav.common.barriers, prev, p, 0.45, 1),
            "detour segment {prev:?} -> {p:?} must stay barrier-clear"
        );
        prev = p;
    }
}

#[test]
fn hub_waypoint_inside_barrier_ejects_onto_clear_floor_live() {
    let data = json::parse_bytes(
        br#"{"schema":2,
            "barriers":[{"sourceIndex":0,"name":"center_box","enabled":true,
                         "xfrm":[1,0,0,0,1,0,0,0,1,15,0,0],"size":[1.5,3.0,1.5],"flags":1}],
            "plan":{
                "hubs":[
                    {"position":[0,0,0],"radius":3},
                    {"position":[15,0,0],"radius":4},
                    {"position":[30,0,0],"radius":3}
                ],
                "arcs":[
                    {"start":0,"end":1,"filterFlags":1},
                    {"start":1,"end":2,"filterFlags":1}
                ]
            }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(
            graph,
            &mut nav.common.barriers,
            &mut super::walk::Authored,
        )
        .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let from = Vec3::new(0., 0., 0.);
    let to = Vec3::new(30., 0., 0.);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    assert!(
        nav.route_distance(from, to, 0.45, 1, false, |_, _| true).reachable,
        "route through a hub whose center lies in a barrier must stay plannable"
    );

    let mut world = TestWorld::new(8);
    let mut unit = make_soldier(1, from, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, to, GotoMode::Route);
    assert!(
        !h.failed && nav.control_following(h.control),
        "live walk through barrier-covered hub must eject waypoint onto clear floor: {h:?}"
    );
    let exec = nav.controls[h.control].executor.as_ref().unwrap();
    let nodes = &nav.common.store.paths[exec.path].nodes;
    let mut prev = from;
    for n in nodes {
        let p = Vec3::new(n.x, n.y, n.z);
        assert!(
            nav.common.barriers.point_clear(p, 0.45, 1).0
                && super::walk::clear(&mut nav.common.barriers, prev, p, 0.45, 1),
            "ejected detour segment {prev:?} -> {p:?} must be barrier-clear"
        );
        prev = p;
    }
}

#[test]
fn stalled_in_pass_radius_never_launches_jump_leg_early() {
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[0,0,0],"radius":3},
                {"position":[15,0,0],"radius":3},
                {"position":[25,0,0],"radius":3}
            ],
            "arcs":[
                {"start":0,"end":1,"filterFlags":1},
                {"start":1,"end":2,"filterFlags":1,"typeFlags":3,"oneWay":true,"jump":true}
            ]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(
            graph,
            &mut nav.common.barriers,
            &mut super::walk::Authored,
        )
        .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let mut world = TestWorld::new(12);
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(25., 0., 0.), GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));

    // Stall 0.6 m behind the jump launch hub for 0.6 s (36 ticks).
    unit.position = Vec3::new(14.4, 0., 0.);
    unit.velocity = Vec3::default();
    for tick in 2..38u32 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
    }
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert_eq!(
        leg.movement, 0,
        "stalling inside pass_radius must never advance early onto an airborne jump leg: {leg:?}"
    );
    assert!(
        !nav.swbf2.as_ref().unwrap().jump_pending[h.control],
        "jump must not fire from behind the certified launch hub"
    );
}

#[test]
fn overlapping_multi_barrier_cluster_ejects_hub_waypoint_from_authored_bounds() {
    // Two overlapping barriers spanning x = [10, 20], z = [-3, 3] wholly cover
    // Hub 1 (r = 2.0) and its single-barrier face ejections; cluster ejection
    // must still find a clear outer face or corner without guessed radii.
    let data = json::parse_bytes(
        br#"{"schema":2,
            "barriers":[
                {"sourceIndex":0,"name":"left_box","enabled":true,
                 "xfrm":[1,0,0,0,1,0,0,0,1,13.0,0,0],"size":[3.0,3.0,3.0],"flags":1},
                {"sourceIndex":1,"name":"right_box","enabled":true,
                 "xfrm":[1,0,0,0,1,0,0,0,1,17.0,0,0],"size":[3.0,3.0,3.0],"flags":1}
            ],
            "plan":{
                "hubs":[
                    {"position":[0,0,0],"radius":3},
                    {"position":[15,0,0],"radius":2.0},
                    {"position":[35,0,0],"radius":3}
                ],
                "arcs":[
                    {"start":0,"end":1,"filterFlags":1},
                    {"start":1,"end":2,"filterFlags":1}
                ]
            }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(
            graph,
            &mut nav.common.barriers,
            &mut super::walk::Authored,
        )
        .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let mut world = TestWorld::new(13);
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(35., 0., 0.), GotoMode::Route);
    assert!(
        !h.failed && nav.control_following(h.control),
        "live walk must eject past an overlapping multi-barrier cluster: {h:?}"
    );
    let exec = nav.controls[h.control].executor.as_ref().unwrap();
    let nodes = &nav.common.store.paths[exec.path].nodes;
    let mut prev = Vec3::new(0., 0., 0.);
    for n in nodes {
        let p = Vec3::new(n.x, n.y, n.z);
        assert!(
            nav.common.barriers.point_clear(p, 0.45, 1).0
                && super::walk::clear(&mut nav.common.barriers, prev, p, 0.45, 1),
            "cluster-ejected detour segment {prev:?} -> {p:?} must be barrier-clear"
        );
        prev = p;
    }
}

#[test]
fn ground_tick_stall_timers_use_elapsed_world_time_under_ai_cadence() {
    // Regular bots invoke swbf2_ground_tick on the AI scheduler cadence (e.g.
    // every 0.5 s) while passing the 1/60 s physics step as dt. Measuring real
    // elapsed world.time() keeps both pass_radius recovery (0.5 s) and the 5 s
    // stationary timeout running in battle seconds rather than 30x slower.
    let data = json::parse_bytes(
        br#"{"schema":2,
            "barriers":[{"sourceIndex":0,"name":"pillar","enabled":false,
                         "xfrm":[1,0,0,0,1,0,0,0,1,22,0,0],"size":[1.0,3.0,1.5],"flags":1}],
            "plan":{
                "hubs":[
                    {"position":[0,0,0],"radius":3},
                    {"position":[15,0,0],"radius":3},
                    {"position":[30,0,0],"radius":3}
                ],
                "arcs":[
                    {"start":0,"end":1,"filterFlags":1},
                    {"start":1,"end":2,"filterFlags":1}
                ]
            }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(
            graph,
            &mut nav.common.barriers,
            &mut super::walk::Authored,
        )
        .unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    assert!(nav.set_barriers_enabled("pillar", true));

    let mut world = TestWorld::new(14);
    world.time = 10.0;
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(30., 0., 0.), GotoMode::Route);
    assert!(!h.failed);

    // Part A: entering the intermediate waypoint's arrival circle advances to the
    // final leg immediately with no hold stall.
    let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    unit.position = Vec3::new(wp.x - 0.5, 0., wp.z);
    unit.velocity = Vec3::default();
    world.time += 0.5;
    nav.swbf2.as_mut().unwrap().begin_tick(30);
    nav.swbf2_control_update(h.control, 1. / 60., &mut unit, &mut world);
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
    let next_wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(next_wp.x > wp.x + 0.1, "entering intermediate waypoint must advance immediately: {wp:?} -> {next_wp:?}");

    // Part B: stalled far from waypoint at 0.5 s cadence with dt = 1/60 must fail
    // within 5.5 s (11 think ticks), not 150 s (300 think ticks).
    let mut failed = false;
    for step in 4..=16u32 {
        world.time += 0.5;
        nav.swbf2.as_mut().unwrap().begin_tick(step * 30);
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
        if h.failed {
            failed = true;
            break;
        }
    }
    assert!(failed, "stationary timeout must fire in ~5 s at 0.5 s AI cadence: {h:?}");
}

#[test]
fn an_arc_the_survey_cannot_walk_is_walked_to_a_point_drawn_inside_the_next_hub_disc() {
    // Hubs A (0, 0, 0) and B (20, 0, 0, radius 4); the survey finds no walk between them, so the arc's
    // leg is untested. The game walks every arc to a point drawn inside the next hub's disc (drawn again
    // while it lies inside a barrier), not to one fixed point, so a soldier the line stops tries another.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[
                {"position":[0,0,0],"radius":3},
                {"position":[30,0,0],"radius":4},
                {"position":[60,0,0],"radius":3}
            ],
            "arcs":[
                {"start":0,"end":1,"filterFlags":1},
                {"start":1,"end":2,"filterFlags":1}
            ]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    let mut world = TestWorld::new(31);
    world.flat = true;
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60., 0., 0.), GotoMode::Route);
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].expect("the arc's leg is under way");
    assert!(!leg.local, "the leg is the authored arc: {leg:?}");
    let off = v8math::hypot(leg.end.x - 30., leg.end.z);
    assert!(off <= 4. + 1e-9, "inside B's disc: {leg:?}");
    assert!(off > 1e-6, "a drawn point, not B's exact centre: {leg:?}");
}

#[test]
fn a_soldier_sliding_without_getting_nearer_the_node_he_heads_for_is_stuck_after_five_seconds() {
    // The route runs A (0, 0, 0) -> B (20, 0, 30) -> C (40, 0, 0). A soldier sliding along a wall at
    // 0.7 m/s leaves 2 m behind him every few seconds, yet gets no nearer B, the node he heads for:
    // the game's follower (which measures to that node, not to his goal) calls him stuck after five
    // seconds.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":3},{"position":[20,0,30],"radius":3},{"position":[40,0,0],"radius":3}],
            "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut super::walk::Authored).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let mut world = TestWorld::new(15);
    world.time = 30.0;
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(40., 0., 0.), GotoMode::Route);
    assert!(!h.failed);
    let mut failed_at = None;
    for step in 1..=40u32 {
        world.time += 0.25;
        // Straight away from B, along the line from B through (10, 0, 0): the ways round the
        // follower plans from where he stands bring him no nearer either.
        let away = 0.175 * f64::from(step);
        unit.position = Vec3::new(10. - 0.316_227_766 * away, 0., -0.948_683_298 * away);
        nav.swbf2.as_mut().unwrap().begin_tick(step * 15);
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
        if h.failed {
            failed_at = Some(step);
            break;
        }
    }
    let step = failed_at.expect("sliding without getting nearer the node ends the walk");
    assert!((20..=23).contains(&step), "after about five seconds: step {step}");
    assert_eq!(nav.control_status(h.control, Some(&unit)), 1.0, "and reports stuck at once, for the recovery");
}

#[test]
fn a_soldier_stepping_to_and_fro_on_one_spot_is_stuck_after_three_seconds() {
    // The game's path follower calls a soldier stuck after three seconds within two metres of one
    // spot. One that turns and steps back and forth (1.2 m each way) without getting anywhere is
    // stuck as surely as one that stands.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":3},{"position":[40,0,0],"radius":3}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut super::walk::Authored).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let mut world = TestWorld::new(14);
    world.time = 20.0;
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(40., 0., 0.), GotoMode::Route);
    assert!(!h.failed);
    let mut failed_at = None;
    for step in 1..=16u32 {
        world.time += 0.25;
        unit.position = Vec3::new(if step % 2 == 0 { 9.0 } else { 10.2 }, 0., 0.);
        nav.swbf2.as_mut().unwrap().begin_tick(step * 15);
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1. / 60.);
        if h.failed {
            failed_at = Some(step);
            break;
        }
    }
    let step = failed_at.expect("stepping to and fro on one spot ends the walk");
    assert!((12..=14).contains(&step), "after about three seconds: step {step}");
    assert_eq!(nav.control_status(h.control, Some(&unit)), 1.0, "and reports stuck at once, for the recovery");
}

#[test]
fn a_plain_walk_found_only_one_way_keeps_its_way_back_as_the_games_two_way_arc() {
    // Hubs A and B each have a ground level and a deck 5 m up. On the ground the survey walks from A
    // (0.7 m higher, a step down) to B but not back up; the decks join both ways. The arc is not
    // one-way, so the game routes both ways along it: a soldier on B's ground reaches A's ground.
    struct Step;
    impl super::walk::Survey for Step {
        fn floors(&mut self, hub: &super::graph::Swbf2Hub, out: &mut Vec<Vec3>) {
            let x = 25. * hub.index as f64;
            out.push(Vec3::new(x, if hub.index == 0 { 0.7 } else { 0. }, 0.));
            out.push(Vec3::new(x, 5., 0.));
        }
        fn floor(&mut self, near: Vec3) -> Option<Vec3> {
            Some(near)
        }
        fn crosses(&mut self, from: Vec3, to: Vec3, _flags: u8) -> bool {
            let deck = from.y > 4. && to.y > 4.;
            let ground_down = from.y < 2. && to.y < 2. && to.y <= from.y;
            deck || ground_down
        }
    }
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":4},{"position":[25,0,0],"radius":4}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        }}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut Step).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    // Lines are checked as the survey walks: never a step up.
    let walk = |a: Vec3, b: Vec3, _m: u8| Some(b.y <= a.y + 0.45);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let down = nav.try_distance_with_clearance(Vec3::new(0.5, 0.7, 0.), Vec3::new(24.5, 0., 0.), 0.45, 1, false, true, walk);
    assert!(down.reachable, "down the step: {down:?}");
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    let back = nav.try_distance_with_clearance(Vec3::new(24.5, 0., 0.), Vec3::new(0.5, 0.7, 0.), 0.45, 1, false, true, walk);
    assert!(back.reachable && back.distance < 30., "and back up it along the arc: {back:?}");
}

#[test]
fn an_objective_walk_starting_inside_a_barrier_is_planned_from_its_edge() {
    // The soldier stands inside a planning barrier (a 3 x 3 m block) by hub A; his post is at B. The
    // game's start attach tests no barrier and its walker steps out: the walk is planned from the
    // block's edge. Any other walk keeps the released handling of a start inside a barrier.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":6},{"position":[30,0,0],"radius":4}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        },"barriers":[
            {"sourceIndex":0,"name":"block","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,-2,0,0],"size":[1.5,3,1.5],"flags":1}]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    {
        let state = nav.swbf2.as_mut().unwrap();
        state.clearance.prepare();
        let graph = state.graph.as_ref().unwrap();
        state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut super::walk::Authored).unwrap();
        state.floors.warm(graph, &mut nav.common.barriers);
    }
    let start = Vec3::new(-2.2, 0., 0.3);
    assert!(!nav.common.barriers.point_clear(start, 0.45, 1).0, "the soldier stands inside the block");
    let mut world = TestWorld::new(23);
    world.flat = true;
    world.objective = true;
    let mut unit = make_soldier(1, start, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(30., 0., 0.), GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control), "the objective walk is planned from the block's edge: {h:?}");
}

#[test]
fn an_objective_goal_inside_a_barrier_is_pushed_out_of_it_as_the_game_does() {
    // A post's area centre at (30, 0, 0) stands inside a planning barrier (a 4 x 4 m block). The game
    // pushes a route's goal out of the barriers on the flat; any other walk is refused as before.
    let data = json::parse_bytes(
        br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":4},{"position":[30,0,0],"radius":8}],
            "arcs":[{"start":0,"end":1,"filterFlags":1}]
        },"barriers":[
            {"sourceIndex":0,"name":"block","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,30,0,0],"size":[2,3,2],"flags":1}]}"#,
    )
    .unwrap();
    for objective in [false, true] {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        nav.prepare_owned();
        {
            let state = nav.swbf2.as_mut().unwrap();
            state.clearance.prepare();
            let graph = state.graph.as_ref().unwrap();
            state.floors = super::walk::Floors::build(graph, &mut nav.common.barriers, &mut super::walk::Authored).unwrap();
            state.floors.warm(graph, &mut nav.common.barriers);
        }
        let goal = Vec3::new(30., 0., 0.);
        assert!(!nav.common.barriers.point_clear(goal, 0.45, 1).0, "the goal stands inside the block");
        let mut world = TestWorld::new(21);
        world.flat = true;
        world.objective = objective;
        let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2.as_mut().unwrap().begin_tick(1);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        assert!(!h.failed && nav.control_following(h.control), "a route walk gets pushed out of the barrier: {h:?}");
        assert!(nav.common.barriers.point_clear(h.destination, 0.45, 1).0, "to a goal outside the block: {:?}", h.destination);
        assert!(v8math::abs(h.destination.x - 30.) < 3. && v8math::abs(h.destination.z) < 3., "next to it: {:?}", h.destination);
    }
}

#[test]
fn a_goal_with_no_floor_in_its_column_is_walked_to_as_the_game_attaches_it() {
    // A quay with two hubs 30 m apart. The goal stands 4 m out over open water off the second hub,
    // where no floor lies under it at any height. The game attaches a goal on the flat with no floor
    // test, so the walk is planned through the hubs instead of being refused for want of a floor.
    let payload = r#"{
        "schema": 2,
        "map": "invented_quay",
        "plan": {
            "branchCount": 2,
            "hubs": [
                {"name":"q0","position":[0,0,0],"radius":4,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
                {"name":"q1","position":[30,0,10],"radius":4,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
            ],
            "arcs": [
                {"name":"walkway","start":0,"end":1,"filterFlags":1,"typeFlags":0}
            ]
        }
    }"#;
    struct Quay {
        base: TestWorld,
    }
    impl GotoWorld for Quay {
        fn time(&self) -> f64 { self.base.time() }
        fn random_a(&mut self) -> &mut dyn crate::ai::random::Random { self.base.random_a() }
        fn random_b(&mut self) -> &mut dyn crate::ai::random::Random { self.base.random_b() }
        fn resolve(&mut self, r: UnitRef) -> Option<Resolved> { self.base.resolve(r) }
        fn leader(&mut self, r: UnitRef) -> Option<NavUnit> { self.base.leader(r) }
        fn remembered(&mut self, target: u64) -> Option<Vec3> { self.base.remembered(target) }
        fn clear_above(&mut self, from: Vec3, unit: &NavUnit) -> bool { self.base.clear_above(from, unit) }
        fn follow_far(&mut self) -> f64 { self.base.follow_far() }
    }
    impl Swbf2GotoWorld for Quay {
        fn as_goto_world_mut(&mut self) -> &mut dyn GotoWorld { self }
        // The quay ends at z = 12: water beyond it, with no floor at any height.
        fn foot(&mut self, p: Vec3) -> Option<Vec3> {
            (p.z <= 12.).then_some(Vec3::new(p.x, 0., p.z))
        }
        fn column_floor(&mut self, p: Vec3) -> Option<Vec3> {
            self.foot(p)
        }
        fn line_of_walk(&mut self, _a: Vec3, _b: Vec3, _unit: &NavUnit) -> bool {
            true
        }
        fn attaches_floorless_goals(&self) -> bool {
            true
        }
    }
    let parsed = json::parse_bytes(payload.as_bytes()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, PlannerOptions::default()).unwrap();
    let mut world = Quay { base: TestWorld::new(31) };
    let mut unit = make_soldier(1, Vec3::new(0.5, 0., 0.), false);
    let mut helper = Swbf2GroundGoto::new(nav.new_control());
    let goal = Vec3::new(30., 0., 14.);
    assert!(world.foot(goal).is_none() && world.column_floor(goal).is_none(), "no floor under the goal");
    nav.swbf2_ground_goto(&mut helper, &mut unit, &mut world, goal, GotoMode::Route);
    let refused = nav.swbf2.as_ref().unwrap().refusals.0[super::RouteRefusal::NoTargetFloor as usize];
    assert_eq!(refused, 0, "a goal with no floor under it is not refused");
    assert!(!helper.failed && helper.cursor.is_some(), "the walk is planned through the hubs");
}

/// Four hubs round a hover barrier at x = 40 (z from -30 to 40): hover arcs go round its north end
/// (0,0 -> 0,60 -> 80,60 -> 80,0), and a soldiers' arc runs straight across from (0,0) to (80,0).
/// `more` adds barriers.
fn hull_ring_nav(more: &str) -> MapNavigation {
    let text = format!(
        r#"{{"schema":2,"plan":{{
            "hubs":[{{"position":[0,0,0],"radius":8}},{{"position":[0,0,60],"radius":8}},
                    {{"position":[80,0,60],"radius":8}},{{"position":[80,0,0],"radius":8}}],
            "arcs":[{{"start":0,"end":1,"filterFlags":2}},{{"start":1,"end":2,"filterFlags":2}},
                    {{"start":2,"end":3,"filterFlags":2}},{{"start":0,"end":3,"filterFlags":1}}]
        }},"barriers":[
            {{"sourceIndex":0,"name":"wall","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,40,0,-5],"size":[1,5,35],"flags":2}}{more}
        ]}}"#
    );
    let data = json::parse_bytes(text.as_bytes()).unwrap();
    MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap()
}

/// A hover of 2 m radius and 8 m/s forward speed (its path follower's arrival circle is 4 m).
fn make_hover(pos: Vec3, size: f64) -> NavUnit {
    let mut unit = NavUnit::new(1, kind::HOVER, pos);
    unit.generation = Some(1.0);
    unit.nav_radius = Some(2.0);
    unit.class_def = Some(ClassDef { ai_size_type: SizeType::Number(size), forward_speed: Some(8.0), ..ClassDef::default() });
    unit
}

#[test]
fn a_hull_routes_on_its_own_size_mask_over_fifty_metres_and_locally_within() {
    let mut nav = hull_ring_nav("");
    nav.prepare_owned();
    let place = Vec3::new(80., 0., 0.);
    let mut world = TestWorld::new(31);
    let mut hover = make_hover(Vec3::new(0., 0., 0.), 2.);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut hover, &mut world, place, GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert!(
        leg.end.z > 40.0,
        "over 50 m hover must route round its own size arcs (z ~ 60), got {:?}",
        leg.end
    );

    // Within 50 m on clear ground: local route goes straight to place.
    let mut near = make_hover(Vec3::new(80., 0., 35.), 2.);
    let mut hn = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut hn, &mut near, &mut world, place, GotoMode::Route);
    assert!(!hn.failed && nav.control_following(hn.control));
    let near_leg = nav.swbf2.as_ref().unwrap().legs[hn.control].unwrap();
    assert_eq!(near_leg.end, place);
    assert!(near_leg.local);

    // A size with no routing table (flyer mask 32) routes locally without refusing.
    let mut flyer = make_hover(Vec3::new(0., 0., 0.), 32.);
    let mut hf = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut hf, &mut flyer, &mut world, place, GotoMode::Route);
    assert!(!hf.failed && nav.control_following(hf.control));
}

#[test]
fn a_hull_far_from_its_place_drives_round_a_barrier_leg_after_leg() {
    let mut nav = hull_ring_nav("");
    let mut world = TestWorld::new(31);
    let mut unit = make_hover(Vec3::new(0., 0., 0.), 2.);
    let goal = Vec3::new(80., 0., 0.);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    assert!(!h.failed, "the walk goes on");
    let crosses_wall = |a: Vec3, b: Vec3| {
        let (lo, hi) = (v8math::min(a.x, b.x), v8math::max(a.x, b.x));
        lo <= 41. && hi >= 39. && v8math::min(a.z, b.z) <= 40. && v8math::max(a.z, b.z) >= -30.
    };
    let dt = 1.0 / 60.0;
    let (mut legs, mut last_end, mut max_z) = (0, None, 0.0f64);
    for _ in 0..(60 * 60) {
        let end = nav.swbf2.as_ref().unwrap().legs[h.control].map(|l| l.end);
        legs += usize::from(end.is_some() && end != last_end);
        last_end = end;
        world.time += dt;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, dt);
        assert!(!h.failed, "no leg fails on the way, at {:?}", unit.position);
        if nav.swbf2_ground_arrived(&h) {
            break;
        }
        let _ = nav.swbf2_navigation_input(h.control, &mut unit, dt, None, true, &mut world);
        let target = nav.controls[h.control].request.steering_target;
        let (dx, dz) = (target.x - unit.position.x, target.z - unit.position.z);
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(8.0 * dt, len);
            let next = Vec3::new(unit.position.x + dx / len * step, 0., unit.position.z + dz / len * step);
            assert!(!crosses_wall(unit.position, next), "the hover drives round the barrier, not through it");
            unit.position = next;
            max_z = v8math::max(max_z, unit.position.z);
        }
    }
    assert!(nav.swbf2_ground_arrived(&h), "the hover reaches its place, at {:?}", unit.position);
    assert!(max_z > 50.0, "by the north end of the barrier: {max_z}");
    assert!(legs >= 3, "a leg at a time: {legs}");
}

#[test]
fn a_hulls_place_inside_a_barrier_margin_is_pushed_out_and_planned() {
    // The game pushes a walk's goal out of the barriers. A hover post east of the last hub puts the
    // place, inside that hub's disc, within the post's margin for a 2 m hull.
    let mut nav = hull_ring_nav(
        r#",{"sourceIndex":1,"name":"post","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,89,0,0],"size":[1,5,1],"flags":2}"#,
    );
    let mut world = TestWorld::new(32);
    let mut unit = make_hover(Vec3::new(0., 0., 0.), 2.);
    let place = Vec3::new(87., 0., 0.);
    assert!(!nav.common.barriers.point_clear(place, 2., 2).0, "the place is inside the post's margin");
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, place, GotoMode::Route);
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].expect("a first leg");
    assert!(!h.failed && !leg.local, "planned on the corridors, not left to steer leg by leg: {:?}", leg.end);
}

#[test]
fn a_hull_goes_round_the_corner_of_a_barrier_across_its_way() {
    // The game's follower takes a move a barrier obstructs round that barrier. A hover barrier
    // (x 9..11, z -5..5) stands square across the way from (0, 0, 0) to (30, 0, 0); there is no
    // planning graph.
    let data = json::parse_bytes(
        br#"{"schema":2,"barriers":[
            {"sourceIndex":0,"name":"block","enabled":true,
             "xfrm":[1,0,0,0,1,0,0,0,-1,10,0,0],"size":[1,5,5],"flags":2}
        ]}"#,
    )
    .unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(33);
    let mut unit = make_hover(Vec3::new(0., 0., 0.), 2.);
    let place = Vec3::new(30., 0., 0.);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, place, GotoMode::Route);
    let exec = nav.controls[h.control].executor.as_ref().expect("a first leg");
    let wp = exec.waypoint;
    let nodes = &nav.common.store.paths[exec.path].nodes;
    assert!(
        !h.failed && v8math::abs(wp.z) > 4.0 && nodes.iter().any(|n| v8math::abs(n.z) > 5.0),
        "toward a corner of the barrier: wp={wp:?} nodes={nodes:?}"
    );
    let inside = |p: Vec3| (9.0..=11.0).contains(&p.x) && p.z.abs() <= 5.0;
    let dt = 1.0 / 60.0;
    for _ in 0..(30 * 60) {
        world.time += dt;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, dt);
        assert!(!h.failed, "no leg fails on the way, at {:?}", unit.position);
        if nav.swbf2_ground_arrived(&h) {
            break;
        }
        let _ = nav.swbf2_navigation_input(h.control, &mut unit, dt, None, true, &mut world);
        let target = nav.controls[h.control].request.steering_target;
        let (dx, dz) = (target.x - unit.position.x, target.z - unit.position.z);
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(8.0 * dt, len);
            unit.position = Vec3::new(unit.position.x + dx / len * step, 0., unit.position.z + dz / len * step);
            assert!(!inside(unit.position), "round the barrier, not through it: {:?}", unit.position);
        }
    }
    assert!(nav.swbf2_ground_arrived(&h), "the hover reaches its place, at {:?}", unit.position);
}

#[test]
fn a_soldier_touching_a_wall_ahead_keeps_steering_at_his_node_and_does_not_swing() {
    // The game's path follower steers straight at the node it heads for. A soldier walking to (10, 0, 0) touches a
    // wall almost straight ahead on every other tick, its contact tilting a hair to one side or the other: the 2004
    // follower stepped 5 m aside along the wall, picking the side anew each time, and swung him to and fro.
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(41);
    let mut unit = make_soldier(1, Vec3::new(0., 0., 0.), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10., 0., 0.), GotoMode::Straight);
    assert!(!h.failed && nav.control_following(h.control));
    for tick in 0..12 {
        let side = if tick % 4 < 2 { 0.02 } else { -0.02 };
        if tick % 2 == 0 {
            unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(-1.0, 0.0, side));
        }
        world.time += 1. / 60.;
        let _ = nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
        let target = nav.controls[h.control].request.steering_target;
        assert!(target.z.abs() < 0.5 && target.x > unit.position.x, "tick {tick}: steering at the node, not aside: {target:?}");
    }
}

#[test]
fn soldier_advances_waypoint_on_horizontal_circle_without_four_cm_or_height_hold() {
    // A soldier following a two-arc route enters an intermediate node's one-metre
    // horizontal circle while standing 0.8 m above the node's elevation (such as a
    // ramp lip or raised curb) and 0.6 m shy of its exact centre. The path follower
    // advances immediately on the flat instead of holding the soldier at the waypoint.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,0,0],"radius":1},
            {"position":[35,0,0],"radius":1},
            {"position":[35,0,40],"radius":1}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":1,"end":2,"filterFlags":1}
        ]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(53);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let goal = Vec3::new(35.0, 0.0, 40.0);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    assert!(!h.failed && nav.control_following(ctrl));

    // Place the soldier 0.6 m short horizontally and 0.8 m above the current waypoint.
    let first_wp = nav.controls[ctrl].executor.as_ref().unwrap().waypoint;
    unit.position = Vec3::new(first_wp.x - 0.6, first_wp.y + 0.8, first_wp.z);
    world.time += 1.0 / 60.0;
    let _ = nav.swbf2_navigation_input(ctrl, &mut unit, 1.0 / 60.0, None, true, &mut world);
    let advanced = nav.controls[ctrl]
        .executor
        .as_ref()
        .is_none_or(|e| super::super::math::d2(e.waypoint, first_wp) > 1e-4);
    assert!(
        advanced,
        "path follower must advance past waypoint inside its one-metre horizontal arrival circle"
    );

    // Entering the final destination's horizontal circle at an offset height arrives
    // cleanly without a four-centimetre or vertical hold.
    for _ in 0..16 {
        let Some(wp) = nav.controls[ctrl].executor.as_ref().map(|e| e.waypoint) else {
            break;
        };
        let is_last = nav.controls[ctrl]
            .executor
            .as_ref()
            .is_some_and(|e| e.last(&nav.common.store));
        let dx = if is_last { 0.35 } else { 0.6 };
        unit.position = Vec3::new(wp.x - dx, wp.y + 0.8, wp.z);
        world.time += 1.0 / 60.0;
        let _ = nav.swbf2_navigation_input(ctrl, &mut unit, 1.0 / 60.0, None, true, &mut world);
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
        if nav.swbf2_ground_arrived(&h) {
            break;
        }
    }
    assert!(nav.swbf2_ground_arrived(&h), "soldier should arrive on the flat circle");
}

#[test]
fn swbf2_streams_multiple_graph_legs_and_smooths_sharp_corners_in_two_passes() {
    // A 3-hub 90-degree corridor (total > 50 m) streams two legs immediately into
    // PathExecutor and chamfers the sharp corner with two passes of path smoothing.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,0,0],"radius":2},
            {"position":[30,0,0],"radius":2},
            {"position":[30,0,30],"radius":2},
            {"position":[60,0,30],"radius":2}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":1,"end":2,"filterFlags":1},
            {"start":2,"end":3,"filterFlags":1}
        ]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(71);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let goal = Vec3::new(60.0, 0.0, 30.0);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    assert!(!h.failed && nav.control_following(ctrl));
    assert_eq!(
        nav.common.controls[ctrl].segments, 2,
        "graph route should stream two legs ahead into PathExecutor"
    );
    let leg = nav.swbf2.as_ref().unwrap().legs[ctrl].expect("active leg");
    assert!(leg.queued_arc.is_some(), "second graph arc should be queued ahead");

    // Verify 2-pass smoothing chamfered the sharp 90-degree corner at hub 1 (more than
    // 3 raw vertices in the executor's active path).
    let path_id = nav.controls[ctrl].executor.as_ref().unwrap().path;
    let node_count = nav.common.store.length(path_id);
    assert!(
        node_count >= 5,
        "2-pass corner smoothing should chamfer the 90-degree bend, got {node_count} nodes"
    );

    // Step along the streamed path to arrival without stalling between legs.
    let dt = 1.0 / 60.0;
    for _ in 0..(40 * 60) {
        world.time += dt;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, dt);
        assert!(!h.failed, "streamed path failed at {:?}", unit.position);
        if nav.swbf2_ground_arrived(&h) {
            break;
        }
        let _ = nav.swbf2_navigation_input(ctrl, &mut unit, dt, None, true, &mut world);
        let target = nav.controls[ctrl].request.steering_target;
        let (dx, dz) = (target.x - unit.position.x, target.z - unit.position.z);
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(6.5 * dt, len);
            unit.position = Vec3::new(unit.position.x + dx / len * step, 0.0, unit.position.z + dz / len * step);
        }
    }
    assert!(nav.swbf2_ground_arrived(&h), "soldier should arrive at {:?}", unit.position);
}

#[test]
fn swbf2_spreads_routes_across_weighted_branches_and_hub_discs() {
    // Diamond graph: hub 0 branches to hub 1 (north) and hub 2 (south) with equal
    // authored weights toward hub 3. Hub 1 has a central barrier inside its disc.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":5,
        "hubs":[
            {"position":[0,0,0],"radius":3,"slots":[0,1,255,255,255,255,255,255],
             "weightCounts":[2,0,0,0,0],"weights":[0,80,0,80,0,0,81,81]},
            {"position":[30,0,15],"radius":5,"slots":[0,2,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[30,0,-15],"radius":5,"slots":[1,3,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[60,0,0],"radius":3,"slots":[2,3,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":0,"end":2,"filterFlags":1},
            {"start":1,"end":3,"filterFlags":1},
            {"start":2,"end":3,"filterFlags":1}
        ]
    },"barriers":[
        {"sourceIndex":0,"name":"pillar_n","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,30,0,15],"size":[1.0,3,1.0],"flags":1}
    ]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut north_pts = Vec::new();
    let mut south_count = 0usize;
    let goal = Vec3::new(60.0, 0.0, 0.0);
    for seed in 1..=32u32 {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(seed);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        // One order a tick (the tick's order starts are limited).
        nav.swbf2.as_mut().unwrap().begin_tick(seed);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        assert!(!h.failed, "seed {seed} should plan");
        let leg = nav.swbf2.as_ref().unwrap().legs[ctrl].expect("first leg");
        assert!(
            nav.common.barriers.point_clear(leg.end, 0.45, 1).0,
            "sampled hub point must stay clear of interior barrier: {:?}",
            leg.end
        );
        if leg.end.z > 5.0 {
            north_pts.push(leg.end);
        } else if leg.end.z < -5.0 {
            south_count += 1;
        }
    }
    assert!(
        !north_pts.is_empty() && south_count > 0,
        "weighted routing must spread across both branches (north={}, south={})",
        north_pts.len(),
        south_count
    );
    let distinct = north_pts
        .iter()
        .enumerate()
        .filter(|(i, p)| north_pts[..*i].iter().all(|q| super::super::math::h2(p.x, p.z, q.x, q.z) > 0.25))
        .count();
    assert!(
        distinct >= 3,
        "hub-disc sampling should spread waypoints laterally, distinct={distinct}"
    );
}

#[test]
fn swbf2_live_barrier_lookahead_and_dynamic_arc_replan_while_doors_do_not_halt() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,0,0],"radius":2},
            {"position":[30,0,0],"radius":2},
            {"position":[60,0,0],"radius":2}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":1,"end":2,"filterFlags":1}
        ]
    },"barriers":[
        {"sourceIndex":0,"name":"gate_block","enabled":false,
         "xfrm":[1,0,0,0,1,0,0,0,-1,15,0,0],"size":[1.0,3,3.0],"flags":1}
    ]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(83);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60.0, 0.0, 0.0), GotoMode::Route);
    assert!(!h.failed && nav.control_following(ctrl));

    // A moving door/collision body flag change must not invalidate or halt the walk.
    let rev_before = nav.swbf2.as_ref().unwrap().revision;
    nav.observe_collision_with((1, 0), &[1u8], |_| None);
    nav.observe_collision_with((1, 0), &[0u8], |_| None);
    assert_eq!(nav.swbf2.as_ref().unwrap().revision, rev_before);
    assert!(nav.control_following(ctrl));
    assert!(!nav.swbf2.as_ref().unwrap().legs[ctrl].unwrap().check_body);

    // Move 3 m short of the barrier and enable it via dynamic barrier toggle.
    unit.position = Vec3::new(12.0, 0.0, 0.0);
    assert!(nav.set_barriers_enabled("gate_block", true));
    assert!(
        nav.swbf2.as_ref().unwrap().revision > rev_before,
        "enabling a planning barrier must bump the navigation revision"
    );

    // Next tick replans around the newly enabled barrier onto a barrier-clear detour.
    world.time += 1.0 / 60.0;
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
    assert!(!h.failed && nav.control_following(ctrl));
    let wp = nav.controls[ctrl].executor.as_ref().unwrap().waypoint;
    assert!(
        !nav.common.barriers.segment_blocked(unit.position, wp, 0.45, 1, None),
        "replanned first segment must clear the newly enabled barrier, wp={wp:?}"
    );
}

#[test]
fn swbf2_ground_vehicle_uses_own_size_mask_and_detours_multi_barrier_maze() {
    // Part A: Medium vehicle (mask=8) must take the wide outer arc (filterFlags=8)
    // and never the narrow soldier-only arc (filterFlags=1).
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,0,0],"radius":4},
            {"position":[30,0,0],"radius":2},
            {"position":[30,0,35],"radius":6},
            {"position":[60,0,0],"radius":4}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":1,"end":3,"filterFlags":1},
            {"start":0,"end":2,"filterFlags":8},
            {"start":2,"end":3,"filterFlags":8}
        ]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(97);
    let mut medium = make_hover(Vec3::new(0.0, 0.0, 0.0), 8.0);
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    nav.swbf2_ground_goto(&mut h, &mut medium, &mut world, Vec3::new(60.0, 0.0, 0.0), GotoMode::Route);
    assert!(!h.failed && nav.control_following(ctrl));
    let leg = nav.swbf2.as_ref().unwrap().legs[ctrl].expect("medium vehicle leg");
    assert!(
        leg.end.z > 25.0,
        "medium vehicle must take its own filterFlags=8 outer loop, got {:?}",
        leg.end
    );

    // Part B: Small vehicle (mask=4) on a graph with zero mask=4 arcs falls back to
    // local BarrierSearch and routes around two staggered mask=4 barriers.
    let maze = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":4},{"position":[40,0,0],"radius":4}],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[
        {"sourceIndex":0,"name":"b1","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,12,0,-2],"size":[1.0,4,5.0],"flags":4},
        {"sourceIndex":1,"name":"b2","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,26,0,2],"size":[1.0,4,5.0],"flags":4}
    ]}"#).unwrap();
    let mut nav_m = MapNavigation::new_swbf2(&maze, None, None, Default::default()).unwrap();
    let mut small = make_hover(Vec3::new(0.0, 0.0, 0.0), 4.0);
    let cm = nav_m.new_control();
    let mut hm = Swbf2GroundGoto::new(cm);
    nav_m.swbf2_ground_goto(&mut hm, &mut small, &mut world, Vec3::new(40.0, 0.0, 0.0), GotoMode::Route);
    assert!(
        !hm.failed && nav_m.control_following(cm),
        "small vehicle with zero graph arcs for its mask must fall back to local barrier search"
    );
    let dt = 1.0 / 60.0;
    for _ in 0..(30 * 60) {
        world.time += dt;
        nav_m.swbf2_ground_tick(&mut hm, &mut small, &mut world, dt);
        assert!(!hm.failed, "small vehicle detour failed at {:?}", small.position);
        if nav_m.swbf2_ground_arrived(&hm) {
            break;
        }
        let _ = nav_m.swbf2_navigation_input(cm, &mut small, dt, None, true, &mut world);
        let target = nav_m.controls[cm].request.steering_target;
        let (dx, dz) = (target.x - small.position.x, target.z - small.position.z);
        let len = v8math::hypot(dx, dz);
        if len > 1e-4 {
            let step = v8math::min(8.0 * dt, len);
            small.position = Vec3::new(small.position.x + dx / len * step, 0.0, small.position.z + dz / len * step);
        }
    }
    assert!(
        nav_m.swbf2_ground_arrived(&hm),
        "small vehicle should detour both staggered barriers and arrive, at {:?}",
        small.position
    );
}

#[test]
fn a_one_way_arc_takes_no_point_and_a_jump_arc_only_as_the_nearest() {
    // A one-way arc (hubs 0 -> 1) holds the point in its corridor, a jump arc (hubs 2 - 3) passes 1.5 m outside it and a
    // plain arc (hubs 4 - 5) 3.5 m outside. The game attaches only plain arcs by corridor, and its nearest-arc fallback
    // skips one-way arcs only: the jump arc takes the point, as the nearest.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":0.5},{"position":[20,0,0],"radius":0.5},
                {"position":[0,0,2],"radius":0.5},{"position":[20,0,2],"radius":0.5},
                {"position":[0,0,-4],"radius":0.5},{"position":[20,0,-4],"radius":0.5}],
        "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true},
                {"start":2,"end":3,"filterFlags":1,"jump":true},
                {"start":4,"end":5,"filterFlags":1}]
    }}"#).unwrap();
    let nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let graph = nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap();
    let att = graph.attach_2d(Vec3::new(10., 0., 0.), 1, false);
    assert_eq!((att.kind, att.arc), (0, Some(1)), "the jump arc, as the nearest: {att:?}");
}

#[test]
fn a_pressed_soldier_jumps_onto_a_raised_floor_or_the_stairs_behind_it_but_never_over_a_pit() {
    let jumps = |carrier: bool, height, pit, stairs| {
        let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(71);
        world.carrier = carrier;
        world.ledge = Some(height);
        world.stairs = stairs;
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10., 0., 0.), GotoMode::Route);
        if pit { world.pits.push([3.5, -1., 5.5, 1.]); }
        (0..30).any(|_| {
            unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(-1., 0., 0.));
            world.time += 1. / 60.;
            nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world).jump
        })
    };
    for stairs in [false, true] {
        assert!(jumps(true, 0.6, false, stairs));
        assert!(!jumps(true, 0.6, true, stairs));
        assert!(!jumps(true, 0.3, false, stairs));
        assert!(!jumps(false, 0.6, false, stairs));
    }
}

#[test]
fn a_flag_carrier_whose_jump_gets_nowhere_steps_aside_before_the_next_one() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(71);
    world.carrier = true;
    world.ledge = Some(0.6);
    let mut unit = make_soldier(1, Vec3::default(), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10., 0., 0.), GotoMode::Route);
    let mut moves = String::new();
    let mut aside = false;
    // Something over the raised floor stops every jump, so the soldier never leaves the spot.
    for _ in 0..180 {
        unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(-1., 0., 0.));
        world.time += 1. / 60.;
        if nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world).jump { moves.push('j'); }
        let step = nav.swbf2.as_ref().unwrap().wall_press[h.control].detour_left > 0.0;
        if step && !aside { moves.push('s'); }
        aside = step;
    }
    assert!(moves.starts_with("jsj"), "a jump, a sidestep, then a jump again: {moves}");
}

#[test]
fn a_soldier_pressed_against_a_parapet_steps_back_and_around_and_reports_wall_normal() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(71);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10.0, 0.0, 0.0), GotoMode::Route);
    let mut stepped_back_and_around = false;
    for _ in 0..30 {
        unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(-1.0, 0.0, 0.0));
        world.time += 1.0 / 60.0;
        let _ = nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, true, &mut world);
        let target = nav.controls[h.control].request.steering_target;
        if target.x < unit.position.x - 0.5 && v8math::abs(target.z) > 1.0 {
            stepped_back_and_around = true;
            assert_ne!(nav.controls[h.control].avoid_side, 0.0);
            break;
        }
    }
    assert!(stepped_back_and_around, "sustained parapet press must step back and around");
    let normal = nav.swbf2.as_ref().unwrap().wall_normal(h.control).expect("recent wall normal");
    assert!(normal.x < -0.9, "outward parapet normal should point back from wall: {normal:?}");
}

/// A rule of ours: a soldier's sidestep round a wall never walks him off a drop, and when it ends his walk plans
/// its way again from where he stands. At the Death Star's CP4 spawn a soldier pressed on a wall stepped onto a
/// side platform and cut back across the pit to his old line.
#[test]
fn a_sidestep_keeps_off_a_drop_and_the_walk_plans_again_after_it() {
    let sidestep = |pits: Vec<[f64; 4]>| {
        let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(71);
        world.pits = pits;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10.0, 0.0, 0.0), GotoMode::Route);
        let mut side = None;
        for _ in 0..40 {
            unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(-1.0, 0.0, 0.0));
            world.time += 1.0 / 60.0;
            let _ = nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, true, &mut world);
            let target = nav.controls[h.control].request.steering_target;
            if target.x < unit.position.x - 0.5 && v8math::abs(target.z) > 1.0 {
                side = Some(target.z.signum());
                break;
            }
        }
        (nav, h, unit, world, side)
    };
    let (_, _, _, _, open) = sidestep(Vec::new());
    assert_eq!(open, Some(1.0), "with floor on both sides the step goes north, toward the node's side");
    let (mut nav, mut h, mut unit, mut world, south) = sidestep(vec![[-10.0, 1.0, 10.0, 10.0]]);
    assert_eq!(south, Some(-1.0), "a pit to the north: the step goes south");
    let (_, _, _, _, none) = sidestep(vec![[-10.0, 1.0, 10.0, 10.0], [-10.0, -10.0, 10.0, -1.0]]);
    assert_eq!(none, None, "pits on both sides: no step");
    // The step runs its course; then the walk asks for its way again from where the soldier stands.
    for _ in 0..45 {
        world.time += 1.0 / 60.0;
        let _ = nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, true, &mut world);
    }
    assert!(nav.swbf2.as_ref().unwrap().wall_press[h.control].rejoin, "the ended step asks for a new plan");
    let replans = h.replans;
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
    assert_eq!(h.replans, replans + 1, "the walk planned again");
    assert!(!h.failed && !nav.swbf2.as_ref().unwrap().wall_press[h.control].rejoin);
}

/// On Kamino soldiers who pressed on a wall by a platform's edge stepped over its rim, onto a slope no route leads from.
#[test]
fn an_enhanced_sidestep_keeps_off_a_raised_rim() {
    let side = |flags, rims, pits: Vec<[f64; 4]>| {
        let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        nav.swbf2.as_mut().unwrap().flag_battle = flags;
        let mut world = TestWorld::new(71);
        world.rims = rims;
        world.pits = pits;
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10., 0., 0.), GotoMode::Route);
        (0..40).find_map(|_| {
            unit.soldier.as_mut().unwrap().avoidance = Some(Vec3::new(-1., 0., 0.));
            world.time += 1. / 60.;
            nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
            let target = nav.controls[h.control].request.steering_target;
            (target.x < -0.5 && v8math::abs(target.z) > 1.).then(|| target.z.signum())
        })
    };
    assert_eq!(side(true, None, vec![]), Some(1.), "Classic looks for drops only");
    assert_eq!(side(true, Some([false, false]), vec![]), Some(1.));
    assert_eq!(side(true, Some([true, false]), vec![]), Some(-1.), "a rim to the north: the step goes south");
    assert_eq!(side(true, Some([true, true]), vec![]), Some(1.), "rims on both sides: a step is better than none");
    assert_eq!(side(true, Some([true, false]), vec![[-10., -10., 10., -1.]]), Some(1.), "a rim is better than a drop");
    assert_eq!(side(false, Some([true, false]), vec![]), Some(1.), "without flags the usual sidestep stands");
}

/// A rule of ours: a fight's straight slide (a direct walk) that would take a soldier off a drop is not made; the
/// move that asked for it picks again. From the Death Star's CP3 bridge, slides toward a target took soldiers into
/// the pit.
#[test]
fn a_direct_slide_over_a_drop_is_not_made() {
    let slide = |pits: Vec<[f64; 4]>| {
        let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(9);
        world.pits = pits;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(6.0, 0.0, 2.0), GotoMode::Direct);
        h.failed
    };
    assert!(!slide(Vec::new()), "floor all the way: the slide is made");
    assert!(slide(vec![[2.0, -1.0, 4.0, 4.0]]), "a pit on the way: no slide");
}

/// A rule of ours: a straight walk with no route (a recovery's) that would take a soldier off a floor's edge is not
/// made, and the move that asked for it picks again. On a ledge a mod's spawn point stood on, recovery walks toward
/// random points took soldiers off its edge.
#[test]
fn a_straight_walk_off_a_floor_edge_is_not_made() {
    let walk = |deck: [f64; 4], to: Vec3| {
        let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(9);
        world.deck = Some(deck);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, to, GotoMode::Straight);
        h.failed
    };
    let ledge = [-3.0, -20.0, 3.0, 20.0];
    assert!(!walk(ledge, Vec3::new(0.0, 0.0, 10.0)), "along the ledge: the walk is made");
    assert!(walk(ledge, Vec3::new(8.0, 0.0, 6.0)), "off the ledge's side: no walk");
    assert!(!walk([-20.0, -20.0, 20.0, 20.0], Vec3::new(8.0, 0.0, 6.0)), "a wide deck: the same walk is made");
}

/// A recovery walk from a barrier's margin is only the short step out of it. A body that collision keeps from that
/// step was given the same one again and again; the game's own walk goes the whole way, until collision stops it.
#[test]
fn an_unclipped_recovery_walk_goes_past_a_barrier_margin() {
    let data = json::parse_bytes(br#"{"schema":2,"barriers":[
        {"sourceIndex":0,"name":"a","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,0,0,-2.3],"size":[4,3,2],"flags":1}]}"#).unwrap();
    let walk = |mode: GotoMode, deck: Option<[f64; 4]>| {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(9);
        world.deck = deck;
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(3.0, 0.0, 8.0), mode);
        for _ in 0..30 {
            world.time += 1.0 / 60.0;
            nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
            nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, false, &mut world);
        }
        (!h.failed && nav.control_following(h.control)).then_some(v8math::hypot(h.destination.x, h.destination.z))
    };
    assert!(walk(GotoMode::Straight, None).is_none_or(|d| d < 1.0), "clipped to a step out of the margin");
    assert!(walk(GotoMode::Unclipped, None).is_some_and(|d| d > 8.0), "the whole walk, and no barrier ends it");
    assert!(walk(GotoMode::Unclipped, Some([-3.0, -3.0, 3.0, 3.0])).is_none(), "never off a floor's edge");
}

#[test]
fn a_straight_or_direct_walk_ends_at_the_last_checked_piece_of_floor() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    for mode in [GotoMode::Straight, GotoMode::Direct] {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(9);
        world.deck = Some([-3., -3., 31., 3.]);
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        let target = Vec3::new(57., 0., 0.);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, target, mode);
        assert!(!h.failed && nav.control_following(h.control));
        assert_eq!(h.destination.x, super::goto::DROP_CHECK_REACH);
        assert_eq!(nav.controls[h.control].executor.as_ref().unwrap().waypoint.x, h.destination.x);
        unit.position = h.destination;
        nav.swbf2_ground_stop(&mut h, &mut unit, &mut world);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, target, mode);
        assert!(h.failed, "the next leg would step off the deck");
    }
}

/// A rule of ours: a soldier off the graph whose cheaper end of the nearest arc lies across a pit starts his route
/// at the arc's other end, whose way is clear. The Death Star's CP3 spawn stands on a narrow bridge; the straight
/// walk to the far end of the nearest arc took soldiers off it into the pit.
#[test]
fn a_soldier_off_the_graph_does_not_start_his_route_across_a_drop() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[20,0,0],"radius":2},{"position":[60,0,0],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}]
    }}"#).unwrap();
    let first_waypoint = |pits: Vec<[f64; 4]>| {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(5);
        world.pits = pits;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 8.0), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60.0, 0.0, 0.0), GotoMode::Route);
        assert!(!h.failed && nav.control_following(h.control));
        nav.controls[h.control].executor.as_ref().unwrap().waypoint
    };
    let plain = first_waypoint(Vec::new());
    assert!(v8math::hypot(plain.x - 20.0, plain.z) <= 2.0, "no pit: the cheaper end, straight: {plain:?}");
    let ours = first_waypoint(vec![[3.0, 1.0, 17.0, 7.0]]);
    assert!(v8math::hypot(ours.x, ours.z) <= 2.0, "a pit on the way: the arc's other end: {ours:?}");
}

#[test]
fn a_route_round_a_barrier_is_walked_only_where_it_keeps_to_the_floor() {
    // A tree house: the floor's edge lies across the straight way to either end of the nearest arc.
    let route = |barriers: &str, ledge: Option<[f64; 4]>| {
        let data = json::parse_bytes(format!(r#"{{"schema":2,"barriers":[{barriers}],"plan":{{
            "hubs":[{{"position":[0,0,0],"radius":2}},{{"position":[20,0,0],"radius":2}},{{"position":[60,0,0],"radius":2}}],
            "arcs":[{{"start":0,"end":1,"filterFlags":1}},{{"start":1,"end":2,"filterFlags":1}}]
        }}}}"#).as_bytes()).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(5);
        world.deck = Some([-50.0, -50.0, 100.0, 50.0]);
        world.pits = [[6.0, 3.0, 8.5, 7.3], [-2.0, 3.0, 1.0, 6.0]].into_iter().chain(ledge).collect();
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 8.0), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60.0, 0.0, 0.0), GotoMode::Route);
        (!h.failed && nav.control_following(h.control)).then(|| nav.controls[h.control].executor.as_ref().unwrap().waypoint)
    };
    assert!(route("", None).is_none(), "nothing bends the way: it is not taken across the drop");
    let rail = r#"{"sourceIndex":0,"name":"rail","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,-1,10,0,-3.5],"size":[1,3,4],"flags":1}"#;
    let bend = route(rail, None).expect("the rail bends the way round the drop, so the route is walked");
    assert!(v8math::abs(bend.x * 8.0 + bend.z * 20.0 - 160.0) > 20.0, "round the rail: {bend:?}");
    assert!(route(rail, Some([6.0, -20.0, 8.5, 20.0])).is_none(), "the way round the rail crosses a drop too");
}

#[test]
fn a_direct_walk_stalled_against_a_parapet_fails_instead_of_pressing_forever() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(73);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10.0, 0.0, 0.0), GotoMode::Direct);
    for _ in 0..240 {
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
        if h.failed {
            break;
        }
    }
    assert!(h.failed, "stalled GotoMode::Direct walk must fail rather than press forever");
}

#[test]
fn reissuing_follow_for_the_same_live_target_preserves_the_walk_and_stall_clock() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[20,0,0],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(73);
    let target = UnitRef { unit: 99, generation: None };
    world.resolved = Some(Resolved {
        id: 99,
        position: Vec3::new(20.0, 0.0, 0.0),
        velocity: None,
    });
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_follow(&mut h, &mut unit, &mut world, Some(target), 0.0, false);
    assert!(!h.failed && nav.control_following(h.control));
    // Reissue follow every 0.25 s (like repair_approach) while the unit is unable to advance.
    for step in 1..=240 {
        world.time += 1.0 / 60.0;
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
        if h.failed {
            break;
        }
        if step % 15 == 0 {
            nav.swbf2_ground_follow(&mut h, &mut unit, &mut world, Some(target), 0.0, false);
        }
    }
    assert!(h.failed, "repeated follow for the same live target must not reset the stall clock");
    assert_eq!(nav.control_status(h.control, Some(&unit)), 1.0);
}

#[test]
fn an_enhanced_soldier_jumps_a_higher_or_sloped_foot_parapet_while_classic_does_not() {
    let jumps = |flags, enhanced: bool, height: f64, wall_contact: bool, pit: bool, stairs: bool| {
        let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        nav.swbf2.as_mut().unwrap().flag_battle = flags;
        let mut world = TestWorld::new(81);
        world.carrier = enhanced;
        world.ledge = Some(height);
        world.stairs = stairs;
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(10., 0., 0.), GotoMode::Route);
        if pit {
            world.pits.push([3.5, -1., 5.5, 1.]);
        }
        (0..30).any(|_| {
            unit.soldier.as_mut().unwrap().avoidance = if wall_contact {
                Some(Vec3::new(-1., 0., 0.))
            } else {
                None
            };
            unit.velocity = Vec3::new(0.4, 0.5, 0.0);
            world.time += 1. / 60.;
            nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world).jump
        })
    };
    // Sloped-foot stall (no horizontal avoidance normal) before a parapet with stairs behind.
    assert!(jumps(true, true, 0.6, false, false, true), "Enhanced jumps a sloped-foot parapet");
    assert!(!jumps(true, false, 0.6, false, false, true), "Classic keeps sloped-foot courtyards");
    assert!(!jumps(true, true, 0.6, false, true, true), "never jumps into a pit");
    // Higher parapet (1.0 m > 0.65 m step probe, within jump height).
    assert!(jumps(true, true, 1.0, true, false, true), "Enhanced jumps a 1.0 m parapet");
    assert!(jumps(true, true, 1.0, false, false, true), "Enhanced jumps a 1.0 m sloped-foot parapet");
    assert!(!jumps(true, false, 1.0, true, false, true), "Classic does not jump a 1.0 m parapet");
    // Without flags the original Enhanced jump still needs wall contact and a low ledge.
    assert!(jumps(false, true, 0.6, true, false, true));
    assert!(!jumps(false, true, 1.0, true, false, true));
    assert!(!jumps(false, true, 0.6, false, false, true));
}

#[test]
fn a_short_waypoint_does_not_hide_a_drop_beyond_a_parapet() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.swbf2.as_mut().unwrap().flag_battle = true;
    let mut world = TestWorld::new(84);
    world.carrier = true;
    world.ledge = Some(1.0);
    let mut unit = make_soldier(1, Vec3::default(), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(2.5, 0., 0.), GotoMode::Route);
    assert!(nav.control_following(h.control));
    world.pits.push([3.5, -1., 8., 1.]);
    for _ in 0..30 {
        world.time += 1. / 60.;
        assert!(!nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world).jump);
    }
}

#[test]
fn a_short_walk_across_a_parapet_from_inside_a_hub_detours_through_an_unwalled_hub() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,12,0],"radius":4},
            {"position":[0,12,12],"radius":3}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1}
        ]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(79).with_wall(5.0, -20.0, 5.0, 20.0);
    let mut unit = make_soldier(1, Vec3::new(2.0, 12.0, 0.0), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(12.0, 0.0, 0.0), GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));
    let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(wp.z > 6.0 && wp.x < 5.0, "expected detour toward unwalled hub 1 instead of parapet: {wp:?}");
}

#[test]
fn bot_orders_past_the_ticks_allowance_wait_a_tick_and_keep_their_goal() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(80.0, 0.0, 0.0);
    let allowance = super::Swbf2Nav::ORDER_STARTS_PER_TICK;
    let mut bots = Vec::new();
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    for seed in 0..allowance as u32 + 4 {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(seed + 1);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        bots.push((ctrl, h, unit, world));
    }
    let planned = |nav: &MapNavigation, ctrl: usize| nav.swbf2.as_ref().unwrap().legs[ctrl].is_some();
    assert_eq!(bots.iter().filter(|b| planned(&nav, b.0)).count(), allowance, "the tick plans its allowance");
    assert!(bots.iter().all(|b| !b.1.failed), "no order fails for waiting");
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    for (_, h, unit, world) in bots.iter_mut() {
        nav.swbf2_ground_tick(h, unit, world, 1.0 / 60.0);
    }
    assert!(bots.iter().all(|b| planned(&nav, b.0)), "the waiting orders start on the next tick");
    assert!(
        bots.iter().all(|b| (b.1.destination.x - goal.x).abs() < 0.1 && (b.1.destination.z - goal.z).abs() < 0.1),
        "with the goal they were given"
    );
}

/// Bots late in the order the AI runs them are not kept waiting by earlier bots' fresh orders: the tick's route
/// starts go to the oldest waiting walks first, and a waiting walk keeps its replans when it starts.
#[test]
fn a_waiting_route_walk_starts_before_fresh_orders_given_ahead_of_it() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(80.0, 0.0, 0.0);
    let allowance = super::Swbf2Nav::ORDER_STARTS_PER_TICK;
    let planned = |nav: &MapNavigation, ctrl: usize| nav.swbf2.as_ref().unwrap().legs[ctrl].is_some();
    // The late bot asks after the tick's allowance has gone to bots earlier in the order.
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let give = |nav: &mut MapNavigation, seed: u32| {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(seed);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        (ctrl, h, unit, world)
    };
    for seed in 0..allowance as u32 {
        give(&mut nav, 100 + seed);
    }
    let (late, mut h, mut unit, mut world) = give(&mut nav, 1);
    h.replans = 1;
    assert!(!planned(&nav, late) && nav.swbf2_ground_waiting(&h), "past the allowance the walk waits");
    // Every later tick, earlier bots give fresh orders before the late bot asks again.
    for tick in 2..5 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        for seed in 0..allowance as u32 {
            give(&mut nav, 1000 * tick + seed);
        }
        nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
        if planned(&nav, late) {
            assert_eq!(tick, 2, "the waiting walk starts on the next tick");
            assert_eq!(h.replans, 1, "with its replans as they were");
            return;
        }
    }
    panic!("the late bot's walk never started");
}

/// A short soldier walk whose drop check finds no rays left in the tick is not decided without it: it waits a tick
/// (its start given back), then checks whatever the room and starts.
#[test]
fn a_short_walk_waits_for_its_drop_check_and_never_goes_unchecked() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":12,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(3);
    world.no_drop_rays = true;
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let goal = Vec3::new(6.0, 0.0, 0.0);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    assert!(h.cursor.is_none() && nav.swbf2_ground_waiting(&h) && world.forced_drops == 0, "the unchecked walk waits");
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    nav.swbf2_ground_tick(&mut h, &mut unit, &mut world, 1.0 / 60.0);
    assert!(h.cursor.is_some() && !h.failed, "it starts on the next tick");
    assert_eq!(world.forced_drops, 1, "after its check, made whatever the room");
}

/// A short soldier walk whose drop check never looks (past its reach, not a finite line, no probe) is not waited
/// for: it starts in the tick it was ordered, holds no rays, and asks for no forced check. (Before, "cannot tell"
/// for such a walk read as "no rays yet": a walk at the reach's boundary waited for ever, holding the tick's drop
/// rays from every other bot.)
#[test]
fn a_short_walk_whose_drop_check_never_looks_starts_without_waiting() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":12,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(3);
    world.unseen_drops = true;
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let goal = Vec3::new(6.0, 0.0, 0.0);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    assert!(h.cursor.is_some() && !h.failed && !nav.swbf2_ground_waiting(&h), "it starts at once");
    assert_eq!(nav.swbf2.as_ref().unwrap().drop_holder(), None, "no rays held for it");
    assert_eq!(world.forced_drops, 0);
}

/// Seven short soldier walks ordered in one tick whose drop checks find no rays: the tick begins no more route
/// searches than its starts, the walks wait in the order they were given, and every later tick the oldest one starts
/// (on the rays held for it), however the bots' turns fall. (Before, a walk that gave its start back returned it to
/// the tick, so a seventh search began, and each went back at one fixed place: the line came out reversed and the
/// younger walks went first.)
#[test]
fn walks_waiting_for_their_drop_checks_keep_their_order_and_the_ticks_starts() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":12,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(6.0, 0.0, 0.0);
    let starts = super::Swbf2Nav::ORDER_STARTS_PER_TICK;
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let mut walks: Vec<_> = (0..7u32).map(|seed| {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(10 + seed);
        world.no_drop_rays = true;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        (ctrl, h, unit, world)
    }).collect();
    let ctrls: Vec<usize> = walks.iter().map(|w| w.0).collect();
    let s = nav.swbf2.as_ref().unwrap();
    assert!(s.route_starts[0] as usize <= starts, "searches begun in the tick: {}", s.route_starts[0]);
    assert_eq!(s.waiting_walks.iter().map(|w| w.who).collect::<Vec<_>>(), ctrls, "waiting in the order given");
    assert!(walks.iter().all(|(_, h, _, _)| h.cursor.is_none() && nav.swbf2_ground_waiting(h)));
    for tick in 2..9u32 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        // The youngest bots take their turns first.
        for (_, h, unit, world) in walks.iter_mut().rev() {
            if h.cursor.is_none() {
                nav.swbf2_ground_tick(h, unit, world, 1.0 / 60.0);
            }
        }
        assert!(nav.swbf2.as_ref().unwrap().route_starts[0] as usize <= starts, "tick {tick}");
        let started: Vec<usize> = walks.iter().filter(|w| w.1.cursor.is_some() && !w.1.failed).map(|w| w.0).collect();
        assert_eq!(started, ctrls[..(tick - 1) as usize], "tick {tick}: the oldest walks have started, in order");
    }
}

/// Two walks wait for their drop checks; the first is cancelled and a new soldier on its control is given an order:
/// the new walk asks afresh, behind the walk still waiting, which starts first. (Before, the cancelled walk's place
/// stayed in the line and the new soldier inherited it.)
#[test]
fn a_cancelled_walk_leaves_the_line_and_a_new_walk_on_its_control_asks_afresh() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":12,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(6.0, 0.0, 0.0);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let (c0, c1) = (nav.new_control(), nav.new_control());
    let walk = |nav: &mut MapNavigation, ctrl: usize, seed: u32| {
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(seed);
        world.no_drop_rays = true;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        (h, unit, world)
    };
    let (mut h0, _, _) = walk(&mut nav, c0, 1);
    let (mut h1, mut u1, mut w1) = walk(&mut nav, c1, 2);
    let line = |nav: &MapNavigation| nav.swbf2.as_ref().unwrap().waiting_walks.iter().map(|w| w.who).collect::<Vec<_>>();
    assert_eq!(line(&nav), [c0, c1]);
    nav.swbf2_ground_cancel(&mut h0);
    assert_eq!(line(&nav), [c1], "the cancelled walk left the line");
    let (mut h2, mut u2, mut w2) = walk(&mut nav, c0, 3);
    assert_eq!(line(&nav), [c1, c0], "the new walk asks behind the one waiting");
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    nav.swbf2_ground_tick(&mut h2, &mut u2, &mut w2, 1.0 / 60.0);
    nav.swbf2_ground_tick(&mut h1, &mut u1, &mut w1, 1.0 / 60.0);
    assert!(h1.cursor.is_some() && h2.cursor.is_none(), "the walk that waited longer starts first");
}

/// Two walks wait for their drop checks. The first starts on the rays held for it, then its order is given again in
/// the same tick (its target moved) and the held rays are spent: the new walk waits behind the second, which starts
/// on the next tick. (Before, the new walk took the first one's age and its hold, and the second never started.)
#[test]
fn a_walk_given_again_after_its_start_does_not_keep_the_first_ones_place() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":12,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let (ca, cb) = (nav.new_control(), nav.new_control());
    let mut walks: Vec<_> = [ca, cb].into_iter().enumerate().map(|(i, ctrl)| {
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(20 + i as u32);
        world.no_drop_rays = true;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(6.0, 0.0, 0.0), GotoMode::Route);
        (h, unit, world)
    }).collect();
    for tick in 2..6u32 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        for (_, _, world) in walks.iter_mut() {
            world.forced_left = 1;
        }
        let (h, unit, world) = &mut walks[0];
        if h.cursor.is_none() {
            nav.swbf2_ground_tick(h, unit, world, 1.0 / 60.0);
        }
        // Its target moved: the order is given again.
        let goal = Vec3::new(6.0 + 0.4 * f64::from(tick), 0.0, 0.0);
        nav.swbf2_ground_goto(h, unit, world, goal, GotoMode::Route);
        let (h, unit, world) = &mut walks[1];
        if h.cursor.is_none() {
            nav.swbf2_ground_tick(h, unit, world, 1.0 / 60.0);
        }
        if walks[1].0.cursor.is_some() {
            assert!(tick <= 3, "the second walk started at tick {tick}");
            return;
        }
    }
    panic!("the second walk never started");
}

/// A walk past the tick's starts waits; its owner then gives it no further order for many ticks (a bot following
/// its leader in formation decides again only now and then). The tick's start goes on with it: it keeps its place
/// and begins on the next tick. (Before, a waiting walk asked again only when its owner did: its place lapsed after
/// two ticks and the bot stood until its next decision.)
#[test]
fn a_waiting_walk_begins_without_its_owner_asking_again() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(80.0, 0.0, 0.0);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    for seed in 0..super::Swbf2Nav::ORDER_STARTS_PER_TICK as u32 {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(100 + seed);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    }
    let ctrl = nav.new_control();
    let mut h = Swbf2GroundGoto::new(ctrl);
    let mut world = TestWorld::new(1);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    assert!(nav.swbf2_ground_waiting(&h) && nav.swbf2_ground_place(0, &h).is_some(), "waits in the line");
    for tick in 2..6u32 {
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        if nav.swbf2_ground_place(0, &h).is_some() {
            nav.swbf2_ground_resume(&mut h, &mut unit, &mut world);
        }
        if !nav.swbf2_ground_waiting(&h) {
            assert_eq!(tick, 2, "begins on the next tick");
            assert!(nav.swbf2.as_ref().unwrap().legs[ctrl].is_some());
            return;
        }
    }
    panic!("the waiting walk never began");
}

/// Four walks wait in the reverse of their helpers' order. The tick's start goes on with them as `resume_walks`
/// does (oldest first by the key `swbf2_ground_place` gives, a cursor past each one served): every one is served
/// and begins. (Before, the key was a place in the line, which moves as walks are served: two were passed over and
/// one, no longer asked, lost its place.)
#[test]
fn every_waiting_walk_is_served_at_the_ticks_start_however_the_line_moves() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(80.0, 0.0, 0.0);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    for seed in 0..super::Swbf2Nav::ORDER_STARTS_PER_TICK as u32 {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(100 + seed);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
    }
    let mut waiting: Vec<_> = (0..4u32).map(|seed| {
        (Swbf2GroundGoto::new(nav.new_control()), make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false), TestWorld::new(200 + seed))
    }).collect();
    for (h, unit, world) in waiting.iter_mut().rev() {
        nav.swbf2_ground_goto(h, unit, world, goal, GotoMode::Route);
        assert!(nav.swbf2_ground_waiting(h));
    }
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    let mut last = None;
    loop {
        let next = waiting.iter().enumerate()
            .filter_map(|(slot, (h, _, _))| nav.swbf2_ground_place(slot, h).map(|(p, _)| ((p.0, p.1, p.2), slot)))
            .filter(|(order, _)| last < Some(*order))
            .min();
        let Some((order, slot)) = next else { break };
        last = Some(order);
        let (h, unit, world) = &mut waiting[slot];
        nav.swbf2_ground_resume(h, unit, world);
    }
    let still: Vec<usize> = waiting.iter().enumerate().filter(|(_, w)| nav.swbf2_ground_waiting(&w.0)).map(|(i, _)| i).collect();
    assert!(still.is_empty(), "walks passed over: {still:?}");
}

/// The same seven waiting walks, but on the next tick the sixth finds rays enough for its own check: it still waits
/// behind the older walks, and only the oldest starts. (Before, it used the rays left over and started ahead of the
/// five walks waiting before it.)
#[test]
fn a_younger_waiting_walk_with_rays_to_spare_does_not_start_ahead_of_older_ones() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "branchCount":1,
        "hubs":[
            {"position":[0,0,0],"radius":12,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"position":[80,0,0],"radius":3,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}
        ],
        "arcs":[{"start":0,"end":1,"filterFlags":1}]
    },"barriers":[]}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let goal = Vec3::new(6.0, 0.0, 0.0);
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    let mut walks: Vec<_> = (0..7u32).map(|seed| {
        let ctrl = nav.new_control();
        let mut h = Swbf2GroundGoto::new(ctrl);
        let mut world = TestWorld::new(10 + seed);
        world.no_drop_rays = true;
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, goal, GotoMode::Route);
        (ctrl, h, unit, world)
    }).collect();
    walks[5].3.no_drop_rays = false;
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    for (_, h, unit, world) in walks.iter_mut().rev() {
        nav.swbf2_ground_tick(h, unit, world, 1.0 / 60.0);
    }
    let started: Vec<usize> = walks.iter().filter(|w| w.1.cursor.is_some()).map(|w| w.0).collect();
    assert_eq!(started, [walks[0].0], "only the oldest");
    assert!(walks[5].1.cursor.is_none() && nav.swbf2_ground_waiting(&walks[5].1));
}

#[test]
fn a_downward_jump_aims_for_the_middle_of_the_landing() {
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[14,0,0],"radius":4},{"position":[60,0,0],"radius":3}],
        "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true,"jump":true},{"start":1,"end":2,"filterFlags":1}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(31);
    world.landing = Some(-8.);
    world.pursuit = true;
    let mut unit = make_soldier(1, Vec3::default(), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60., -8., 0.), GotoMode::Route);
    unit.position.x = 4.;
    let intent = nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world);
    assert!(intent.jump);
    let leg = nav.swbf2.as_ref().unwrap().legs[h.control].unwrap();
    assert_eq!(leg.end, Vec3::new(14., -8., 0.));
    assert_eq!(intent.jet_direction.flatten(), Some(Vec3::new(1., 0., 0.)));
}

#[test]
fn a_one_way_jump_over_a_low_rail_requires_a_landing_on_the_lower_deck() {
    let launch = |level, pit, pursuit| {
        let data = json::parse_bytes(br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":2},{"position":[14,0,0],"radius":2}],
            "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true,"jump":true}]
        }}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(31);
        world.landing = Some(level);
        world.pursuit = pursuit;
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(14., 0., 0.), GotoMode::Route);
        unit.position.x = 4.;
        if pit { world.pits.push([9., -5., 11., 5.]); }
        nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world).jump
    };
    assert!(launch(-8., false, true));
    assert!(!launch(-8., false, false));
    assert!(!launch(-8., true, true));
    assert!(!launch(-30., false, true));
}

/// A map's one-way jump off a tower: the ground right below lies deeper than a foot jump's own landing check looks, and
/// nothing between the edge and the landing can be stood on. Any soldier takes it, flag or no flag.
#[test]
fn a_one_way_jump_off_a_tower_is_taken_down_to_its_landing_only() {
    let launch = |level, pit| {
        let data = json::parse_bytes(br#"{"schema":2,"plan":{
            "hubs":[{"position":[0,0,0],"radius":2},{"position":[8.5,0,0],"radius":0.4},{"position":[30,0,0],"radius":2}],
            "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true,"jump":true},{"start":1,"end":2,"filterFlags":1}]
        },"barriers":[{"sourceIndex":0,"name":"tower","enabled":true,"xfrm":[1,0,0,0,1,0,0,0,1,7.5,0,0],"size":[0.9,0,3],"flags":1}]}"#).unwrap();
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(31);
        world.landing = Some(level);
        let mut unit = make_soldier(1, Vec3::default(), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(30., 0., 0.), GotoMode::Route);
        unit.position.x = 4.95;
        if pit { world.pits.push([8., -5., 11., 5.]); }
        nav.swbf2_navigation_input(h.control, &mut unit, 1. / 60., None, true, &mut world).jump
    };
    assert!(launch(-8., false), "the landing is in the margin of the tower's barrier");
    assert!(!launch(-8., true), "no floor at the landing");
    assert!(!launch(-13., false), "deeper than two drops");
}

#[test]
fn a_2005_jump_arc_waits_for_edge_launches_toward_landing_and_aborts_unlandable_chasms() {
    // Valid 3 m gap (x = 5..8) on a 12 m jump arc: must not jump early from x = 0,
    // and must jump with a directed horizontal vector toward the landing at the rim (x = 4).
    let valid_data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[12,0,0],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true,"jump":true}]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&valid_data, None, None, Default::default()).unwrap();
    let mut world = TestWorld::new(31);
    world.deck = Some([-5.0, -5.0, 20.0, 5.0]);
    world.pits.push([5.0, -5.0, 8.0, 5.0]);
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(12.0, 0.0, 0.0), GotoMode::Route);
    let early = nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, true, &mut world);
    assert!(!early.jump, "must not jump 5 m before the gap");
    unit.position = Vec3::new(4.0, 0.0, 0.0);
    let at_rim = nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, true, &mut world);
    assert!(at_rim.jump, "must jump at the rim of a landable 3 m gap");
    let dir = at_rim.jet_direction.flatten().expect("jump arc must emit a directed launch vector");
    let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    let (dx, dz) = (wp.x - unit.position.x, wp.z - unit.position.z);
    let len = v8math::hypot(dx, dz);
    assert!(
        dir.x > 0.9 && (dir.x - dx / len).abs() < 1e-5 && (dir.z - dz / len).abs() < 1e-5,
        "launch must point toward landing waypoint {wp:?}: {dir:?}"
    );

    // Unlandable 10 m chasm (x = 5..15) on an 18 m jump arc: must refuse the jump and stop at the rim.
    let chasm_data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[{"position":[0,0,0],"radius":2},{"position":[18,0,0],"radius":2}],
        "arcs":[{"start":0,"end":1,"filterFlags":1,"oneWay":true,"jump":true}]
    }}"#).unwrap();
    let mut nav2 = MapNavigation::new_swbf2(&chasm_data, None, None, Default::default()).unwrap();
    let mut world2 = TestWorld::new(32);
    world2.deck = Some([-5.0, -5.0, 25.0, 5.0]);
    world2.pits.push([5.0, -5.0, 15.0, 5.0]);
    let mut unit2 = make_soldier(2, Vec3::new(0.0, 0.0, 0.0), false);
    let mut h2 = Swbf2GroundGoto::new(nav2.new_control());
    nav2.swbf2_ground_goto(&mut h2, &mut unit2, &mut world2, Vec3::new(18.0, 0.0, 0.0), GotoMode::Route);
    unit2.position = Vec3::new(4.0, 0.0, 0.0);
    let aborted = nav2.swbf2_navigation_input(h2.control, &mut unit2, 1.0 / 60.0, None, true, &mut world2);
    assert!(!aborted.jump, "must not jump across an unlandable 10 m chasm");
    assert!(!nav2.controls[h2.control].request.valid, "must halt immediately at the rim");
    assert!(nav2.swbf2.as_ref().unwrap().legs[h2.control].unwrap().barrier_blocked);
}

#[test]
fn landing_stick_reprojects_planning_plane_waypoint_height_instead_of_braking_backward() {
    let data = json::parse_bytes(br#"{"schema":2}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    let mut world = TestWorld::new(41);
    world.flat = true;
    // Waypoint sits on a planning plane at y = -73 while the soldier jumps across y = 0.
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(0.0, -73.0, 4.0), GotoMode::Straight);
    unit.soldier.as_mut().unwrap().air = Air::Jump;
    unit.position = Vec3::new(0.0, 0.5, 0.0);
    unit.velocity = Vec3::new(0.0, 6.0, 4.0);
    let intent = nav.swbf2_navigation_input(h.control, &mut unit, 1.0 / 60.0, None, true, &mut world);
    assert!(
        intent.forward > 0.0,
        "planning-plane hub y = -73 must not make landing_stick brake backward: {intent:?}"
    );
}

#[test]
fn a_sampled_hub_waypoint_over_a_pit_snaps_back_to_the_supported_hub_center() {
    // Narrow bridge (z in -1.5..1.5); middle hub has radius 5 extending far out over the pit.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,0,0],"radius":1},
            {"position":[15,0,0],"radius":5},
            {"position":[35,0,0],"radius":1}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":1,"end":2,"filterFlags":1}
        ]
    }}"#).unwrap();
    for seed in 1..20u32 {
        let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
        let mut world = TestWorld::new(seed);
        world.deck = Some([-5.0, -1.5, 40.0, 1.5]);
        let mut unit = make_soldier(1, Vec3::new(0.0, 0.0, 0.0), false);
        let mut h = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(35.0, 0.0, 0.0), GotoMode::Route);
        let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
        assert!(
            wp.z.abs() <= 1.5,
            "seed {seed}: hub waypoint must stay on the bridge instead of hanging over the pit: {wp:?}"
        );
    }
}

#[test]
fn a_corridor_start_whose_first_hub_crosses_a_pit_switches_ends_or_fails_safely() {
    // Wide corridor between Hub 0 (0,0,0, r=6) and Hub 1 (20,0,0, r=6): a soldier at (10, 0, 4)
    // attaches with kind == 2 (inside corridor). A pit between (10, 4) and Hub 1 (20, 0) must
    // divert the route to Hub 0; pits toward both ends must fail instead of marching into a pit.
    let data = json::parse_bytes(br#"{"schema":2,"plan":{
        "hubs":[
            {"position":[0,0,0],"radius":6},
            {"position":[20,0,0],"radius":6},
            {"position":[60,0,0],"radius":3}
        ],
        "arcs":[
            {"start":0,"end":1,"filterFlags":1},
            {"start":1,"end":2,"filterFlags":1}
        ]
    }}"#).unwrap();
    let mut nav = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let start = Vec3::new(10.0, 0.0, 4.0);
    assert_eq!(
        nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().attach_2d(start, 1, false).kind,
        2,
        "start must lie inside the tapered corridor"
    );
    let mut world = TestWorld::new(51);
    world.pits.push([12.0, 1.0, 18.0, 5.0]);
    let mut unit = make_soldier(1, start, false);
    let mut h = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2_ground_goto(&mut h, &mut unit, &mut world, Vec3::new(60.0, 0.0, 0.0), GotoMode::Route);
    assert!(!h.failed && nav.control_following(h.control));
    let wp = nav.controls[h.control].executor.as_ref().unwrap().waypoint;
    assert!(wp.x < 7.0, "corridor start over pit toward Hub 1 must switch to Hub 0: {wp:?}");

    // With pits blocking both ends of the corridor and no other hub clear, the route must fail cleanly.
    let mut nav2 = MapNavigation::new_swbf2(&data, None, None, Default::default()).unwrap();
    let mut world2 = TestWorld::new(52);
    world2.pits.push([12.0, 1.0, 18.0, 5.0]);
    world2.pits.push([2.0, 1.0, 8.0, 5.0]);
    world2.pits.push([10.0, -2.0, 58.0, 2.0]);
    let mut unit2 = make_soldier(2, start, false);
    let mut h2 = Swbf2GroundGoto::new(nav2.new_control());
    nav2.swbf2_ground_goto(&mut h2, &mut unit2, &mut world2, Vec3::new(60.0, 0.0, 0.0), GotoMode::Route);
    assert!(h2.failed, "corridor start with pits blocking every reachable hub must fail cleanly");
}
