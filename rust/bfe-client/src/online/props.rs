//! The placed buildings' collision bodies in the client's own collision world:
//! command posts, health and ammunition stations, doors, animated props and
//! turret buildings. The world gives each of them a body per look (built,
//! destroyed, unbuilt); without the same bodies here the player's predicted
//! soldier walks through what the world stops him at, and is pulled back.
use super::receiver::Receiver;
use bfe_content::{content::Content, Value};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::collision::CollisionOwner;
use three::Matrix4;

fn read_prop_matrix(desc: &Value) -> [f64; 16] {
    if let Some(arr) = desc.get("matrix").and_then(Value::as_array).filter(|a| a.len() >= 16) {
        std::array::from_fn(|k| arr[k].as_f64().unwrap_or(if k % 5 == 0 { 1.0 } else { 0.0 }))
    } else {
        Matrix4::default().elements
    }
}

pub(crate) fn transform_aabb(lo: [f64; 3], hi: [f64; 3], m: &[f64; 16]) -> [f64; 6] {
    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    for ix in 0..2 {
        let x = if ix == 0 { lo[0] } else { hi[0] };
        for iy in 0..2 {
            let y = if iy == 0 { lo[1] } else { hi[1] };
            for iz in 0..2 {
                let z = if iz == 0 { lo[2] } else { hi[2] };
                let wx = m[0] * x + m[4] * y + m[8] * z + m[12];
                let wy = m[1] * x + m[5] * y + m[9] * z + m[13];
                let wz = m[2] * x + m[6] * y + m[10] * z + m[14];
                bmin[0] = bmin[0].min(wx);
                bmin[1] = bmin[1].min(wy);
                bmin[2] = bmin[2].min(wz);
                bmax[0] = bmax[0].max(wx);
                bmax[1] = bmax[1].max(wy);
                bmax[2] = bmax[2].max(wz);
            }
        }
    }
    [bmin[0], bmin[1], bmin[2], bmax[0], bmax[1], bmax[2]]
}

struct Building {
    /// Source prop instance index in `props.json["instances"]`.
    instance: usize,
    /// Its place in the compact list of live buildings a turret record names.
    live: Option<usize>,
    /// True for 2005 props driven by world animations (model-space collision).
    world_animated: bool,
    /// A visible asteroid can still explicitly disable its collision.
    collidable: bool,
    /// The kernels of its built, destroyed and unbuilt looks.
    looks: [Option<u32>; 3],
    /// Local AABB per look for updating world-animated moving bodies.
    local_bounds: [Option<([f64; 3], [f64; 3])>; 3],
    /// A ground battle's animated prop: its object in `Props::ground_anims`.
    anim_object: Option<usize>,
}
pub struct Props {
    rows: Vec<Building>,
    scripted: std::ops::Range<usize>,
    /// For each Space building (the battle's building order), its row here.
    space_rows: Vec<Option<usize>>,
    /// A 2005 battle on the ground: its proximity doors' bodies follow the
    /// door states the receiver holds.
    ground_doors: bool,
    /// A 2005 ground battle's world animations: its animated props' bodies
    /// follow the group clocks the server sends.
    ground_anims: Option<Box<bfe_sim::space::world_anim::SpaceWorldAnims>>,
}
/// A world-animated building's bodies: its prop instance and, per look, the
/// body and its local box.
pub type AnimatedBodies = (usize, [Option<(u32, [f64; 3], [f64; 3])>; 3]);
impl Props {
    /// The bodies of the buildings world animations move (the frigates).
    pub fn animated_bodies(&self) -> Vec<AnimatedBodies> {
        self.rows.iter().filter(|b| b.world_animated).map(|b| {
            (b.instance, std::array::from_fn(|look| Some((b.looks[look]?, b.local_bounds[look]?.0, b.local_bounds[look]?.1))))
        }).collect()
    }
    pub fn built_body(&self, building: usize) -> Option<u32> {
        self.rows.iter().find(|row| row.live == Some(building))?.looks[0]
    }
    /// Identify the live building only when the ray hit its intact collision mesh.
    pub fn building_for_body(&self, body: u32) -> Option<usize> {
        self.rows.iter().find(|row| row.looks[0] == Some(body))?.live
    }

    #[cfg(test)]
    pub(crate) fn for_test_buildings(entries: &[(usize, u32)]) -> Self {
        let rows = entries
            .iter()
            .map(|&(live, built)| Building {
                instance: live,
                live: Some(live),
                world_animated: false,
                collidable: true,
                looks: [Some(built), None, None],
                local_bounds: [None; 3],
                anim_object: None,
            })
            .collect();
        Self { rows, scripted: 0..0, space_rows: Vec::new(), ground_doors: false, ground_anims: None }
    }

    /// Every building's bodies, in instance order and look order, as the
    /// world makes them. Only a building's first look is enabled: unbuilt
    /// where it starts that way, else built.
    pub fn new(collision: &mut CollisionOwner, world: u32, content: &Content) -> Result<Self, String> {
        let instances = content.battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Value::as_array).unwrap_or(&[]);
        let live = bfe_sim::world::admit::rows::props::live_sources(&content.battle);
        let scripted = bfe_sim::wire::world_anim::asteroids::ids(&content.battle, live.len())?;
        let mut trees = bfe_sim::world::admit::fleet::PropTreeCache::default();
        let mut serial = collision.state.bodies.len() as f64;
        let mut rows = Vec::new();
        for prop in &content.prop_bodies {
            let desc = instances.get(prop.instance).ok_or("a prop body names no instance")?;
            let live_id = live.iter().position(|source| *source == prop.instance);
            // Match configure_swbf2_props for every live building. Doors
            // keep their separate proximity and animation rules.
            let collidable = live_id.is_none() || content.battle.family != bfe_content::GameFamily::Swbf2
                || bfe_sim::world::admit::sequence::swbf2_odf_collidable(desc);
            let first = if desc.get("unbuilt").is_some_and(Value::truthy) { 2 } else { 0 };
            let inst_matrix = if prop.world_animated { read_prop_matrix(desc) } else { Matrix4::default().elements };
            let mut looks = [None; 3];
            let mut local_bounds = [None; 3];
            for (look, shape) in [&prop.built, &prop.destroyed, &prop.unbuilt].into_iter().enumerate() {
                let Some(shape) = shape else { continue };
                let installed = trees.install_look(collision, desc, look, prop.world_animated, shape);
                let body = collision.body_new(installed.tree, u32::from(prop.world_animated));
                if body < 0 {
                    return Err("the collision world has no room for a prop".into());
                }
                let body = body as u32;
                let det = Matrix4 { elements: inst_matrix }.determinant();
                collision.state.bodies[body as usize].prop = prop.world_animated;
                collision.state.bodies[body as usize].prop_closed =
                    prop.world_animated && det > 0.0 && installed.closed_outward;
                serial += 1.;
                collision.state.bodies[body as usize].offset = serial * 16777216.;
                let (lo, hi) = (installed.local_min, installed.local_max);
                if prop.world_animated {
                    let world_box = transform_aabb(lo, hi, &inst_matrix);
                    let mut inv = Matrix4 { elements: inst_matrix };
                    inv.invert();
                    let io = collision.io_mut();
                    io[20..26].copy_from_slice(&world_box);
                    io[26..42].copy_from_slice(&inst_matrix);
                    io[42..58].copy_from_slice(&inv.elements);
                } else {
                    let io = collision.io_mut();
                    io[20..23].copy_from_slice(&lo);
                    io[23..26].copy_from_slice(&hi);
                }
                collision.body_set(body);
                let w = &mut collision.state.worlds[world as usize];
                w.order.push(body);
                w.version += 1;
                collision.enable_body(body, collidable && look == first);
                looks[look] = Some(body);
                local_bounds[look] = Some((lo, hi));
            }
            rows.push(Building {
                instance: prop.instance,
                live: live_id,
                world_animated: prop.world_animated,
                collidable,
                looks,
                local_bounds,
                anim_object: None,
            });
        }
        let ground_doors = content.battle.family == bfe_content::GameFamily::Swbf2 && content.collision.has_terrain;
        let ground_anims = (content.battle.family == bfe_content::GameFamily::Swbf2 && rows.iter().any(|b| b.world_animated))
            .then(|| Box::new(bfe_sim::space::build_space_world_anims(&content.battle, &[], &[]).0));
        if let Some(anims) = &ground_anims {
            for row in rows.iter_mut().filter(|b| b.world_animated) {
                row.anim_object = anims.objects.iter().position(|o| o.prop_instance == row.instance);
            }
        }
        Ok(Self { rows, scripted, space_rows: Vec::new(), ground_doors, ground_anims })
    }
    /// Binds a Space battle's buildings (their prop instances, in the battle's
    /// building order) to the rows here, so their looks follow the server's.
    pub fn bind_space_buildings(&mut self, instances: impl Iterator<Item = usize>) {
        self.space_rows = instances.map(|instance| self.rows.iter().position(|b| b.instance == instance)).collect();
    }
    fn follow_doors(&self, doors: &[bfe_sim::space::SpaceDoorSnapshot], collision: &mut CollisionOwner) {
        for door in doors {
            if let Some(kernel) = self
                .rows
                .iter()
                .find(|b| b.instance == door.instance)
                .and_then(|b| b.looks[0])
            {
                collision.enable_body(kernel, door.collidable);
            }
        }
    }
    /// A turret building's record says which look stands (0 unbuilt, 1
    /// built, 2 destroyed); its body follows.
    pub fn frame(&mut self, receiver: &Receiver, collision: &mut CollisionOwner) {
        for row in receiver.active().filter(|row| row[r::KIND] == k::TURRET as f64) {
            let Some(building) = self.rows.iter().find(|b| b.live == Some(row[r::BUILDING] as usize)) else {
                continue;
            };
            let shown = match row[r::STATE] as u32 {
                1 => 0,
                2 => 1,
                _ => 2,
            };
            for (look, kernel) in building.looks.iter().enumerate() {
                if let Some(kernel) = kernel {
                    collision.enable_body(*kernel, look == shown);
                }
            }
        }
        if receiver.space_online.is_none() {
            // In local Space scripted rocks follow their compact image too.
            // A building on the ground collides with the look its state
            // summary says stands, as on the server: a shield the mission
            // destroys at its start stops nobody. A turret's building sends
            // no summary (its record above says its look); a door's body
            // follows its door state below.
            for building in &self.rows {
                let Some(look) = building.live.and_then(|at| receiver.asteroid_look(&self.scripted, at)
                    .or_else(|| receiver.building_looks.get(at).copied().flatten())) else { continue };
                for (index, kernel) in building.looks.iter().enumerate() {
                    if let Some(kernel) = kernel {
                        collision.enable_body(*kernel, building.collidable && index == usize::from(look));
                    }
                }
            }
        }
        if let Some(space) = &receiver.space_online {
            // A Space building's collision is the body of the look its summary says stands
            // (a destroyed frigate with no destroyed shape has none), as on the server.
            for (slot, row) in self.space_rows.iter().enumerate() {
                let Some(row) = row.and_then(|r| self.rows.get(r)) else { continue };
                let Some(look) = row.live.and_then(|at| receiver.asteroid_look(&self.scripted, at))
                    .or_else(|| space.building_look(slot)) else { continue };
                for (index, kernel) in row.looks.iter().enumerate() {
                    if let Some(kernel) = kernel {
                        collision.enable_body(*kernel, row.collidable && index == usize::from(look));
                    }
                }
            }
            self.follow_doors(&space.door_states, collision);
            for building in &self.rows {
                if !building.world_animated {
                    continue;
                }
                let Some((live_matrix, live_inverse)) = space.world_anim_matrix(building.instance) else {
                    continue;
                };
                for (look, kernel) in building.looks.iter().enumerate() {
                    let (Some(kernel), Some((lo, hi))) = (*kernel, building.local_bounds[look]) else {
                        continue;
                    };
                    if let Some(body) = collision.state.bodies.get_mut(kernel as usize) {
                        if body.matrix != live_matrix {
                            body.bounds = transform_aabb(lo, hi, &live_matrix);
                            body.matrix = live_matrix;
                            body.inverse = live_inverse;
                        }
                    }
                }
            }
        } else if self.ground_doors {
            if let Some(states) = receiver.doors.latest() {
                self.follow_doors(states, collision);
            }
        }
        if receiver.space_online.is_none() {
            // The animated props stand where the newest clocks heard put them;
            // with none (a server that sends none, a new epoch before its
            // clocks, a removed record) where they were placed, as such a
            // server's own simulation has them.
            if let Some(anims) = self.ground_anims.as_deref_mut() {
                anims.pose_from_clocks(receiver.world_anim_clocks.as_deref().unwrap_or(&[]), receiver.clock.heard());
                for building in &self.rows {
                    let Some(object) = building.anim_object.and_then(|at| anims.objects.get(at)) else { continue };
                    for (look, kernel) in building.looks.iter().enumerate() {
                        let (Some(kernel), Some((lo, hi))) = (*kernel, building.local_bounds[look]) else { continue };
                        if let Some(body) = collision.state.bodies.get_mut(kernel as usize) {
                            if body.matrix != object.live_matrix {
                                body.bounds = transform_aabb(lo, hi, &object.live_matrix);
                                body.matrix = object.live_matrix;
                                body.inverse = object.live_inverse;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_intact_live_building_identifies_a_ray_hit() {
        let prop = |instance, live, looks| Building {
            instance, live, looks, world_animated: false, collidable: true, local_bounds: [None; 3], anim_object: None,
        };
        let props = Props {
            scripted: 0..0,
            rows: vec![
                prop(23, None, [Some(1), None, None]),
                prop(27, Some(4), [Some(2), Some(3), Some(5)]),
            ],
            space_rows: Vec::new(),
            ground_doors: false,
            ground_anims: None,
        };
        assert_eq!(props.building_for_body(2), Some(4));
        for body in [0, 1, 3, 5] {
            assert_eq!(props.building_for_body(body), None);
        }
    }

    /// Hoth's one-flag mission destroys its shields at its start: a client
    /// told so by their state summaries walks where they stood, as the
    /// server's soldier does, and one rebuilt stops him again.
    #[test]
    fn a_ground_building_collides_with_the_look_its_summary_says_stands() {
        let mut coll = CollisionOwner::new();
        let [built, destroyed, other] = [0, 1, 2].map(|_| coll.body_new(0, 0) as u32);
        for body in [built, other] {
            coll.enable_body(body, true);
        }
        let mut props = Props {
            scripted: 0..0,
            rows: vec![
                Building { instance: 3, live: Some(5), world_animated: false, collidable: true, looks: [Some(built), Some(destroyed), None], local_bounds: [None; 3], anim_object: None },
                Building { instance: 4, live: Some(6), world_animated: false, collidable: true, looks: [Some(other), None, None], local_bounds: [None; 3], anim_object: None },
            ],
            space_rows: Vec::new(),
            ground_doors: false,
            ground_anims: None,
        };
        let mut receiver = Receiver::new(serde_json::json!({}));
        let summary = |index: usize, state: &str| format!("[{index},\"{state}\",0,1,null,0,0,0,0,false,false]").into_bytes();
        receiver.receive_building_summary(200_005, &summary(5, "destroyed"));
        // A summary that names another number than its id, or no state, changes nothing.
        receiver.receive_building_summary(200_006, &summary(5, "destroyed"));
        receiver.receive_building_summary(200_006, &summary(6, "gone"));
        props.frame(&receiver, &mut coll);
        assert!(!coll.body_enabled(built) && coll.body_enabled(destroyed), "the destroyed look stands");
        assert!(coll.body_enabled(other), "a building without a summary keeps its body");
        receiver.receive_building_summary(200_005, &summary(5, "built"));
        props.frame(&receiver, &mut coll);
        assert!(coll.body_enabled(built) && !coll.body_enabled(destroyed), "rebuilt, it stops him again");
        receiver.receive_building_summary(200_006, &summary(6, "destroyed"));
        props.frame(&receiver, &mut coll);
        assert!(!coll.body_enabled(other), "destroyed without a destroyed shape, nothing stands");
    }

    // When a terrain battle's world animation
    // clocks clear (EPOCH_CHANGED or empty WORLD_ANIM removal), its animated
    // prop collision bodies return to base_matrix instead of staying stale.
    #[test]
    fn terrain_animated_prop_collision_resets_when_clocks_clear() {
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimClip, WorldAnimGroup, WorldAnimKey, WorldAnimations};
        use bfe_sim::space::world_anim::{AnimatedObject, SpaceWorldAnims};

        let mut coll = CollisionOwner::new();
        let body = coll.body_new(0, 1) as u32;
        let id = Matrix4::default().elements;
        coll.state.bodies[body as usize].matrix = id;
        coll.state.bodies[body as usize].inverse = id;
        coll.state.bodies[body as usize].bounds = [-1., -1., -1., 1., 1., 1.];

        let anims = WorldAnimations {
            clips: vec![WorldAnimClip {
                name: "slide".into(),
                duration: 1.0,
                looping: false,
                local_translation: false,
                positions: vec![
                    WorldAnimKey { time: 0.0, value: [0.0; 3], kind: 1, tangents: [0.0; 6] },
                    WorldAnimKey { time: 1.0, value: [10.0, 0.0, 0.0], kind: 1, tangents: [0.0; 6] },
                ],
                rotations: vec![WorldAnimKey { time: 0.0, value: [0.0; 3], kind: 1, tangents: [0.0; 6] }],
            }],
            groups: vec![WorldAnimGroup {
                name: "g".into(),
                default_on: false,
                stop_when_controlled: false,
                disable_hierarchies: false,
                bindings: vec![WorldAnimBinding { clip: "slide".into(), object: "gate".into() }],
            }],
            hierarchies: vec![],
        };
        let obj = AnimatedObject {
            name: "gate".into(),
            prop_instance: 5,
            base_matrix: id,
            base_inverse: id,
            prev_matrix: id,
            live_matrix: id,
            live_inverse: id,
            bodies: [None; 3],
        };
        let mut props = Props {
            scripted: 0..0,
            rows: vec![Building {
                instance: 5,
                live: None,
                world_animated: true,
                collidable: true,
                looks: [Some(body), None, None],
                local_bounds: [Some(([-1., -1., -1.], [1., 1., 1.])), None, None],
                anim_object: Some(0),
            }],
            space_rows: Vec::new(),
            ground_doors: false,
            ground_anims: Some(Box::new(SpaceWorldAnims::build(&anims, vec![obj]))),
        };
        let mut receiver = Receiver::new(serde_json::json!({}));
        receiver.clock.arrive(60.0, 1.0, 3.0).unwrap();
        receiver.world_anim_clocks = Some(vec![(0, 1, 0)]);
        props.frame(&receiver, &mut coll);
        assert!((coll.state.bodies[body as usize].matrix[12] - 10.0).abs() < 1e-9, "body moved to x=10");
        assert!((coll.state.bodies[body as usize].bounds[0] - 9.0).abs() < 1e-9);

        // Epoch change or empty WORLD_ANIM removal clears the clocks: collision returns to base_matrix.
        receiver.world_anim_clocks = None;
        props.frame(&receiver, &mut coll);
        assert_eq!(coll.state.bodies[body as usize].matrix, id, "body reset to base_matrix");
        assert_eq!(coll.state.bodies[body as usize].bounds, [-1., -1., -1., 1., 1., 1.]);
    }

    #[test]
    fn client_props_share_bvh_tree_across_moving_asteroids_with_independent_bodies_and_bounds() {
        check_asteroid_field("asteroid");
    }

    #[test]
    fn an_ordinary_building_without_collision_stays_disabled_beside_a_scripted_field() {
        check_asteroid_field("destructablebuilding");
    }

    fn check_asteroid_field(placed_base: &str) {
        use bfe_content::{
            battle::{Battle, FetchLog, SideFiles},
            content::Content,
            install::CollisionKernel,
            mission::{Policy, Query},
        };
        use std::rc::Rc;

        let cube_positions = |r: f32| -> [f32; 24] {
            [
                -r, -r, -r,  r, -r, -r,  r,  r, -r, -r,  r, -r,
                -r, -r,  r,  r, -r,  r,  r,  r,  r, -r,  r,  r,
            ]
        };
        let cube_indices: [u32; 36] = [
            0, 2, 1, 0, 3, 2,
            4, 5, 6, 4, 6, 7,
            0, 1, 5, 0, 5, 4,
            2, 7, 6, 2, 3, 7,
            0, 4, 7, 0, 7, 3,
            1, 2, 6, 1, 6, 5,
        ];
        let cube_polys: [u32; 12] = [0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5];
        let mut pos_bytes = Vec::new();
        let mut idx_bytes = Vec::new();
        let mut poly_bytes = Vec::new();
        for (mesh_idx, r) in [1.0f32, 2.5f32].into_iter().enumerate() {
            let base_vert = (mesh_idx * 8) as u32;
            let base_poly = (mesh_idx * 6) as u32;
            for f in cube_positions(r) {
                pos_bytes.extend_from_slice(&f.to_le_bytes());
            }
            for i in cube_indices {
                idx_bytes.extend_from_slice(&(base_vert + i).to_le_bytes());
            }
            for p in cube_polys {
                poly_bytes.extend_from_slice(&(base_poly + p).to_le_bytes());
            }
        }
        let mut instances_json = vec![
            r#"{"name":"placed_rock","base":"BASE","model":"rock0","settings":{"Collidable":"0"},"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,80,1],"collision":[0,12]}"#.replace("BASE", placed_base)
        ];
        for i in 0..20usize {
            let mesh = i % 2;
            let first = mesh * 12;
            let x = (i as f64) * 25.0;
            let sx = if i == 2 { -1.0 } else { 1.0 };
            let settings = if i == 19 { r#"{"Collidable":"0"}"# } else { "{}" };
            instances_json.push(format!(
                r#"{{"name":"__asteroid_0_{i}","base":"asteroid","model":"rock{mesh}","settings":{settings},"matrix":[{sx},0,0,0,0,1,0,0,0,0,1,0,{x},0,0,1],"collision":{{"firstTriangle":{first},"triangleCount":12}},"asteroidMotion":[0,1,0,0,0,0.5]}}"#
            ));
        }
        let props_str = format!(
            r#"{{"models":{{"rock0":{{}},"rock1":{{}}}},"instances":[{}]}}"#,
            instances_json.join(",")
        );
        let value = |s: &str| bfe_content::json::parse(s).unwrap();
        let empty = || value("{}");
        let side = SideFiles {
            name: "a".into(),
            dir: "/sides/a".into(),
            units_file: empty(),
            units: value(r#"{"soldier":{}}"#),
            items: empty(),
            weapons: empty(),
            fire_points: empty(),
            weapon_buf: Rc::from([]),
            weapon_index_buf: Rc::from([]),
            fx: None,
        };
        let battle = Battle {
            family: bfe_content::GameFamily::Swbf2,
            map: "spa_test".into(),
            query_text: String::new(),
            query: Query::parse(""),
            map_data: empty(),
            anim_meta: empty(),
            common: empty(),
            effects: empty(),
            world: value(r#"{"mission":{"sides":["a"]}}"#),
            policy: Policy { screen: false, side: "a".into(), class_name: "soldier".into(), team: 1., post: None },
            side: "a".into(),
            unit: "soldier".into(),
            soldier_def: empty(),
            anim_buf: Rc::from([]),
            coll_buf: Rc::from([]),
            coll_index_buf: Rc::from([]),
            coll_poly_buf: Rc::from([]),
            ground_buf: Rc::from([]),
            ground_index_buf: Rc::from([]),
            side_fx: None,
            props: Some(value(&props_str)),
            props_buf: None,
            props_index_buf: None,
            props_coll_buf: Some(Rc::from(pos_bytes)),
            props_coll_index_buf: Some(Rc::from(idx_bytes)),
            props_coll_poly_buf: Some(Rc::from(poly_bytes)),
            props_anim_buf: None,
            vehicle_dir: String::new(),
            vehicle_def: None,
            vehicle_bufs: None,
            sides: vec![side],
            bodies: vec![],
            walkers: vec![],
            nav: None,
            ai_mission: None,
            class_data: vec![],
            nav_bin: None,
            fetched: FetchLog::default(),
            swbf2: None,
        };
        let content = Content::build(battle).unwrap();
        let mut coll = CollisionOwner::new();
        let empty_pos = coll.positions(&[]);
        let empty_bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&[]), &[]);
        let empty_tree = coll.tree(empty_pos, &[], &empty_bvh);
        let world = coll.world_new(empty_tree, -1, -1);

        let mut props = Props::new(&mut coll, world, &content).unwrap();
        // 1 empty world tree + 2 shared moving asteroid trees + 1 static baked prop tree.
        assert_eq!(coll.state.trees.len(), 4);
        assert_eq!(coll.state.positions.len(), 4);
        assert_eq!(coll.state.bodies.len(), 21);
        assert_eq!(props.animated_bodies().len(), 20);

        let tree0 = coll.state.bodies[1].tree;
        let tree1 = coll.state.bodies[2].tree;
        assert_ne!(tree0, tree1);
        assert_ne!(coll.state.bodies[0].tree, tree0);
        for i in 0..20usize {
            let body = &coll.state.bodies[i + 1];
            assert_eq!(body.tree, if i % 2 == 0 { tree0 } else { tree1 });
            assert!(body.moving && body.prop);
            assert_eq!(body.prop_closed, i != 2);
            let r = if i % 2 == 0 { 1.0 } else { 2.5 };
            let x = (i as f64) * 25.0;
            let expected_bounds = [x - r, -r, -r, x + r, r, r];
            for (actual, expected) in body.bounds.iter().zip(expected_bounds) {
                assert!((*actual - expected).abs() < 1e-5, "body {i} bounds {:?} != {:?}", body.bounds, expected_bounds);
            }
        }

        // Moving the first rock leaves another sharing its tree unaffected in bounds and raycasts.
        let mut moved = Matrix4::default();
        moved.elements[13] = 200.0;
        let mut inv = moved;
        inv.invert();
        coll.state.bodies[1].bounds = transform_aabb([-1.; 3], [1.; 3], &moved.elements);
        coll.state.bodies[1].matrix = moved.elements;
        coll.state.bodies[1].inverse = inv.elements;

        let ray = |x: f64, y: f64| bfe_sim::collision::Ray {
            ox: x, oy: y, oz: -10.0, dx: 0.0, dy: 0.0, dz: 1.0,
        };
        assert!(coll.ray_hit(world, ray(0.0, 0.0), 30.0, -1).is_none());
        assert_eq!(coll.ray_hit(world, ray(0.0, 200.0), 30.0, -1).unwrap().0, 1);
        assert_eq!(coll.ray_hit(world, ray(100.0, 0.0), 30.0, -1).unwrap().0, 5);

        assert_eq!(props.scripted, 1..21);
        assert!(!coll.body_enabled(0), "Collidable=0 on a placed {placed_base} without motion");
        assert!(!coll.body_enabled(20), "Collidable=0 at placement");
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.space = Some(crate::local::space::History::new(Default::default()));
        receiver.receive_building_summary(200_000, br#"[0,"built",100,1,null,0,0,0,0,false,false]"#);
        let lost = props.scripted.start + 4;
        receiver.asteroid_looks = Some(bfe_sim::wire::world_anim::asteroids::Looks::capture(
            props.scripted.clone(), |id| Some(u8::from(id == lost))).unwrap());
        props.frame(&receiver, &mut coll);
        assert!(!coll.body_enabled(5));
        assert!(!coll.body_enabled(0), "the ordinary summary respects Collidable=0");
        assert!(coll.body_enabled(1));
        assert!(!coll.body_enabled(20), "Collidable=0 while intact");
        receiver.asteroid_looks = None;
        props.frame(&receiver, &mut coll);
        assert!(coll.body_enabled(5));
        assert!(!coll.body_enabled(20), "Collidable=0 after epoch reset");

        // In online Space the binding is by placed instance, whereas the
        // compact state is by live building ID. No schema 7 for these rocks.
        use crate::online::space_receiver::{OnlineSpace, SpaceClientMeta};
        let data = bfe_sim::space::SpaceClientData {
            bounds: bfe_sim::space::bounds::SpaceBounds::from_world_json(&content.battle.world),
            world_anims: bfe_sim::space::build_space_world_anims(&content.battle, &[], &[]).0,
            profiles: Vec::new(), pads: Vec::new(), fighter_pad_indices: Vec::new(), fighter_slots: 0,
            buildings: Vec::new(), turret_buildings: Vec::new(), doors: Vec::new(), weapon_hashes: Vec::new(),
        };
        receiver.space_online = Some(Box::new(OnlineSpace::new(SpaceClientMeta::from_client_data(data, None),
            bfe_sim::wire::PositionBounds::LEGACY)));
        props.bind_space_buildings(0..=20);
        receiver.asteroid_looks = Some(bfe_sim::wire::world_anim::asteroids::Looks::capture(
            props.scripted.clone(), |id| Some(u8::from(id == lost))).unwrap());
        props.frame(&receiver, &mut coll);
        assert!(!coll.body_enabled(5) && !coll.body_enabled(20));
        assert!(!coll.body_enabled(0) && coll.body_enabled(1));
    }
}
