//! Match identities are roster slots. A body or a seat only locates the current life.
//! Recheck visual aim and cover each frame, independently of weapon lock memory.
use super::{BattleAuthority, BattleController, Receiver, Replay, View};
use crate::{graphics::eye_hud, local::space::Hull, online::{mission, replicas::Replicas, roster::Character}};
use arrayvec::{ArrayString, ArrayVec};
use bfe_battle_ui::battle2::{name_alpha, NameTag};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::{collision, space::flight::SpaceFlightProfile, wire::space::MAX_FIGHTERS};
use std::cell::OnceCell;

/// Where a point of the battle is on the window (0 to 1 across and down) and how far it is from
/// the camera; none behind the camera or off the picture, where the game draws no name.
pub(super) fn name_point(camera: &crate::scene::View, [x, y, z]: [f32; 3]) -> Option<([f32; 2], f64)> {
    use three::{Matrix4, Vector3};
    let mut m = Matrix4::default();
    m.elements.copy_from_slice(&camera.values[16..32]);
    let mut p = Vector3::new(f64::from(x), f64::from(y), f64::from(z));
    p.apply_matrix4(&m);
    if p.z >= 0. {
        return None;
    }
    let distance = (p.x * p.x + p.y * p.y + p.z * p.z).sqrt();
    m.elements.copy_from_slice(&camera.values[..16]);
    p.apply_matrix4(&m);
    let inside = |v: f64| (-1.0..=1.0).contains(&v);
    (inside(p.x) && inside(p.y) && inside(p.z)).then_some(([((1. + p.x) * 0.5) as f32, ((1. - p.y) * 0.5) as f32], distance))
}

type Point = [f64; 3];
type Life = (u32, u32);
type Record = [f64; r::STRIDE];

/// Draw only the highest priority name over a vehicle. A pin takes precedence
/// over the pilot, then passengers follow in seat order.
struct Subject {
    kind: u32,
    key: Life,
    seat: u8,
    center: Point,
    half: [f64; 2],
    collider: Option<u32>,
    craft: bool,
}

impl Subject {
    fn soldier(row: &Record, slot: usize, replicas: &Replicas, battle: &BattleController) -> Option<Self> {
        let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
        let characters = battle.scene.characters.as_ref();
        if characters.is_some_and(|bank| bank.body_hidden(key)) || replicas.animated.held(key.0, key.1).is_some() {
            return None;
        }
        let feet = characters.and_then(|bank| bank.feet_world(key)).or_else(|| replicas.drawn_feet(key.0, key.1))?;
        // Keep the published class/posture height, but follow the interpolated
        // model. The most recent snapshot can be several steps ahead of it.
        let observed = battle.authority.receiver().mission_view.as_deref();
        let point = observed.and_then(|view| view.name_points.iter().find(|p| {
            p.character == slot && p.team == row[r::TEAM] as u8 && (p.life.slot, p.life.generation) == key
        })).copied().unwrap_or_else(|| mission::name_point(row, &*replicas.hud, slot));
        let height = (f64::from(point.head[1]) - row[r::POSITION + 1]) / 1.2;
        if !height.is_finite() || height <= 0. {
            return None;
        }
        Some(Self {
            kind: row[r::KIND] as u32, key, seat: 0,
            center: [feet[0], feet[1] + height * 0.5, feet[2]],
            half: [(height * 0.22).max(0.32), height * 0.5],
            collider: None, craft: false,
        })
    }

    fn mounted(row: &Record, receiver: &Receiver, replay: &Replay, replicas: &Replicas, view: &View) -> Option<Self> {
        let hull = occupied_mount(row, receiver)?;
        let key = (hull[r::ID] as u32, hull[r::GENERATION] as u32);
        let kind = hull[r::KIND] as u32;
        let (center, half) = if kind == k::TURRET {
            let (at, radius) = replicas.hud.turret_bounds(hull[r::BUILDING] as usize)?;
            (at, [radius; 2])
        } else {
            let (_, b) = replay.fleet.bodies.hull(key)?;
            let half = hull_extents(view, &replicas.hulls.drawn(key)?.elements, b);
            (replicas.hulls.aim_point(key)?, half)
        };
        Some(Self {
            kind, key, seat: row[r::SEAT_INDEX] as u8, center, half,
            collider: replay.mount_body(receiver, kind, key), craft: false,
        })
    }

    fn craft(row: &Record, ships: &[Ship<'_>], index: u8, seat: u8) -> Option<Self> {
        let ship = ships.iter().find(|s| s.hull.id == usize::from(index) && s.hull.team == row[r::TEAM] as u8)?;
        let radius = ship.profile.sphere[3];
        if radius <= 0. {
            return None;
        }
        Some(Self {
            kind: k::VEHICLE, key: ship.key(), seat, center: ship.center,
            half: [0.72 * radius, 0.50 * radius], collider: None, craft: true,
        })
    }

    fn on_foot(&self) -> bool {
        matches!(self.kind, k::SOLDIER | k::DROIDEKA)
    }

    fn anchor(&self) -> [f32; 3] {
        let [x, y, z] = self.center;
        let lift = if self.on_foot() { 1.4 * self.half[1] } else { self.half[1] + 0.5 };
        [x as f32, (y + lift) as f32, z as f32]
    }

    /// Sight stops at the upper body, never in empty air above a wall.
    fn sight(&self) -> Point {
        let mut at = self.center;
        if self.on_foot() {
            at[1] += 0.6 * self.half[1];
        }
        at
    }

    /// The weapon can hold a lock while the player looks elsewhere. Require
    /// the live reticle to cross the drawn body as well as the matching life.
    fn aimed(&self, view: &View, reticle: [f64; 2], hovered: Option<(u32, Life)>) -> bool {
        if hovered != Some((self.kind, self.key)) {
            return false;
        }
        let [x, y, z] = self.center;
        let p = view.values.first_chunk::<16>().unwrap();
        let v = view.values[16..].first_chunk::<16>().unwrap();
        let eye = bfe_render::math::transform4(v, [x, y, z, 1.]);
        let [x, y, _, w] = bfe_render::math::transform4(p, eye);
        w > 0. && (x - (2. * reticle[0] - 1.) * w).abs() <= p[0].abs() * self.half[0]
            && (y - (1. - 2. * reticle[1]) * w).abs() <= p[5].abs() * self.half[1]
    }
}

/// A broadside hull can fill the sight along its length. Project all three
/// local axes into the eye plane so the same ship seen nose-on stays narrow.
fn hull_extents(view: &View, world: &[f64; 16], b: [f64; 6]) -> [f64; 2] {
    let eye = bfe_render::math::mul(view.values[16..].first_chunk().unwrap(), world);
    [0, 1].map(|i| 0.5 * (eye[i].abs() * (b[3] - b[0])
        + eye[i + 4].abs() * (b[4] - b[1]) + eye[i + 8].abs() * (b[5] - b[2])))
}

/// The soldier's current seat lease names the gun. A placed turret can
/// retain its neutral building team while occupied by a player on either side.
fn occupied_mount<'a>(row: &Record, receiver: &'a Receiver) -> Option<&'a Record> {
    let id = row[r::SEAT_VEHICLE_ID];
    let generation = row[r::SEAT_VEHICLE_GENERATION];
    if row[r::SEAT_PRESENT] == 0. || row[r::TEAM] == 0.
        || receiver.own.mount.is_some_and(|(i, g, _)| (i, g) == (id as u32, generation as u32))
    {
        return None;
    }
    let hull = receiver.record(k::VEHICLE, id, generation).or_else(|| receiver.record(k::TURRET, id, generation))?;
    let neutral_gun = hull[r::KIND] == f64::from(k::TURRET) && hull[r::TEAM] == 0.;
    (hull[r::DEAD] == 0. && hull[r::HEALTH] > 0. && (neutral_gun || hull[r::TEAM] == row[r::TEAM])).then_some(hull)
}

// Fighter bodies are disabled in ordinary camera queries. All sight lines
// this frame share the sampled hulls, including ships without human crews.
struct Ship<'a> {
    hull: &'a Hull,
    profile: &'a SpaceFlightProfile,
    center: Point,
    fraction: f64,
    reach_sq: f64,
    inverse: OnceCell<three::Matrix4>,
}

impl<'a> Ship<'a> {
    fn new(hull: &'a Hull, profile: &'a SpaceFlightProfile, fraction: f64) -> Self {
        let (a, b) = (hull.previous.position, hull.current.position);
        let center = std::array::from_fn(|i| a[i] + fraction * (b[i] - a[i]));
        // A sphere around the root enclosing every corner of the collision
        // bounds, even for a banking craft or an off-centre model.
        let reach_sq = (0..3).map(|i| {
            let extent = profile.bounds_min[i].abs().max(profile.bounds_max[i].abs());
            (extent + 0.001).powi(2)
        }).sum();
        Self { hull, profile, center, fraction, reach_sq, inverse: OnceCell::new() }
    }

    fn key(&self) -> Life {
        (self.hull.id as u32, self.hull.generation)
    }
}

fn first_craft(state: &collision::State, view: &View, to: Point, ships: &[Ship<'_>]) -> Option<Life> {
    let eye = [view.values[32], view.values[33], view.values[34]];
    let delta = std::array::from_fn(|i| to[i] - eye[i]);
    let mut far = collision::dot(delta, delta).sqrt();
    if !far.is_finite() || far <= 0. {
        return None;
    }
    let dir = delta.map(|d| d / far);
    let mut first = None;
    for ship in ships {
        let Some(tree) = ship.profile.collision_tree else { continue };
        let offset = std::array::from_fn(|i| ship.center[i] - eye[i]);
        let along = collision::dot(offset, dir).clamp(0., far);
        let miss = std::array::from_fn(|i| offset[i] - along * dir[i]);
        if collision::dot(miss, miss) > ship.reach_sq {
            continue;
        }
        // Only ships a ray could hit ever need their full drawn transform.
        let inverse = ship.inverse.get_or_init(|| {
            let mut pose = ship.hull.previous.matrix(&ship.hull.current, ship.fraction);
            pose.invert();
            pose
        });
        let [ox, oy, oz] = collision::apply_matrix4(&inverse.elements, eye);
        let [dx, dy, dz] = collision::transform_direction(&inverse.elements, delta);
        let ray = collision::Ray { ox, oy, oz, dx, dy, dz };
        if let Some(hit) = collision::tree_raycast_masked(state, tree as usize, &ray, 0., far, bfe_content::collision::mask::ORDNANCE) {
            first = Some(ship.key());
            far = hit.distance;
        }
    }
    first
}

// Leave a few alternatives for crowded groups with overlapping labels.
// The roster can be much larger than the visible set.
const MAX: usize = 16;
struct Player {
    // A roster name is at most 32 bytes before lossy UTF-8 replacement.
    name: ArrayString<96>,
    head: [f32; 3],
    alpha: f32,
    friendly: bool,
    pinned: bool,
    priority: (bool, bool, u32, u8, usize),
}

#[derive(Default)]
pub(super) struct Players(ArrayVec<Player, MAX>);

impl Players {
    fn offer(&mut self, player: Player) {
        let at = self.0.partition_point(|p| p.priority < player.priority);
        if at == MAX {
            return;
        }
        if self.0.is_full() {
            self.0.pop();
        }
        self.0.insert(at, player);
    }

    /// Register stereo names only after sorting. Each anchor's index must
    /// refer to the same person in the published list and in both eyes.
    pub(super) fn project(&self, view: &View, mut eyes: Option<&mut eye_hud::Frame>) -> ArrayVec<NameTag<'_>, MAX> {
        let mut enemy = false;
        self.0.iter().filter_map(|p| {
            if enemy && !p.friendly {
                return None;
            }
            let at = match eyes.as_deref_mut() {
                Some(frame) => frame.name(p.head)?,
                None => name_point(view, p.head)?.0,
            };
            enemy |= !p.friendly;
            Some(NameTag { name: p.name.as_str(), at, friendly: p.friendly, pinned: p.pinned, alpha: p.alpha })
        }).collect()
    }
}

fn active(receiver: &Receiver) -> bool {
    receiver.show_names && receiver.welcomed && !receiver.spectator && receiver.own.alive && receiver.own.team != 0
}

fn participant<'a>(receiver: &'a Receiver, row: &Record, slot: usize) -> Option<&'a Character> {
    let (_, who) = receiver.roster.rows().nth(slot)?;
    let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
    let own = (receiver.own.id as u32, receiver.own.generation as u32);
    (who.human && who.team != 0 && f64::from(who.team) == row[r::TEAM]
        && own != key && receiver.roster.local != Some(slot)
        && mission::snapshot_body_alive(row) && !receiver.swbf2_stealthed(key)
        && receiver.swbf2_cloak_fade(key, who.team == receiver.own.team) < 1.)
        .then_some(who)
}

pub(super) fn players(battle: &BattleController, view: &View, playing: bool, eyes: Option<&eye_hud::Frame>) -> Players {
    let mut result = Players::default();
    let receiver = battle.authority.receiver();
    let Some(replicas) = battle.scene.online.as_deref().filter(|_| {
        playing && active(receiver) && battle.scene.spectator.is_none()
    }) else { return result };
    if !receiver.roster.rows().any(|(slot, who)| who.human && receiver.roster.local != Some(slot)) {
        return result;
    }
    let replay: &Replay = match &battle.authority {
        BattleAuthority::InstantAction { replay, .. } => replay,
        BattleAuthority::Online { client, .. } => &client.replay,
    };
    let mut ships = ArrayVec::<Ship<'_>, MAX_FIGHTERS>::new();
    if let (Some((frame, f)), Some(space)) = (receiver.space.as_ref().and_then(|s| s.sample(receiver.clock.shown)), &replay.space) {
        // The shared snapshot carries at most MAX_FIGHTERS. Exclude our own
        // ship from both the displayed names and sight obstructions.
        for h in frame.hulls.iter().take(MAX_FIGHTERS).filter(|h| h.health > 0. && frame.mount != Some(h.id)) {
            let Some(i) = space.meta.profile_hashes.iter().position(|class| *class == h.class) else { continue };
            if let Some(profile) = space.meta.data.profiles.get(i) {
                ships.push(Ship::new(h, profile, f));
            }
        }
    }
    let craft_on_ray = |to| first_craft(&replay.collision.borrow().state, view, to, &ships);
    let mut aimed_craft = None;
    let hud = &replicas.hud;
    let viewer = receiver.own.team;
    let hover = hud.hover_target.map(|t| (t.kind, t.key));
    for row in receiver.active().filter(|r| matches!(r[r::KIND] as u32, k::SOLDIER | k::DROIDEKA)) {
        let id = row[r::ID] as u32;
        let Some(slot) = hud.player_slot(id, row[r::GENERATION] as u32) else { continue };
        let Some(who) = participant(receiver, row, slot) else { continue };
        let friendly = who.team == viewer;
        if !friendly && (hud.team_relation(viewer, who.team as usize) >= 0. || !hud.reticle_visible) {
            continue;
        }
        let subject = if let Some((craft, seat)) = receiver.space_online.as_ref().and_then(|s| s.craft_seat(id)) {
            Subject::craft(row, &ships, craft, seat)
        } else if row[r::SEAT_PRESENT] != 0. {
            Subject::mounted(row, receiver, replay, replicas, view)
        } else {
            Subject::soldier(row, slot, replicas, battle)
        };
        let Some(subject) = subject else { continue };
        let aimed = hud.reticle_visible && if subject.craft {
            *aimed_craft.get_or_insert_with(|| hud.sight.aim.and_then(craft_on_ray)) == Some(subject.key)
        } else {
            subject.aimed(view, hud.reticle_at, hover)
        };
        if !friendly && !aimed {
            continue;
        }
        let head = subject.anchor();
        let distance = match eyes {
            Some(frame) => frame.distance(head),
            None => match name_point(view, head) {
                Some((_, distance)) => distance,
                None => continue,
            },
        };
        let alpha = name_alpha(if subject.craft { distance / 4. } else { distance }, 20.);
        if !distance.is_finite() || alpha <= 0. || !replicas.cameras.name_visible(view, subject.sight(), subject.collider) {
            continue;
        }
        if !ships.is_empty() && craft_on_ray(subject.sight()).is_some_and(|key| !subject.craft || subject.key != key) {
            continue;
        }
        let wire = who.name();
        let name = wire.trim();
        if name.is_empty() {
            continue;
        }
        let pinned = friendly && battle.is_friend(slot, name);
        let Ok(name) = ArrayString::<96>::from(name) else { continue };
        result.offer(Player {
            name, head, alpha, friendly, pinned,
            priority: (!aimed, !pinned, (distance * 10.) as u32, subject.seat, slot),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> View {
        let mut v = View { values: [0.; bfe_render::shader::FRAME_FLOATS] };
        v.values[16..32].copy_from_slice(&bfe_render::interface::IDENTITY);
        // Symmetric 90 degree lens, looking down -Z.
        v.values[0] = 1.;
        v.values[5] = 1.;
        v.values[10] = -1.;
        v.values[11] = -1.;
        v.values[14] = -0.2;
        v
    }

    #[test]
    fn show_player_names_needs_a_living_viewer_and_a_current_human() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.team = 1;
        receiver.own.alive = true;
        receiver.welcomed = true;
        receiver.show_names = true;
        assert!(active(&receiver));
        receiver.spectator = true;
        assert!(!active(&receiver));
        receiver.spectator = false;
        receiver.show_names = false;
        assert!(!active(&receiver));
        receiver.show_names = true;
        receiver.own.alive = false;
        assert!(!active(&receiver));
        receiver.own.alive = true;
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::SOLDIER as f64;
        row[r::ID] = 7.;
        row[r::GENERATION] = 3.;
        row[r::TEAM] = 2.;
        let mut bytes = [1, 0, 0, 0, 1, 2, 1, 7, 0, 0, 0, 3, 0, 4, 0, 42, 0, 1, 3, b'A', b'c', b'e'];
        receiver.roster.receive(4, 70000, &bytes).unwrap();
        assert_eq!(participant(&receiver, &row, 0).unwrap().name(), "Ace");
        assert!(participant(&receiver, &row, 1).is_none());
        receiver.roster.local = Some(0);
        assert!(participant(&receiver, &row, 0).is_none(), "own roster place");
        receiver.roster.local = None;
        receiver.own.id = 7.;
        receiver.own.generation = 3.;
        assert!(participant(&receiver, &row, 0).is_none(), "own body");
        receiver.own.id = 5.;
        row[r::TEAM] = 1.;
        assert!(participant(&receiver, &row, 0).is_none(), "team change in flight");
        row[r::TEAM] = 2.;
        row[r::STATE] = 7.;
        assert!(participant(&receiver, &row, 0).is_none(), "dying");
        row[r::STATE] = 0.;
        receiver.set_test_cloaks(0, &[(7, 3, 255, 3)]);
        assert!(participant(&receiver, &row, 0).is_none(), "cloak");
        receiver.set_test_cloaks(0, &[(7, 3, 250, 0)]);
        assert!(participant(&receiver, &row, 0).is_none(), "visually hidden during decloak");
        row[r::GENERATION] = 4.;
        assert!(participant(&receiver, &row, 0).is_some(), "new life");
        bytes[6] = 0;
        receiver.roster.receive(4, 70000, &bytes).unwrap();
        assert!(participant(&receiver, &row, 0).is_none(), "slot reclaimed by AI");
    }

    #[test]
    fn a_kept_lock_without_current_aim_cannot_identify_an_enemy() {
        let view = camera();
        let mut subject = Subject {
            kind: k::SOLDIER, key: (3, 7), seat: 0, center: [0., 0., -10.],
            half: [0.35, 0.9], collider: None, craft: false,
        };
        let hover = Some((k::SOLDIER, (3, 7)));
        assert!(subject.aimed(&view, [0.5; 2], hover));
        assert!(!subject.aimed(&view, [0.55, 0.5], hover));
        assert!(!subject.aimed(&view, [0.5; 2], Some((k::VEHICLE, (3, 7)))));
        assert!(!subject.aimed(&view, [0.5; 2], Some((k::SOLDIER, (3, 6)))));
        assert!(!subject.aimed(&view, [0.5; 2], None));
        assert!(subject.sight()[1] < 0.9 && subject.anchor()[1] > 0.9);
        subject.center[2] = 10.;
        assert!(!subject.aimed(&view, [0.5; 2], hover));
        assert!(name_point(&view, subject.anchor()).is_none());
        assert!(name_point(&view, [11., 0., -10.]).is_none());
    }

    #[test]
    fn aiming_near_the_bow_only_finds_the_ship_when_it_is_broadside() {
        let view = camera();
        let bounds = [-1., -1.5, -4., 1., 1.5, 4.];
        let mut frame = bfe_render::interface::IDENTITY;
        let mut subject = Subject {
            kind: k::VEHICLE, key: (2, 5), seat: 0, center: [0., 0., -10.],
            half: hull_extents(&view, &frame, bounds), collider: None, craft: false,
        };
        let hover = Some((k::VEHICLE, (2, 5)));
        let sight = [0.65, 0.5];
        assert!(!subject.aimed(&view, sight, hover));
        frame[0] = 0.;
        frame[2] = -1.;
        frame[8] = 1.;
        frame[10] = 0.;
        subject.half = hull_extents(&view, &frame, bounds);
        assert!(subject.aimed(&view, sight, hover));
        assert!(!subject.aimed(&view, sight, None));
        assert!(!subject.aimed(&view, [0.72, 0.5], hover));
    }

    #[test]
    fn a_neutral_turret_takes_the_gunners_team_only_for_the_current_seat() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut gunner = [0.; r::STRIDE];
        gunner[r::SEAT_PRESENT] = 1.;
        gunner[r::SEAT_VEHICLE_ID] = 8.;
        gunner[r::SEAT_VEHICLE_GENERATION] = 3.;
        let mount = |kind, id, team, health| {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = f64::from(kind);
            row[r::ID] = id;
            row[r::GENERATION] = 3.;
            row[r::TEAM] = team;
            row[r::HEALTH] = health;
            row
        };
        receiver.insert_fact(k::TURRET, mount(k::TURRET, 8., 0., 100.));
        receiver.insert_fact(k::VEHICLE, mount(k::VEHICLE, 9., 0., 100.));
        receiver.insert_fact(k::TURRET, mount(k::TURRET, 10., 1., 100.));
        receiver.insert_fact(k::TURRET, mount(k::TURRET, 11., 0., 0.));
        assert!(occupied_mount(&gunner, &receiver).is_none(), "no team");
        for team in [1., 2.] {
            gunner[r::TEAM] = team;
            assert!(occupied_mount(&gunner, &receiver).is_some());
        }
        receiver.own.mount = Some((8, 3, 0));
        assert!(occupied_mount(&gunner, &receiver).is_none(), "own emplacement");
        receiver.own.mount = None;
        gunner[r::SEAT_PRESENT] = 0.;
        assert!(occupied_mount(&gunner, &receiver).is_none(), "left the seat");
        gunner[r::SEAT_PRESENT] = 1.;
        gunner[r::SEAT_VEHICLE_GENERATION] = 2.;
        assert!(occupied_mount(&gunner, &receiver).is_none(), "gun rebuilt");
        gunner[r::SEAT_VEHICLE_GENERATION] = 3.;
        for id in [9., 10., 11.] {
            gunner[r::SEAT_VEHICLE_ID] = id;
            assert!(occupied_mount(&gunner, &receiver).is_none(), "neutral hull, wrong team or destroyed gun");
        }
        gunner[r::TEAM] = 1.;
        gunner[r::SEAT_VEHICLE_ID] = 10.;
        assert!(occupied_mount(&gunner, &receiver).is_some(), "team gun");
    }

    #[test]
    fn only_the_first_ship_crossed_by_the_sight_line_is_identified() {
        use bfe_content::install::CollisionKernel;
        let mut world = Box::new(collision::CollisionOwner::new());
        let vertices = [-2., -1., 0., 2., -1., 0., 0., 1., 0.];
        let index = [0, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &index);
        let positions = world.positions(&vertices);
        let tree = world.tree(positions, &index, &bvh);
        let profile = SpaceFlightProfile {
            collision_tree: Some(tree),
            bounds_min: [-2., -1., 0.],
            bounds_max: [2., 1., 0.],
            ..Default::default()
        };
        let ship = |id, x, z| {
            let mut hull = Hull { id, generation: 3, team: 1, ..Default::default() };
            hull.previous.position = [x, 0., z];
            hull.previous.rotation[3] = 1.;
            hull.current = hull.previous;
            hull
        };
        let mut hulls = [ship(7, 0., -25.), ship(8, 0., -15.), ship(9, 10., -10.)];
        hulls[2].current.position[0] = 0.;
        let ships = hulls.each_ref().map(|h| Ship::new(h, &profile, 0.5));
        let at = |to| first_craft(&world.state, &camera(), to, &ships);
        assert_eq!(at([0., 0., -10.]), None);
        assert!(ships.iter().all(|s| s.inverse.get().is_none()), "short ray skipped every mesh");
        assert_eq!(at([0., 0., -100.]), Some((8, 3)));
        assert!(ships[1].inverse.get().is_some());
        assert!(ships[2].inverse.get().is_none(), "off-axis ship skipped");
        assert_eq!(at([0., 0., -30.]), Some((8, 3)), "same frame, same nearest hull");
        assert_eq!(at([5., 0., -11.]), Some((9, 3)), "the interpolated ship");
        assert!(ships[2].inverse.get().is_some());
        assert_eq!(at([0., 0., -14.]), None, "a body in front of the craft is visible");
        assert_eq!(at([0., 10., -100.]), None, "aim clears the wings");
        let mut passenger = [0.; r::STRIDE];
        passenger[r::TEAM] = 1.;
        let subject = Subject::craft(&passenger, &ships, 9, 2).unwrap();
        assert_eq!((subject.center, subject.seat), ([5., 0., -10.], 2));
        passenger[r::TEAM] = 2.;
        assert!(Subject::craft(&passenger, &ships, 9, 2).is_none());
        let next = hulls.each_ref().map(|h| Ship::new(h, &profile, 1.));
        assert_eq!(first_craft(&world.state, &camera(), [0., 0., -100.], &next), Some((9, 3)), "new frame, new pose");
    }

    #[test]
    fn a_crowded_view_keeps_aim_and_friend_first_and_identifies_one_enemy() {
        let mut players = Players::default();
        let offer = |slot, aimed: bool, pinned: bool, friendly| Player {
            name: ArrayString::from("Pilot").unwrap(), head: [0., 0., -10.], alpha: 1.,
            friendly, pinned, priority: (!aimed, !pinned, 100, 0, slot),
        };
        for slot in 0..MAX {
            players.offer(offer(slot, false, false, true));
        }
        players.offer(offer(17, false, true, true));
        players.offer(offer(19, true, false, false));
        players.offer(offer(18, true, false, false));
        let tags = players.project(&camera(), None);
        assert_eq!(tags.len(), MAX - 1);
        assert!(!tags[0].friendly && tags[1].pinned);
        assert_eq!(tags.iter().filter(|t| !t.friendly).count(), 1);
    }
}
