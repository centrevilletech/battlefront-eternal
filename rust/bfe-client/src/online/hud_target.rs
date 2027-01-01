//! What the reticle is on. updateTargetHud runs
//! findReticleTarget for each channel's weapon whenever a
//! correction has been applied: the target's relation colours the reticle,
//! and an enemy under channel 0 shows his health under the player's own.
//! The search itself is bfe_sim::combat::page_targeting::Query; this module
//! gives it each unit as the client's registry would (a soldier's hit-shape
//! bounds, a hull's box, a turret's sphere) and answers its sight lines.
use super::{collision::Bodies, radar::Teams, receiver::Receiver, space_hulls::{first_craft, Ship}};
use bfe_content::Value;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::collision::{CollisionOwner, Ray};
use bfe_sim::combat::page_targeting::{Query, TARGETS};
use bfe_sim::gen::{PageTargetFrame as F, PageTargetRow as R};
use bfe_sim::units::shapes::{
    arr, bound_shapes, segment_shape, soldier_shapes, v3, Bounds, Half, HitPosture, HitShape, ShapePart, ShapeType, DROIDEKA_BALL, DROIDEKA_ORD_AT,
    DROIDEKA_ORD_HALF, DROIDEKA_ORD_RADIUS,
};
use three::{Matrix4, Vector3};

// ENTITY_SOLDIER_STATES: jump, fall,
// thrown and jet are in the air, the two dives follow, then the two deaths.
const AIR: std::ops::RangeInclusive<u32> = 1..=4;
const DIVE: std::ops::RangeInclusive<u32> = 5..=6;
const DEAD: std::ops::RangeInclusive<u32> = 7..=8;
// A hull's record while it burns out (ENTITY_VEHICLE_STATES' "dying").
const DYING: f64 = 6.;
// categoryOf: a class's HealthType.
const CATEGORIES: [&str; 5] = ["person", "animal", "droid", "vehicle", "building"];
// The relation code of a reticle on nothing (relationCode(null)).
const NOTHING: f64 = 4.;

/// findReticleTarget's reads of a weapon definition: how far its reticle
/// reaches, its cone, and what it may lock.
#[derive(Clone, Copy, Default)]
pub struct Reticle {
    far: f64,
    angle: f64,
    lock_range: f64,
    relation_mask: u32,
    category_mask: u32,
    /// The 2004 game's search and sight line.
    pub first_game: bool,
}

impl Reticle {
    pub fn new(def: &Value) -> Self {
        let number = bfe_content::js::to_number;
        // `a || b` over Numbers: zero and NaN give way.
        let or = |a: f64, b: f64| if a == 0. || a.is_nan() { b } else { a };
        // reticleRange: the extracted ReticleRange, else the round's flight
        // (speed times life), else the lock's range.
        let authored = number(def.get("ReticleRange"));
        let far = if def.get("ReticleRange").is_some() && authored.is_finite() {
            authored.max(0.)
        } else {
            let ordnance = def.get("ordnance");
            let flight = number(ordnance.and_then(|o| o.get("Velocity"))) * number(ordnance.and_then(|o| o.get("LifeSpan")));
            or(or(flight, number(def.get("LockOnRange"))), 0.)
        };
        // weaponAI's masks as admission reads them: the definition's own ai
        // record, else its Target flags (the AI's registered record for the
        // weapon's class is not consulted here).
        let lock = bfe_sim::world::admit::rows::units::swbf1_lock_rule(def);
        Self { far, angle: lock.on_angle, lock_range: lock.range, relation_mask: lock.relation_mask, category_mask: lock.category_mask, first_game: true }
    }

    pub fn new_for_family(family: bfe_family::GameFamily, def: &Value) -> Self {
        match family {
            bfe_family::GameFamily::Swbf1 => Self::new(def),
            bfe_family::GameFamily::Swbf2 => Self::new_swbf2(def),
        }
    }

    fn new_swbf2(def: &Value) -> Self {
        let number = bfe_content::js::to_number;
        let or = |a: f64, b: f64| if a == 0. || a.is_nan() { b } else { a };
        let authored = number(def.get("ReticleRange"));
        let far = if def.get("ReticleRange").is_some() && authored.is_finite() {
            authored.max(0.)
        } else {
            let ordnance = def.get("ordnance");
            let flight = number(ordnance.and_then(|o| o.get("Velocity"))) * number(ordnance.and_then(|o| o.get("LifeSpan")));
            let range = number(ordnance.and_then(|o| o.get("Range")));
            let cone = number(ordnance.and_then(|o| o.get("ConeLength")));
            or(or(or(or(flight, range), cone), number(def.get("LockOnRange"))), 0.)
        };
        let lock = bfe_sim::world::admit::rows::units::lock_rule(def);
        Self { far, angle: lock.on_angle, lock_range: lock.range, relation_mask: lock.relation_mask, category_mask: lock.category_mask, first_game: false }
    }
}

/// A class as a target: its soldiers' CollisionRootScale and what its
/// HealthType makes it to a weapon's masks.
#[derive(Clone, Copy)]
pub struct Class {
    pub scale: f64,
    pub category: u32,
}

impl Class {
    /// A soldier class: `def.CollisionRootScale ?? 1`, and its HealthType
    /// (a soldier without one is a person).
    pub fn soldier(def: &Value) -> Self {
        let scale = def.get("CollisionRootScale").and_then(Value::as_f64).unwrap_or(1.);
        let kind = def.get("HealthType").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        Self { scale, category: CATEGORIES.iter().position(|name| *name == kind).unwrap_or(0) as u32 }
    }
    /// VehicleTarget.category: a creature is an animal, any other hull a
    /// vehicle.
    pub fn vehicle(settings: &Value) -> Self {
        let animal = settings.get("HealthType").and_then(Value::as_str).is_some_and(|kind| kind.eq_ignore_ascii_case("animal"));
        Self { scale: 1., category: if animal { 1 } else { 3 } }
    }
}

/// Unit.hitPosture: a soldier's posture for his hit shapes from his state and
/// published posture.
fn hit_posture(state: u32, posture: f64) -> HitPosture {
    if DEAD.contains(&state) {
        HitPosture::Prone
    } else if DIVE.contains(&state) {
        HitPosture::Crouch
    } else if AIR.contains(&state) {
        HitPosture::Stand
    } else {
        [HitPosture::Stand, HitPosture::Crouch, HitPosture::Prone][(posture as usize).min(2)]
    }
}

/// How tall a unit stands now, for the name the game sets over it: the top of its hit shapes,
/// a soldier's in his posture at his class's CollisionRootScale (a Wookiee's taller, a crouched
/// soldier's lower), a droideka's deployed shape.
pub fn unit_height(kind: u32, state: u32, posture: f64, scale: f64) -> f64 {
    if kind == k::DROIDEKA {
        return DROIDEKA_ORD_AT[1] + DROIDEKA_ORD_HALF;
    }
    soldier_shapes(hit_posture(state, posture), scale)
        .iter()
        .map(|p| {
            p.at[1]
                + match p.kind {
                    ShapeType::Sphere => p.radius,
                    ShapeType::Box => p.half_box[1],
                    ShapeType::Cylinder => p.half,
                    ShapeType::Capsule => p.half + p.radius,
                }
        })
        .fold(0., f64::max)
}

/// Turret.sphere for a built turret: the middle of its
/// model's box where it stands, and half the box's diagonal.
pub fn turret_sphere(model_box: Option<&Value>, matrix: &[f64; 16]) -> ([f64; 3], f64) {
    let corner = |at: usize| -> Option<[f64; 3]> {
        let c = model_box?.at(at)?;
        Some([c.at(0)?.as_f64()?, c.at(1)?.as_f64()?, c.at(2)?.as_f64()?])
    };
    let (mut center, radius) = match (corner(0), corner(1)) {
        (Some(lo), Some(hi)) => (
            Vector3::new((lo[0] + hi[0]) / 2., (lo[1] + hi[1]) / 2., (lo[2] + hi[2]) / 2.),
            ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt() / 2.,
        ),
        _ => (Vector3::new(0., 1., 0.), 1.),
    };
    let mut m = Matrix4::default();
    m.elements.copy_from_slice(matrix);
    center.apply_matrix4(&m);
    ([center.x, center.y, center.z], radius)
}

/// A craft's reach where its model's size is not known: a small fighter's.
const CRAFT_RADIUS: f64 = 5.;

/// A weapon's reticle and its kept lock, for one channel.
#[derive(Clone, Copy)]
pub struct Aimed {
    pub reticle: Reticle,
    pub lock: (f64, f64),
}

/// The unit currently under channel 0's reticle (friendly, neutral, or enemy).
#[derive(Clone, Copy, Debug)]
pub struct Hovered {
    pub key: (u32, u32),
    pub kind: u32,
    pub source: usize,
    pub team: u8,
    pub health: f64,
    pub relation: f64,
    /// A droideka's shield charge while its shield is up, as its record gives it.
    pub shield: Option<f64>,
}

/// The target a 2005 player on foot or in a ground seat has marked with his lock control, of any
/// kind: a soldier, a vehicle, a turret or a craft of a Space battle (its
/// key's id is `CRAFT_ID` and the craft's place in the battle). Local and online battles both fill
/// it from the player's own record, from the tick the target is marked.
#[derive(Clone, Copy, Debug)]
pub struct Marked {
    /// Who it is, its class, team, health and relation, as for a hovered unit.
    pub target: Hovered,
    /// Its middle, and how far it reaches from there.
    pub point: [f64; 3],
    pub radius: f64,
    pub max_health: Option<f64>,
}

/// The record a mark in the player's own body names: a soldier by his unit
/// slot, any other target by its id under the high bit.
pub fn marked_key((id, life): (u16, u32)) -> (u32, u32) {
    (u32::from(id & !bfe_sim::movement::soldier::swbf2::body::TARGET_ID), life)
}

/// The craft of a Space battle `key` names, as it is drawn now, and how far the
/// frame is between its two poses.
fn craft(receiver: &Receiver, key: (u32, u32)) -> Option<(&crate::local::space::Hull, f64)> {
    let slot = key.0.checked_sub(bfe_sim::units::target_lock::CRAFT_ID)? as usize;
    let (frame, alpha) = receiver.space.as_ref()?.sample(receiver.clock.shown)?;
    // Its record has the low half of its life's number.
    let hull = frame.hulls.iter().find(|hull| hull.id == slot && (hull.generation ^ key.1) & 0xffff == 0 && hull.health > 0.)?;
    Some((hull, alpha))
}

pub(super) fn craft_point(receiver: &Receiver, key: (u32, u32)) -> Option<[f64; 3]> {
    let (hull, alpha) = craft(receiver, key)?;
    let (from, to) = (hull.previous.position, hull.current.position);
    Some(std::array::from_fn(|i| from[i] + alpha * (to[i] - from[i])))
}

/// The marked craft `key` names, for the player's team; `classes` finds its
/// class in the battle by its name's hash.
pub(super) fn marked_craft(receiver: &Receiver, teams: &Teams, classes: &[(u32, usize)], key: (u32, u32)) -> Option<Marked> {
    let (hull, _) = craft(receiver, key)?;
    let radius = receiver.space_online.as_ref().and_then(|space| space.craft_radius(hull.class));
    let target = Hovered {
        key,
        kind: k::VEHICLE,
        source: classes.iter().find(|(hash, _)| *hash == hull.class).map_or(0, |class| class.1),
        team: hull.team,
        health: hull.health,
        relation: super::hud_feed::relation_code(teams.relation(receiver.own.team, usize::from(hull.team))),
        shield: None,
    };
    Some(Marked { target, point: craft_point(receiver, key)?, radius: radius.unwrap_or(CRAFT_RADIUS),
        max_health: Some(hull.max_health).filter(|max| max.is_finite() && *max > 0.) })
}

/// Each channel's relation code for the reticle (1 friendly, 2 enemy,
/// 0 neutral, 4 nothing) and the full identity of channel 0's target.
pub struct Found {
    pub relations: [f64; 2],
    pub hover: Option<Hovered>,
}

// How a candidate answers a sight line: the hull body a ray may end on,
// and how near its centre a ray into a placed building may end.
#[derive(Clone, Copy, Default)]
struct Sight {
    body: Option<i32>,
    reach: f64,
    kind: u32,
    source: usize,
    team: u8,
    health: f64,
    shield: Option<f64>,
    alive: bool,
    relation: f64,
    key: (u32, u32),
}

impl Sight {
    fn infantry(&self) -> bool {
        matches!(self.kind, k::SOLDIER | k::DROIDEKA)
    }

    fn hovered(&self) -> Hovered {
        Hovered {
            key: self.key,
            kind: self.kind,
            source: self.source,
            team: self.team,
            health: self.health,
            relation: super::hud_feed::relation_code(self.relation),
            shield: self.shield,
        }
    }
}

// The same two shapes supply both the search bounds and a direct hit under the reticle.
fn infantry_shapes(fact: &[f64; r::STRIDE], scale: f64) -> [HitShape; 2] {
    let [x, y, z] = [fact[r::POSITION], fact[r::POSITION + 1], fact[r::POSITION + 2]];
    let (sin, cos) = fact[r::YAW].sin_cos();
    if fact[r::KIND] as u32 == k::DROIDEKA {
        // The reticle ranks a droideka by its deployed bounds, even while rolling.
        let [_, up, ahead] = DROIDEKA_ORD_AT;
        return [
            HitShape {
                r#type: ShapeType::Sphere, part: ShapePart::Body,
                center: [x, y + DROIDEKA_BALL, z], radius: DROIDEKA_BALL, ..Default::default()
            },
            HitShape {
                r#type: ShapeType::Cylinder, part: ShapePart::Body,
                center: [x + sin * ahead, y + up, z + cos * ahead],
                radius: DROIDEKA_ORD_RADIUS, half: Half::F64(DROIDEKA_ORD_HALF), ..Default::default()
            },
        ];
    }
    let posture = hit_posture(fact[r::STATE] as u32, fact[r::POSTURE]);
    soldier_shapes(posture, scale).map(|part| {
        let [left, up, ahead] = part.at;
        HitShape {
            r#type: part.kind, part: part.part,
            center: [x + cos * left + sin * ahead, y + up, z - sin * left + cos * ahead],
            radius: part.radius, half_size: part.half_box, yaw: fact[r::YAW],
            half: if part.kind == ShapeType::Box { Half::Vec3(part.half_box) } else { Half::F64(part.half) },
        }
    })
}

struct SightLine<'a> {
    receiver: &'a Receiver,
    hulls: &'a [u32],
    collision: &'a mut CollisionOwner,
    world: u32,
    ignore: i32,
    ray: ([f64; 3], [f64; 3]),
    craft: &'a [Ship<'a>],
}

/// The destructible building the reticle's own line meets first: its place among the live
/// buildings, its team and health now, and where the line meets it.
#[derive(Clone, Copy, Debug)]
pub struct Struck {
    pub building: usize,
    pub team: u8,
    pub health: f64,
    pub point: [f64; 3],
}

/// How far round the point it is met at a building reaches as a target.
const STRUCK_RADIUS: f64 = 0.5;

pub struct Targets {
    query: Box<Query>,
    classes: Vec<Class>,
    turrets: Vec<(usize, [f64; 3], f64)>,
    sights: Vec<Sight>,
}

impl Targets {
    pub fn new(classes: Vec<Class>, turrets: Vec<(usize, [f64; 3], f64)>) -> Self {
        Self { query: Box::new(Query::new()), classes, turrets, sights: Vec::with_capacity(TARGETS) }
    }
    /// A class as a target (`scale` 1 and a person for a class it does not know).
    pub fn class(&self, id: usize) -> Class {
        self.classes.get(id).copied().unwrap_or(Class { scale: 1., category: 0 })
    }
    pub(super) fn turrets(&self) -> &[(usize, [f64; 3], f64)] {
        &self.turrets
    }
    /// The living unit `key` names, its middle and its radius.
    pub fn unit(&self, key: (u32, u32)) -> Option<(Hovered, [f64; 3], f64)> {
        let index = self.sights.iter().position(|s| s.key == key && s.alive && s.health > 0.)?;
        let row = R::take(&self.query.rows[index * R::WORDS..][..R::WORDS], &[]);
        Some((self.sights[index].hovered(), row.point, row.radius))
    }
    pub fn point(&self, key: (u32, u32)) -> Option<[f64; 3]> {
        Some(self.row(key)?.point)
    }
    /// The radius of the ball a target is to a weapon's cone.
    pub fn radius(&self, key: (u32, u32)) -> Option<f64> {
        Some(self.row(key)?.radius)
    }
    fn row(&self, key: (u32, u32)) -> Option<R> {
        let index = self.sights.iter().position(|s| s.key == key && s.alive && s.health > 0.)?;
        Some(R::take(&self.query.rows[index * R::WORDS..][..R::WORDS], &[]))
    }

    /// updateTargetHud for a living player. `ray`: where the search starts
    /// and which way it looks; `viewer`: the unit he controls (his own, or
    /// the vehicle or turret he sits in), which is never its own target;
    /// `weapons`: channel 0's weapon and, in a vehicle seat, channel 1's;
    /// `craft`: the craft of a Space battle that may stand between;
    /// `struck`: the destructible building the line meets first.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn find(
        &mut self,
        receiver: &Receiver,
        teams: &Teams,
        bodies: &Bodies,
        collision: &mut CollisionOwner,
        world: u32,
        ray: ([f64; 3], [f64; 3]),
        viewer: (u32, u32),
        weapons: [Option<Aimed>; 2],
        craft: &[Ship<'_>],
        struck: Option<Struck>,
    ) -> Found {
        self.find_ignoring(receiver, teams, bodies, collision, world, -1, ray, viewer, weapons, craft, struck)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn find_ignoring(
        &mut self,
        receiver: &Receiver,
        teams: &Teams,
        bodies: &Bodies,
        collision: &mut CollisionOwner,
        world: u32,
        ignore: i32,
        ray: ([f64; 3], [f64; 3]),
        viewer: (u32, u32),
        weapons: [Option<Aimed>; 2],
        craft: &[Ship<'_>],
        struck: Option<Struck>,
    ) -> Found {
        self.rows(receiver, teams, bodies, viewer, struck);
        let mut line = SightLine { receiver, hulls: bodies.kernels(), collision, world, ignore, ray, craft };
        let mut found = Found { relations: [NOTHING; 2], hover: None };
        for (channel, aimed) in weapons.iter().enumerate() {
            let Some(aimed) = aimed else { continue };
            // lockedUnit: a kept lock is the target while that life lives.
            let kept = self.sights.iter().position(|sight| {
                sight.key.0 as f64 == aimed.lock.0 && sight.key.1 as f64 == aimed.lock.1 && sight.alive
            });
            let target = if let Some(index) = kept {
                // A weapon can keep its lock and diamond while cover hides the soldier's
                // health and relation. Leave the target row in place for the diamond.
                if self.sights[index].infantry() && !self.visible(index, &mut line, aimed.reticle.first_game) {
                    continue;
                }
                index
            } else {
                let Some(index) = self.search(&mut line, &aimed.reticle) else { continue };
                index
            };
            let sight = self.sights[target];
            let code = super::hud_feed::relation_code(sight.relation);
            found.relations[channel] = code;
            if channel == 0 {
                found.hover = Some(sight.hovered());
            }
        }
        found
    }

    // The registry as findReticleTarget walks it: one row a unit, with the
    // facts its eligibility, cone test and ranking read.
    fn rows(&mut self, receiver: &Receiver, teams: &Teams, bodies: &Bodies, viewer: (u32, u32), struck: Option<Struck>) {
        self.sights.clear();
        for fact in receiver.active() {
            if self.sights.len() == TARGETS {
                break;
            }
            let kind = fact[r::KIND] as u32;
            if !matches!(kind, k::SOLDIER | k::DROIDEKA | k::VEHICLE | k::TURRET) {
                continue;
            }
            let key = (fact[r::ID] as u32, fact[r::GENERATION] as u32);
            let (team, source) = receiver.apparent(fact);
            let relation = teams.relation(receiver.own.team, usize::from(team));
            if kind == k::SOLDIER && relation < 0. && receiver.swbf2_stealthed(key) {
                continue;
            }
            // Nobody is drawn where a craft's crew boarded: no hover, lock or mark there.
            if kind == k::SOLDIER && receiver.aboard_craft(key) {
                continue;
            }
            let state = fact[r::STATE] as u32;
            let position = [fact[r::POSITION], fact[r::POSITION + 1], fact[r::POSITION + 2]];
            let mut row = R {
                viewer: key == viewer,
                alive: fact[r::DEAD] == 0. && !(kind == k::SOLDIER && DEAD.contains(&state)) && !(kind == k::VEHICLE && fact[r::STATE] == DYING),
                seated: fact[r::SEAT_PRESENT] != 0.,
                health: fact[r::HEALTH],
                // KIND: no record here is an item (10), the
                // one kind the search refuses by its number.
                kind: 0.,
                relation,
                ..Default::default()
            };
            let mut sight = Sight {
                kind,
                source,
                team,
                health: fact[r::HEALTH],
                shield: (kind == k::DROIDEKA && fact[r::SHIELD_ON] != 0. && fact[r::SHIELD] > 0.)
                    .then_some(fact[r::SHIELD]),
                alive: row.alive,
                relation: row.relation,
                key,
                ..Default::default()
            };
            let class = self.classes.get(sight.source).copied().unwrap_or(Class { scale: 1., category: 0 });
            row.category = class.category;
            let mut bounds = Bounds::default();
            match kind {
                k::SOLDIER | k::DROIDEKA => {
                    bound_shapes(&infantry_shapes(fact, class.scale), 2, &mut bounds);
                    if kind == k::DROIDEKA {
                        row.category = 2;
                    }
                }
                k::VEHICLE => {
                    // VehicleTarget: the hull's collision box where it is,
                    // aimed at by its middle. A hull this client has no body
                    // for is no target.
                    let Some((body, b)) = bodies.hull(key) else { continue };
                    let mut matrix = Matrix4::default();
                    matrix.compose(
                        &Vector3::new(position[0], position[1], position[2]),
                        &super::collision::hull_rotation(fact, bodies.leans(key)),
                        &Vector3::new(1., 1., 1.),
                    );
                    let mut center = Vector3::new((b[0] + b[3]) / 2., (b[1] + b[4]) / 2., (b[2] + b[5]) / 2.);
                    center.apply_matrix4(&matrix);
                    bounds.center = [center.x, center.y, center.z];
                    bounds.radius = Vector3::new(b[3] - b[0], b[4] - b[1], b[5] - b[2]).length() * 0.5;
                    row.hull = true;
                    row.min = [b[0], b[1], b[2]];
                    row.max = [b[3], b[4], b[5]];
                    row.matrix = matrix.elements;
                    sight.body = i32::try_from(body).ok();
                }
                _ => {
                    // TurretTarget: a building (category 4), by its sphere.
                    sight.source = fact[r::BUILDING] as usize;
                    let Some(&(_, center, radius)) = self.turrets.iter().find(|turret| turret.0 == sight.source) else { continue };
                    bounds = Bounds { center, radius };
                    row.category = 4;
                    sight.reach = radius;
                }
            }
            row.point = bounds.center;
            row.center = bounds.center;
            row.radius = bounds.radius;
            row.box_radius = bounds.radius;
            let at = self.sights.len() * R::WORDS;
            row.put(&mut self.query.rows[at..at + R::WORDS], &mut Vec::new());
            self.sights.push(sight);
        }
        // A placed destructible building has no unit record. A ball round a large one (a
        // landed ship, a door in a wall) holds everything beside it and behind its walls, so
        // it is a target only where the reticle's own line meets it.
        if let Some(Struck { building, team, health, point }) = struck.filter(|s| s.health > 0. && self.sights.len() < TARGETS) {
            let Some(id) = u32::try_from(building).ok().and_then(|n| super::hud_feed::BUILDING_STATE_ID.checked_add(n)) else { return };
            let relation = teams.relation(receiver.own.team, usize::from(team));
            let row = R {
                alive: true,
                health,
                relation,
                category: 4,
                point,
                center: point,
                radius: STRUCK_RADIUS,
                box_radius: STRUCK_RADIUS,
                ..Default::default()
            };
            let at = self.sights.len() * R::WORDS;
            row.put(&mut self.query.rows[at..at + R::WORDS], &mut Vec::new());
            self.sights.push(Sight {
                kind: k::TURRET,
                source: building,
                team,
                health,
                alive: true,
                relation,
                key: (id, 0),
                reach: STRUCK_RADIUS,
                ..Default::default()
            });
        }
    }

    // findReticleTarget for one weapon: the query proposes each candidate
    // that would beat the best so far, and reticleLos answers whether the
    // way to it is clear.
    fn search(&mut self, line: &mut SightLine<'_>, reticle: &Reticle) -> Option<usize> {
        F {
            origin: line.ray.0,
            direction: line.ray.1,
            far: reticle.far,
            // The query reads its cone, in degrees, from this field.
            yaw: reticle.angle,
            lock_range: reticle.lock_range,
            relation_mask: reticle.relation_mask,
            category_mask: reticle.category_mask,
            count: self.sights.len() as u32,
            ..Default::default()
        }
        .put(&mut self.query.frame, &mut Vec::new());
        self.query.first_game = reticle.first_game;
        self.query.begin();
        let mut visible = false;
        loop {
            let candidate = self.query.resume(visible);
            if candidate < 0 {
                break;
            }
            visible = self.visible(candidate as usize, line, reticle.first_game);
        }
        usize::try_from(F::take(&self.query.frame, &[]).best).ok()
    }

    fn visible(&self, index: usize, line: &mut SightLine<'_>, first_game: bool) -> bool {
        let sight = &self.sights[index];
        let row = R::take(&self.query.rows[index * R::WORDS..][..R::WORDS], &[]);
        let (from, direction) = line.ray;
        let mut reaches = |start, to| {
            if first_game {
                // An infantry targeting sphere can stick through a wall.
                let inset = if sight.infantry() { 0. } else { row.radius };
                clear_swbf1(line.hulls, line.collision, line.world, start, to, inset)
            } else {
                // Craft have no body in this world: the hull a round would meet hides a target too.
                clear(line.collision, line.world, line.ignore, start, to, sight)
                    && first_craft(&line.collision.state, start, to, line.craft).is_none()
            }
        };
        let center = reaches(from, row.point);
        if center {
            return true;
        }
        if !sight.infantry() {
            // A low ridge or dune can hide a hull's geometric box centre while the
            // aim line meets an exposed upper part of the same hull.
            if first_game || sight.body.is_none() {
                return false;
            }
            let mut dir = v3(direction);
            if dir.length_sq() == 0. {
                return false;
            }
            dir.normalize();
            let origin = v3(from);
            let mut to_center = v3(row.point);
            to_center.sub(&origin);
            let far = to_center.length() + row.radius;
            let ray = Ray { ox: from[0], oy: from[1], oz: from[2], dx: dir.x, dy: dir.y, dz: dir.z };
            let Some((body, hit)) = line.collision.ray_hit_masked(
                line.world,
                ray,
                far,
                line.ignore,
                bfe_content::collision::mask::ORDNANCE,
            ) else {
                return false;
            };
            return sight.body == Some(body)
                && first_craft(&line.collision.state, from, [hit.px, hit.py, hit.pz], line.craft).is_none();
        }
        // Low cover can hide the centre while the reticle is on an exposed head.
        let Some(fact) = line.receiver.record(sight.kind, sight.key.0.into(), sight.key.1.into()) else { return false };
        let mut dir = v3(direction);
        if dir.length_sq() == 0. {
            return false;
        }
        dir.normalize();
        let origin = v3(from);
        let mut to_center = v3(row.point);
        to_center.sub(&origin);
        let far = to_center.length() + row.radius;
        let shapes = infantry_shapes(fact, self.class(sight.source).scale);
        // As in the shot scene, a folded droideka has only the ball.
        let count = if sight.kind == k::DROIDEKA && fact[r::MODE] >= 11. { 1 } else { 2 };
        let Some(distance) = shapes[..count].iter()
            .filter_map(|shape| segment_shape(&origin, &dir, far, shape))
            .reduce(f64::min) else {
            return false;
        };
        // A hit shape can poke through a wall. Follow the actual aim ray at
        // least to the unit's depth before turning towards its centre, so
        // we don't cut through low cover under an exposed head. The short
        // segment catches a wall running parallel to a grazing shot.
        let mut point = origin;
        point.add_scaled_vector(&dir, distance.max(to_center.dot(&dir)));
        let point = arr(&point);
        reaches(from, point) && reaches(point, row.point)
    }
}

// The 2004 game's sight line: only the ground, scenery and buildings hide a target, never a
// hull. For hulls and turrets the line still ends one radius short of the middle.
fn clear_swbf1(hulls: &[u32], collision: &mut CollisionOwner, world: u32, from: [f64; 3], to: [f64; 3], inset: f64) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length - inset < 1e-6 {
        return true;
    }
    let ray = Ray { ox: from[0], oy: from[1], oz: from[2], dx: d[0] / length, dy: d[1] / length, dz: d[2] / length };
    collision.ray_hit_ignoring(world, ray, length - inset, hulls, bfe_content::collision::mask::ORDNANCE).is_none()
}

// reticleLos: nothing between the eye and the point, or the
// first thing met is the target itself. A hull is known by its body. A
// turret's building is part of the placed world here, so a ray that ends
// within the turret's own sphere counts as ending on it.
fn clear(collision: &mut CollisionOwner, world: u32, ignore: i32, from: [f64; 3], to: [f64; 3], sight: &Sight) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length < 1e-6 {
        return true;
    }
    let ray = Ray { ox: from[0], oy: from[1], oz: from[2], dx: d[0] / length, dy: d[1] / length, dz: d[2] / length };
    match collision.ray_hit_masked(world, ray, length, ignore, bfe_content::collision::mask::ORDNANCE) {
        None => true,
        // Negative codes (including STATIC = -1) can never be the target's hull.
        Some((body, hit)) => sight.body == Some(body) || (sight.reach > 0. && hit.distance >= length - sight.reach),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The wall at z = 0 ends at x = 2. Step through the opening to see
    // the soldier, then back while his health changes out of sight.
    fn cover(family: bfe_family::GameFamily, behind: f64, lock: (f64, f64)) {
        use bfe_content::install::CollisionKernel;
        let mut collision = Box::new(CollisionOwner::new());
        let vertices = [-8., -8., 0., 2., -8., 0., 2., 8., 0., -8., 8., 0.];
        let indices = [0, 1, 2, 0, 2, 3];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        let world = collision.world(tree, -1, -1);
        let geometry = super::super::collision::Geometry { class: 7, tree, bounds: [-8., -8., 0., 2., 8., 0.], leans: false };
        let bodies = Bodies::new(&mut collision, world, &[geometry], 0);
        let mut relations = [[0.; 8]; 8];
        relations[1][1] = 1.;
        relations[1][2] = -1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.own.team = 1;
        receiver.control_family = family;
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":60}"#).unwrap();
        let aimed = Aimed { reticle: Reticle::new_for_family(family, &def), lock };
        for (team, relation, disguised) in [(2., 2., false), (1., 1., false), (2., 1., true)] {
            if disguised {
                if family != bfe_family::GameFamily::Swbf2 { continue; }
                receiver.set_test_disguise(3, 1, 0);
            }
            let mut row = [0.; r::STRIDE];
            (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM]) = (k::SOLDIER as f64, 3., 1., team);
            row[r::POSITION] = 1.5;
            row[r::POSITION + 2] = -behind;
            let mut look = |ray, health: f64| {
                row[r::HEALTH] = health;
                receiver.set_test_row(1, row);
                targets.find(&receiver, &teams, &bodies, &mut collision, world, ray, (0, 1), [Some(aimed), None], &[], None)
            };
            let chest = ([1.5, 1., 10.], [0., 0., -1.]);
            let head = ([1.41, 1.65, 10.], [0., 0., -1.]);
            let grazing = ([-8., 1., 0.05], [1., 0., 0.]);
            for ray in [chest, head, grazing] {
                let hidden = look(ray, 100.);
                assert!(hidden.hover.is_none(), "fresh identification through cover: {ray:?} {:?}", hidden.hover);
                assert_eq!(hidden.relations, [NOTHING; 2]);
            }
            // Stand beside the edge so even a soldier pressed against the wall is visible.
            let opening = [5., 1., 0.05];
            let seen = look((opening, [-3.5, 0., -behind - opening[2]]), 80.);
            assert_eq!(seen.relations, [relation, NOTHING]);
            assert_eq!(seen.hover.map(|h| (h.key, h.health)), Some(((3, 1), 80.)));
            let damaged = look((opening, [-3.5, 0., -behind - opening[2]]), 50.);
            assert_eq!(damaged.hover.map(|h| (h.key, h.health)), Some(((3, 1), 50.)));
            let (lost, allocations) = bfe_test_alloc::measure_thread(|| look(chest, 30.));
            assert!(lost.hover.is_none(), "do not refresh a fading panel behind cover");
            assert_eq!(lost.relations, [NOTHING; 2]);
            assert_eq!(allocations, 0);
            if lock.0 >= 0. {
                assert!(targets.point((3, 1)).is_some(), "the lock diamond still has its point");
                assert!(targets.radius((3, 1)).is_some_and(|r| r > 0.));
                // From the opening, look past him. Only a lock on this life
                // still identifies him outside the fresh search cone.
                let stale = Aimed { lock: (3., 0.), ..aimed };
                let kept = targets.find(&receiver, &teams, &bodies, &mut collision, world,
                    (opening, [0., 0., -1.]), (0, 1), [Some(aimed), Some(stale)], &[], None);
                assert_eq!(kept.relations, [relation, NOTHING]);
            }
        }
    }

    #[test]
    fn cover_hides_a_2004_soldier_even_when_his_target_sphere_crosses_the_wall() {
        cover(bfe_family::GameFamily::Swbf1, 0.6, (-1., 0.));
    }

    #[test]
    fn cover_hides_a_2005_soldier_behind_static_scenery() {
        cover(bfe_family::GameFamily::Swbf2, 10., (-1., 0.));
    }

    #[test]
    fn a_kept_infantry_lock_preserves_the_diamond_without_seeing_through_cover() {
        cover(bfe_family::GameFamily::Swbf1, 0.6, (3., 1.));
        cover(bfe_family::GameFamily::Swbf2, 10., (3., 1.));
    }

    #[test]
    fn protruding_hit_shapes_do_not_reveal_a_soldier_through_a_wall() {
        // Both the 0.35 m torso and the forward-offset head cross the wall.
        for family in [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2] {
            for behind in [0.1, 0.27] {
                cover(family, behind, (-1., 0.));
                cover(family, behind, (3., 1.));
            }
        }
    }

    #[test]
    fn a_droideka_hover_carries_its_shield_only_while_it_is_up() {
        let mut collision = Box::new(CollisionOwner::new());
        let (_tree, world) = low_wall(&mut collision, [2., 2.]);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let mut relations = [[0.; 8]; 8];
        relations[1][2] = -1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.own.team = 1;
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":60}"#).unwrap();
        let aimed = Aimed { reticle: Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &def), lock: (-1., 0.) };
        let mut row = [0.; r::STRIDE];
        (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM], row[r::HEALTH]) =
            (k::DROIDEKA as f64, 4., 1., 2., 550.);
        row[r::POSITION + 2] = 5.;
        let mut look = |row: [f64; r::STRIDE]| {
            receiver.set_test_row(1, row);
            targets.find(&receiver, &teams, &bodies, &mut collision, world,
                ([0., 1., 10.], [0., 0., -1.]), (0, 1), [Some(aimed), None], &[], None)
                .hover.map(|h| (h.health, h.shield))
        };
        (row[r::SHIELD], row[r::SHIELD_ON]) = (1500., 1.);
        assert_eq!(look(row), Some((550., Some(1500.))));
        row[r::SHIELD_ON] = 0.;
        assert_eq!(look(row), Some((550., None)), "shield down");
        (row[r::SHIELD], row[r::SHIELD_ON]) = (0., 1.);
        assert_eq!(look(row), Some((550., None)), "shield spent");
    }

    #[test]
    fn a_struck_building_is_a_target_and_a_nearer_soldier_wins() {
        let mut collision = Box::new(CollisionOwner::new());
        // The wall is the building's own surface: the line ends on it.
        let (_tree, world) = low_wall(&mut collision, [2., 2.]);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let mut relations = [[0.; 8]; 8];
        relations[1][2] = -1.;
        relations[1][1] = 1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.own.team = 1;
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":200}"#).unwrap();
        let aimed = Aimed { reticle: Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &def), lock: (-1., 0.) };
        let mut look = |receiver: &Receiver, struck| {
            let found = targets.find(receiver, &teams, &bodies, &mut collision, world,
                ([0., 1., 10.], [0., 0., -1.]), (0, 1), [Some(aimed), None], &[], struck);
            (found.relations[0], found.hover.map(|h| (h.kind, h.source, h.team, h.health, h.relation)))
        };
        let post = Struck { building: 2, team: 2, health: 12_000., point: [0., 1., 0.] };
        assert_eq!(look(&receiver, Some(post)), (2., Some((k::TURRET, 2, 2, 12_000., 2.))));
        assert_eq!(look(&receiver, Some(Struck { team: 1, ..post })), (1., Some((k::TURRET, 2, 1, 12_000., 1.))));
        assert_eq!(look(&receiver, Some(Struck { health: 0., ..post })), (NOTHING, None), "wreck");
        assert_eq!(look(&receiver, None), (NOTHING, None), "beside it");
        let mut row = [0.; r::STRIDE];
        (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM], row[r::HEALTH]) = (k::SOLDIER as f64, 3., 1., 2., 80.);
        row[r::POSITION + 2] = 5.;
        receiver.set_test_row(1, row);
        assert_eq!(look(&receiver, Some(post)).1.map(|h| h.0), Some(k::SOLDIER));
    }

    fn low_wall(collision: &mut CollisionOwner, [left, right]: [f32; 2]) -> (u32, u32) {
        use bfe_content::install::CollisionKernel;
        let vertices = [-2., 0., 0., 2., 0., 0., 2., right, 0., -2., left, 0.];
        let indices = [0, 1, 2, 0, 2, 3];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        (tree, collision.world(tree, -1, -1))
    }

    #[test]
    fn space_hover_stops_at_cover_for_parked_and_flying_craft() {
        use crate::local::space::Hull;
        use crate::online::space_hulls::{aimed_surface, Sight, Surface};
        use bfe_sim::space::flight::{SpaceFlightProfile, SpaceFlightState};
        let mut collision = Box::new(CollisionOwner::new());
        let (tree, world) = low_wall(&mut collision, [2., 2.]);
        let bounds = bfe_sim::space::bounds::SpaceBounds::from_world_json(&bfe_content::Value::Null);
        let profile = SpaceFlightProfile {
            collision_tree: Some(tree), bounds_min: [-2., 0., 0.], bounds_max: [2., 2., 0.], ..Default::default()
        };
        for state in [SpaceFlightState::Landed, SpaceFlightState::Flying] {
            let mut hull = Hull { id: 3, generation: 4, state, ..Default::default() };
            hull.current.rotation[3] = 1.;
            hull.current.position[2] = -5.;
            hull.previous = hull.current;
            let ships = [Ship::new(&hull, &profile, 1.)];
            let mut sight = |eye, aim| aimed_surface(&mut collision, world, -1, &bounds,
                Sight { eye, aim, weapon_origin: eye, far: 60. }, &ships);
            let at = [0., 1., -5.];
            assert_eq!(sight([0., 1., 4.], at), None, "wall");
            assert_eq!(sight([0., 1., -1.], at), Some(Surface::Craft(3, 4)));
            let (lost, allocations) = bfe_test_alloc::measure_thread(|| sight([0., 1., -1.], [6., 1., -5.]));
            assert_eq!(lost, None, "off the hull");
            assert_eq!(allocations, 0);
        }
    }

    #[test]
    fn space_hover_sees_craft_and_buildings_through_a_hangar_membrane() {
        use crate::local::space::Hull;
        use crate::online::space_hulls::{aimed_surface, Sight, Surface};
        use bfe_content::{collision::mask, install::CollisionKernel};
        use bfe_sim::space::{bounds::SpaceBounds, flight::SpaceFlightProfile};
        let mut collision = Box::new(CollisionOwner::new());
        let (membrane, world) = low_wall(&mut collision, [2., 2.]);
        // A hangar shield as preparation writes it: solid, but to no vehicle and no flyer.
        let shield = mask::EVERY & !(mask::VEHICLE | mask::FLYER);
        collision.tree_masks(membrane, &[shield; 2]);
        // A fixed building behind the shield, and a craft just in front of it.
        let vertices = [-2., 0., -9., 2., 0., -9., 2., 2., -9.];
        let indices = [0, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        let building = collision.body_new(tree, 0) as u32;
        collision.io_mut()[20..26].copy_from_slice(&[-2., 0., -9., 2., 2., -9.]);
        collision.body_set(building);
        collision.world_order_slots(world, 1)[0] = building;
        collision.enable_body(building, true);
        let profile = SpaceFlightProfile {
            collision_tree: Some(membrane), bounds_min: [-2., 0., 0.], bounds_max: [2., 2., 0.], ..Default::default()
        };
        let mut hull = Hull { id: 5, generation: 8, ..Default::default() };
        hull.current.rotation[3] = 1.;
        hull.current.position[2] = -7.;
        hull.previous = hull.current;
        let ships = [Ship::new(&hull, &profile, 1.)];
        let mut behind = hull;
        behind.current.position[2] = -11.;
        behind.previous = behind.current;
        let hidden = [Ship::new(&behind, &profile, 1.)];
        let mut bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
        let eye = [0.5, 1., 4.];
        let sight = |owner: &mut CollisionOwner, bounds: &SpaceBounds, ships: &[Ship<'_>]| {
            aimed_surface(owner, world, -1, bounds, Sight { eye, aim: [0.5, 1., -9.], weapon_origin: eye, far: 60. }, ships)
        };
        assert_eq!(sight(&mut collision, &bounds, &ships), Some(Surface::Craft(5, 8)));
        assert_eq!(sight(&mut collision, &bounds, &[]), Some(Surface::Body(building)));
        assert_eq!(sight(&mut collision, &bounds, &hidden), Some(Surface::Body(building)));
        // A gunner looks past the gun he works, which stands in this world too.
        let own_gun = i32::try_from(building).unwrap();
        let past = aimed_surface(&mut collision, world, own_gun, &bounds,
            Sight { eye, aim: [0.5, 1., -9.], weapon_origin: eye, far: 60. }, &hidden);
        assert_eq!(past, Some(Surface::Craft(5, 8)));

        // A room's wall can be solid to soldiers and shots only: no shield, and nothing shows
        // through it, though its triangles leave flyers out as a shield's do.
        let corners = [[-2., 0., 0.], [2., 0., 0.], [2., 2., 0.]];
        for bits in [mask::SOLDIER | mask::ORDNANCE, mask::ORDNANCE, mask::EVERY & !(mask::BUILDING | mask::TERRAIN | mask::FLYER)] {
            collision.tree_masks(membrane, &[bits; 2]);
            for clear in [vec![], vec![corners]] {
                bounds.flyer_clear = clear;
                assert_eq!(sight(&mut collision, &bounds, &ships), None, "{bits:#b}");
                assert_eq!(sight(&mut collision, &bounds, &[]), None, "{bits:#b}");
            }
        }
        // A ship's system or gun can be solid like that too, and is found.
        collision.tree_masks(membrane, &[shield; 2]);
        for bits in [mask::SOLDIER | mask::VEHICLE | mask::ORDNANCE, mask::ORDNANCE] {
            collision.tree_masks(tree, &[bits]);
            bounds.flyer_clear = vec![corners];
            assert_eq!(sight(&mut collision, &bounds, &[]), Some(Surface::Body(building)));
        }
        bounds.flyer_clear.clear();

        // With a solid mask it blocks both, unless the authored opening identifies
        // it as a shield. The craft lies beyond the remaining distance after that step.
        collision.tree_masks(membrane, &[mask::ALL; 2]);
        assert_eq!(sight(&mut collision, &bounds, &ships), None);
        assert_eq!(sight(&mut collision, &bounds, &[]), None);
        bounds.flyer_clear.push(corners);
        assert_eq!(sight(&mut collision, &bounds, &ships), Some(Surface::Craft(5, 8)));
        assert_eq!(sight(&mut collision, &bounds, &[]), Some(Surface::Body(building)));
    }

    #[test]
    fn space_hover_ignores_a_parked_craft_between_the_chase_camera_and_soldier() {
        use crate::local::space::Hull;
        use crate::online::space_hulls::{aimed_surface, Sight, Surface};
        use bfe_sim::space::{bounds::SpaceBounds, flight::{SpaceFlightProfile, SpaceFlightState}};
        let mut collision = Box::new(CollisionOwner::new());
        let (tree, world) = low_wall(&mut collision, [2., 2.]);
        let profile = SpaceFlightProfile {
            collision_tree: Some(tree), bounds_min: [-2., 0., 0.], bounds_max: [2., 2., 0.], ..Default::default()
        };
        let hull = |id, z| {
            let mut h = Hull { id, generation: 2, state: SpaceFlightState::Landed, ..Default::default() };
            h.current.rotation[3] = 1.;
            h.current.position[2] = z;
            h.previous = h.current;
            h
        };
        let hulls = [hull(1, -2.), hull(2, -7.)];
        let ships = hulls.each_ref().map(|h| Ship::new(h, &profile, 1.));
        let bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
        let mut sight = |eye, weapon_origin, ships: &[Ship<'_>]| {
            aimed_surface(&mut collision, world, -1, &bounds,
                Sight { eye, weapon_origin, aim: [0., 1., -10.], far: 60. }, ships)
        };
        let eye = [0., 1., -1.];
        let soldier = [0., 1., -4.];
        assert_eq!(sight(eye, eye, &ships), Some(Surface::Craft(1, 2)));
        assert_eq!(sight(eye, soldier, &ships[..1]), None);
        assert_eq!(sight(eye, soldier, &ships), Some(Surface::Craft(2, 2)));
        assert_eq!(sight([0., 1., 1.], soldier, &ships), None, "wall before the soldier");
    }

    #[test]
    fn a_soldier_aboard_a_craft_leaves_the_reticle_to_the_craft_behind_where_he_boarded() {
        use crate::local::space::{Frame, History, Hull};
        use crate::online::space_hulls::{aimed_surface, Sight, Surface};
        use crate::online::space_receiver::tests::seat_unit;
        use bfe_sim::space::{bounds::SpaceBounds, flight::SpaceFlightProfile};
        let mut collision = Box::new(CollisionOwner::new());
        let (tree, world) = low_wall(&mut collision, [2., 2.]);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let profile = SpaceFlightProfile {
            collision_tree: Some(tree), bounds_min: [-2., 0., 0.], bounds_max: [2., 2., 0.], ..Default::default()
        };
        let mut hull = Hull { id: 5, generation: 8, ..Default::default() };
        hull.current.rotation[3] = 1.;
        hull.current.position[2] = -9.;
        hull.previous = hull.current;
        let ships = [Ship::new(&hull, &profile, 1.)];
        let mut relations = [[0.; 8]; 8];
        relations[1][2] = -1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.own.team = 1;
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        let mut row = [0.; r::STRIDE];
        (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM]) = (k::SOLDIER as f64, 3., 1., 2.);
        (row[r::HEALTH], row[r::POSITION], row[r::POSITION + 2]) = (100., 0.5, -5.);
        receiver.set_test_row(1, row);
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":60}"#).unwrap();
        let reticle = Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &def);
        let eye = [0.5, 1., -1.];
        // Seen afresh, then through a lock kept from before he boarded.
        let mut look = |receiver: &Receiver| [(-1., 0.), (3., 1.)].map(|lock| {
            let found = targets.find(receiver, &teams, &bodies, &mut collision, world, (eye, [0., 0., -1.]),
                (0, 1), [Some(Aimed { reticle, lock }), None], &ships, None);
            (found.relations[0], found.hover.map(|h| h.key))
        });
        let (seen, gone) = ([(2., Some((3, 1))); 2], [(NOTHING, None); 2]);
        assert_eq!(look(&receiver), seen, "on foot before the craft");

        seat_unit(&mut receiver, 3, false);
        assert_eq!(look(&receiver), gone, "aboard a craft");
        seat_unit(&mut receiver, 3, true);
        assert_eq!(look(&receiver), seen, "a chair's operator is still drawn");
        receiver.space_online = None;

        // A local battle lists its hidden crew by life instead.
        let mut history = History::new(Default::default());
        history.publish(&mut Frame { hidden_crew: vec![(3, 1)], ..Default::default() });
        receiver.space = Some(history);
        assert_eq!(look(&receiver), gone, "a local craft's crew");
        receiver.space.as_mut().unwrap().latest_mut().unwrap().hidden_crew[0].1 = 0;
        assert_eq!(look(&receiver), seen, "an earlier life's seat");

        let bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
        assert_eq!(aimed_surface(&mut collision, world, -1, &bounds,
            Sight { eye, aim: [0.5, 1., -9.], weapon_origin: eye, far: 60. }, &ships), Some(Surface::Craft(5, 8)));
    }

    #[test]
    fn space_hover_follows_the_drawn_reticle_when_the_nose_leaves_the_middle() {
        use crate::local::space::Hull;
        use crate::online::{hud::Aim, space_hulls::{aimed_surface, Sight, Surface}};
        use bfe_sim::space::{bounds::SpaceBounds, flight::SpaceFlightProfile};
        let mut collision = Box::new(CollisionOwner::new());
        let (tree, world) = low_wall(&mut collision, [2., 2.]);
        let profile = SpaceFlightProfile {
            collision_tree: Some(tree), bounds_min: [-2., 0., 0.], bounds_max: [2., 2., 0.], ..Default::default()
        };
        // The nose points down -z; the chase camera has turned 0.2 rad away from it.
        let eye = [0.5, 1., -1.];
        let turn = 0.2_f64;
        let mut camera = Matrix4::default();
        camera.make_rotation_y(turn).set_position_v3(&v3(eye));
        let mut view = crate::scene::View { values: [0.; bfe_render::shader::FRAME_FLOATS] };
        (view.values[0], view.values[5]) = (1., 1.5);
        view.values[16..32].copy_from_slice(&camera.invert().elements);
        let nose = [0., 0.02, -1.];
        let hull = |id, x| {
            let mut h = Hull { id, generation: 2, ..Default::default() };
            h.current.rotation[3] = 1.;
            h.current.position = [x, 0., -21.];
            h.previous = h.current;
            h
        };
        let hulls = [hull(1, 0.), hull(2, -20. * turn.tan())];
        let ships = hulls.each_ref().map(|h| Ship::new(h, &profile, 1.));
        let bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
        let aim = |detached_pilot| Aim { point: std::array::from_fn(|i| eye[i] + 1024. * nose[i]), project_x: true, detached_pilot };
        for (detached, enhanced, middle) in [(true, false, true), (true, true, false), (false, false, false)] {
            let ([x, _], through) = aim(detached).displayed(&view, enhanced).unwrap();
            assert_eq!(x == 0.5, middle);
            let sight = Sight { eye, aim: std::array::from_fn(|i| eye[i] + 1024. * through[i]), weapon_origin: eye, far: 60. };
            let under = if middle { Surface::Craft(2, 2) } else { Surface::Craft(1, 2) };
            assert_eq!(aimed_surface(&mut collision, world, -1, &bounds, sight, &ships), Some(under),
                "detached={detached} enhanced={enhanced}");
            if !middle {
                let length = (nose[1] * nose[1] + 1.0_f64).sqrt();
                assert!((0..3).all(|i| (through[i] - nose[i] / length).abs() < 1e-9), "{through:?}");
            }
        }
    }

    #[test]
    fn space_hover_passes_through_the_ship_gun_the_player_works() {
        use crate::local::space::Hull;
        use crate::online::space_hulls::{aimed_surface, Sight, Surface};
        use bfe_content::install::CollisionKernel;
        use bfe_sim::space::{bounds::SpaceBounds, flight::SpaceFlightProfile};
        let mut collision = Box::new(CollisionOwner::new());
        let (tree, world) = low_wall(&mut collision, [2., 2.]);
        let vertices = [-2., 0., -5., 2., 0., -5., 2., 2., -5.];
        let indices = [0, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let gun_tree = collision.tree(positions, &indices, &bvh);
        let gun = collision.body_new(gun_tree, 0) as u32;
        collision.io_mut()[20..26].copy_from_slice(&[-2., 0., -5., 2., 2., -5.]);
        collision.body_set(gun);
        collision.world_order_slots(world, 1)[0] = gun;
        collision.enable_body(gun, true);
        let profile = SpaceFlightProfile {
            collision_tree: Some(tree), bounds_min: [-2., 0., 0.], bounds_max: [2., 2., 0.], ..Default::default()
        };
        let mut hull = Hull { id: 5, generation: 8, ..Default::default() };
        hull.current.rotation[3] = 1.;
        hull.current.position[2] = -9.;
        hull.previous = hull.current;
        let ships = [Ship::new(&hull, &profile, 1.)];
        let bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
        let eye = [0.5, 1., -1.];
        let mut sight = |ignore, weapon_origin| {
            aimed_surface(&mut collision, world, ignore, &bounds, Sight { eye, aim: [0.5, 1., -9.], weapon_origin, far: 60. }, &ships)
        };
        // From behind the gun, then from its own eye inside the mesh's front.
        for (origin, unskipped) in [([0.5, 1., -5.5], None), (eye, Some(Surface::Body(gun)))] {
            assert_eq!(sight(-1, origin), unskipped);
            assert_eq!(sight(gun as i32, origin), Some(Surface::Craft(5, 8)));
        }
    }

    fn aim_over_cover(top: [f32; 2], behind: f64, posture: f64, yaw: f64, ray: ([f64; 3], [f64; 3]), exposed: bool) {
        use bfe_content::{collision::mask, install::CollisionKernel};
        let mut collision = Box::new(CollisionOwner::new());
        let (tree, world) = low_wall(&mut collision, top);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.own.team = 1;
        let mut row = [0.; r::STRIDE];
        (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM]) = (k::SOLDIER as f64, 3., 1., 2.);
        row[r::POSITION + 2] = -behind;
        row[r::POSTURE] = posture;
        row[r::YAW] = yaw;
        row[r::HEALTH] = 80.;
        receiver.set_test_row(1, row);
        let mut relations = [[0.; 8]; 8];
        relations[1][2] = -1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":60}"#).unwrap();
        for family in [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2] {
            receiver.control_family = family;
            let reticle = Reticle::new_for_family(family, &def);
            let mut look = |collision: &mut CollisionOwner, lock| {
                targets.find(&receiver, &teams, &bodies, collision, world, ray, (0, 1), [Some(Aimed { reticle, lock }), None], &[], None)
            };
            // Each ray qualifies for the search when the wall only blocks movement.
            collision.tree_masks(tree, &[mask::SOLDIER; 2]);
            assert_eq!(look(&mut collision, (-1., 0.)).relations, [2., NOTHING]);
            collision.tree_masks(tree, &[mask::ORDNANCE; 2]);
            for lock in [(-1., 0.), (3., 1.)] {
                let (found, allocations) = bfe_test_alloc::measure_thread(|| look(&mut collision, lock));
                assert_eq!(found.relations, [if exposed { 2. } else { NOTHING }, NOTHING], "{family:?} {lock:?} {ray:?}");
                assert_eq!(found.hover.map(|h| (h.key, h.health)), exposed.then_some(((3, 1), 80.)));
                assert_eq!(allocations, 0);
            }
        }
    }

    #[test]
    fn low_cover_allows_direct_aim_at_an_exposed_head_but_not_a_near_miss() {
        // Both high rays clear the wall and enter the targeting sphere. Only one hits.
        for (x, y, exposed) in [(0.3, 1.65, false), (-0.09, 1.65, true), (0., 1., false)] {
            aim_over_cover([1.4; 2], 0.6, 0., 0., ([x, y, 10.], [0., 0., -10.]), exposed);
        }
    }

    #[test]
    fn sloped_cover_blocks_the_ray_to_a_crouched_head() {
        // The top is 1.28 + 0.5x, at 1.405 m where we aim. Reversing the slope exposes the head.
        let ray = ([0.25, 1.365, 10.], [0., 0., -1.]);
        aim_over_cover([0.28, 2.28], 0.6, 1., std::f64::consts::FRAC_PI_2, ray, false);
        aim_over_cover([2.28, 0.28], 0.6, 1., std::f64::consts::FRAC_PI_2, ray, true);
    }

    #[test]
    fn upward_aim_reaches_an_exposed_head_above_low_cover() {
        // Aiming at the head centre (-0.09, 1.65, -0.44) crosses the wall at 1.567 m.
        let ray = ([-0.09, 1., 3.], [0., 0.65, -3.44]);
        aim_over_cover([1.55; 2], 0.6, 0., 0., ray, true);
        aim_over_cover([1.58; 2], 0.6, 0., 0., ray, false);
    }

    #[test]
    fn the_head_can_clear_low_cover_even_when_its_near_face_crosses_the_wall() {
        let ray = ([-0.09, 1.65, 10.], [0., 0., -1.]);
        for behind in [0.1, 0.27] {
            aim_over_cover([1.55; 2], behind, 0., 0., ray, true);
            aim_over_cover([1.75; 2], behind, 0., 0., ray, false);
        }
    }

    #[test]
    fn low_cover_hides_a_folded_droideka_but_exposes_the_deployed_cylinder() {
        let mut collision = Box::new(CollisionOwner::new());
        let (_, world) = low_wall(&mut collision, [1.4; 2]);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let mut relations = [[0.; 8]; 8];
        relations[1][2] = -1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":60}"#).unwrap();
        let mut row = [0.; r::STRIDE];
        (row[r::ID], row[r::GENERATION], row[r::TEAM], row[r::HEALTH]) = (3., 1., 2., 80.);
        row[r::KIND] = k::DROIDEKA as f64;
        row[r::POSITION + 2] = -2.;
        let mut droid = Box::new(Receiver::new(serde_json::Value::Null));
        droid.own.team = 1;
        droid.control_family = bfe_family::GameFamily::Swbf2;
        let aimed = Aimed { reticle: Reticle::new_for_family(droid.control_family, &def), lock: (-1., 0.) };
        for (mode, exposed) in [(0., true), (12., false)] {
            row[r::MODE] = mode;
            droid.set_test_row(1, row);
            let found = targets.find(&droid, &teams, &bodies, &mut collision, world,
                ([0., 1.65, 10.], [0., 0., -1.]), (0, 1), [Some(aimed), None], &[], None);
            assert_eq!(found.hover.is_some(), exposed);
        }
    }

    // One full push turns more than five degrees in a tick, from beside an enemy onto him. At any point of
    // that tick a shot and the reticle's search find him only once the drawn crosshair does.
    #[test]
    fn local_stick_look_hovers_and_shoots_what_its_drawn_crosshair_is_on() {
        use crate::input::{controller::StickTurn, BattleInput};
        use crate::online::{input::{ClassTurn, Sender}, replicas::crosshair_ray, shot_aim::{Class, Scene}};
        use bfe_family::GameFamily::Swbf2;
        use bfe_interface::hotkeys::ControlContext::Infantry;
        use bfe_presentation::cameras::soldier::Section;
        use std::{cell::RefCell, rc::Rc};

        let collision = Rc::new(RefCell::new(Box::new(CollisionOwner::new())));
        let (_, world) = low_wall(&mut collision.borrow_mut(), [1.; 2]);
        let bodies = Bodies::new(&mut collision.borrow_mut(), world, &[], 0);
        let mut relations = [[0.; 8]; 8];
        relations[1][2] = -1.;
        let teams = Teams::fixture(relations, [false; 8]);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.enable_local_infantry_view();
        receiver.control_family = Swbf2;
        receiver.welcomed = true;
        receiver.corrections = 1;
        receiver.own.alive = true;
        receiver.own.id = 1.;
        receiver.own.team = 1;
        receiver.own.generation = 1.;
        receiver.own.zoom = 1.;
        receiver.own.position = [0., 0., 2.];
        let mut row = [0.; r::STRIDE];
        (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM]) = (k::SOLDIER as f64, 3., 1., 2.);
        row[r::HEALTH] = 100.;
        row[r::POSITION..r::POSITION + 3].copy_from_slice(&[0.2, 0.6, 42.]);
        receiver.set_test_row(1, row);
        let mut targets = Targets::new(vec![], vec![]);
        let def = bfe_content::json::parse(r#"{"ReticleRange":60}"#).unwrap();
        let aimed = Aimed { reticle: Reticle { angle: 1., ..Reticle::new_for_family(Swbf2, &def) }, lock: (-1., 0.) };
        let sections = [Section { center: [0., 1.6, 0.], tilt: 0., ..Default::default() }; 6];
        let scene = Scene::new(collision.clone(), world, vec![Class { track: [3.5; 3], scale: 1., walker: None, sections: Some(sections) }]);
        scene.borrow_mut().position = receiver.own.position;
        scene.borrow_mut().targets.push((3, HitShape {
            r#type: ShapeType::Sphere, part: ShapePart::Body, center: [0.2, 1.6, 42.], radius: 0.65, ..Default::default()
        }));

        for first in [true, false] {
            for (alpha, on) in [(0., false), (0.2, false), (0.4, false), (0.96, true), (1., true)] {
                let mut input = BattleInput::default();
                input.controller.occupy(Swbf2, Infantry);
                input.controller.axes = [0., 0., 1., 0.];
                input.controller.tuning.acceleration = 0;
                let ((mut cmd, mut look, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
                cmd.held |= 1 << bfe_sim::gen::ClientHeld::Primary as u8;
                cmd.first_person = Some(first);
                // The whole turn ends at the enemy.
                receiver.own.yaw = look.x * 8. / 2048.;
                assert!(receiver.own.yaw.to_degrees() > 5.);
                let mut sender = Sender::new(&[ClassTurn::classic(8., [-0.8, 1.1])]);
                sender.aim_scene = Some(scene.clone());
                sender.feedback(&mut receiver);
                let mut stick = StickTurn::default();
                stick.take(std::iter::once((&mut look, input.controller.mouse_before_stick)), alpha);
                sender.tick(&cmd, &look, &flight, &receiver, 0., 0.);
                let shot = sender.fire_aim.unwrap();
                // The frame that sends the command, then the rest of its tick.
                for (frame, on) in [(alpha, on), (1., true)] {
                    let [x, y] = stick.loose(frame);
                    sender.set_loose(&crate::generated_input::ClientLook { x, y }, 1., false, frame);
                    sender.preview(&receiver);
                    let drawn = (receiver.own.position, sender.yaw, sender.pitch, 0, false);
                    let ray = crosshair_ray(drawn, first, 1., (!first).then_some(&sections));
                    let found = targets.find(&receiver, &teams, &bodies, &mut collision.borrow_mut(), world, ray, (0, 1), [Some(aimed), None], &[], None);
                    assert_eq!(found.hover.map(|h| h.key), on.then_some((3, 1)), "first {first} alpha {alpha} frame {frame}");
                    let (aim, _, struck) = scene.borrow().sample(&receiver.own, sender.yaw, sender.pitch, first, 1.);
                    assert_eq!(struck, on.then_some(3), "first {first} alpha {alpha} frame {frame}");
                    if frame == alpha {
                        assert_eq!(shot, [aim.yaw, aim.pitch], "first {first} alpha {alpha}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_reticle_reads_its_range_cone_and_lock_from_the_definition() {
        let def = |text: &str| bfe_content::json::parse(text).unwrap();
        // The round's flight when no range was extracted; a lock's range
        // when the round has none; the extracted range first, never below 0.
        let rifle = Reticle::new(&def(r#"{"ordnance":{"Velocity":200,"LifeSpan":1.5},"TargetEnemy":1,"TargetFriendly":1}"#));
        assert_eq!((rifle.far, rifle.angle, rifle.lock_range), (300., 0., 0.));
        assert_eq!(rifle.relation_mask, 1 | 4);
        let launcher = Reticle::new(&def(r#"{"LockOnRange":150,"LockOnAngle":6,"TargetVehicle":1,"TargetPerson":0}"#));
        assert_eq!((launcher.far, launcher.angle, launcher.lock_range), (150., 6., 150.));
        assert_eq!(launcher.category_mask & 8, 8);
        assert_eq!(launcher.category_mask & 1, 0);
        assert_eq!(Reticle::new(&def(r#"{"ReticleRange":-5,"LockOnRange":150}"#)).far, 0.);
        assert_eq!(Reticle::new(&def("{}")).far, 0.);
        // An ordinary 2004 weapon's own aim size opens the cone that colours its reticle.
        let blaster = def(r#"{"ReticleRange":200,"AutoAimSize":"1.0"}"#);
        assert!((Reticle::new(&blaster).angle - 4.125).abs() < 0.001);
        assert_eq!(Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &blaster).angle, 0.);
        // 2004 emitters without Velocity/LifeSpan keep LockOnRange even when ConeLength or Range is set.
        let arc_2004 = def(r#"{"ordnance":{"ConeLength":30},"LockOnRange":64}"#);
        assert_eq!(Reticle::new(&arc_2004).far, 64.);
        assert_eq!(Reticle::new_for_family(bfe_family::GameFamily::Swbf1, &arc_2004).far, 64.);
        assert_eq!(Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &arc_2004).far, 30.);
        // 2005 beam and emitter weapons omit Velocity and advertise Range or ConeLength instead.
        let beam = Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &def(r#"{"ordnance":{"Range":"320","LifeSpan":"0.2"}}"#));
        assert_eq!(beam.far, 320.);
        let emitter = Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &def(r#"{"ordnance":{"ConeLength":"14"}}"#));
        assert_eq!(emitter.far, 14.);
    }

    #[test]
    fn classes_and_turrets_are_targets_as_the_browser_makes_them() {
        let def = |text: &str| bfe_content::json::parse(text).unwrap();
        let droid = Class::soldier(&def(r#"{"HealthType":"Droid","CollisionRootScale":1.25}"#));
        assert_eq!((droid.scale, droid.category), (1.25, 2));
        assert_eq!(Class::soldier(&def("{}")).category, 0);
        assert_eq!(Class::vehicle(&def(r#"{"HealthType":"animal"}"#)).category, 1);
        assert_eq!(Class::vehicle(&def("{}")).category, 3);
        // A box from (0,0,0) to (2,4,4), moved 10 along x.
        let mut matrix = [0.; 16];
        for i in [0, 5, 10, 15] {
            matrix[i] = 1.;
        }
        matrix[12] = 10.;
        let (center, radius) = turret_sphere(Some(&def("[[0,0,0],[2,4,4]]")), &matrix);
        assert_eq!((center, radius), ([11., 2., 2.], 3.));
        assert_eq!(turret_sphere(None, &matrix), ([10., 1., 0.], 1.));
    }

    #[test]
    fn a_mark_names_a_soldier_by_slot_and_anything_else_by_id() {
        assert_eq!(marked_key((7, 3)), (7, 3));
        assert_eq!(marked_key((0x8000 | 41, 2)), (41, 2));
    }

    // A man stands 20 m off, a craft that rests landed 10 m off with its drawn hull in the way or
    // beside the line. The reticle is on him only where a round would reach him.
    #[test]
    fn a_man_behind_a_parked_crafts_solid_hull_is_not_under_the_reticle() {
        use crate::local::space::Hull;
        use bfe_content::install::CollisionKernel;
        use bfe_sim::space::flight::{ParkedShots, SpaceFlightProfile, SpaceFlightState};
        let mut collision = Box::new(CollisionOwner::new());
        let triangle = [-3., -3., 0., 3., -3., 0., 0., 3., 0.];
        let indices = [0, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&triangle), &indices);
        let positions = collision.positions(&triangle);
        let closed = collision.tree(positions, &indices, &bvh);
        let empty = collision.positions(&[]);
        let nothing = collision.tree(empty, &[], &bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&[]), &[]));
        let world = collision.world(nothing, -1, -1);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let profile = SpaceFlightProfile { collision_tree: Some(closed), bounds_min: [-3., -3., 0.], bounds_max: [3., 3., 0.], ..Default::default() };
        let mut open = profile.clone();
        open.parked_hull = ParkedShots::install(&mut collision, &[4., -3., 0., 6., -3., 0., 5., 3., 0.], &indices);
        let mut hull = Hull { generation: 1, state: SpaceFlightState::Landed, ..Default::default() };
        hull.current.position = [0., 1., -10.];
        hull.current.rotation[3] = 1.;
        hull.previous = hull.current;
        let mut receiver = Box::new(Receiver::new(serde_json::json!({})));
        let mut row = [0.; r::STRIDE];
        (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::HEALTH]) = (k::SOLDIER as f64, 3., 1., 100.);
        row[r::POSITION + 2] = -20.;
        receiver.set_test_row(1, row);
        let def = bfe_content::json::parse(r#"{"ordnance":{"Velocity":200,"LifeSpan":1.5},"TargetEnemy":1,"TargetFriendly":1,"TargetNeutral":1}"#).unwrap();
        let aimed = Aimed { reticle: Reticle::new_for_family(bfe_family::GameFamily::Swbf2, &def), lock: (-1., 0.) };
        let mut targets = Targets::new(vec![], vec![]);
        let mut on_him = |craft: &[Ship<'_>]| targets.find(&receiver, &Teams::default(), &bodies, &mut collision, world,
            ([0., 1., 0.], [0., 0., -1.]), (0, 0), [Some(aimed), None], craft, None).hover.is_some_and(|h| h.key == (3, 1));
        assert!(on_him(&[]), "nothing between");
        assert!(!on_him(&[Ship::new(&hull, &profile, 1.)]), "behind the hull");
        assert!(on_him(&[Ship::new(&hull, &open, 1.)]), "through the opening rounds pass");
    }

    // The wall stands at z = 0 and a hull at z = 5, seen from z = 10.
    #[test]
    fn a_2004_sight_line_passes_hulls_and_ends_at_the_targets_ball() {
        use bfe_content::install::CollisionKernel;
        let mut collision = Box::new(CollisionOwner::new());
        let vertices = [-9., -9., 0., 9., -9., 0., 0., 9., 0.];
        let indices = [0, 2, 1, 0, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        let world = collision.world(tree, -1, -1);
        let geometry = super::super::collision::Geometry { class: 7, tree, bounds: [-9., -9., 0., 9., 9., 0.], leans: true };
        let mut bodies = Bodies::new(&mut collision, world, &[geometry], 0);
        let mut receiver = Box::new(Receiver::new(serde_json::json!({})));
        receiver.corrections = 1;
        let row = &mut receiver.own_fact;
        row[r::KIND] = k::VEHICLE as f64;
        (row[r::ID], row[r::GENERATION], row[r::CLASS_ID]) = (5., 9., 7.);
        row[r::POSITION + 2] = 5.;
        row[r::QUATERNION + 3] = 1.;
        bodies.frame(&receiver, &mut collision, world);
        let hulls = bodies.kernels();
        let from = [0., 0., 10.];
        assert!(!clear(&mut collision, world, -1, from, [0., 0., 2.], &Sight::default()), "the hull is in the way");
        let hull = Sight { body: i32::try_from(bodies.hull((5, 9)).unwrap().0).ok(), ..Default::default() };
        assert!(clear(&mut collision, world, -1, from, [0., 0., 2.], &hull), "the hull itself is visible");
        assert!(clear_swbf1(hulls, &mut collision, world, from, [0., 0., 2.], 0.5));
        assert!(!clear_swbf1(hulls, &mut collision, world, from, [0., 0., -3.], 0.5), "the wall is in the way");
        assert!(clear_swbf1(hulls, &mut collision, world, from, [0., 0., -3.], 3.5), "its ball reaches this side");
    }

    #[test]
    fn a_marked_craft_is_found_where_it_is_drawn_for_as_long_as_it_lives() {
        use crate::local::space::{Counts, Frame, History, Hull, Pose};
        use bfe_sim::units::target_lock::CRAFT_ID;
        let at = |x: f64| Pose { position: [x, 5., 0.], ..Default::default() };
        // Its record has the low half of its life's number.
        let hull = Hull { id: 2, generation: 4, class: 77, team: 2, previous: at(10.), current: at(20.), health: 300., max_health: 400., ..Default::default() };
        let size = Counts { fighters: 4, ..Default::default() };
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.team = 1;
        let mut show = |health: f64| {
            let mut frame = Frame::reserved(size);
            frame.tick += 10;
            frame.hulls.push(Hull { health, ..hull });
            let mut history = History::new(size);
            history.publish(&mut frame);
            receiver.space = Some(history);
            receiver.clock.shown = 9.5;
            let key = marked_key((0x8000 | (CRAFT_ID + 2) as u16, 0x1_0004));
            marked_craft(&receiver, &Teams::default(), &[(5, 1), (77, 3)], key)
        };
        let marked = show(300.).unwrap();
        assert_eq!((marked.target.key, marked.target.kind, marked.target.source, marked.target.team), ((CRAFT_ID + 2, 0x1_0004), k::VEHICLE, 3, 2));
        assert_eq!((marked.point, marked.radius), ([15., 5., 0.], CRAFT_RADIUS));
        assert_eq!((marked.target.health, marked.max_health), (300., Some(400.)));
        assert!(show(0.).is_none(), "a wreck");
        let other = |key| marked_craft(&receiver, &Teams::default(), &[], key).is_none();
        assert!(other((CRAFT_ID + 2, 5)) && other((CRAFT_ID + 1, 4)) && other((2, 4)));
    }

    // A unit's height for its name: the top of its own shapes, by class scale and posture; a
    // droideka's deployed shape.
    #[test]
    fn a_units_height_is_its_own_by_class_and_posture() {
        let trooper = unit_height(k::SOLDIER, 0, 0., 1.);
        let wookiee = unit_height(k::SOLDIER, 0, 0., 1.25);
        let crouched = unit_height(k::SOLDIER, 0, 1., 1.);
        assert!(trooper > 1.5 && trooper < 2.2, "{trooper}");
        assert!((wookiee - 1.25 * trooper).abs() < 1e-9, "{wookiee}");
        assert!(crouched < trooper, "{crouched}");
        assert_eq!(unit_height(k::SOLDIER, 3, 1., 1.), trooper, "in the air he stands");
        assert_eq!(unit_height(k::DROIDEKA, 0, 0., 1.), 2.);
    }

    #[test]
    fn stealthed_enemy_is_hidden_from_reticle_targets_while_ally_stays_visible() {
        use bfe_content::install::CollisionKernel;
        let mut relations = [[-1.; 8]; 8];
        for (team, row) in relations.iter_mut().enumerate() {
            row[0] = 0.;
            row[team] = 1.;
        }
        relations[0].fill(0.);
        let teams = Teams::fixture(relations, [false; 8]);
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.team = 1;
        // Enemy spy at slot 4, life 2; friendly spy at slot 5, life 2.
        for (slot, team) in [(4usize, 2.), (5usize, 1.)] {
            let mut fact = [0.; r::STRIDE];
            fact[r::KIND] = k::SOLDIER as f64;
            fact[r::ID] = slot as f64;
            fact[r::GENERATION] = 2.;
            fact[r::TEAM] = team;
            fact[r::HEALTH] = 100.;
            fact[r::POSITION + 2] = 10.;
            receiver.set_test_row(slot, fact);
        }
        receiver.set_test_cloaks(0, &[(4, 2, 255, 3), (5, 2, 255, 3)]);
        let mut collision = Box::new(CollisionOwner::new());
        let vertices = [-1., -1., 0., 1., -1., 0., 0., 1., 0.];
        let indices = [0, 2, 1];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        let world = collision.world(tree, -1, -1);
        let bodies = Bodies::new(&mut collision, world, &[], 0);
        let mut targets = Targets::new(Vec::new(), Vec::new());
        targets.rows(&receiver, &teams, &bodies, (0, 1), None);
        assert!(targets.unit((4, 2)).is_none(), "stealthed enemy omitted from reticle & hover");
        assert!(targets.unit((5, 2)).is_some(), "stealthed teammate remains visible");
    }
}
