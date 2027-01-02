//! A droid's pieces once it blows apart. The flight, bounce
//! and rest rules are the shared port in bfe_sim::battle::debris; this owner
//! is its page: the pieces' models, the collision they bounce on, and the
//! trail and impact effects they play. Nothing here deals damage or reaches
//! the server; a piece is drawn until ten seconds after it rests.
use super::{effects::Spawner, models::Model, replay::Collision};
use crate::render_bridge::Bridge;
use bfe_content::Value;
use bfe_content_native::BattleContent;
use bfe_sim::{
    battle::debris::{self as flight, AutoSpeed, Chunk, Drift, Hit, Launch, Piece},
    store::StrId,
};
use three::{Box3, Matrix4, Quaternion, Vector3};
// Pieces in flight or at rest at once; a droid has about ten.
const PIECES: usize = 256;
/// One CHUNKSECTION of a class: its model, the bone it starts at (lower
/// case, as Debris.blowApart matches node names) and its flight numbers.
pub struct Part {
    model: usize,
    pub node: String,
    chunk: Chunk,
}
pub struct Debris {
    // One model per chunk geometry, shared by every class that names it.
    models: Vec<Model>,
    // Each class's parts, by the class's registry id.
    classes: Vec<Vec<Part>>,
    // The shared flight: every piece's position, turn, velocity and rest.
    flight: flight::Debris,
    // Each piece's id and model, in the pieces' own order.
    shown: Vec<(u32, usize, Vector3)>,
    // Launches asked for since the last frame, with their models. They wait
    // for the frame's effect batch, which their trails start in.
    queued: Vec<(usize, Launch)>,
    // The last piece id given out; ids only tell pieces apart.
    serial: u32,
    // A 2005 explosion's own pieces (NumChunks), by combat definition.
    bursts: Vec<Option<Burst>>,
    // The blended draws of pieces that fade out.
    fades: crate::characters::near::Blends,
    collision: Collision,
    world: u32,
}
/// The pieces a 2005 explosion throws: its NumChunks copies of
/// ChunkGeometryName at ChunkSpeed (a least and a most), with ChunkTrailEffect.
#[derive(Clone, Copy)]
struct Burst {
    model: usize,
    count: usize,
    speed: [f64; 2],
    trail: Option<StrId>,
    /// ChunkOmega when the class gives all three; otherwise a random tumble.
    omega: Option<Vector3>,
    /// ChunkTerrainCollisions (2 when not given) and ChunkTerrainEffect.
    bounces: f64,
    ground: Option<StrId>,
    /// ChunkStartDistance: how far from the blast each piece starts (0.3 m when not given).
    start: f64,
}
// The shared flight's page: Debris's scene, collision and effects.
struct Page<'a> {
    shown: &'a mut Vec<(u32, usize, Vector3)>,
    models: &'a [Model],
    model: usize,
    collision: &'a Collision,
    world: u32,
    effects: &'a mut Spawner,
    played: &'a mut u64,
    refused: &'a mut u64,
}
fn array(v: &Vector3) -> [f64; 3] {
    [v.x, v.y, v.z]
}
impl flight::World for Page<'_> {
    fn add(&mut self, id: u32, _: &Vector3, _: &Quaternion, center: Option<&Vector3>) {
        self.shown.push((id, self.model, center.copied().unwrap_or_default()));
    }
    // Pieces rest and leave in any order; both lists keep theirs.
    fn remove(&mut self, piece: &Piece) {
        self.shown.retain(|(id, _, _)| *id != piece.id);
    }
    // Debris.bounce casts against the world's collision. A droid's pieces
    // pass through nothing (only a wrecked turret's are told what to ignore).
    fn cast(&mut self, start: &Vector3, ray: &Vector3, far: f64, _: Option<u32>) -> Option<Hit> {
        let ray = bfe_sim::collision::Ray { ox: start.x, oy: start.y, oz: start.z, dx: ray.x, dy: ray.y, dz: ray.z };
        self.collision
            .borrow_mut()
            .ray_hit(self.world, ray, far, -1)
            .map(|(_, h)| Hit { point: Vector3::new(h.px, h.py, h.pz), normal: Vector3::new(h.nx, h.ny, h.nz) })
    }
    // Only a hull's piece, carried by its middle, settles onto a side; a
    // droid's has no lift and never asks.
    fn low(&mut self, piece: &Piece, turned: &Quaternion) -> f64 {
        let Some((_, model, center)) = self.shown.iter().find(|(id, _, _)| *id == piece.id) else { return piece.position.y; };
        let matrix = piece_matrix(&piece.position, turned, center);
        let mut bounds = Box3::default();
        for part in &self.models[*model].bounds {
            let mut part = part.clone();
            part.apply_matrix4(&matrix);
            bounds.union(&part);
        }
        bounds.min.y
    }
    // Effects.play for a trail (it has a velocity and is moved later), a
    // smoke or a bounce's impact. The effect group travels in the name's
    // place; the piece's id seeds its particles.
    fn play(&mut self, piece: &Piece, name: StrId, point: &Vector3, velocity: Option<&Vector3>, _: bool) -> Option<u32> {
        let handle = self.effects.start(name.0 as usize, array(point), velocity.map_or([0.; 3], array), None, piece.id);
        *if handle.is_some() { &mut *self.played } else { &mut *self.refused } += 1;
        handle
    }
    // Effect.move: a trail takes the piece's velocity, a smoke keeps its own.
    fn move_effect(&mut self, piece: &Piece, effect: u32, velocity: bool) {
        self.effects.sync(effect, array(&piece.position), None, velocity.then(|| array(&piece.velocity)));
    }
    fn stop_effect(&mut self, effect: u32) {
        self.effects.stop(effect);
    }
}
impl Debris {
    // Each class's chunks, by its registry id. A chunk whose model the
    // content lacks is left out, as Debris.blowApart skips it; an effect
    // the library lacks plays nothing.
    pub async fn new(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        effects: &[(String, usize)],
        collision: Collision,
        world: u32,
    ) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        let defs = content.defs()?;
        let effect = |chunk: &Value, key: &str| {
            let name = chunk.get(key).and_then(Value::as_str).filter(|name| !name.is_empty())?;
            effects.iter().find(|(n, _)| n == name).map(|(_, id)| StrId(*id as u32))
        };
        let number = |chunk: &Value, key: &str| chunk.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.);
        let mut names: Vec<String> = Vec::new();
        let mut budget = crate::loading_work::Budget::new();
        let mut models = Vec::new();
        let mut classes = Vec::new();
        let buildings_at = defs.registry.classes.len() + 1;
        let building_count = content.content.battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Value::as_array).map_or(0, |p| p.len());
        classes.resize_with(buildings_at + building_count, Vec::new);
        // A droid's chunks are its class's; a hull's are in its effects
        // (VehicleEffects.blowApart).
        // A hull or a ship's part in a 2005 Space battle comes apart in space.
        let space = content.content.battle.family == bfe_content::GameFamily::Swbf2 && crate::scene::space_scene(&content.map);
        let radius = |rig: Option<&Value>| rig.and_then(|rig| rig.get("sphere")).and_then(|s| s.at(3)).and_then(Value::as_f64).filter(|r| r.is_finite()).unwrap_or(0.);
        let prop_models = content.content.battle.props.as_ref().and_then(|p| p.get("models"));
        let droids = defs.classes.iter().map(|c| (c.registry_id, None, c.record.get("chunks")));
        // A 2005 hull keeps its chunks beside its effects.
        let hulls = defs.vehicles.iter().map(|c| (c.registry_id, space.then(|| radius(c.template.map(|t| &content.content.vehicle_templates[t].rig))), c.record.get("fx").and_then(|fx| fx.get("chunks")).or_else(|| c.record.get("chunks"))));
        let buildings = defs.props.iter().map(|p| (Some((buildings_at + p.index) as u16), space.then(|| radius(p.record.get("model").and_then(Value::as_str).and_then(|m| prop_models?.get(m)))), p.record.get("fx").and_then(|fx| fx.get("chunks"))));
        for (id, size, chunks) in droids.chain(hulls).chain(buildings) {
            let Some(id) = id else {
                continue;
            };
            for chunk in chunks.and_then(Value::as_array).unwrap_or(&[]) {
                if budget.tick().await {
                    bridge.r.core.state.reset();
                }
                // The piece's model, made once however many classes use it.
                let name = chunk.get("ChunkGeometryName").and_then(Value::as_str).unwrap_or("");
                let model = match names.iter().position(|known| known == name) {
                    Some(model) => model,
                    None => {
                        let Some(model) = Model::new(content, bridge, textures, name, shadow_cascades)? else {
                            continue;
                        };
                        names.push(name.into());
                        models.push(model);
                        models.len() - 1
                    }
                };
                // ChunkOmega: its spin about each axis; ChunkPhysics STATIC
                // keeps a piece where it starts; ChunkTerrainCollisions is
                // how many bounces kick up ChunkTerrainEffect before it rests.
                let omega = chunk.get("ChunkOmega").and_then(Value::as_array);
                let spin = |axis: usize| omega.and_then(|o| o.get(axis)).and_then(Value::as_f64).unwrap_or(0.);
                classes[id as usize].push(Part {
                    model,
                    node: chunk.get("ChunkNodeName").and_then(Value::as_str).unwrap_or("").to_lowercase(),
                    chunk: Chunk {
                        speed: number(chunk, "ChunkSpeed"),
                        omega: Vector3::new(spin(0), spin(1), spin(2)),
                        still: chunk.get("ChunkPhysics").and_then(Value::as_str).is_some_and(|p| p.eq_ignore_ascii_case("STATIC")),
                        terrain_collisions: number(chunk, "ChunkTerrainCollisions"),
                        terrain_effect: effect(chunk, "ChunkTerrainEffect"),
                        trail: effect(chunk, "ChunkTrailEffect"),
                        smoke: effect(chunk, "ChunkSmokeEffect"),
                        drift: size.map(|size| drift(chunk, size)),
                    },
                });
            }
        }
        // A 2005 explosion's own pieces (the 2004 explosions name none).
        let mut bursts = Vec::new();
        if content.content.battle.family == bfe_content::GameFamily::Swbf2 {
            bursts.resize(defs.registry.combat.len() + 1, None);
            for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
                let count = number(def, "NumChunks");
                let name = def.get("ChunkGeometryName").and_then(Value::as_str).and_then(|n| n.split_whitespace().next()).unwrap_or("").to_ascii_lowercase();
                if def.get("base").and_then(Value::as_str) != Some("explosion") || !count.is_finite() || count < 1. || name.is_empty() {
                    continue;
                }
                let model = match names.iter().position(|known| *known == name) {
                    Some(model) => model,
                    None => {
                        let Some(model) = Model::new(content, bridge, textures, &name, shadow_cascades)? else { continue };
                        names.push(name.clone());
                        models.push(model);
                        models.len() - 1
                    }
                };
                // ChunkSpeed: "least most", or one number for both.
                let speeds = finite_numbers(def.get("ChunkSpeed"));
                let least = speeds.first().copied().unwrap_or(8.);
                let speed = [least, speeds.get(1).copied().unwrap_or(least).max(least)];
                // ChunkOmega (spin about each axis), ChunkTerrainCollisions with its effect and
                // ChunkStartDistance, as the explosion's class gives them.
                let numbers = |key: &str| finite_numbers(def.get(key));
                let omega = numbers("ChunkOmega");
                let omega = (omega.len() == 3).then(|| Vector3::new(omega[0], omega[1], omega[2]));
                let bounces = numbers("ChunkTerrainCollisions").first().copied().filter(|n| n.is_finite() && *n >= 0.).unwrap_or(2.);
                let start = numbers("ChunkStartDistance").first().copied().filter(|n| n.is_finite() && *n >= 0.).unwrap_or(0.3);
                bursts[i + 1] = Some(Burst {
                    model,
                    count: (count as usize).min(16),
                    speed,
                    trail: effect(def, "ChunkTrailEffect"),
                    omega,
                    bounces,
                    ground: effect(def, "ChunkTerrainEffect"),
                    start,
                });
            }
        }
        Ok(Self {
            models,
            classes,
            flight: flight::Debris { pieces: Vec::with_capacity(PIECES), ..Default::default() },
            shown: Vec::with_capacity(PIECES),
            queued: Vec::with_capacity(PIECES),
            serial: 0,
            fades: Default::default(),
            collision,
            world,
            bursts,
        })
    }
    pub fn parts(&self, class: usize) -> &[Part] {
        self.classes.get(class).map_or(&[], Vec::as_slice)
    }
    pub fn pieces(&self) -> &[Piece] {
        &self.flight.pieces
    }
    /// Debris.blowApart for one chunk of a class: it starts where its bone
    /// is (`matrix`, the bone's world matrix) and flies out from the body's
    /// origin. It joins the flight with the next frame's effect batch, which
    /// its trail needs.
    pub fn blow_apart(&mut self, class: usize, part: usize, matrix: Matrix4, origin: [f64; 3], velocity: [f64; 3], health: f64) -> bool {
        let Some(part) = self.classes.get(class).and_then(|parts| parts.get(part)) else {
            return false;
        };
        if self.flight.pieces.len() + self.queued.len() >= PIECES {
            return false;
        }
        self.serial = self.serial.wrapping_add(1);
        // A droid's piece is carried by its bone, not its middle: no bounds,
        // no floor, nothing to pass through.
        let nothing = Vector3::default();
        self.queued.push((
            part.model,
            Launch {
                id: self.serial,
                chunk: part.chunk.clone(),
                matrix,
                bounds: flight::Bounds { min: nothing, max: nothing },
                origin: Vector3::new(origin[0], origin[1], origin[2]),
                velocity: Vector3::new(velocity[0], velocity[1], velocity[2]),
                health,
                ignore: None,
                center: false,
                floor: f64::NEG_INFINITY,
            },
        ));
        true
    }
    /// Whether a combat definition is a 2005 explosion that throws pieces.
    pub fn bursts(&self, definition: usize) -> bool {
        self.bursts.get(definition).is_some_and(Option::is_some)
    }
    /// A 2005 explosion's own pieces: NumChunks of its chunk model thrown out
    /// from where it went off, each in its own direction (lifted a little, as
    /// every piece's launch is) at a speed between ChunkSpeed's least and most,
    /// spinning at ChunkOmega (a random tumble when the class gives none),
    /// trailing ChunkTrailEffect, bouncing ChunkTerrainCollisions times (two when
    /// not given) with ChunkTerrainEffect, starting ChunkStartDistance out. `seed`
    /// (the explosion's id) spreads them.
    pub fn burst(&mut self, definition: usize, at: [f64; 3], seed: u32) {
        let Some(Some(burst)) = self.bursts.get(definition).copied() else {
            return;
        };
        let mut state = seed.wrapping_mul(2654435761).wrapping_add(0x9e37_79b9) | 1;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            f64::from(state) / f64::from(u32::MAX)
        };
        for _ in 0..burst.count {
            if self.flight.pieces.len() + self.queued.len() >= PIECES {
                return;
            }
            let yaw = next() * std::f64::consts::TAU;
            let rise = next() * 0.9 - 0.2;
            let flat = (1. - rise * rise).max(0.).sqrt();
            let away = Vector3::new(flat * yaw.cos(), rise, flat * yaw.sin());
            let speed = burst.speed[0] + (burst.speed[1] - burst.speed[0]) * next();
            let mut spin = || (next() * 2. - 1.) * 6.;
            let omega = burst.omega.unwrap_or_else(|| Vector3::new(spin(), spin(), spin()));
            let mut matrix = Matrix4::default();
            let start = burst.start;
            matrix.make_translation(at[0] + away.x * start, at[1] + away.y * start, at[2] + away.z * start);
            self.serial = self.serial.wrapping_add(1);
            let nothing = Vector3::default();
            self.queued.push((
                burst.model,
                Launch {
                    id: self.serial,
                    chunk: Chunk { speed, omega, still: false, terrain_collisions: burst.bounces, terrain_effect: burst.ground, trail: burst.trail, smoke: None, drift: None },
                    matrix,
                    bounds: flight::Bounds { min: nothing, max: nothing },
                    origin: Vector3::new(at[0], at[1], at[2]),
                    velocity: nothing,
                    health: -50.,
                    ignore: None,
                    center: false,
                    floor: f64::NEG_INFINITY,
                },
            ));
        }
    }
    /// VehicleEffects.blowApart for one chunk of a wrecked hull: it flies at
    /// full speed (the hull's pace is not traced) and starts no lower than
    /// the ground the hull stood on.
    pub fn blow_apart_hull(&mut self, class: usize, part: usize, matrix: Matrix4, origin: [f64; 3], velocity: [f64; 3]) -> bool {
        let floor = origin[1];
        if !self.blow_apart(class, part, matrix, origin, velocity, -50.) {
            return false;
        }
        if let Some((model, launch)) = self.queued.last_mut() {
            let mut bounds = Box3::default();
            for part in &self.models[*model].bounds { bounds.union(part); }
            launch.bounds = flight::Bounds { min: bounds.min, max: bounds.max };
            launch.center = true;
            // In space there is no ground under it.
            if launch.chunk.drift.is_none() { launch.floor = floor; }
        }
        true
    }
    /// A wrecked hull's pieces, each from its node (`starts`, in the class's
    /// order). In space they fly out from the middle of the group at the
    /// hull's height, elsewhere from the hull's origin.
    pub fn blow_apart_wreck(&mut self, class: usize, starts: &[Matrix4], mut origin: [f64; 3], velocity: [f64; 3]) {
        let middles: Vec<Vector3> = self.parts(class).iter().zip(starts).filter(|(part, _)| part.chunk.drift.is_some()).map(|(part, start)| {
            let mut bounds = Box3::default();
            for part in &self.models[part.model].bounds { bounds.union(part); }
            let mut middle = Vector3::default();
            if !bounds.is_empty() { middle.add_vectors(&bounds.min, &bounds.max).multiply_scalar(0.5); }
            *middle.apply_matrix4(start)
        }).collect();
        if !middles.is_empty() {
            let count = middles.len() as f64;
            origin[0] = middles.iter().map(|m| m.x).sum::<f64>() / count;
            origin[2] = middles.iter().map(|m| m.z).sum::<f64>() / count;
        }
        for (part, start) in starts.iter().enumerate() {
            self.blow_apart_hull(class, part, *start, origin, velocity);
        }
    }
    /// Debris.update, after the launches asked for since the last frame.
    pub fn step(&mut self, dt: f64, effects: &mut Spawner, played: &mut u64, refused: &mut u64) {
        let mut page = Page { shown: &mut self.shown, models: &self.models, model: 0, collision: &self.collision, world: self.world, effects, played, refused };
        for (model, launch) in self.queued.drain(..) {
            page.model = model;
            self.flight.launch(launch, &mut page);
        }
        self.flight.update(dt, &mut page);
    }
    // Another battle's pieces never cross into this one.
    pub fn clear(&mut self) {
        self.flight.pieces.clear();
        self.shown.clear();
        self.queued.clear();
    }
    pub fn record_budget(&self) -> usize {
        self.shown.iter().map(|(_, model, _)| self.models[*model].rows.len()).sum()
    }
    /// Room for the pieces `append_drifting` adds.
    pub fn drifting_budget(&self) -> usize {
        self.flight.pieces.iter().zip(&self.shown).filter(|(piece, _)| piece.chunk.drift.is_some()).map(|(_, (_, model, _))| self.models[*model].rows.len()).sum()
    }
    pub fn append(&mut self, bridge: &mut Bridge, records: usize, bones: usize) -> (usize, usize) {
        self.append_pieces(bridge, records, bones, false)
    }
    /// The pieces of the ships in space, which are drawn as far off as the ships.
    pub fn append_drifting(&mut self, bridge: &mut Bridge, records: usize, bones: usize) -> (usize, usize) {
        self.append_pieces(bridge, records, bones, true)
    }
    fn append_pieces(&mut self, bridge: &mut Bridge, mut records: usize, mut bones: usize, drifting: bool) -> (usize, usize) {
        // Debris.blowApart sets every piece's scale to one, whatever its bone's.
        for (piece, (_, model, center)) in self.flight.pieces.iter().zip(&self.shown) {
            if piece.chunk.drift.is_some() != drifting { continue; }
            let matrix = piece_matrix(&piece.position, &piece.quaternion, center);
            let first = records;
            (records, bones) = self.models[*model].append(bridge, &matrix.elements, records, bones);
            let fade = 1. - piece.opacity();
            if fade > 0. { self.fades.apply(bridge, first, records, fade); }
        }
        (records, bones)
    }
}
/// How a chunk of a hull whose bounding sphere has the radius `size` flies in space, as its class says.
fn drift(chunk: &Value, size: f64) -> Drift {
    let number = |key: &str| chunk.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
    let physics = |name: &str| chunk.get("ChunkPhysics").and_then(Value::as_str).is_some_and(|p| p.eq_ignore_ascii_case(name));
    let still = physics("STATIC");
    let gravity = match finite_numbers(chunk.get("ChunkGravity"))[..] {
        [x, y, z, ..] => Vector3::new(x, y, z),
        _ => Drift::GRAVITY,
    };
    Drift {
        gravity,
        up: number("ChunkUpFactor").unwrap_or(Drift::UP),
        share: number("ChunkVelocityFactor").unwrap_or(1.),
        life: number("ChunkLifetime").filter(|life| *life >= 0.).unwrap_or(if still { Drift::STILL_LIFE } else { Drift::LIFE }),
        auto: number("ChunkSpeed").is_none_or(|speed| speed < 0.).then(|| AutoSpeed { size, leaf: physics("LEAF") }),
    }
}

/// A class value's numbers (one number, a "1 2 3" text or a list), the
/// finite ones only: a NaN or infinite speed or spin never reaches a piece.
fn finite_numbers(value: Option<&Value>) -> Vec<f64> {
    let numbers: Vec<f64> = match value {
        Some(Value::Number(n)) => vec![*n],
        Some(Value::String(s)) => s.split_whitespace().filter_map(|t| t.parse().ok()).collect(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_f64).collect(),
        _ => Vec::new(),
    };
    numbers.into_iter().filter(|v| v.is_finite()).collect()
}

fn piece_matrix(position: &Vector3, turn: &Quaternion, center: &Vector3) -> Matrix4 {
    let mut matrix = Matrix4::default();
    matrix.compose(position, turn, &Vector3::new(1., 1., 1.));
    let mut shift = Matrix4::default();
    shift.make_translation(-center.x, -center.y, -center.z);
    matrix.multiply(&shift);
    matrix
}

#[cfg(test)]
mod finite_tests {
    use super::*;

    #[test]
    fn a_ships_piece_in_space_flies_by_its_own_class() {
        let chunk = |json: serde_json::Value| bfe_content::json::parse(&json.to_string()).unwrap();
        let frigate = drift(&chunk(serde_json::json!({"ChunkSpeed": 0.05, "ChunkGravity": [0, 0, 0], "ChunkUpFactor": 5, "ChunkVelocityFactor": 0.5})), 90.);
        assert_eq!(frigate, Drift { gravity: Vector3::default(), up: 5., share: 0.5, life: 8., auto: None });
        let plain = drift(&chunk(serde_json::json!({"ChunkPhysics": "STATIC"})), 90.);
        assert_eq!(plain, Drift { gravity: Vector3::new(0., -9.8, 0.), up: 0.25, share: 1., life: 53., auto: Some(AutoSpeed { size: 90., leaf: false }) });
        let leaf = drift(&chunk(serde_json::json!({"ChunkSpeed": -1, "ChunkPhysics": "Leaf", "ChunkLifetime": 20})), 4.);
        assert_eq!((leaf.life, leaf.auto), (20., Some(AutoSpeed { size: 4., leaf: true })));
        assert_eq!(drift(&chunk(serde_json::json!({"ChunkSpeed": 0})), 4.).auto, None, "a speed of nothing is a speed");
    }

    #[test]
    fn chunk_numbers_keep_only_finite_values() {
        assert_eq!(finite_numbers(Some(&Value::str("8 inf 14"))), [8.0, 14.0]);
        assert_eq!(finite_numbers(Some(&Value::str("nan"))), Vec::<f64>::new());
        assert_eq!(finite_numbers(Some(&Value::Number(f64::INFINITY))), Vec::<f64>::new());
        assert_eq!(finite_numbers(Some(&Value::Number(4.0))), [4.0]);
        assert!(finite_numbers(None).is_empty());
    }
}
