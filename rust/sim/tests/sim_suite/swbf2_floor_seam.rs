//! Synthetic 2005 soldier movement tests for narrow sub-diameter floor seams
//! and negative controls (cliff edges, wider pits, steep slopes).

use bfe_content::{
    bvh::{build, Positions},
    collision::{mask, triangle_bounds, MapCollision},
};
use bfe_family::GameFamily;
use bfe_sim::{
    collision::{CollisionOwner, State as CollisionState},
    movement::{
        soldier::{
            swbf2::{
                Actions, ControlSpeed, State as ProfileState, Step, Tuning,
                DEFAULT_GETUP_BACK_SECONDS, DEFAULT_GETUP_FRONT_SECONDS,
            },
            Input, Mover, Posture, V3,
        },
        MovementOwner,
    },
};

const DT: f64 = 1.0 / 60.0;

fn swbf2_tuning() -> Tuning {
    let speed = |forward, strafe, turn| ControlSpeed { forward, strafe, turn };
    Tuning {
        stand: speed(1.0, 1.0, 1.0),
        crouch: speed(0.5, 0.5, 1.0),
        sprint: speed(1.75, 0.4, 0.5),
        jump: speed(0.04, 0.04, 0.4),
        jet: speed(0.8, 0.65, 0.4),
        jetpack: None,
        roll: speed(0.0, 0.0, 0.4),
        tumble: speed(0.0, 0.0, 0.2),
        sprint_accelerate_time: 0.25,
        energy_capacity: 60.0,
        energy_floor: 0.0,
        energy_restore: 6.0,
        energy_restore_idle: 9.0,
        energy_drain_sprint: 16.0,
        energy_min_sprint: 8.0,
        energy_cost_jump: 2.0,
        energy_cost_jump_sprint: None,
        energy_cost_roll: 12.0,
        jump_height: 2.0,
        jump_forward_speed_factor: 1.25,
        jump_strafe_speed_factor: 0.75,
        roll_speed_factor: 2.0,
        roll_frames: 20,
        recover_from_tumble: false,
        getup_front_seconds: DEFAULT_GETUP_FRONT_SECONDS,
        getup_back_seconds: DEFAULT_GETUP_BACK_SECONDS,
    }
}

struct MeshBuilder {
    positions: Vec<f32>,
    indices: Vec<u32>,
    polygons: Vec<u32>,
    next_poly: u32,
}

impl MeshBuilder {
    fn new() -> Self {
        Self { positions: Vec::new(), indices: Vec::new(), polygons: Vec::new(), next_poly: 0 }
    }

    fn quad(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) {
        let base = (self.positions.len() / 3) as u32;
        for v in [a, b, c, d] {
            self.positions.extend_from_slice(&v);
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        self.polygons.push(self.next_poly);
        self.polygons.push(self.next_poly);
        self.next_poly += 1;
    }

    fn slab(&mut self, x0: f32, x1: f32, z0: f32, z1: f32, top_y: f32, bottom_y: f32) {
        // Top cap and four vertical side walls.
        self.quad([x0, top_y, z0], [x0, top_y, z1], [x1, top_y, z1], [x1, top_y, z0]);
        self.quad([x0, bottom_y, z0], [x0, top_y, z0], [x1, top_y, z0], [x1, bottom_y, z0]);
        self.quad([x1, bottom_y, z1], [x1, top_y, z1], [x0, top_y, z1], [x0, bottom_y, z1]);
        self.quad([x0, bottom_y, z1], [x0, top_y, z1], [x0, top_y, z0], [x0, bottom_y, z0]);
        self.quad([x1, bottom_y, z0], [x1, top_y, z0], [x1, top_y, z1], [x1, bottom_y, z1]);
    }

    fn install(self) -> (u32, CollisionState) {
        let tri_count = self.indices.len() / 3;
        let map = MapCollision {
            tri_bounds: triangle_bounds(&self.positions, &self.indices),
            grid: None,
            positions: self.positions.into(),
            indices: self.indices.into(),
            polygons: self.polygons.into(),
            masks: vec![mask::ALL; tri_count].into(),
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -200.0,
        };
        let bvh = build(Positions::F32(&map.positions), &map.indices);
        let mut owner = CollisionOwner::new();
        let installed = bfe_content::install::install(&mut owner, &map, &bvh, None).expect("install");
        (installed.world, owner.state)
    }
}

struct Rig {
    collision: CollisionState,
    movement: MovementOwner,
    id: u32,
    tuning: Tuning,
    state: ProfileState,
}

impl Rig {
    fn new(world: u32, collision: CollisionState) -> Self {
        let tuning = swbf2_tuning();
        let mut movement = MovementOwner::new();
        movement.select_family(GameFamily::Swbf2).unwrap();
        let id = movement.new_mover(world as usize, |mover| {
            mover.grounded = true;
            mover.max_speed = 7.0;
            mover.max_strafe = 5.0;
            mover.dive_time = 0.6;
        });
        Self { collision, movement, id, tuning, state: ProfileState::new(&tuning) }
    }

    fn place(&mut self, pos: V3, yaw: f64) {
        self.state = ProfileState::new(&self.tuning);
        let m = self.movement.mover(self.id);
        m.position = pos;
        m.settled = pos;
        m.velocity = V3::ZERO;
        m.aim_yaw = yaw;
        m.grounded = true;
        m.posture = Posture::Stand;
        for _ in 0..10 {
            self.tick(Input::default(), Actions::default());
        }
    }

    fn tick(&mut self, input: Input, actions: Actions) {
        self.movement
            .advance_profiled(
                &mut self.collision,
                self.id,
                &input,
                DT,
                Some(Step {
                    override_: None,
                    actions,
                    tuning: &self.tuning,
                    state: &mut self.state,
                }),
            )
            .unwrap();
    }

    fn mover(&mut self) -> &mut Mover {
        self.movement.mover(self.id)
    }
}

/// Three walkable floors meeting around a triangular cusp pocket with inscribed
/// radius 0.567 m (diameter 1.134 m, narrower than the 1.140 m soldier lower
/// sphere): two thick slabs (west and north-west) and one zero-thickness sloped
/// curb on the east side rising from y = 0 to y = 1.
fn cusp_pocket_world() -> (u32, CollisionState) {
    let mut b = MeshBuilder::new();
    // West thick slab: edge along x = -0.567 from z = -8 to z = +8.
    b.slab(-10.0, -0.567, -8.0, 8.0, 0.0, -4.0);
    // North thick slab: edge along z = +0.567 from x = -10 to x = +10.
    b.slab(-10.0, 10.0, 0.567, 10.0, 0.0, -4.0);
    // South approach slab so the pocket is closed on the south at z = -0.567
    // (forming a 1.134 m square/triangular pocket centered at (0, 0, 0)).
    b.slab(-10.0, 10.0, -10.0, -0.567, 0.0, -4.0);
    // East zero-thickness walkable sloped curb starting at x = +0.567, y = 0
    // and rising east to x = +2.8, y = 1.0 (matches sloped curb topology).
    b.quad(
        [0.567, 0.0, -10.0],
        [0.567, 0.0, 10.0],
        [2.8, 1.0, 10.0],
        [2.8, 1.0, -10.0],
    );
    b.install()
}

/// Narrow triangular cusp pocket (no south slab: west slab angled slightly NW,
/// east zero-thickness sloped curb angled slightly NE, north-west slab closing
/// the cusp) with exact inscribed radius 0.567 m centered near (0, 0, 0).
fn wedge_cusp_world() -> (u32, CollisionState) {
    let mut b = MeshBuilder::new();
    // South-west thick slab whose eastern rim runs from (-0.25, -4.0) to (-0.567, 0.0) to (-0.90, 4.0)
    // Top cap at y = 0 and vertical wall down to y = -4.
    b.quad([-10.0, 0.0, -8.0], [-10.0, 0.0, 8.0], [-0.567, 0.0, 8.0], [-0.567, 0.0, -8.0]);
    b.quad([-0.567, -4.0, -8.0], [-0.567, 0.0, -8.0], [-0.567, 0.0, 8.0], [-0.567, -4.0, 8.0]);
    // North thick slab closing the cusp at z = +0.567 (top cap y = 0, wall y = -4..0).
    b.slab(-10.0, 10.0, 0.567, 25.0, 0.0, -4.0);
    // East zero-thickness walkable sloped curb starting at x = +0.567, y = 0 rising east.
    b.quad(
        [0.567, 0.0, -8.0],
        [0.567, 0.0, 8.0],
        [2.8, 1.0, 8.0],
        [2.8, 1.0, -8.0],
    );
    // South bridge deck up to z = -2.5 so soldier starts on flat floor and walks north down the seam.
    b.slab(-10.0, 10.0, -10.0, -2.5, 0.0, -4.0);
    b.install()
}

#[test]
fn swbf2_soldier_bridges_sub_diameter_cusp_pocket_in_all_modes() {
    // 1. Walk straight north down the 1.134 m seam into the cusp pocket.
    {
        let (world, col) = wedge_cusp_world();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 0.02, -4.0), 0.0);
        let mut min_y = 0.0f64;
        for _ in 0..100 {
            rig.tick(Input { forward: 1.0, ..Input::default() }, Actions::default());
            if rig.mover().position.y < min_y {
                min_y = rig.mover().position.y;
            }
        }
        let end = rig.mover().position;
        assert!(
            min_y > -0.25 && end.z > 3.0 && end.y > -0.1,
            "standing walk fell into sub-diameter seam: min_y={min_y:.3}, end={end:?}"
        );
    }

    // 2. Crouch walk straight north across the same seam.
    {
        let (world, col) = wedge_cusp_world();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 0.02, -4.0), 0.0);
        let mut min_y = 0.0f64;
        for i in 0..180 {
            rig.tick(
                Input { forward: 1.0, crouch: i == 0, ..Input::default() },
                Actions::default(),
            );
            if rig.mover().position.y < min_y {
                min_y = rig.mover().position.y;
            }
        }
        let end = rig.mover().position;
        assert!(
            min_y > -0.25 && end.z > 2.0 && end.y > -0.1,
            "crouch walk fell into sub-diameter seam: min_y={min_y:.3}, end={end:?}"
        );
    }

    // 3. Roll forward across the same seam.
    {
        let (world, col) = wedge_cusp_world();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 0.02, -3.5), 0.0);
        let mut min_y = 0.0f64;
        for i in 0..100 {
            let roll = i == 20;
            rig.tick(
                Input { forward: 1.0, crouch: roll, ..Input::default() },
                Actions { roll, ..Actions::default() },
            );
            if rig.mover().position.y < min_y {
                min_y = rig.mover().position.y;
            }
        }
        let end = rig.mover().position;
        assert!(
            min_y > -0.25 && end.z > 2.0 && end.y > -0.1,
            "roll fell into sub-diameter seam: min_y={min_y:.3}, end={end:?}"
        );
    }

    // 4. Stop motionless directly over the pocket center, then walk out.
    {
        let (world, col) = cusp_pocket_world();
        let mut rig = Rig::new(world, col);
        // Offset z by -0.15 so the lower sphere (z = +0.15) sits centered at (0, 0).
        rig.place(V3::new(0.0, 0.02, -0.15), 0.0);
        let mut min_y = 0.0f64;
        for _ in 0..60 {
            rig.tick(Input::default(), Actions::default());
            if rig.mover().position.y < min_y {
                min_y = rig.mover().position.y;
            }
        }
        assert!(min_y > -0.25, "stationary soldier fell through cusp pocket: min_y={min_y:.3}");
        for _ in 0..60 {
            rig.tick(Input { forward: 1.0, ..Input::default() }, Actions::default());
            if rig.mover().position.y < min_y {
                min_y = rig.mover().position.y;
            }
        }
        let end = rig.mover().position;
        assert!(
            min_y > -0.25 && end.z > 2.0 && end.y > -0.1,
            "soldier could not walk out of cusp pocket: min_y={min_y:.3}, end={end:?}"
        );
    }

    // 4. Jump up and land directly onto the cusp pocket center.
    {
        let (world, col) = cusp_pocket_world();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 0.02, -0.15), 0.0);
        rig.tick(Input { jump: true, ..Input::default() }, Actions::default());
        let mut peak_y = 0.0f64;
        let mut min_y = 0.0f64;
        for _ in 0..120 {
            rig.tick(Input::default(), Actions::default());
            let y = rig.mover().position.y;
            if y > peak_y {
                peak_y = y;
            }
            if y < min_y {
                min_y = y;
            }
        }
        let end = rig.mover().position;
        assert!(peak_y > 1.0, "jump did not leave ground: peak_y={peak_y:.3}");
        assert!(
            min_y > -0.25 && end.y > -0.1 && rig.mover().grounded,
            "jump landing fell through cusp pocket: min_y={min_y:.3}, end={end:?}, g={}",
            rig.mover().grounded
        );
    }
}

#[test]
fn swbf2_soldier_still_falls_off_cliffs_into_wide_pits_and_slides_on_steep_slopes() {
    // 1. Straight cliff edge: walking past z = 0 must fall cleanly.
    {
        let mut b = MeshBuilder::new();
        b.slab(-10.0, 10.0, -10.0, 0.0, 0.0, -4.0);
        let (world, col) = b.install();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 0.02, -2.0), 0.0);
        for _ in 0..90 {
            rig.tick(Input { forward: 1.0, ..Input::default() }, Actions::default());
        }
        let end = rig.mover().position;
        assert!(end.y < -3.0, "soldier floated over straight cliff edge: end={end:?}");
    }

    // 2. Wide 1.60 m pit (> soldier diameter): standing over center must fall down.
    {
        let mut b = MeshBuilder::new();
        b.slab(-10.0, -0.80, -10.0, 10.0, 0.0, -4.0);
        b.slab(0.80, 10.0, -10.0, 10.0, 0.0, -4.0);
        b.slab(-0.80, 0.80, -10.0, -0.80, 0.0, -4.0);
        b.slab(-0.80, 0.80, 0.80, 10.0, 0.0, -4.0);
        let (world, col) = b.install();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 0.02, -0.15), 0.0);
        for _ in 0..60 {
            rig.tick(Input::default(), Actions::default());
        }
        let end = rig.mover().position;
        assert!(end.y < -2.0, "soldier did not fall into 1.60 m wide pit: end={end:?}");
    }

    // 3. Steep 60-degree ramp (normal.y = 0.5 <= GROUND_NORMAL): must slide down.
    {
        let mut b = MeshBuilder::new();
        // Plane rising +1.732 m in y per 1 m in z (60 deg slope).
        b.quad([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 17.32, 10.0], [-5.0, 17.32, 10.0]);
        let (world, col) = b.install();
        let mut rig = Rig::new(world, col);
        rig.place(V3::new(0.0, 8.66 + 0.2, 5.0), 0.0);
        for _ in 0..90 {
            rig.tick(Input::default(), Actions::default());
        }
        let end = rig.mover().position;
        assert!(end.y < 5.0, "soldier stuck on 60-degree slope: end={end:?}");
    }

    // 4. Falling underneath a thin bridge deck (entire body below y = 0)
    // must keep falling and never snap up onto the deck.
    {
        let mut b = MeshBuilder::new();
        b.quad([-5.0, 0.0, -5.0], [-5.0, 0.0, 5.0], [5.0, 0.0, 5.0], [5.0, 0.0, -5.0]);
        let (world, col) = b.install();
        let mut rig = Rig::new(world, col);
        let m = rig.mover();
        m.position = V3::new(0.0, -2.20, 0.0);
        m.settled = m.position;
        m.velocity = V3::new(0.0, -2.0, 0.0);
        m.grounded = false;
        for _ in 0..30 {
            rig.tick(Input::default(), Actions::default());
        }
        let end = rig.mover().position;
        assert!(end.y < -4.0, "soldier snapped up through thin deck from below: end={end:?}");
    }
}

#[test]
fn swbf1_movement_remains_unaffected_by_2005_seam_bridge() {
    let (world, mut col) = cusp_pocket_world();
    let mut movement = MovementOwner::new();
    movement.select_family(GameFamily::Swbf1).unwrap();
    let id = movement.new_mover(world as usize, |mover| {
        mover.grounded = true;
        mover.max_speed = 7.0;
        mover.max_strafe = 5.0;
        mover.dive_time = 0.6;
        mover.position = V3::new(0.0, 0.02, -0.15);
        mover.settled = mover.position;
    });
    for _ in 0..45 {
        movement
            .advance(&mut col, id, &Input::default(), DT)
            .unwrap();
    }
    assert!(
        movement.mover(id).position.y < -1.0,
        "2004 soldier movement should stay untouched by the 2005 seam bridge: end={:?}",
        movement.mover(id).position
    );
}
