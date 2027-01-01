//! Network combat admission feeds Ordnance and Presentation directly. The
//! retained wire identity is independent of a trigger: pellets, terminals and
//! automatic rounds keep their own visual lives without an authoritative World.
pub mod swbf2;
mod jets;
mod ride;
use jets::{Attachment, JetEffects};
#[cfg(test)]
pub(super) use jets::wing_frames;
use super::{
    index::Index,
    models::Model,
    particles::{self, Particles},
    receiver::Receiver,
};
use crate::{render_bridge::Bridge, resources::Resources};
use bfe_content_native::{
    effects::enhanced_ordnance::{BLAST as ENHANCED_BLAST, TRAIL as ENHANCED_TRAIL},
    loader::authored_json,
    BattleContent,
};
use bfe_presentation::{
    network_layout::{net_kind as wk, net_record as wire},
    ordnance::{style, Ordnance},
    ordnance_layout::{
        call_kind as ck, net_command as n, net_flag as nf, net_kind as nk, net_type as nt, ordnance_call as call, ordnance_flag as flag,
        ordnance_frame as f, ordnance_header as h, ordnance_kind as kind, ordnance_limits as limits, ordnance_record as r,
        ordnance_style as s, ordnance_style_flag as sf, VERSION,
    },
};
use bfe_presentation::sniper_layout::{sniper_flare as flare, sniper_limits as sn, sniper_streak as streak};
use serde::Deserialize;
use three::{Matrix4, Quaternion, Vector3};
// Replicated bolt slots: with every predicted bolt and the closing NET record
// they fill the ordnance input exactly.
const BOLTS: usize = limits::RECORDS - COSMETICS - 1;
// m over which a bolt drawn from the muzzle joins its path.
const MERGE: f64 = 8.;
#[derive(Clone, Copy, Default)]
// NetworkCombatViews retains a visual life separately from a trigger edge.
// Automatic fire, pellets and a terminal all have their own wire identity.
// The local bounded slot supplies an exactly representable numeric draw key;
// combining two u32 wire fields in an f64 would lose low identity bits.
struct Bolt {
    key: u32,
    active: bool,
    // A round from the space fleet, including its turret and tracer fire.
    space: bool,
    id: u32,
    generation: u32,
    tick: f64,
    expiry: f64,
    style: usize,
    position: [f64; 3],
    direction: [f64; 3],
    offset: [f64; 3],
    speed: f64,
    life: f64,
    merge: f64,
    flight: f64,
    execution: f64,
    started: bool,
    // Drawn at least once: its first frame already shows it in flight.
    seen: bool,
    terminal: bool,
    impact: Option<(Option<usize>, [f64; 3])>,
    // Who fired it and with which class of round (the wire's ids), for the
    // gun it is drawn from; `aimed` once that gun has been looked up.
    owner: (u32, u32),
    definition: usize,
    aimed: bool,
    // The player's own round already drawn from his trigger press: its
    // cosmetic's key. The world's copy is never drawn a second time.
    predicted: Option<u32>,
}
// An impact received before launch can already have stopped a predicted
// bolt. Keep that claim for the delayed launch, even after the shot expires.
struct EarlyImpact {
    key: (u32, u32),
    point: [f64; 3],
    predicted: Option<u32>,
}
// PredictedShots: the player's own bolt, drawn from the tick his weapon
// fires in the client's replay until the world's copy would have ended. The
// world owns hits and impacts even when a held shot uses local scatter.
#[derive(Clone, Copy, Default)]
struct Cosmetic {
    key: u32,
    style: usize,
    definition: usize,
    tick: f64,
    channel: u32,
    origin: [f64; 3],
    direction: [f64; 3],
    offset: [f64; 3],
    speed: f64,
    span: f64,
    life: f64,
    born: f64,
    until: f64,
    aimed: bool,
    claimed: bool,
    flashed: bool,
    world_ended: bool,
    // How far it had flown when last drawn: the next frame sweeps on from
    // there for a soldier in its way.
    flown: f64,
    fade: f64,
    // A piloted droid's round: its serial in the replay's account of them
    // (0: another gun's), and whether the world turned out not to fire it.
    recon: u32,
    refused: bool,
}
/// A confirmed shot still draws only its prediction. The launch already
/// accounts for surfaces the world traced, even if the local ray missed them.
/// Only a fading sniper streak also takes the world's ray, keeping the muzzle
/// where it was drawn.
fn reconcile_cosmetic_launch(cosmetic: &mut Cosmetic, bolt: &Bolt, orphan_point: Option<[f64; 3]>) {
    if cosmetic.fade > 0. {
        let muzzle: [f64; 3] = std::array::from_fn(|i| cosmetic.origin[i] + cosmetic.offset[i]);
        cosmetic.origin = bolt.position;
        cosmetic.direction = bolt.direction;
        if cosmetic.aimed {
            let offset: [f64; 3] = std::array::from_fn(|i| muzzle[i] - cosmetic.origin[i]);
            cosmetic.offset = if offset.iter().map(|o| o * o).sum::<f64>() > 400. { [0.; 3] } else { offset };
        }
    } else {
        cosmetic.shorten(bolt.life);
    }
    if let Some(point) = orphan_point {
        reconcile_cosmetic_end(cosmetic, point);
    }
}

/// Fading sniper streaks settle at the authoritative hit. An ordinary
/// bolt never extends through a nearer surface or resumes after stopping.
fn reconcile_cosmetic_end(cosmetic: &mut Cosmetic, point: [f64; 3]) {
    let along = (0..3).map(|i| (point[i] - cosmetic.origin[i]) * cosmetic.direction[i]).sum::<f64>().max(0.);
    let answer = along / cosmetic.speed;
    if cosmetic.fade > 0. {
        cosmetic.world_ended = true;
        cosmetic.life = answer.min(cosmetic.span);
        cosmetic.until = cosmetic.born + (cosmetic.life + cosmetic.fade).max(1.);
    } else {
        cosmetic.shorten(answer);
    }
}

/// A launch can confirm just one of the owner's predicted rounds. The
/// attribution channel on the wire may differ from the mounted weapon slot.
/// Pellets of one shot differ only in direction, and a lost packet can bring
/// their launches in any order: the nearest ray is the same pellet.
fn claim_bolt(cosmetics: &mut [Cosmetic], definition: usize, channel: u32, fired: f64, direction: [f64; 3]) -> Option<u32> {
    let along = |c: &Cosmetic| (0..3).map(|i| c.direction[i] * direction[i]).sum::<f64>();
    let cosmetic = cosmetics.iter_mut()
        .filter(|c| !c.claimed && c.recon == 0 && c.channel == channel && c.definition == definition)
        .filter(|c| (c.tick - fired).abs() <= 30.)
        .min_by(|a, b| (a.tick - fired).abs().total_cmp(&(b.tick - fired).abs()).then_with(|| along(b).total_cmp(&along(a))))?;
    cosmetic.claimed = true;
    Some(cosmetic.key)
}

/// The ray of a round known only by where it ended, from the muzzle of the shot
/// it was drawn with: an end names no direction of flight.
fn ended_ray(cosmetics: &[Cosmetic], definition: usize, fired: f64, end: [f64; 3]) -> [f64; 3] {
    let shot = cosmetics.iter().filter(|c| !c.claimed && c.definition == definition)
        .min_by(|a, b| (a.tick - fired).abs().total_cmp(&(b.tick - fired).abs()));
    shot.map_or([0.; 3], |shot| std::array::from_fn(|i| end[i] - shot.origin[i]))
}

/// The key of a droid's round whose drawing had ended before its answer came.
const FLOWN: u32 = 0;
/// The world's answer to the droid round `serial`, of which `shown` was the
/// newest one drawn. None: it was not drawn, so the world's own round is.
fn claim_recon(cosmetics: &mut [Cosmetic], serial: u32, shown: u32) -> Option<u32> {
    if let Some(cosmetic) = cosmetics.iter_mut().find(|c| c.recon == serial) {
        cosmetic.claimed = true;
        return Some(cosmetic.key);
    }
    (serial <= shown).then_some(FLOWN)
}

// What a weapon's bolt needs to be drawn ahead of the world: its round's
// wire class and style, speed, life and FadeOutTime, and its ShotElevate.
#[derive(Clone, Copy)]
struct Barrel {
    mounted: bool,
    needs_spread: bool,
    // A bullet's visible bolt, whose pellets would all fly one line without their spread.
    tracer: bool,
    definition: usize,
    style: usize,
    speed: f64,
    span: f64,
    fade: f64,
    elevate: f64,
}

impl Barrel {
    // In a local battle we already have the launch. Avoid hiding it
    // with a straight replay ray. Online, always show our own shot now,
    // except for pellets the replay could not spread: a held shot, or two
    // presses in one tick. Those wait for the battle's tracers.
    fn can_predict(self, local: bool, spread: [f64; 2]) -> bool {
        !(local || self.tracer) || !self.needs_spread || spread != [0.; 2]
    }
}

fn needs_spread(record: &bfe_content::Value, charge: Option<&bfe_content::Value>, swbf2: bool, mounted: bool, tracer: bool) -> bool {
    let field = |key| charge.and_then(|c| c.get(key)).or_else(|| record.get(key)).and_then(bfe_content::Value::as_f64).unwrap_or(0.);
    swbf2 && !mounted && (tracer || field("TriggerSingle") <= 0.) && (field("YawSpread") > 0. || field("PitchSpread") > 0.)
}

// What a weapon's rocket, shell or grenade needs to be drawn ahead of the
// world: its round's wire class and style, its speed at launch, acceleration
// and top speed (a 2005 missile leaves at MinSpeed and speeds up to Velocity),
// its fall (a shell's or grenade's Gravity), LifeSpan, ShotElevate and whether
// it is a tumbling/bouncing grenade.
#[derive(Clone, Copy)]
struct Launcher {
    definition: usize,
    style: usize,
    start: f64,
    accel: f64,
    top: f64,
    fall: f64,
    span: f64,
    elevate: f64,
    grenade: bool,
}
impl Launcher {
    /// How far along its line, and how far fallen, it is `age` seconds out.
    fn flight(&self, age: f64) -> (f64, f64, f64) {
        let age = age.max(0.);
        let (along, speed) = if self.accel > 0. && self.start < self.top {
            let ramp = (self.top - self.start) / self.accel;
            if age < ramp {
                (self.start * age + 0.5 * self.accel * age * age, self.start + self.accel * age)
            } else {
                (self.start * ramp + 0.5 * self.accel * ramp * ramp + self.top * (age - ramp), self.top)
            }
        } else {
            (self.start * age, self.start)
        };
        (along, 0.5 * self.fall * age * age, speed)
    }
}

// Sweep a predicted grenade against the same geometry as the player's aim.
// Stop at the world's bounce clearance. Only the server supplies the rebound.
struct GrenadeWorld {
    collision: super::replay::Collision,
    world: u32,
}
impl GrenadeWorld {
    fn clip(&self, from: [f64; 3], position: &mut [f64; 3], velocity: &mut [f64; 3]) {
        const CLEARANCE: f64 = 0.1;
        let delta: [f64; 3] = std::array::from_fn(|i| position[i] - from[i]);
        let length = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        if !length.is_finite() || length < 1e-6 { return; }
        let [dx, dy, dz] = delta.map(|d| d / length);
        let ray = bfe_sim::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx, dy, dz };
        // An already resting sticky can settle closer than the bounce clearance.
        let far = if *velocity == [0.; 3] { length } else { length + CLEARANCE };
        let Some((_, hit)) = self.collision.borrow_mut().ray_hit_masked(
            self.world, ray, far, -1, bfe_content::collision::mask::ORDNANCE,
        ) else { return };
        if dx * hit.nx + dy * hit.ny + dz * hit.nz >= 0. { return; }
        *position = [hit.px + CLEARANCE * hit.nx, hit.py + CLEARANCE * hit.ny, hit.pz + CLEARANCE * hit.nz];
        *velocity = [0.; 3];
    }
}

// The player's own rocket, shell or grenade, drawn from the tick his weapon
// fires in the client's replay as a network projectile of its own (`key`, a
// slot) for its whole flight. Once the world's copy (`world`) is heard, each
// of its samples reconciles the drawn one smoothly; the world's copy itself
// is not drawn.
#[derive(Clone, Copy)]
struct Rocket {
    key: (u32, u32),
    slot: usize,
    launcher: Launcher,
    origin: [f64; 3],
    direction: [f64; 3],
    quaternion: [f64; 4],
    born: f64,
    last: f64,
    world: Option<(u32, u32)>,
    offset: [f64; 3],
    goal: [f64; 3],
    eased: f64,
    // How far along its line the nearest surface is.
    reach: f64,
    // A predicted grenade anchors to authoritative schema-6 samples once the
    // first arrives so bounces and resting fuses never drift through the floor.
    anchored: bool,
    anchor_time: f64,
    anchor_pos: [f64; 3],
    anchor_vel: [f64; 3],
    last_pos: [f64; 3],
    // Previous authoritative sample `(server_age, velocity)` and whether the
    // grenade is riding a moving carrier (no ballistic gravity or static clip).
    prev_server: Option<(f64, [f64; 3])>,
    carried: bool,
}
impl Rocket {
    fn sample_at(&self, now: f64, world: &GrenadeWorld) -> ([f64; 3], [f64; 3], [f64; 4], f64) {
        let (mut position, mut velocity, quaternion, life) = self.projected(now);
        if self.launcher.grenade && !self.carried {
            // Sweep after easing, including flight before the first server sample.
            world.clip(self.last_pos, &mut position, &mut velocity);
        }
        (position, velocity, quaternion, life)
    }

    fn projected(&self, now: f64) -> ([f64; 3], [f64; 3], [f64; 4], f64) {
        let age = (now - self.born).max(0.);
        let life = (self.launcher.span - age).max(0.);
        if self.anchored {
            let dt = (now - self.anchor_time).clamp(0., 0.10);
            let speed = (self.anchor_vel[0] * self.anchor_vel[0]
                + self.anchor_vel[1] * self.anchor_vel[1]
                + self.anchor_vel[2] * self.anchor_vel[2])
                .sqrt();
            let (base_pos, velocity) = if speed < 0.25 {
                (self.anchor_pos, [0.; 3])
            } else if self.carried {
                let pos = std::array::from_fn(|i| self.anchor_pos[i] + self.anchor_vel[i] * dt);
                (pos, self.anchor_vel)
            } else {
                let pos = std::array::from_fn(|i| {
                    self.anchor_pos[i] + self.anchor_vel[i] * dt
                        - if i == 1 { 0.5 * self.launcher.fall * dt * dt } else { 0. }
                });
                let vel = std::array::from_fn(|i| {
                    self.anchor_vel[i] - if i == 1 { self.launcher.fall * dt } else { 0. }
                });
                (pos, vel)
            };
            let position = std::array::from_fn(|i| base_pos[i] + self.offset[i]);
            return (position, velocity, self.quaternion, life);
        }
        let (along, fall, speed) = self.launcher.flight(age);
        let (along, speed) = if along >= self.reach { (self.reach, 0.) } else { (along, speed) };
        let position = std::array::from_fn(|i| {
            self.origin[i] + self.direction[i] * along - if i == 1 { fall } else { 0. } + self.offset[i]
        });
        let velocity = std::array::from_fn(|i| {
            self.direction[i] * speed - if i == 1 { self.launcher.fall * age } else { 0. }
        });
        let quaternion = if self.launcher.grenade {
            let mut q = Quaternion::default();
            q.set_from_axis_angle(&Vector3::new(0.6, 0.8, 0.), age * 8.);
            [q.x, q.y, q.z, q.w]
        } else {
            self.quaternion
        };
        (position, velocity, quaternion, life)
    }

    fn reconcile_grenade(
        &mut self,
        now: f64,
        server_age: f64,
        position: [f64; 3],
        velocity: [f64; 3],
        quaternion: [f64; 4],
        world: &GrenadeWorld,
    ) {
        let (drawn_pos, _, _, _) = self.sample_at(now, world);
        if let Some((prev_age, prev_vel)) = self.prev_server {
            let dt_s = server_age - prev_age;
            if dt_s > 1e-4 && self.launcher.fall > 0. {
                let dvy = velocity[1] - prev_vel[1];
                let expected_drop = -self.launcher.fall * dt_s;
                let falling = (dvy - expected_drop).abs() <= 0.4 * self.launcher.fall * dt_s;
                if falling {
                    self.carried = false;
                } else if dvy > 0.5 * expected_drop && dvy.abs() < 2.0 {
                    self.carried = true;
                }
            }
        }
        self.prev_server = Some((server_age, velocity));
        let speed = (velocity[0] * velocity[0] + velocity[1] * velocity[1] + velocity[2] * velocity[2]).sqrt();
        let ahead = if speed < 0.25 {
            0.
        } else {
            (now - self.born - server_age).clamp(0., 0.15)
        };
        let mut target_pos = std::array::from_fn(|i| {
            position[i] + velocity[i] * ahead
                - if !self.carried && i == 1 { 0.5 * self.launcher.fall * ahead * ahead } else { 0. }
        });
        let mut target_vel = if speed < 0.25 {
            [0.; 3]
        } else if self.carried {
            velocity
        } else {
            std::array::from_fn(|i| {
                velocity[i] - if i == 1 { self.launcher.fall * ahead } else { 0. }
            })
        };
        if !self.carried {
            // The link delay alone can carry a falling grenade past a floor.
            // Keep the anchor above it before computing the smoothing offset.
            world.clip(position, &mut target_pos, &mut target_vel);
        }
        self.anchored = true;
        self.anchor_time = now;
        self.anchor_pos = target_pos;
        self.anchor_vel = target_vel;
        self.quaternion = quaternion;
        self.offset = std::array::from_fn(|i| drawn_pos[i] - target_pos[i]);
        self.goal = [0.; 3];
        self.eased = now;
    }
}
const ROCKETS: usize = 8;
// How long a drawn rocket waits for the world's copy before it is let go.
const ROCKET_WAIT: f64 = 1.;
impl Cosmetic {
    // Keep even a short shot available for matching for one second. That
    // retention window is independent of the flight the renderer sees.
    fn shorten(&mut self, life: f64) {
        self.life = self.life.min(life);
        self.until = self.born + (self.life + self.fade).max(1.);
    }

    // Its flight is over: nothing more to sweep.
    fn claimed_end(&self) -> bool {
        self.flown >= self.speed * self.life
    }
}
const COSMETICS: usize = 32;
// How many head shots, and how many waiting impacts, a frame hands the sniper trace.
const RAIL_EVENTS: usize = 64;
// Every round drawn may be a fading one, and a battle of ships has hundreds in the air: a
// round left out of the trace is not drawn at all. The trace's commands hold them all.
const _: () = assert!(BOLTS + COSMETICS + 2 * RAIL_EVENTS <= sn::COMMANDS);
struct Style {
    model: Option<Model>,
    impact: [Option<usize>; 6],
    explosion: [Option<usize>; 2],
    // The effect a round of it trails as it flies (TrailEffect).
    trail: Option<usize>,
    // With Enhanced rockets: the trail a 2005 missile flies with instead of its own, and
    // the extras a 2005 explosion plays with its own.
    enhanced_trail: Option<usize>,
    enhanced_blast: Option<usize>,
    // A class with a FadeOutTime (the sniper rifles): its tracer's authored
    // colour (`LaserGlowColor || LightColor`, 0 to 255) and how far a round
    // can reach (Velocity times LifeSpan).
    rail: Option<([f64; 3], f64)>,
    // Extra post-end lifetime in 60 Hz ticks for beams with FadeOutTime.
    fade_out_ticks: f64,
    // An enabled mod changed the class's look: the Enhanced sniper look leaves it alone.
    classic: bool,
}
#[derive(Clone, Copy, Default)]
// Dynamic projectiles carry samples only. The shared Ordnance net owner
// interpolates, coasts, smooths and expires them; this shell holds the model
// recipe and its published matrix. It never flies a second projectile or
// applies damage, bounces or authoritative collision.
struct Net {
    active: bool,
    id: u32,
    generation: u32,
    expiry: f64,
    style: usize,
    matrix: [f64; 16],
    shown: bool,
    // Its trail effect's handle, while it flies.
    trail: Option<u32>,
}
// Native admission joins network records to the existing visual owners.
// Ordnance owns bolt and dynamic-projectile drawing; Presentation owns effect
// lifetime and particle sampling. Resource handles remain numeric after load.
// Retiring a visual returns only its host slot, not a gameplay entity lease.
pub struct Combat {
    /// Optional authored observations for a Battlefront II mission.
    pub mission_effects: Option<Box<swbf2::MissionEffects>>,
    // Where the frame's drawn, living, unmounted soldiers within shadow range stand, and the sun's direction
    // toward the scene: their drop shadows (Replicas fills both before drawing).
    pub drop_feet: Vec<[f64; 3]>,
    pub drop_sun: [f64; 3],
    pub ordnance: Ordnance,
    pub particles: Particles,
    pub debris: super::debris::Debris,
    effects: super::effects::Spawner,
    gpu_indices: Vec<Option<usize>>,
    definitions: Vec<Option<usize>>,
    /// The combat registry's size: ids after it are deployed ones, used only
    /// when the server names the same deployed paths (`deployed`).
    combat_count: usize,
    deployed: Vec<String>,
    styles: Vec<Style>,
    quads: Vec<usize>,
    bolts: Vec<Bolt>,
    bound: Index,
    free: Vec<usize>,
    // One past the highest bolt slot in use: the per-frame passes stop there
    // (slots are reused lowest first, so it stays near the most bolts in flight
    // at once instead of the 4063 slots).
    top: usize,
    net: Vec<Net>,
    net_bound: Index,
    net_free: Vec<usize>,
    scratch: bfe_sim::wire::cosmetics::Compact,
    frame: u64,
    epoch: f64,
    tick: f64,
    own: (u32, u32),
    local_battle: bool,
    // Network commands written for the owner since its last presentation.
    net_count: usize,
    orphans: Vec<EarlyImpact>,
    cosmetics: Vec<Cosmetic>,
    // By weapon (its place in the battle's weapon list), then by charge
    // level: a charge can fire another class of round (the bowcaster's).
    barrels: Vec<Vec<Option<Barrel>>>,
    // Recon droid blaster barrels indexed by combat registry round id.
    recon_barrels: Vec<Option<Barrel>>,
    // The world's answers to the player's own droid rounds, this frame.
    recon_answers: Vec<super::replay::recon_shots::Answer>,
    // The newest of those rounds drawn ahead, by its serial.
    recon_shown: u32,
    // The same for the weapons that fire a rocket or shell, and those drawn now.
    launchers: Vec<Vec<Option<Launcher>>>,
    rockets: Vec<Rocket>,
    grenade_world: GrenadeWorld,
    riders: ride::Riders,
    // Where and at which tick a round drawn ahead ended, and its lead: the blast
    // record beside its end is shown as early.
    own_ends: Vec<(f64, f64, [f64; 3])>,
    // BFE_HUD_TRACE: every round's records and the player's own bolts as
    // drawn, on stderr.
    trace: bool,
    names: Vec<String>,
    pub visible: usize,
    pub refused: u64,
    pub effect_names: Vec<(String, usize)>,
    serial: u32,
    pub total_quads: u64,
    pub total_effects: u64,
    pub received: [u64; 9],
    // Effects waiting for their tick: group, place, record id, the tick,
    // and whether a sniper round's impact (which its drawn tracer delays).
    pending: Vec<(Option<usize>, [f64; 3], u32, f64, bool)>,
    /// The boltEffects and sniperEffects settings: Enhanced unless "classic".
    // The water the battle's simulation does not know (water::shown_only): shots ending under it
    // show on its surface.
    shown_water: Option<bfe_sim::units::water::WaterState>,
    pub enhanced_bolts: bool,
    pub enhanced_sniper: bool,
    /// The rocketEffects setting (2005 battles only): rounds with an Enhanced trail fly with it
    /// instead of their own, and their explosions add the Enhanced blast.
    pub enhanced_rockets: bool,
    // BlasterBatch: the renderer batch of the Enhanced bolts' capsules,
    // where its planes sit in the effect data, and this frame's count.
    blasters: u32,
    blasters_at: usize,
    blaster_count: usize,
    /// Enhanced bolt capsules handed to the renderer so far.
    pub total_blasters: u64,
    // SniperTrace: the Enhanced sniper look's owner,
    // its two renderer batches and where their rows sit in the effect data.
    sniper: bfe_presentation::sniper::Sniper,
    streaks: u32,
    flares: u32,
    streaks_at: usize,
    // This frame's sniper rounds as the ordnance owner drew them (bolt key,
    // style, start, head, direction, origin, ended), the impacts waiting for
    // a tracer, and the head shots.
    rail_touches: Vec<[f64; 15]>,
    rail_impacts: Vec<(Option<usize>, [f64; 3], u32)>,
    rail_heads: Vec<[f64; 3]>,
    // Impacts handed to the trace, by the token it calls them back with.
    rail_waiting: Vec<(u32, Option<usize>, [f64; 3], u32)>,
    rail_token: u32,
    // `Math.random()` for the trace's sparks and wisps; decides nothing shared.
    rail_rng: jsrt::rng::ClassicRandom,
    // Seconds of frames presented (lighting.time).
    clock: f64,
    /// Tracer capsules and flares handed to the renderer so far.
    pub total_streaks: u64,
    pub(super) jets: JetEffects,
    timed_effects: Vec<TimedEffect>,
    recon_charges: Vec<usize>,
    missing_effects: MissingEffects,
    family: bfe_family::GameFamily,
    /// The droids' Enhanced deaths.
    pub destruction: super::destruction::Destructions,
    droid_explosions: Vec<usize>,
    /// A 2005 battle's explosions drawn the Enhanced way too, by combat
    /// definition: the blast's scale, its share of arcs, and whether it is a
    /// hull's or building's own (then it smoulders as a wreck). Empty in 2004.
    enhanced_deaths: Vec<Option<(f64, f64, bool)>>,
    /// Each combat definition's damage radius, in a battle with fish; empty in any other.
    fish_radii: Vec<f64>,
    /// Position, radius and tick. Fish never take a place from a combat effect.
    water_blasts: Vec<([f64; 3], f64, f64)>,
    /// The map's placed effects (torches, smoke, steam).
    pub map_effects: super::map_effects::MapEffects,
    /// The hulls' thrust, damage and death effects.
    pub hull_fx: super::hull_effects::HullEffects,
    /// This frame's Space rounds drawn as the model their class names (a bomb's thermal
    /// detonator, a torpedo's missile): the round class's style and its world matrix.
    space_models: Vec<(usize, [f64; 16])>,
}
struct TimedEffect {
    source: Option<EffectSource>,
    group: usize,
    playback: TimedPlayback,
    stop_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EffectSource {
    Owner(u32, u32),
    Remote(u32, u32),
}

#[derive(Clone, Copy)]
enum TimedPlayback {
    Pending { position: [f64; 3], normal: Option<[f64; 3]>, seed: u32 },
    Playing(u32),
}

#[derive(Debug, PartialEq, Eq)]
enum TimedUpdate {
    Keep,
    Started,
    Finished,
    Refused,
}

fn recon_charge_groups(registry: &bfe_content::registry::EntityRegistry, effects: &[(String, usize)]) -> Vec<usize> {
    registry.definitions()
        .filter(|(_, d)| d.get("base").and_then(bfe_content::Value::as_str) == Some("droid"))
        .filter_map(|(_, d)| d.get("DestructChargeEffect")?.as_str())
        .filter_map(|name| lookup_effect_swbf2(effects, name))
        .collect()
}

fn timed_source(charges: &[usize], group: usize, owner: Option<(u32, u32)>, target: Option<(u32, u32)>) -> Option<EffectSource> {
    if let Some((slot, life)) = target.filter(|_| charges.contains(&group)) {
        return Some(EffectSource::Remote(slot, life));
    }
    owner.map(|(id, generation)| EffectSource::Owner(id, generation))
}

impl TimedEffect {
    fn advance(&mut self, receiver: &Receiver, clock: f64, effects: &mut super::effects::Spawner) -> TimedUpdate {
        let active = match self.source {
            Some(EffectSource::Remote(slot, life)) => receiver.remote_active(slot, life),
            _ => Some(true),
        };
        match self.playback {
            TimedPlayback::Pending { position, normal, seed } => {
                if clock >= self.stop_at || active == Some(false) {
                    return TimedUpdate::Finished;
                }
                // Publications suppress repeats. Keep this one until its
                // remote arrives, without restarting the original duration.
                if active.is_none() {
                    return TimedUpdate::Keep;
                }
                let Some(handle) = effects.start(self.group, position, [0.; 3], normal, seed) else {
                    return TimedUpdate::Refused;
                };
                self.playback = TimedPlayback::Playing(handle);
                TimedUpdate::Started
            }
            TimedPlayback::Playing(handle) => {
                if !effects.playing(handle) {
                    return TimedUpdate::Finished;
                }
                let ended = if active == Some(false) {
                    effects.try_kill(handle)
                } else {
                    clock >= self.stop_at && effects.try_stop(handle)
                };
                if ended { TimedUpdate::Finished } else { TimedUpdate::Keep }
            }
        }
    }
}
const MISSING_EFFECT_LOG_CAP: usize = 64;
#[derive(Default)]
struct MissingEffects {
    logged: Vec<String>,
}
impl MissingEffects {
    fn note(&mut self, source: &str, name: &str) -> Option<String> {
        if name.is_empty() || name.eq_ignore_ascii_case("headshot") {
            return None;
        }
        if self.logged.iter().any(|seen| seen.eq_ignore_ascii_case(name)) {
            return None;
        }
        if self.logged.len() >= MISSING_EFFECT_LOG_CAP {
            return None;
        }
        self.logged.push(name.to_ascii_lowercase());
        Some(format!("Missing effect '{name}' in loaded battle effect pack (requested by {source})"))
    }
}
const STREAK_FLOATS: usize = sn::STREAKS * streak::STRIDE + 1;
const FLARE_FLOATS: usize = sn::FLARES * flare::STRIDE;
// The Enhanced capsules' floats: head, tail, colour and size for each, then
// the batch's one value (the pixel angle).
const BLASTER_FLOATS: usize = limits::BLASTERS * 14 + 1;
// Unix milliseconds, for the trace: when a record came in, when a bolt was drawn.
fn wall() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |t| t.as_secs_f64() * 1000.)
}
fn number(v: &bfe_content::Value, key: &str) -> f64 {
    v.get(key).and_then(bfe_content::Value::as_f64).unwrap_or(0.)
}

/// Fleet admission binds the level-zero ordnance once. Both vehicle and
/// turret fire use the current gun ray plus spread. Only an infantry weapon
/// overlays its charge's round and applies ShotElevate.
fn predicted_round<'a>(
    record: &'a bfe_content::Value,
    charge: Option<&'a bfe_content::Value>,
    mounted: bool,
) -> Option<(&'a bfe_content::Value, f64)> {
    if mounted {
        return Some((record.get("ordnance")?, 0.));
    }
    let field = |key: &str| charge.and_then(|charge| charge.get(key)).or_else(|| record.get(key));
    Some((field("ordnance")?, field("ShotElevate").and_then(bfe_content::Value::as_f64).unwrap_or(0.)))
}

/// A 2005 bullet can carry a visible bolt along the same ray. Only predict
/// it when every pellet gets one. Longer periods need the world's shot count.
fn predicted_bolt<'a>(
    record: &'a bfe_content::Value,
    charge: Option<&'a bfe_content::Value>,
    swbf2: bool,
    mounted: bool,
) -> Option<(&'a bfe_content::Value, f64)> {
    let (round, elevate) = predicted_round(record, charge, mounted)?;
    match round.get("base")?.as_str()? {
        "bolt" => Some((round, elevate)),
        "bullet" if swbf2 && !mounted => {
            let field = |key: &str| charge.and_then(|c| c.get(key)).or_else(|| record.get(key));
            let tracer = field("secondaryOrdnance")?;
            let period = bfe_content::js::to_number(field("SecondaryOrdnancePeriod"));
            // Admission floors finite periods and defaults invalid or absent ones to one.
            if period.is_finite() && period >= 2. {
                return None;
            }
            (tracer.get("base")?.as_str()? == "bolt").then_some((tracer, elevate))
        }
        _ => None,
    }
}

fn bolt_flight(round: &bfe_content::Value) -> (f64, f64) {
    let speed = number(round, "Velocity");
    let speed = if speed == 0. || speed.is_nan() { 100. } else { speed.clamp(1., 2000.) };
    let span = number(round, "LifeSpan");
    let span = if span.is_finite() && span > 0. { span } else { 1. };
    (speed, span)
}

/// The flight of a round the player's own launcher or thrown weapon fires,
/// drawn ahead of the world's copy from the tick his replay fires it (its
/// class and style are the caller's): a missile, shell, grenade or sticky in
/// either game, and in 2004 a bullet with a model (the jet trooper's rocket).
/// A 2005 missile leaves at MinSpeed when it has an Acceleration and speeds up
/// to its Velocity, as the 2005 world flies it; a 2004 round flies at its
/// Velocity from the start, the 2004 world reading neither key. None for any
/// other round.
fn launcher_flight(round: &bfe_content::Value, swbf2: bool) -> Option<Launcher> {
    let base = round.get("base").and_then(bfe_content::Value::as_str)?;
    let modelled_bullet = !swbf2 && base == "bullet" && round.get("GeometryName").is_some();
    let grenade = matches!(base, "grenade" | "sticky");
    if !matches!(base, "missile" | "shell") && !modelled_bullet && !grenade {
        return None;
    }
    let top = number(round, "Velocity");
    let (accel, min) = (number(round, "Acceleration"), number(round, "MinSpeed"));
    let start = if swbf2 && base == "missile" && accel > 0. && min > 0. && min < top { min } else { top };
    let gravity = round.get("Gravity").and_then(bfe_content::Value::as_f64).unwrap_or(1.);
    let span = if grenade {
        let life = number(round, "LifeSpan");
        if life > 0. { life } else { 20. }
    } else {
        number(round, "LifeSpan").max(0.1)
    };
    Some(Launcher {
        definition: 0,
        style: 0,
        start,
        accel: if start < top { accel } else { 0. },
        top,
        fall: if base == "shell" || grenade { 9.8 * gravity } else { 0. },
        span,
        elevate: 0.,
        grenade,
    })
    .filter(|l| l.top > 0. && l.top.is_finite())
}
/// Pending effects from here up are Enhanced destruction (this plus the
/// explosion's combat definition), not effect groups.
const ENHANCED_DEATH: usize = usize::MAX / 2;
/// Pending effects from here up to ENHANCED_DEATH are a 2005 explosion's own
/// pieces (this plus its combat definition).
const CHUNK_BURST: usize = usize::MAX / 4;
/// A wreck's half size: a hull's, then a building's (m).
const WRECK_HALF: [[f64; 3]; 2] = [[1.8, 0.9, 1.8], [1.1, 1.2, 1.1]];
/// What the Enhanced bolt, beam and sniper looks are drawn from: a class whose any of these an
/// enabled mod changed keeps its own look (bfe_content::mods_changes).
const BOLT_LOOK: &[&str] = &[
    "base", "LaserTexture", "LaserGlowColor", "LightColor", "LaserWidth", "LaserLength", "GlowLength", "BlurLength",
    "FadeOutTime", "LightRadius",
];

/// In 2004 the weapon is embedded in a unit, vehicle or turret. The mod manifest
/// records the enclosing entry, not a separate ordnance class. Use the same
/// path the combat registry walked and only the pack selected for this battle.
fn replaced_owner(
    changes: &bfe_content::mods_changes::ModChanges,
    path: &str,
    map: &str,
    vehicle_dir: &str,
) -> bool {
    if changes.is_empty() {
        return false;
    }
    let Ok(keys) = serde_json::from_str::<Vec<String>>(path) else { return false };
    match keys.as_slice() {
        [root, section, owner, ..] if root == "vehicles" && section == "classes" => {
            changes.entry(&format!("{vehicle_dir}/vehicles.json"), section, owner)
        }
        // Map instances are an array. The manifest marks the entire key
        // when a mod replaces any of the embedded turret weapons.
        [root, section, ..] if root == "props" && section == "instances" => {
            changes.key(&format!("maps/{map}/props.json"), section)
        }
        [root, side, section, owner, ..] if root == "sides" => {
            changes.entry(&format!("sides/{side}/units.json"), section, owner)
        }
        _ => false,
    }
}

/// A shared image needs a second handle when it is both a core and a
/// beam, glow or modded bolt. Fall back to the original one-handle-per-image
/// mapping if splitting would crowd out any later style.
fn quad_handles_fit(mut layers: impl Iterator<Item = (usize, bool)>) -> bool {
    let mut handles = std::collections::BTreeSet::new();
    layers.all(|layer| !handles.insert(layer) || handles.len() <= limits::HANDLES)
}

/// A combat definition's own class name (the registry names each by its path).
pub(super) fn class_name<'a>(path: &'a str, def: &'a bfe_content::Value) -> &'a str {
    def.get("class").and_then(bfe_content::Value::as_str).unwrap_or_else(|| path.rsplit(['.', '/']).next().unwrap_or(path))
}
/// A definition's text value: its own key, or, for a 2005 unit's death
/// explosion (registered as its class record), the last value its class
/// properties give that key.
pub(super) fn def_str<'a>(def: &'a bfe_content::Value, key: &str) -> Option<&'a str> {
    def.get(key).and_then(bfe_content::Value::as_str).or_else(|| {
        def.get("properties")?.as_array()?.iter().rev().find_map(|pair| {
            let pair = pair.as_array()?;
            if pair.first()?.as_str()?.eq_ignore_ascii_case(key) {
                pair.get(1)?.as_str()
            } else {
                None
            }
        })
    })
}

/// The Enhanced destruction of a 2005 battle's explosions, by combat
/// definition. An explosion is a blast scaled by its reach (a thermal
/// detonator's about 1.3, a mine's or a charge's more); a hull's own is a
/// large wreck that smoulders (a building's wreck follows its destruction).
/// A droid's is left to its own Enhanced death.
fn enhanced_deaths(
    defs: &bfe_content::defs::Defs,
    droid_explosions: &[usize],
    changes: &bfe_content::mods_changes::ModChanges,
) -> Vec<Option<(f64, f64, bool)>> {
    use bfe_content::Value;
    let mut table: Vec<Option<(f64, f64, bool)>> = vec![None; defs.registry.combat.len() + 1];
    for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
        if def.get("base").and_then(Value::as_str) != Some("explosion") {
            continue;
        }
        let reach = number(def, "DamageRadiusOuter").max(number(def, "DamageRadius"));
        if reach > 0. {
            table[i + 1] = Some(((0.3 * reach).clamp(0.6, 1.8), 0., false));
        }
    }
    let hulls = defs.vehicles.iter().filter_map(|v| super::destruction::explosion_of(&v.record)).map(|name| (name, (2.2, 0.35, true)));
    let buildings = defs.props.iter().filter_map(|p| {
        let settings = p.record.get("settings")?;
        settings.get("ExplosionName").or_else(|| settings.get("Explosion")).and_then(Value::as_str)
    });
    for (name, look) in hulls {
        for id in super::destruction::explosion_ids(defs, name) {
            table[id] = Some(look);
        }
    }
    // A building's wreck follows its destruction itself (not every one names an
    // explosion): its explosion is left to the game's look.
    for name in buildings {
        for id in super::destruction::explosion_ids(defs, name) {
            table[id] = None;
        }
    }
    for &id in droid_explosions {
        if let Some(entry) = table.get_mut(id) {
            *entry = None;
        }
    }
    // An explosion whose effect an enabled mod changed plays as the mod has it, alone.
    for (i, (path, def)) in defs.registry.combat.iter().enumerate() {
        if table[i + 1].is_some() && mod_explosion(changes, class_name(path, def), def) {
            table[i + 1] = None;
            super::mod_look("explosion", class_name(path, def));
        }
    }
    table
}
/// Whether an enabled mod changed the explosion class `name`'s effect, or that effect.
pub(super) fn mod_explosion(changes: &bfe_content::mods_changes::ModChanges, name: &str, def: &bfe_content::Value) -> bool {
    changes.class_look("expc", name, &["Effect"]) || def_str(def, "Effect").is_some_and(|effect| changes.effect(effect))
}
/// A definition's colour, 0 to 255 a channel. A 2004 definition holds a list; a Battlefront II
/// one still holds its file's line of numbers.
fn channels(v: &bfe_content::Value, key: &str) -> Option<Vec<f64>> {
    match v.get(key)? {
        bfe_content::Value::Array(list) => Some(list.iter().map(|n| n.as_f64().unwrap_or(255.)).collect()),
        bfe_content::Value::String(line) => line.split_whitespace().map(|n| n.parse().ok()).collect(),
        _ => None,
    }
}
/// Whether a round of this class lights its surroundings (out to its LightRadius). A 2005 bolt
/// does only when its class names a LightColor (three numbers or more): the class's own colour is
/// none, so a LightRadius alone lights nothing. The vehicles' lasers name a radius and no colour,
/// and drew a white light here.
fn carries_light(def: &bfe_content::Value, base: &str, swbf2: bool) -> bool {
    !(swbf2 && matches!(base, "bolt" | "bullet")) || channels(def, "LightColor").is_some_and(|rgba| rgba.len() >= 3)
}
fn color(v: &bfe_content::Value, key: &str) -> [f64; 3] {
    let a = channels(v, key).unwrap_or_default();
    let channel = |i: usize| a.get(i).copied().unwrap_or(255.) / 255.;
    std::array::from_fn(|i| channel(i) * channel(3))
}
/// The numbers a round's look is drawn from, with each colour as a list.
fn authored_look(def: &bfe_content::Value) -> serde_json::Value {
    let mut record = authored_json(def);
    for key in ["LaserGlowColor", "LightColor"] {
        if let Some(list) = channels(def, key) {
            record[key] = list.into();
        }
    }
    record
}
// The registry path ends with the field that supplied this round, including
// for charge levels and award weapons. A secondary bolt is the visible
// tracer paired with the primary round. Its fade is not a sniper effect.
fn secondary_bolt(swbf2: bool, base: &str, path: &str) -> bool {
    swbf2 && base == "bolt" && path.ends_with(r#""secondaryOrdnance"]"#)
}

/// The colour of a fading round's tracer, 0 to 255 a channel.
fn rail_color(def: &bfe_content::Value) -> [f64; 3] {
    let rgb = ["LaserGlowColor", "LightColor"].iter().find_map(|key| channels(def, key)).unwrap_or_default();
    std::array::from_fn(|i| rgb.get(i).copied().unwrap_or([120., 160., 255.][i]))
}
impl Combat {
    /// The start of the newest round `owner` fired that is still flying (its
    /// launch place), with its launch tick: where its muzzle flash belongs.
    pub fn latest_launch(&self, owner: (u32, u32)) -> Option<([f64; 3], f64)> {
        self.bolts[..self.top.min(self.bolts.len())]
            .iter()
            .filter(|b| b.active && b.owner == owner)
            .max_by(|a, b| a.flight.total_cmp(&b.flight))
            .map(|b| (b.position, b.flight))
    }

    /// Direction of an active round `owner` fired matching `definition` (when non-zero)
    /// within two ticks of `shot_tick`, for aligning replicated mounted barrel flashes.
    pub fn launch_direction_for(
        &self,
        owner: (u32, u32),
        definition: usize,
        shot_tick: f64,
    ) -> Option<[f64; 3]> {
        self.bolts[..self.top.min(self.bolts.len())]
            .iter()
            .filter(|b| {
                b.active
                    && b.owner == owner
                    && (definition == 0 || b.definition == definition)
                    && (b.flight - shot_tick).abs() <= 2.
            })
            .min_by(|a, b| (a.flight - shot_tick).abs().total_cmp(&(b.flight - shot_tick).abs()))
            .map(|b| b.direction)
    }

    pub async fn new(
        content: &BattleContent,
        mut prepared: particles::Prepared,
        bridge: &mut Bridge,
        textures: &[u32],
        resources: &mut Resources,
        collision: super::replay::Collision,
        world: u32,
    ) -> Result<Self, String> {
        let rounds = (content.content.battle.family == bfe_content::GameFamily::Swbf2)
            .then(|| swbf2::prepare_rounds(content, &mut prepared)).transpose()?;
        let particles = if rounds.is_some() {
            swbf2::particle_limit(content.visual_effects())
        } else { 16384 };
        let mut combat = Self::new_shared(content, prepared, bridge, textures, resources, collision, world, particles).await?;
        if let Some(rounds) = rounds {
            let effects = swbf2::MissionEffects::new(content, &mut combat, bridge, textures, rounds)?;
            combat.mission_effects = Some(Box::new(effects));
        }
        Ok(combat)
    }
    async fn new_shared(
        content: &BattleContent,
        mut prepared: particles::Prepared,
        bridge: &mut Bridge,
        textures: &[u32],
        resources: &mut Resources,
        collision: super::replay::Collision,
        world: u32,
        particle_limit: usize,
    ) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        let defs = content.defs()?;
        let library = content.effects.iter().find(|(name, _)| name == "battle").map(|(_, e)| e).ok_or("missing battle effect library")?;
        let effect_names = library.handles.clone();
        let effect = |name: &str| effect_names.iter().find(|(n, _)| n == name).map(|(_, id)| *id);
        let mut ordnance = Ordnance::new();
        let swbf2 = content.content.battle.family == bfe_content::GameFamily::Swbf2;
        if swbf2 {
            ordnance.set_swbf2_bolts(true);
        }
        // The deployed registry's rounds (a 2005 auto turret's, a recon
        // droid's) follow the combat ids, used when the server names them.
        let mut definitions = vec![None; defs.registry.combat.len() + defs.registry.deployed.len() + 1];
        let mut styles = Vec::new();
        let mut quads = Vec::new();
        let changes = &content.mod_changes;
        let supported = |base: &str| matches!(base,
            "bolt" | "laser" | "bullet" | "fatray" | "beam" | "shell" | "missile" | "grenade" | "sticky" | "explosion");
        let mut coverage = particles::Coverage::default();
        let mut cores = [false; limits::STYLES];
        let split = !swbf2 && quad_handles_fit(
            prepared.textures.get("lightglow").map(|&image| (image, false)).into_iter()
                .chain(defs.registry.definitions()
                    .filter(|(_, def)| def.get("base").and_then(bfe_content::Value::as_str).is_some_and(supported))
                    .take(limits::STYLES).enumerate()
                    .filter_map(|(index, (path, def))| {
                        let laser = def.get("LaserTexture")?.as_str()?;
                        let image = *prepared.textures.get(laser)?;
                        let core = def.get("base")?.as_str()? == "bolt"
                            && !changes.class_look("ordc", class_name(path, def), BOLT_LOOK)
                            && !changes.picture(laser)
                            && !changes.picture("lightglow")
                            && !replaced_owner(changes, path, &content.content.battle.map, &content.content.battle.vehicle_dir)
                            && coverage.varies(&content.textures, image);
                        cores[index] = core;
                        Some((image, core))
                    })),
        );
        // Ordnance's bounded quad handles map to renderer batches. Effects may
        // already own other batches, so renderer ids are never used as slots.
        let mut quad = |batch: Option<usize>| -> f64 {
            let Some(batch) = batch else {
                return -1.;
            };
            if let Some(id) = quads.iter().position(|b| *b == batch) {
                return id as f64;
            }
            if quads.len() == limits::HANDLES {
                return -1.;
            }
            quads.push(batch);
            (quads.len() - 1) as f64
        };
        // Ordnance.set_style consumes one style-input record at a time.
        // Definition ids are wire ids, whereas styles are densely admitted
        // visual resources. Keep an explicit map so omitted unsupported or
        // model-less definitions cannot shift every later style association.
        let mut budget = crate::loading_work::Budget::new();
        for (id, (path, def)) in defs.registry.definitions().enumerate() {
            let class = class_name(path, def);
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let base = def.get("base").and_then(bfe_content::Value::as_str).unwrap_or("");
            if !supported(base) {
                continue;
            }
            if styles.len() == limits::STYLES {
                continue;
            }
            let index = styles.len();
            definitions[id + 1] = Some(index);
            let row = &mut ordnance.style_input[..s::STRIDE];
            row.fill(0.);
            let laser = def.get("LaserTexture").and_then(bfe_content::Value::as_str).unwrap_or("");
            // The 2004 Classic bolt already has two additive glow layers.
            // Composite its coloured core over the scene so bright ground
            // cannot add through it. Keep mod-supplied looks as authored.
            row[s::CORE_BATCH] = if laser.is_empty() {
                -1.
            } else if split && cores[index] {
                quad(prepared.bolt_core(laser))
            } else {
                quad(prepared.ordnance(laser))
            };
            row[s::GLOW_BATCH] = quad(prepared.ordnance("lightglow"));
            row[s::BEAM_BATCH] = if base == "beam" { quad(prepared.ordnance(if laser.is_empty() { "lightglow" } else { laser })) } else { -1. };
            let clamp_len = |v: f64| if swbf2 && v.is_finite() { v.min(style::SWBF2_MAX_BOLT_LENGTH) } else { v };
            for (at, key) in [
                (s::LASER_WIDTH, "LaserWidth"),
                (s::LASER_LENGTH, "LaserLength"),
                (s::GLOW_RAW, "GlowLength"),
                (s::BLUR_LENGTH, "BlurLength"),
                (s::FADE_OUT_TIME, "FadeOutTime"),
                (s::LIGHT_RADIUS, "LightRadius"),
            ] {
                let value = number(def, key);
                row[at] = if matches!(at, s::LASER_LENGTH | s::GLOW_RAW | s::BLUR_LENGTH) {
                    clamp_len(value)
                } else {
                    value
                };
            }
            row[s::GLOW_LENGTH] = clamp_len(def.get("GlowLength").and_then(bfe_content::Value::as_f64).unwrap_or_else(|| {
                if row[s::LASER_LENGTH] != 0. {
                    row[s::LASER_LENGTH] * 3.
                } else {
                    0.
                }
            }));
            row[s::LIGHT_COLOR..s::LIGHT_COLOR + 3].copy_from_slice(&color(def, "LightColor"));
            if !carries_light(def, base, swbf2) {
                row[s::LIGHT_RADIUS] = 0.;
            }
            row[s::GLOW_COLOR..s::GLOW_COLOR + 3].copy_from_slice(&color(def, "LaserGlowColor"));
            row[s::FLIGHT] = if base == "bullet" || base == "fatray" {
                1.
            } else if base == "shell" {
                2.
            } else {
                0.
            };
            row[s::GRAVITY] = def.get("Gravity").and_then(bfe_content::Value::as_f64).unwrap_or(1.);
            // PageOrdnance.send and blasterLook: the Enhanced capsule's
            // colour and proportions, from the same authored numbers. A
            // heavy gun (no GlowLength) takes its hue from its laser
            // texture's saturated texels when that texture has one
            // (textureHue).
            let authored: style::Content = serde_json::from_value(authored_look(def)).unwrap_or_default();
            let look = if swbf2 {
                style::row_swbf2(&authored, true)
            } else {
                style::row(&authored, true)
            };
            row[s::LOOK_COLOR..s::LOOK_COLOR + 3].copy_from_slice(&look[s::LOOK_COLOR..s::LOOK_COLOR + 3]);
            for at in [s::LOOK_GLOW, s::LOOK_CORE, s::LOOK_LENGTH, s::LOOK_BRIGHTNESS, s::LOOK_LIGHT_RADIUS] {
                row[at] = look[at];
            }
            let hue=style::resources(&authored,0,true)["hue"].as_str().and_then(|name|prepared.textures.get(name))
                .and_then(|image|content.textures.cpu_pixels(*image).ok()).map(|pixels|style::texture_hue(&pixels));
            if let Some(hue) = hue.filter(|hue| !hue.is_empty()) {
                if swbf2 && hue.len() >= 3 {
                    row[s::LOOK_COLOR..s::LOOK_COLOR + 3].copy_from_slice(&hue[..3]);
                } else {
                    row[s::LOOK_COLOR..s::LOOK_COLOR + 3].copy_from_slice(&style::vivid(&hue, 1.6));
                }
            }
            // A class whose look an enabled mod changed (its laser's numbers or picture) keeps it:
            // the Enhanced bolt, beam and sniper looks, drawn from them, step aside for it.
            let section = if base == "explosion" { "expc" } else { "ordc" };
            let modded = changes.class_look(section, class, BOLT_LOOK) || changes.picture(laser) || changes.picture("lightglow");
            let tracer = secondary_bolt(swbf2, base, path);
            row[s::STYLE_FLAGS] = f64::from(
                u32::from(swbf2) << sf::SWBF2 | u32::from(modded) << sf::CLASSIC | u32::from(tracer) << sf::TRACER,
            );
            if modded && (base == "bolt" || base == "beam") {
                super::mod_look(base, class);
            }
            if swbf2 && base == "beam" {
                row[s::BEAM_GLOW_WIDTH] = swbf2::beam_glow_width(def);
            }
            ordnance.set_style(index);
            let terrain = def.get("ImpactEffectTerrain").and_then(bfe_content::Value::as_str);
            let static_hit = def.get("ImpactEffectStatic").and_then(bfe_content::Value::as_str).or(terrain);
            let impact = [
                terrain,
                static_hit,
                def.get("ImpactEffectSoft").and_then(bfe_content::Value::as_str).or(static_hit),
                def.get("ImpactEffectRigid").and_then(bfe_content::Value::as_str).or(static_hit),
                Some(def.get("ImpactEffectWater").and_then(bfe_content::Value::as_str).unwrap_or("watersplash_ord")),
                // Surface 5: the round ran out in the air and struck nothing
                // (CombatPresentation.receive shows no impact for it).
                None,
            ]
            .map(|name| name.and_then(effect));
            let explosion = [
                def_str(def, "Effect"),
                def_str(def, "WaterEffect").or_else(|| def_str(def, "Effect")),
            ]
            .map(|name| name.and_then(effect));
            let name = def.get("GeometryName").and_then(bfe_content::Value::as_str).unwrap_or("");
            let trail = def.get("TrailEffect").and_then(bfe_content::Value::as_str).and_then(effect);
            // Enhanced rockets (2005): a missile's trail and an explosion's extras, made from
            // the class's own trail and explosion effects when the pack was read.
            let enhanced = |prefix: &str, key: &str| {
                let wanted = format!("{prefix}{}", def.get(key).and_then(bfe_content::Value::as_str)?);
                effect_names.iter().find(|(n, _)| n.eq_ignore_ascii_case(&wanted)).map(|(_, id)| *id)
            };
            // Each steps aside where an enabled mod changed the class's own effect or what it names.
            let own = |key: &str| changes.class_look(section, class, &[key]) || def_str(def, key).is_some_and(|name| changes.effect(name));
            let stepped = |what: &str, made: Option<usize>, key: &str| {
                let kept = made.filter(|_| !own(key));
                if made.is_some() && kept.is_none() {
                    super::mod_look(what, class);
                }
                kept
            };
            let enhanced_trail = stepped("rocket trail", (swbf2 && base == "missile").then(|| enhanced(ENHANCED_TRAIL, "TrailEffect")).flatten(), "TrailEffect");
            let enhanced_blast = stepped("rocket blast", (swbf2 && base == "explosion").then(|| enhanced(ENHANCED_BLAST, "Effect")).flatten(), "Effect");
            let fade_out_ticks = if base == "beam" { number(def, "FadeOutTime").max(0.) * 60. } else { 0. };
            let rail = (!(tracer || swbf2 && base == "beam") && number(def, "FadeOutTime") > 0.)
                .then(|| (rail_color(def), number(def, "Velocity") * number(def, "LifeSpan")));
            styles.push(Style {
                model: Model::new(content, bridge, textures, name, shadow_cascades)?,
                impact,
                explosion,
                trail,
                enhanced_trail,
                enhanced_blast,
                rail,
                fade_out_ticks,
                classic: modded,
            });
        }
        // PredictedShots.fire: only a bolt flies straight enough to draw
        // ahead of the world. The battle's weapon list a predicted shot
        // names continues past the classes' weapons with every vehicle
        // seat's and turret's, in the order the mounted arsenal ids them,
        // so a seated player's rounds draw ahead on the same tables.
        let weapon_records: Vec<&bfe_content::Value> = defs
            .weapons
            .iter()
            .map(|weapon| &weapon.record)
            .chain(super::checkpoint::mounted_weapon_defs(&defs))
            .collect();
        let barrels = weapon_records
            .iter()
            .enumerate()
            .map(|(index, record)| {
                let mounted = index >= defs.weapons.len();
                // levels: the class itself, then each of its
                // charges laid over it.
                let charges = record.get("charges").and_then(bfe_content::Value::as_array).unwrap_or_default();
                std::iter::once(None)
                    .chain(charges.iter().map(Some))
                    .map(|charge| {
                        let (round, elevate) = predicted_bolt(record, charge, swbf2, mounted)?;
                        let definition = defs.combat_id(round)? as usize;
                        let style = definitions.get(definition).copied().flatten()?;
                        let (speed, span) = bolt_flight(round);
                        let tracer = predicted_round(record, charge, mounted).is_some_and(|(primary, _)| !primary.same(round));
                        Some(Barrel {
                            mounted,
                            needs_spread: needs_spread(record, charge, swbf2, mounted, tracer),
                            tracer,
                            definition,
                            style,
                            speed,
                            span,
                            // Only sniper streaks take the authoritative ray on confirmation.
                            fade: if styles[style].rail.is_some() { number(round, "FadeOutTime") } else { 0. },
                            elevate,
                        })
                    })
                    .collect()
            })
            .collect();
        let mut recon_barrels = vec![None; defs.registry.combat.len() + defs.registry.deployed.len() + 1];
        for (_, def) in defs.registry.definitions() {
            if def.get("base").and_then(bfe_content::Value::as_str) != Some("droid") {
                continue;
            }
            for gun in bfe_sim::world::admit::rows::recon::droid_guns(def)
                .and_then(bfe_content::Value::as_array)
                .unwrap_or_default()
            {
                let Some((round, elevate)) = predicted_round(gun, None, true) else { continue };
                if round.get("base").and_then(bfe_content::Value::as_str) != Some("bolt") {
                    continue;
                }
                let Some(definition) = defs
                    .registry
                    .definitions()
                    .position(|(_, d)| d.same(round))
                    .map(|at| at + 1)
                else {
                    continue;
                };
                let Some(style) = definitions.get(definition).copied().flatten() else { continue };
                let (speed, span) = bolt_flight(round);
                if let Some(slot) = recon_barrels.get_mut(definition) {
                    *slot = Some(Barrel {
                        mounted: true,
                        needs_spread: false,
                        tracer: false,
                        definition,
                        style,
                        speed,
                        span,
                        fade: number(round, "FadeOutTime"),
                        elevate,
                    });
                }
            }
        }
        // The rockets and shells drawn ahead of the world (`launcher_flight`),
        // those the battle draws with a model or a trail.
        let launchers = weapon_records
            .iter()
            .enumerate()
            .map(|(index, record)| {
                let mounted = index >= defs.weapons.len();
                let charges = record.get("charges").and_then(bfe_content::Value::as_array).map(|list| list.iter()).into_iter().flatten();
                std::iter::once(None)
                    .chain(charges.map(Some))
                    .map(|charge| {
                        let (round, elevate) = predicted_round(record, charge, mounted)?;
                        let flight = launcher_flight(round, swbf2)?;
                        let definition = defs.combat_id(round)? as usize;
                        let style = definitions.get(definition).copied().flatten()?;
                        let look = &styles[style];
                        if look.model.is_none() && look.trail.is_none() && look.enhanced_trail.is_none() {
                            return None;
                        }
                        Some(Launcher { definition, style, elevate, ..flight })
                    })
                    .collect()
            })
            .collect::<Vec<Vec<Option<Launcher>>>>();
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let mut presented: bfe_presentation::Content = serde_json::from_value(library.descriptor.clone()).map_err(|e| e.to_string())?;
        presented.swbf2_particle_axes = swbf2;
        let effects = bfe_presentation::Presentation::new(
            presented,
            bfe_presentation::Limits { effects: 1024, emitters: 4096, particles: particle_limit, commands: 2048, events: 32768 },
        );
        let mut particles = prepared.admit(content, bridge, textures, resources).await?;
        // BlasterBatch: one instanced draw of every Enhanced bolt, after the
        // particles' own data.
        let blasters = bridge.effect_batch(bfe_render::effect_layout::BLASTER as u32, 0, shadow_cascades > 0, -1, limits::BLASTERS as u32, -1, &[])?;
        if let Some(frame) = &mut particles.modern {
            frame.register_tracers(blasters);
        } else {
            bridge.r.effects.particle_order.register(blasters, bfe_render::effects::particle_order::Kind::Capsule);
        }
        let blasters_at = particles.words;
        particles.words += BLASTER_FLOATS;
        // SniperTrace's two instanced draws: capsules (bolts, tracer lines,
        // vapour, sparks), then flares.
        let streaks = bridge.effect_batch(bfe_render::effect_layout::SNIPER_STREAKS as u32, 0, shadow_cascades > 0, -1, sn::STREAKS as u32, -1, &[])?;
        if let Some(frame) = &mut particles.modern {
            frame.register_sniper(streaks);
        } else {
            bridge.r.effects.particle_order.register(streaks, bfe_render::effects::particle_order::Kind::Sniper);
        }
        let flares = bridge.effect_batch(bfe_render::effect_layout::SNIPER_FLARES as u32, 0, shadow_cascades > 0, -1, sn::FLARES as u32, -1, &[])?;
        let streaks_at = particles.words;
        particles.words += STREAK_FLOATS + FLARE_FLOATS;
        bridge.fx_reserve(particles.words as u32);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let destruction = super::destruction::Destructions::new(content, bridge, textures, collision.clone(), world, particles.words).await?;
        particles.words = destruction.end();
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let debris = super::debris::Debris::new(content, bridge, textures, &effect_names, collision.clone(), world).await?;
        // The explosions droids that come apart die in: Enhanced draws its own
        // blast for them and leaves the stock effect out (Destruction.explosion).
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let droid_explosions: Vec<usize> = defs
            .classes
            .iter()
            .filter(|c| c.record.get("chunks").and_then(bfe_content::Value::as_array).is_some_and(|l| !l.is_empty()))
            .filter(|c| !super::destruction::mod_death(content, &defs, c))
            .filter_map(|c| super::destruction::explosion_of(&c.record))
            .flat_map(|name| super::destruction::explosion_ids(&defs, name).collect::<Vec<_>>())
            .collect();
        let enhanced_deaths = if swbf2 { enhanced_deaths(&defs, &droid_explosions, &content.mod_changes) } else { Vec::new() };
        let fish_radii = if content.fish.is_empty() { Vec::new() } else {
            std::iter::once(0.).chain(defs.registry.combat.iter().map(|(_, def)| number(def, "DamageRadiusOuter"))).collect()
        };
        let recon_charges = if swbf2 { recon_charge_groups(&defs.registry, &effect_names) } else { Vec::new() };
        // warmup: each group's longest particle life,
        // at most 4 s.
        let lifetime = |d: &serde_json::Value| d["transformer"]["lifetime"].as_f64().unwrap_or(0.);
        let definitions_json = library.descriptor["definitions"].as_array().map_or(&[][..], |v| v.as_slice());
        let warmups: Vec<f64> = library.descriptor["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|group| {
                let longest = group.as_array().into_iter().flatten().filter_map(|d| d.as_u64()).filter_map(|d| definitions_json.get(d as usize)).map(lifetime).fold(0., f64::max);
                longest.min(4.)
            })
            .collect();
        let map_effects = super::map_effects::MapEffects::new(content, &effect_names, &warmups);
        let mut scratch = bfe_sim::wire::cosmetics::Compact::default();
        scratch.offset.reserve(3);
        Ok(Self {
            mission_effects: None,
            shown_water: super::water::shown_only(content),
            drop_feet: Vec::with_capacity(256),
            drop_sun: [0., -1., 0.],
            ordnance,
            particles,
            debris,
            effects: super::effects::Spawner::new(effects),
            gpu_indices: library.gpu_indices.clone(),
            definitions,
            styles,
            quads,
            bolts: vec![Bolt::default(); BOLTS],
            bound: Index::new(BOLTS),
            free: (0..BOLTS).rev().collect(),
            top: 0,
            net: vec![Net::default(); limits::NET_SLOTS],
            net_bound: Index::new(limits::NET_SLOTS),
            net_free: (0..limits::NET_SLOTS).rev().collect(),
            scratch,
            frame: 0,
            epoch: 0.,
            tick: 0.,
            own: (0, 0),
            local_battle: false,
            net_count: 0,
            orphans: Vec::with_capacity(64),
            cosmetics: Vec::with_capacity(COSMETICS),
            barrels,
            recon_barrels,
            recon_answers: Vec::with_capacity(64),
            recon_shown: 0,
            launchers,
            rockets: Vec::with_capacity(ROCKETS),
            grenade_world: GrenadeWorld { collision, world },
            riders: ride::Riders::new(limits::NET_SLOTS),
            own_ends: Vec::with_capacity(ROCKETS),
            trace: std::env::var_os("BFE_HUD_TRACE").is_some(),
            names: std::iter::once(String::new()).chain(defs.registry.definitions().map(|(name, _)| name.clone())).collect(),
            combat_count: defs.registry.combat.len(),
            deployed: defs.registry.deployed.iter().map(|(path, _)| path.clone()).collect(),
            visible: 0,
            refused: 0,
            effect_names,
            serial: 0,
            total_quads: 0,
            total_effects: 0,
            received: [0; 9],
            pending: Vec::with_capacity(2048),
            enhanced_bolts: true,
            enhanced_sniper: true,
            enhanced_rockets: false,
            blasters,
            blasters_at,
            blaster_count: 0,
            total_blasters: 0,
            sniper: Default::default(),
            streaks,
            flares,
            streaks_at,
            rail_touches: Vec::with_capacity(BOLTS + COSMETICS),
            rail_impacts: Vec::with_capacity(RAIL_EVENTS),
            rail_heads: Vec::with_capacity(RAIL_EVENTS),
            rail_waiting: Vec::with_capacity(256),
            rail_token: 0,
            rail_rng: jsrt::rng::ClassicRandom::new(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |t| t.subsec_nanos() as f64),
            ),
            clock: 0.,
            total_streaks: 0,
            jets: JetEffects::new(),
            timed_effects: Vec::with_capacity(64),
            recon_charges,
            missing_effects: MissingEffects::default(),
            family: content.content.battle.family,
            map_effects,
            destruction,
            droid_explosions,
            enhanced_deaths,
            fish_radii,
            water_blasts: Vec::with_capacity(if content.fish.is_empty() { 0 } else { 2048 }),
            hull_fx: super::hull_effects::HullEffects::new(),
            space_models: Vec::new(),
        })
    }
    /// A 2005 building (a turret) was destroyed at `at`: with Enhanced
    /// destruction a blast and a wreck that smoulders there.
    pub fn building_wrecked(&mut self, at: [f64; 3]) {
        if self.family == bfe_family::GameFamily::Swbf2 && self.destruction.enhanced {
            self.destruction.wreck([at[0], at[1] + 1.0, at[2]], WRECK_HALF[1], 1.6, 0.5);
        }
    }
    /// An explosion's Enhanced destruction falls due (2005 battles): a hull's
    /// or building's wreck, or a blast over the game's own effect. A rocket's
    /// explosion with Enhanced rockets already has its extras and gets none.
    fn enhanced_death(&mut self, definition: usize, at: [f64; 3]) {
        let Some(Some((scale, electric, wreck))) = self.enhanced_deaths.get(definition).copied() else {
            return;
        };
        if !self.destruction.enhanced {
            return;
        }
        if wreck {
            let half = WRECK_HALF[usize::from(scale < 2.)];
            self.destruction.wreck(at, half, scale, electric);
            return;
        }
        let rocket = self.definitions.get(definition).copied().flatten().is_some_and(|style| self.styles[style].enhanced_blast.is_some());
        if !(rocket && self.enhanced_rockets) {
            self.destruction.blast_scaled(at, scale, electric);
        }
    }
    // Effects.play for a one-shot: its handle is never used again. A missing
    // group plays nothing; a full batch or pool is counted and dropped.
    fn play(&mut self, group: Option<usize>, position: [f64; 3], normal: Option<[f64; 3]>, seed: u32) {
        let Some(group) = group else {
            return;
        };
        if self.effects.start(group, position, [0.; 3], normal, seed).is_some() {
            self.total_effects += 1;
        } else {
            self.refused += 1;
        }
    }
    /// A body using its authored jet exhaust this frame.
    /// The effect plays at its ribcage and follows it
    /// (`effects.play(name, flameAt, null, velocity, flameTurn)`, then
    /// `jetFlame.move(...)`), from the next frame's batch on. A frame
    /// without this call stops it. The effect's emitters stay where it
    /// authors them; the client also moves each to the pack's nearest
    /// outlet (attachNozzles).
    pub fn flame(&mut self, unit: (u32, u32), group: usize, position: [f64; 3], velocity: [f64; 3], turn: [f64; 4]) {
        self.jets.request(Attachment::Exhaust, unit, group, position, velocity, turn);
    }
    pub(crate) fn wings(&mut self, unit: (u32, u32), group: usize, position: [f64; 3], velocity: [f64; 3], turn: [f64; 4]) {
        self.jets.request(Attachment::Wings, unit, group, position, velocity, turn);
    }
    pub(crate) fn wings_drawn(&self, unit: (u32, u32)) -> bool {
        self.jets.wings_drawn(unit, &self.effects, &self.particles.model_owners)
    }
    /// PredictedShots.fire for a round the client's replay just fired:
    /// `weapon` (its place in the battle's weapon list) at charge `level` on trigger `channel`
    /// at `tick`, from the gun origin along the aim, turned by the press's
    /// spread. `cast` gives the distance to the first surface on a ray. A
    /// weapon that fires no bolt draws nothing ahead of the world.
    pub fn predict(
        &mut self,
        weapon: usize,
        level: usize,
        tick: f64,
        channel: u32,
        origin: [f64; 3],
        aim: [f64; 3],
        spread: [f64; 2],
        cast: &mut dyn FnMut([f64; 3], [f64; 3], f64) -> Option<f64>,
    ) {
        let Some(barrel) = self.barrels.get(weapon).and_then(|levels| levels.get(level)).copied().flatten() else {
            if let Some(launcher) = self.launchers.get(weapon).and_then(|levels| levels.get(level)).copied().flatten() {
                self.launch_rocket(launcher, origin, aim, spread, cast);
            }
            return;
        };
        if self.cosmetics.len() == COSMETICS || !barrel.can_predict(self.local_battle, spread) {
            return;
        }
        // The spread: a turn about the vertical, then a tip about the
        // horizontal; then the weapon's ShotElevate.
        let mut direction = Vector3::new(aim[0], aim[1], aim[2]);
        let mut turn = Quaternion::default();
        turn.set_from_axis_angle(&Vector3::new(0., 1., 0.), spread[0]);
        direction.apply_quaternion(&turn);
        let mut side = Vector3::new(direction.z, 0., -direction.x);
        side.normalize();
        turn.set_from_axis_angle(&side, -spread[1]);
        direction.apply_quaternion(&turn);
        direction.y += barrel.elevate;
        direction.normalize();
        let direction = [direction.x, direction.y, direction.z];
        if direction.iter().any(|n| !n.is_finite()) {
            return;
        }
        self.show_ahead(barrel, tick, channel, origin, direction, 0, cast);
    }
    /// Draw a piloted recon droid's round ahead of the world. Its direction
    /// already carries the spread the droid's own weapon drew.
    pub fn predict_recon(
        &mut self,
        shot: &super::replay::ReconShot,
        tick: f64,
        cast: &mut dyn FnMut([f64; 3], [f64; 3], f64) -> Option<f64>,
    ) {
        let Some(barrel) = self.recon_barrels.get(shot.round).copied().flatten() else {
            return;
        };
        // A frame that stalled can hold both the press and the world's round,
        // which is drawn already.
        let answered = self.recon_answers.iter().any(|a| a.serial == shot.serial && a.round.is_some());
        let length = shot.direction.iter().map(|n| n * n).sum::<f64>().sqrt();
        if answered || self.cosmetics.len() == COSMETICS || !length.is_finite() || length <= 1e-8
            || !shot.origin.iter().all(|n| n.is_finite()) {
            return;
        }
        self.recon_shown = shot.serial;
        self.show_ahead(barrel, tick, shot.channel, shot.origin, shot.direction.map(|n| n / length), shot.serial, cast);
    }
    /// This frame's account of the droid rounds shown ahead of the world. One
    /// the world never fired stops being drawn; a late answer brings it back.
    pub(super) fn note_recon(&mut self, shots: &super::replay::recon_shots::ReconShots) {
        self.recon_answers.clear();
        self.recon_answers.extend(shots.iter());
        for cosmetic in self.cosmetics.iter_mut().filter(|c| c.recon != 0) {
            if let Some(answer) = self.recon_answers.iter().find(|a| a.serial == cosmetic.recon) {
                cosmetic.refused = answer.refused;
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn show_ahead(
        &mut self,
        barrel: Barrel,
        tick: f64,
        channel: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        recon: u32,
        cast: &mut dyn FnMut([f64; 3], [f64; 3], f64) -> Option<f64>,
    ) {
        // Trace the full authored range. A matching launch confirms this
        // visual instead of starting another one on the world clock.
        let reach = cast(origin, direction, barrel.speed * barrel.span).unwrap_or(f64::INFINITY);
        let life = barrel.span.min(reach / barrel.speed);
        self.serial = self.serial.wrapping_add(1).max(1);
        // Drawn first later in this frame, one tick into its flight (all of
        // a flight shorter than that), as the world's rounds first show.
        let born = self.clock - (life * 60. - 1e-3).clamp(0., 1.) / 60.;
        let flashed = barrel.mounted
            && self.mission_effects.as_mut().is_some_and(|mission| {
                mission.observe_predicted_mounted(
                    self.own,
                    barrel.definition,
                    origin,
                    direction,
                    self.tick,
                    &mut self.effects,
                )
            });
        self.cosmetics.push(Cosmetic {
            key: self.serial,
            style: barrel.style,
            definition: barrel.definition,
            tick,
            channel,
            origin,
            direction,
            offset: [0.; 3],
            speed: barrel.speed,
            span: barrel.span,
            life,
            born,
            until: born + (life + barrel.fade).max(1.),
            aimed: barrel.mounted,
            claimed: false,
            flashed,
            world_ended: false,
            flown: 0.,
            fade: barrel.fade,
            recon,
            refused: false,
        });
        if self.trace {
            eprintln!(
                "ord: predict key={} def={} tick={tick} wall={:.1} speed={} life={life:.4} at={origin:.3?} dir={direction:.4?}",
                self.serial,
                self.names[barrel.definition],
                wall(),
                barrel.speed
            );
        }
    }
    /// The player's own rocket or shell, fired this frame in his replay: drawn
    /// from now as a network projectile of its own, along the aim turned by the
    /// press's spread, until the world's copy takes over its slot.
    fn launch_rocket(
        &mut self,
        launcher: Launcher,
        origin: [f64; 3],
        aim: [f64; 3],
        spread: [f64; 2],
        cast: &mut dyn FnMut([f64; 3], [f64; 3], f64) -> Option<f64>,
    ) {
        if self.rockets.len() == ROCKETS {
            return;
        }
        let mut direction = Vector3::new(aim[0], aim[1], aim[2]);
        let mut turn = Quaternion::default();
        turn.set_from_axis_angle(&Vector3::new(0., 1., 0.), spread[0]);
        direction.apply_quaternion(&turn);
        let mut side = Vector3::new(direction.z, 0., -direction.x);
        side.normalize();
        turn.set_from_axis_angle(&side, -spread[1]);
        direction.apply_quaternion(&turn);
        if launcher.elevate != 0. && launcher.elevate.is_finite() {
            direction.y += launcher.elevate;
        }
        direction.normalize();
        if ![direction.x, direction.y, direction.z].iter().chain(&origin).all(|n| n.is_finite()) {
            return;
        }
        // A rocket stops at the nearest surface on its line, as the world's does,
        // and waits there for the world's word of its impact; a falling shell or
        // grenade arcs under gravity until the world's samples arrive.
        let reach = if launcher.fall > 0. {
            f64::INFINITY
        } else {
            cast(origin, [direction.x, direction.y, direction.z], launcher.top * launcher.span).unwrap_or(f64::INFINITY)
        };
        let mut right = Vector3::new(0., 1., 0.);
        right.cross(&direction);
        if right.length_sq() < 1e-8 {
            right.set(1., 0., 0.);
        }
        right.normalize();
        let mut up = direction;
        up.cross(&right);
        let mut basis = three::Matrix4::default();
        basis.make_basis(&right, &up, &direction);
        let mut nose = Quaternion::default();
        nose.set_from_rotation_matrix(&basis);
        let Some(slot) = self.net_free.pop() else {
            return;
        };
        self.serial = self.serial.wrapping_add(1).max(1);
        let key = (u32::MAX - self.serial, u32::MAX);
        self.net_bound.insert(key, slot);
        self.net[slot] = Net { active: true, id: key.0, generation: key.1, style: launcher.style, ..Default::default() };
        self.rockets.push(Rocket {
            key,
            slot,
            launcher,
            origin,
            direction: [direction.x, direction.y, direction.z],
            quaternion: [nose.x, nose.y, nose.z, nose.w],
            born: self.clock,
            last: self.tick,
            world: None,
            offset: [0.; 3],
            goal: [0.; 3],
            eased: self.clock,
            reach,
            anchored: false,
            anchor_time: self.clock,
            anchor_pos: origin,
            anchor_vel: [0.; 3],
            last_pos: origin,
            prev_server: None,
            carried: false,
        });
        if self.trace {
            eprintln!("ord: rocket key={} def={} wall={:.1} at={origin:.3?} dir={:.4?}", key.0, self.names[launcher.definition], wall(), [direction.x, direction.y, direction.z]);
        }
        self.net_count = self.rocket_sample(self.rockets.len() - 1, self.net_count, true);
    }
    /// One sample of a drawn rocket, shell or grenade at the shown tick: where
    /// its own flight has it now, on the frame clock.
    fn rocket_sample(&mut self, at: usize, mut net_count: usize, first: bool) -> usize {
        let tick = self.tick;
        let rocket = &mut self.rockets[at];
        if rocket.anchored {
            let dt = (self.clock - rocket.eased).max(0.);
            let decay = (-12. * dt).exp();
            for i in 0..3 {
                rocket.offset[i] *= decay;
            }
        } else {
            // Eased toward the world's word at 8 a second (a 0.1 s step covers most of it).
            let ease = ((self.clock - rocket.eased) * 8.).clamp(0., 1.);
            for i in 0..3 {
                rocket.offset[i] += (rocket.goal[i] - rocket.offset[i]) * ease;
            }
        }
        rocket.eased = self.clock;
        let r = *rocket;
        let (position, velocity, quaternion, life) = r.sample_at(self.clock, &self.grenade_world);
        self.rockets[at].last_pos = position;
        if net_count == limits::NET_COMMANDS {
            self.ordnance.net_flush(net_count);
            net_count = 0;
        }
        let x = &mut self.ordnance.net_input[net_count * n::STRIDE..][..n::STRIDE];
        x.fill(0.);
        x[n::KIND] = nk::SAMPLE as f64;
        x[n::SLOT] = r.slot as f64;
        x[n::GENERATION] = r.key.1 as f64;
        x[n::SCHEMA] = 6.;
        x[n::TICK] = tick;
        x[n::EXPIRY_TICK] = tick + ROCKET_WAIT * 60.;
        x[n::STYLE] = r.launcher.style as f64;
        x[n::TYPE] = if r.launcher.grenade { nt::GRENADE } else { nt::ROUND } as f64;
        x[n::POSITION..n::POSITION + 3].copy_from_slice(&position);
        x[n::VELOCITY..n::VELOCITY + 3].copy_from_slice(&velocity);
        x[n::QUATERNION..n::QUATERNION + 4].copy_from_slice(&quaternion);
        x[n::LIFE] = life;
        if first {
            let look = &self.styles[r.launcher.style];
            let trail = if self.enhanced_rockets { look.enhanced_trail.or(look.trail) } else { look.trail };
            if let Some(group) = trail {
                self.net[r.slot].trail = self.effects.start_turned(group, position, velocity, quaternion, r.key.0);
            }
        }
        let mut flags = 0;
        if self.styles[r.launcher.style].model.is_some() {
            flags |= 1 << nf::MESH;
        }
        if self.net[r.slot].trail.is_some() {
            flags |= 1 << nf::TRAIL;
        }
        let x = &mut self.ordnance.net_input[net_count * n::STRIDE..][..n::STRIDE];
        x[n::FLAGS] = flags as f64;
        self.net[r.slot].expiry = tick + ROCKET_WAIT * 60.;
        self.rockets[at].last = tick;
        net_count + 1
    }
    /// Each drawn rocket's sample for this frame. One the world never sent a
    /// copy of in ROCKET_WAIT, or past its life, is let go where it is.
    fn step_rockets(&mut self, mut net_count: usize) -> usize {
        let mut at = 0;
        while at < self.rockets.len() {
            let r = self.rockets[at];
            let age = self.clock - r.born;
            if (r.world.is_none() && age > ROCKET_WAIT.min(r.launcher.span)) || age > r.launcher.span + ROCKET_WAIT {
                self.rockets.swap_remove(at);
                net_count = self.end_rocket(r, net_count);
                continue;
            }
            net_count = self.rocket_sample(at, net_count, false);
            at += 1;
        }
        net_count
    }
    /// A drawn rocket's end at the shown tick, where it is drawn.
    fn end_rocket(&mut self, r: Rocket, mut net_count: usize) -> usize {
        if net_count == limits::NET_COMMANDS {
            self.ordnance.net_flush(net_count);
            net_count = 0;
        }
        let x = &mut self.ordnance.net_input[net_count * n::STRIDE..][..n::STRIDE];
        x.fill(0.);
        x[n::KIND] = nk::END as f64;
        x[n::SLOT] = r.slot as f64;
        x[n::GENERATION] = r.key.1 as f64;
        x[n::SCHEMA] = 7.;
        x[n::TICK] = self.tick;
        self.net_bound.remove(&r.key);
        self.riders.forget(r.slot);
        self.net[r.slot].expiry = self.tick;
        net_count + 1
    }
    /// PlayerCombat.presentCharge's glow: a weapon's ChargeUpEffect at its
    /// fire point, turned as the gun is, its colour and alpha scaled by the
    /// charge. `handle` is the one this gave last frame for the same gun
    /// (None starts it); call before `draw`.
    pub fn glow(&mut self, handle: Option<u32>, group: usize, position: [f64; 3], turn: [f64; 4], tint: f64) -> Option<u32> {
        // Short 2005 charge effects can finish while the trigger is held.
        // Keep 2004's one effect per press.
        let handle = match handle.filter(|&h| self.family == bfe_family::GameFamily::Swbf1 || self.effects.playing(h)) {
            Some(handle) => Some(handle),
            None => self.effects.start_turned(group, position, [0.; 3], turn, 0),
        };
        if let Some(handle) = handle {
            self.effects.tint(handle, tint);
            // The tint rides on the effect's next command.
            self.effects.sync(handle, position, Some(turn), None);
        }
        handle
    }
    /// `glow.kill()`: the charge is over, or the gun is no longer drawn.
    pub fn end_glow(&mut self, handle: u32) {
        self.effects.kill(handle);
    }
    /// Locks sticky grenades that travel rigidly with a hull onto that hull's
    /// drawn frame (ride.rs) so both the thrower and observers see them ride
    /// moving and turning hulls without lag or gravity sag. Call after `draw`
    /// and before `append`.
    pub fn ride(&mut self, receiver: &Receiver, hulls: &super::hulls::Hulls, dt: f64) {
        let three = |row: &[f64], at: usize| [row[at], row[at + 1], row[at + 2]];
        self.riders.begin();
        for field in receiver.publications.iter().filter(|f| f.row[wire::KIND] == wk::MOUNT as f64) {
            let row = &field.row;
            self.riders.lean((row[wire::ID] as u32, row[wire::GENERATION] as u32), row[wire::TILT], row[wire::MOUNT_ROLL]);
        }
        for row in receiver.active().filter(|r| r[wire::KIND] == wk::VEHICLE as f64) {
            let key = (row[wire::ID] as u32, row[wire::GENERATION] as u32);
            let Some(flying) = hulls.flies(key) else { continue };
            let turn = [row[wire::QUATERNION], row[wire::QUATERNION + 1], row[wire::QUATERNION + 2], row[wire::QUATERNION + 3]];
            self.riders.hull(key, row[wire::TICK], three(row, wire::POSITION), turn, flying);
        }
        self.riders.settle(|key, point, reach| hulls.touches(key, point, reach));
        for (slot, net) in self.net.iter_mut().enumerate() {
            if !net.active || !net.shown {
                continue;
            }
            if let Some((pos, quat, riding)) = self.riders.draw(slot, &mut net.matrix, dt, |key| hulls.drawn(key)) {
                if let Some(trail) = net.trail {
                    self.effects.sync(trail, pos, Some(quat), None);
                }
                if let Some(rocket) = self.rockets.iter_mut().find(|r| r.slot == slot) {
                    rocket.last_pos = pos;
                    if riding {
                        rocket.carried = true;
                    }
                }
            }
        }
    }

    pub fn find_effect_group(&self, name: &str) -> Option<usize> {
        lookup_effect_swbf2(&self.effect_names, name)
    }
    /// The first weapon of the battle's list whose first charge level fires a
    /// bolt (the fixed battle's effects check fires one through `predict`).
    pub fn bolt_weapon(&self) -> Option<usize> {
        self.barrels.iter().position(|levels| levels.first().copied().flatten().is_some())
    }
    /// Resolve a named effect group case-insensitively and log once per distinct
    /// missing name so absent effects in a loaded pack never disappear silently.
    pub fn resolve_effect_group(&mut self, source: &str, name: &str) -> Option<usize> {
        let found = self.find_effect_group(name);
        if found.is_none() {
            if let Some(note) = self.missing_effects.note(source, name) {
                eprintln!("{note}");
            }
        }
        found
    }
    pub fn start_effect(&mut self, group: usize, position: [f64; 3], turn: Option<[f64; 4]>, seed: u32) -> Option<u32> {
        let handle = match turn {
            Some(q) => self.effects.start_turned(group, position, [0.; 3], q, seed),
            None => self.effects.start(group, position, [0.; 3], None, seed),
        };
        if handle.is_some() {
            self.total_effects += 1;
        } else {
            self.refused += 1;
        }
        handle
    }
    pub fn sync_effect(&mut self, handle: u32, position: [f64; 3], turn: Option<[f64; 4]>) {
        self.effects.sync(handle, position, turn, None);
    }
    pub fn stop_effect(&mut self, handle: u32) {
        self.effects.stop(handle);
    }
    /// Every particle of the effect drawn this much larger, from the next command on.
    pub fn scale_effect(&mut self, handle: u32, scale: f64) {
        self.effects.scale(handle, scale, 0.);
    }
    // An effect another owner asks for between two frames (a droid's death
    // blast). It joins the next frame's spawn batch, as any deferred impact.
    pub fn present_effect(&mut self, group: Option<usize>, position: [f64; 3], seed: u32) {
        self.defer(group, position, seed, self.tick, false);
    }
    pub(crate) fn present_water_blasts(&mut self, mut blast: impl FnMut([f64; 3], f64)) {
        let tick = self.tick;
        self.water_blasts.retain(|&(at, radius, due)| {
            if tick < due { return true; }
            if pending_within_window(tick, due) { blast(at, radius); }
            false
        });
    }

    fn defer(&mut self, group: Option<usize>, position: [f64; 3], id: u32, tick: f64, rail: bool) {
        if group.is_none() {
            return;
        }
        if self.pending.len() == self.pending.capacity() {
            // Preserve the newest events after a long unpresented window.
            // Capacity exhaustion never interrupts packet or render progress.
            self.pending.remove(0);
            self.refused += 1;
        }
        // NetworkCombatViews.present walks its records in the order their
        // ids first arrived, and ids are handed out as events happen: a
        // round's impact (its id from the launch) shows before the explosion
        // it sets off (a later id) when both fall due together. Kept in id
        // order, the effects due in one frame start in that order.
        let at = self.pending.partition_point(|kept| kept.2 <= id);
        self.pending.insert(at, (group, position, id, tick, rail));
    }
    /// The frame's records: rounds, impacts and explosions are taken in and
    /// the effects that fall due are started. Nothing is drawn here: `draw`
    /// follows once the frame's bodies are posed.
    pub fn frame(&mut self, receiver: &Receiver, tick: f64, dt: f64) {
        self.local_battle = receiver.deployed_local;
        self.frame_shared(receiver, tick, dt);
        if let Some(mission) = &mut self.mission_effects {
            mission.display_dt = dt;
            let cosmetics = &self.cosmetics;
            mission.frame(
                receiver,
                tick,
                &self.bolts[..self.top],
                |key| key == FLOWN || cosmetics.iter().any(|c| c.key == key && c.flashed),
                &mut self.effects,
            );
            if self.trace && self.frame % 60 == 0 {
                use bfe_presentation::layout::header as eh;
                let h = &self.effects.owner.header;
                eprintln!(
                    "fx: live={} capacity={} refused={} effects={} refused_effects={} skipped_draws={} skipped_commands={}",
                    h[eh::PARTICLES], self.effects.owner.particle_capacity(), h[eh::REFUSED_PARTICLES],
                    h[eh::EFFECTS], h[eh::REFUSED_EFFECTS], h[eh::SKIPPED_DRAWS], h[eh::SKIPPED_COMMANDS]
                );
            }
        }
    }
    pub(super) fn present_swbf2_powers(
        &mut self,
        receiver: &Receiver,
        characters: &mut crate::characters::Characters,
        dt: f64,
        ray_cast: &mut dyn FnMut([f64; 3], [f64; 3], f64) -> Option<f64>,
    ) {
        if let Some(mission) = &mut self.mission_effects {
            mission
                .powers
                .frame(receiver, characters, dt, &mut self.effects, ray_cast);
        }
    }
    fn advance_timed(&mut self, receiver: &Receiver, index: usize) -> bool {
        match self.timed_effects[index].advance(receiver, self.clock, &mut self.effects) {
            TimedUpdate::Keep => return true,
            TimedUpdate::Started => {
                self.total_effects += 1;
                return true;
            }
            TimedUpdate::Refused => self.refused += 1,
            TimedUpdate::Finished => {}
        }
        self.timed_effects.swap_remove(index);
        false
    }
    fn frame_shared(&mut self, receiver: &Receiver, tick: f64, dt: f64) {
        use bfe_presentation::layout::frame as ef;
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        self.own = own;
        // How far behind the newest tick this frame is drawn, once a second.
        if self.trace && self.frame % 60 == 0 {
            eprintln!("ord: clock behind={:.2} latest={} shown={tick:.2} dt={dt:.4}", receiver.latest - tick, receiver.latest);
        }
        self.frame += 1;
        self.tick = tick;
        self.visible = 0;
        self.effects.owner.input[ef::VERSION] = bfe_presentation::layout::VERSION as f64;
        self.effects.owner.input[ef::FRAME] = self.frame as f64;
        self.effects.owner.input[ef::EPOCH] = receiver.epoch;
        self.effects.owner.input[ef::TICK] = tick;
        self.effects.owner.input[ef::PLAYOUT_TICK] = tick;
        self.effects.owner.input[ef::INPUT_CLOCK] = tick;
        self.effects.owner.input[ef::DT] = dt;
        self.effects.owner.input[ef::PRESENT] = 1.;
        self.effects.owner.input[ef::COMMANDS] = 0.;
        if self.epoch != receiver.epoch {
            // Retire the old attachments before any new commands can fill the batch.
            self.jets.clear(&mut self.effects);
        } else {
            self.jets.step(Attachment::Exhaust, &mut self.effects);
        }
        let mut net_count = 0;
        // Epoch reset releases visual identities without reconstructing their
        // resource banks. Pending effects from another battle cannot cross
        // this boundary, even when the next battle reuses every wire id.
        // Native Ordnance receives its own reset in the same command batch.
        if self.epoch != receiver.epoch {
            self.epoch = receiver.epoch;
            if let Some(mission) = &mut self.mission_effects {
                mission.contacts.clear();
            }
            self.pending.clear();
            self.water_blasts.clear();
            self.orphans.clear();
            self.cosmetics.clear();
            self.rockets.clear();
            self.own_ends.clear();
            for timed in self.timed_effects.drain(..) {
                if let TimedPlayback::Playing(handle) = timed.playback {
                    self.effects.stop(handle);
                }
            }
            self.map_effects.reset(&mut self.effects);
            self.hull_fx.clear(&mut self.effects);
            self.debris.clear();
            self.bound.clear();
            self.free.clear();
            self.free.extend((0..BOLTS).rev());
            self.bolts.fill(Bolt::default());
            self.top = 0;
            self.net_bound.clear();
            self.riders.reset();
            self.net_free.clear();
            self.net_free.extend((0..limits::NET_SLOTS).rev());
            // A trail emits until it is stopped: none outlives its round.
            for trail in self.net.iter().filter_map(|net| net.trail) {
                self.effects.stop(trail);
            }
            self.net.fill(Net::default());
            self.ordnance.net_input[..n::STRIDE].fill(0.);
            self.ordnance.net_input[n::KIND] = nk::RESET as f64;
            net_count = 1;
        }
        let mut ti = 0;
        while ti < self.timed_effects.len() {
            if self.advance_timed(receiver, ti) {
                ti += 1;
            }
        }
        // Deployed ids (past the combat registry) only when the server names
        // what this client does; a disagreeing server's are left undrawn.
        let deployed = receiver.deployed_agrees(&self.deployed);
        let combat_count = self.combat_count;
        let known = |definition: usize| definition <= combat_count || deployed;
        for field in receiver.publications.iter() {
            let row = &field.row;
            if row[wire::KIND] != wk::COMBAT as f64 {
                continue;
            }
            // Session's changed-field lease was copied by the receiver before
            // another packet could reuse it. Borrow that journal synchronously;
            // no combat object or payload vector is constructed on this path.
            // Wire schemas below retain the client's shared decoder rules.
            let bytes = &field.bytes[..field.length];
            let schema = row[wire::SCHEMA] as u32;
            if let Some(count) = self.received.get_mut(schema as usize) {
                *count += 1;
            }
            let id = row[wire::ID] as u32;
            let generation = row[wire::GENERATION] as u32;
            let stamp = row[wire::TICK];
            if schema == 1 || schema == 2 {
                if bfe_sim::wire::cosmetics::decode_bolt_into(schema as f64, stamp, bytes, &mut self.scratch).is_err() {
                    self.refused += 1;
                    continue;
                }
                if schema == 2 {
                    super::water::shot_end(self.shown_water.as_ref(), &mut self.scratch);
                }
                let source = &self.scratch;
                if !known(source.definition as usize) {
                    continue;
                }
                // Reject unavailable styles before claiming a retained slot.
                let Some(style) = self.definitions.get(source.definition as usize).copied().flatten() else {
                    continue;
                };
                let key = (id, generation);
                let owner = (source.view.owner.value as u32, source.owner_generation as u32);
                let answered = self.recon_answers.iter().find(|a| a.round == Some(key)).map(|a| a.serial);
                let claim = |shots: &mut [Cosmetic]| {
                    if let Some(serial) = answered {
                        claim_recon(shots, serial, self.recon_shown)
                    } else if owner == own {
                        let (definition, fired) = (source.definition as usize, source.execution_tick);
                        let ray = if schema == 2 { ended_ray(shots, definition, fired, source.view.position.unwrap_or_default()) }
                            else { source.view.direction.unwrap_or_default() };
                        claim_bolt(shots, definition, source.channel as u32, fired, ray)
                    } else {
                        None
                    }
                };
                let slot = if let Some(&slot) = self.bound.get(&key) {
                    slot
                } else {
                    if schema == 2 {
                        let style = self.definitions.get(source.definition as usize).copied().flatten();
                        let group = style.and_then(|s| self.styles[s].impact.get(source.surface as usize).copied().flatten());
                        let position = source.view.position.unwrap_or_default();
                        let rail = style.is_some_and(|s| self.styles[s].rail.is_some() && !self.styles[s].classic);
                        // ProjectilePresentation.end: a rocket, shell or
                        // grenade that struck something is gone when the
                        // clock reaches this record's tick, its last stretch
                        // flown into the point it names. Without this it
                        // flew on past what it hit for the life it had left.
                        // The player's own rocket drawn ahead ends at this
                        // point now, and the blast beside this record shows now.
                        let drawn = self.rockets.iter().position(|r| r.world == Some(key));
                        let flying = self.net_bound.get(&key).copied().or_else(|| drawn.map(|at| self.rockets[at].slot));
                        if let Some(net) = flying {
                            if net_count == limits::NET_COMMANDS {
                                self.ordnance.net_flush(net_count);
                                net_count = 0;
                            }
                            let x = &mut self.ordnance.net_input[net_count * n::STRIDE..][..n::STRIDE];
                            x.fill(0.);
                            x[n::KIND] = nk::END as f64;
                            x[n::SLOT] = net as f64;
                            x[n::GENERATION] = if drawn.is_some() { u32::MAX } else { generation } as f64;
                            x[n::SCHEMA] = 2.;
                            x[n::TICK] = if drawn.is_some() { tick } else { stamp };
                            x[n::POSITION..n::POSITION + 3].copy_from_slice(&position);
                            net_count += 1;
                        }
                        if let Some(at) = drawn {
                            let r = self.rockets.swap_remove(at);
                            self.net_bound.remove(&r.key);
                            self.riders.forget(r.slot);
                            self.net[r.slot].expiry = tick;
                            if self.own_ends.len() < ROCKETS {
                                self.own_ends.push((stamp, stamp - tick, position));
                            }
                        }
                        if flying.is_none() {
                            if self.orphans.len() == self.orphans.capacity() {
                                self.orphans.remove(0);
                            }
                            let predicted = claim(&mut self.cosmetics);
                            if let Some(key) = predicted {
                                if let Some(shot) = self.cosmetics.iter_mut().find(|c| c.key == key) {
                                    reconcile_cosmetic_end(shot, position);
                                }
                            }
                            self.orphans.push(EarlyImpact { key, point: position, predicted });
                        }
                        if self.trace {
                            eprintln!(
                                "ord: end id={id} tick={stamp} shown={tick:.3} surface={} at={position:.3?} {}",
                                source.surface,
                                if flying.is_some() { "projectile" } else { "unbound" }
                            );
                        }
                        self.defer(group, position, id, stamp, rail);
                        continue;
                    }
                    let Some(slot) = self.free.pop() else {
                        self.refused += 1;
                        continue;
                    };
                    self.bound.insert(key, slot);
                    slot
                };
                self.top = self.top.max(slot + 1);
                let old = self.bolts[slot];
                if old.active && (old.terminal || stamp < old.tick) {
                    continue;
                }
                if schema == 1 {
                    let orphan = self.orphans.iter().position(|e| e.key == key).map(|at| self.orphans.remove(at));
                    let predicted = orphan.as_ref().and_then(|e| e.predicted).or_else(|| claim(&mut self.cosmetics));
                    self.serial = self.serial.wrapping_add(1).max(1);
                    self.bolts[slot] = Bolt {
                        key: self.serial,
                        active: true,
                        id,
                        generation,
                        tick: stamp,
                        expiry: source.expiry_tick,
                        style,
                        position: source.view.position.unwrap_or_default(),
                        direction: source.view.direction.unwrap_or_default(),
                        offset: std::array::from_fn(|i| source.offset.get(i).copied().unwrap_or(0.)),
                        speed: source.view.speed,
                        life: source.view.life,
                        merge: source.merge,
                        flight: source.launch_tick,
                        execution: source.execution_tick,
                        owner,
                        definition: source.definition as usize,
                        predicted,
                        ..Default::default()
                    };
                    // A launch that comes after its own end record (its first
                    // copy lost, or sent late) still flies only to that point.
                    let orphan_point = orphan.map(|e| e.point);
                    if let Some(point) = orphan_point {
                        let bolt = &mut self.bolts[slot];
                        if bolt.speed > 0. {
                            let distance = (0..3).map(|i| (point[i] - bolt.position[i]) * bolt.direction[i]).sum::<f64>().max(0.);
                            bolt.life = bolt.life.min(distance / bolt.speed);
                        }
                        bolt.terminal = true;
                    }
                    if let Some(key) = self.bolts[slot].predicted {
                        if let Some(cosmetic) = self.cosmetics.iter_mut().find(|c| c.key == key) {
                            reconcile_cosmetic_launch(cosmetic, &self.bolts[slot], orphan_point);
                        }
                    }
                    if self.trace {
                        let b = &self.bolts[slot];
                        eprintln!(
                            "ord: launch id={id} def={} owner={} tick={stamp} flight={:.3} shown={tick:.3} wall={:.1} speed={} life={:.4} at={:.3?} dir={:.4?}{}",
                            self.names[b.definition],
                            b.owner.0,
                            b.flight,
                            wall(),
                            b.speed,
                            b.life,
                            b.position,
                            b.direction,
                            b.predicted.map_or(String::new(), |key| format!(" predicted={key}"))
                        );
                    }
                } else {
                    let point = source.view.position.unwrap_or_default();
                    if self.trace {
                        eprintln!("ord: end id={id} tick={stamp} shown={tick:.3} surface={} at={point:.3?}", source.surface);
                    }
                    let bolt = &mut self.bolts[slot];
                    if bolt.speed > 0. {
                        let distance = (0..3).map(|i| (point[i] - bolt.position[i]) * bolt.direction[i]).sum::<f64>().max(0.);
                        bolt.life = bolt.life.min(distance / bolt.speed);
                    }
                    bolt.terminal = true;
                    bolt.tick = stamp;
                    bolt.expiry = source.expiry_tick;
                    let group = self.styles[style].impact.get(source.surface as usize).copied().flatten();
                    if let Some(key) = bolt.predicted {
                        // Its cosmetic has flown already: the impact shows
                        // now. A class drawn on where it stops (the sniper
                        // rifles) has its streak cut there (PredictedShots.stop).
                        let rail = self.styles[style].rail.is_some();
                        if let Some(cosmetic) = self.cosmetics.iter_mut().find(|c| c.key == key) {
                            reconcile_cosmetic_end(cosmetic, point);
                        }
                        self.defer(group, point, id, stamp.min(tick), rail);
                    } else {
                        self.bolts[slot].impact = Some((group, point));
                    }
                }
            } else if schema == 5 && bytes.len() == 33 {
                let definition = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
                if !known(definition) {
                    continue;
                }
                let group = self
                    .definitions
                    .get(definition)
                    .copied()
                    .flatten()
                    .and_then(|style| self.styles[style].explosion.get(bytes[32] as usize).copied().flatten());
                let position: [f64; 3] = std::array::from_fn(|i| f64::from_le_bytes(bytes[8 + i * 8..16 + i * 8].try_into().unwrap()));
                if self.trace {
                    eprintln!(
                        "ord: blast id={id} def={} tick={stamp} shown={tick:.3} wet={} at={position:.3?}",
                        self.names.get(definition).map_or("", String::as_str),
                        bytes[32]
                    );
                }
                // The blast of the player's own round drawn ahead: beside its end
                // record (same tick, within a few metres), shown as early.
                let near = |at: &[f64; 3]| at[0].is_nan() || (0..3).map(|i| (at[i] - position[i]) * (at[i] - position[i])).sum::<f64>() < 9.;
                let stamp = self.own_ends.iter().find(|(end, _, at)| *end == stamp && near(at)).map_or(stamp, |(_, lead, _)| stamp - lead);
                let quiet = self.destruction.enhanced && self.droid_explosions.contains(&definition);
                self.defer(if quiet { None } else { group }, position, id, stamp, false);
                // Enhanced rockets: the explosion's extras over its own (flash, sparks, smoke).
                let extra = self.definitions.get(definition).copied().flatten().and_then(|style| self.styles[style].enhanced_blast);
                if self.enhanced_rockets && !quiet {
                    self.defer(extra, position, id, stamp, false);
                }
                // A 2005 explosion's own pieces (NumChunks), Classic and Enhanced alike.
                if self.debris.bursts(definition) {
                    self.defer(Some(CHUNK_BURST + definition), position, id, stamp, false);
                }
                if let Some(&radius) = self.fish_radii.get(definition) {
                    if radius > 0. && self.water_blasts.len() < self.water_blasts.capacity() {
                        self.water_blasts.push((position, radius, stamp));
                    }
                }
                // Enhanced destruction (2005): a blast, or a hull's wreck, at
                // the explosion's own tick.
                if self.destruction.enhanced && self.enhanced_deaths.get(definition).is_some_and(Option::is_some) {
                    self.defer(Some(ENHANCED_DEATH + definition), position, id, stamp, false);
                }
            } else if schema == 6 || schema == 7 {
                let valid = if schema == 6 { bytes.len() == 82 } else { bytes.len() == 4 };
                if !valid {
                    self.refused += 1;
                    continue;
                }
                let style = if schema == 6 {
                    let definition = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
                    if !known(definition) {
                        continue;
                    }
                    let Some(style) = self.definitions.get(definition).copied().flatten() else {
                        continue;
                    };
                    Some(style)
                } else {
                    None
                };
                let key = (id, generation);
                let mut fresh = false;
                let slot = if let Some(&slot) = self.net_bound.get(&key) {
                    slot
                } else {
                    let tracked = self.rockets.iter().position(|r| r.world == Some(key));
                    if schema == 7 {
                        // Gone without an impact record: the drawn rocket or grenade goes now,
                        // and its blast record beside this tick shows as early.
                        if let Some(at) = tracked {
                            let r = self.rockets.swap_remove(at);
                            if self.own_ends.len() < ROCKETS {
                                self.own_ends.push((stamp, stamp - tick, r.last_pos));
                            }
                            net_count = self.end_rocket(r, net_count);
                        }
                        continue;
                    }
                    // The world's copy of the player's own rocket, shell or grenade drawn
                    // ahead: the drawn one flies on as the client has it, each of the
                    // world's samples moving it toward where the world says it is now;
                    // nothing of the world's copy is drawn beside it.
                    let kind_byte = bytes[8] as u32;
                    let is_grenade = kind_byte == nt::GRENADE;
                    let owner = u32::from_le_bytes(bytes[9..13].try_into().unwrap());
                    let owner_gen = u32::from_le_bytes(bytes[13..17].try_into().unwrap());
                    let mine = tracked.or_else(|| {
                        ((owner, owner_gen) == own)
                            .then(|| {
                                self.rockets.iter().position(|r| {
                                    r.world.is_none()
                                        && r.launcher.grenade == is_grenade
                                        && Some(r.launcher.style) == style
                                })
                            })
                            .flatten()
                    });
                    if let Some(at) = mine {
                        let scalar = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
                        let position: [f64; 3] = std::array::from_fn(|i| scalar(25 + i * 4));
                        let velocity: [f64; 3] = std::array::from_fn(|i| scalar(37 + i * 4));
                        if self.rockets[at].launcher.grenade {
                            let quaternion: [f64; 4] = std::array::from_fn(|i| scalar(49 + i * 4));
                            let launch_tick = u32::from_le_bytes(bytes[21..25].try_into().unwrap()) as f64;
                            let was_unmatched = self.rockets[at].world.is_none();
                            let server_age = (stamp - launch_tick).max(0.) / 60.;
                            self.riders.grenade(self.rockets[at].slot, key, stamp, position, quaternion);
                            self.rockets[at].reconcile_grenade(self.clock, server_age, position, velocity, quaternion, &self.grenade_world);
                            if was_unmatched && self.trace {
                                let r = &self.rockets[at];
                                eprintln!("ord: grenade key={} follows id={id} tick={stamp} shown={tick:.3} off={:.3?} wall={:.1}", r.key.0, r.offset, wall());
                            }
                            self.rockets[at].world = Some(key);
                            continue;
                        }
                        let r = &mut self.rockets[at];
                        let age = r.launcher.span - scalar(77);
                        let ahead = (self.clock - r.born - age).max(0.);
                        let (along, fall, _) = r.launcher.flight(self.clock - r.born);
                        // The world's sample carried forward by `ahead` along its own
                        // heading, speeding up (a missile) or falling (a shell) as the
                        // class does.
                        let speed = (0..3).map(|i| velocity[i] * velocity[i]).sum::<f64>().sqrt();
                        let (then, later) = (r.launcher.flight(age), r.launcher.flight(age + ahead));
                        for i in 0..3 {
                            let heading = if speed > 1e-6 { velocity[i] / speed } else { r.direction[i] };
                            let carried = if r.launcher.fall > 0. {
                                velocity[i] * ahead - if i == 1 { 0.5 * r.launcher.fall * ahead * ahead } else { 0. }
                            } else {
                                heading * (later.0 - then.0)
                            };
                            let drawn = r.origin[i] + r.direction[i] * along - if i == 1 { fall } else { 0. };
                            r.goal[i] = position[i] + carried - drawn;
                        }
                        if r.world.is_none() && self.trace {
                            eprintln!("ord: rocket key={} follows id={id} tick={stamp} shown={tick:.3} ahead={ahead:.3} off={:.3?} wall={:.1}", r.key.0, r.goal, wall());
                        }
                        r.world = Some(key);
                        continue;
                    } else {
                        let Some(slot) = self.net_free.pop() else {
                            self.refused += 1;
                            continue;
                        };
                        self.net_bound.insert(key, slot);
                        self.net[slot] = Net { active: true, id, generation, ..Default::default() };
                        fresh = true;
                        slot
                    }
                };
                if net_count == limits::NET_COMMANDS {
                    self.ordnance.net_flush(net_count);
                    net_count = 0;
                }
                let x = &mut self.ordnance.net_input[net_count * n::STRIDE..][..n::STRIDE];
                x.fill(0.);
                x[n::KIND] = if schema == 7 { nk::END } else { nk::SAMPLE } as f64;
                x[n::SLOT] = slot as f64;
                // A slot made by a rocket drawn ahead keeps that rocket's life.
                x[n::GENERATION] = generation as f64;
                x[n::SCHEMA] = schema as f64;
                x[n::TICK] = stamp;
                self.net[slot].expiry = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64;
                x[n::EXPIRY_TICK] = self.net[slot].expiry;
                if self.trace && schema == 7 {
                    eprintln!("ord: gone id={id} tick={stamp} shown={tick:.3}");
                }
                if schema == 6 {
                    let style = style.unwrap();
                    self.net[slot].style = style;
                    x[n::STYLE] = style as f64;
                    x[n::TYPE] = bytes[8] as f64;
                    let scalar = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
                    for i in 0..3 {
                        x[n::POSITION + i] = scalar(25 + i * 4);
                        x[n::VELOCITY + i] = scalar(37 + i * 4);
                        x[n::END + i] = scalar(65 + i * 4);
                    }
                    for i in 0..4 {
                        x[n::QUATERNION + i] = scalar(49 + i * 4);
                    }
                    if bytes[8] as u32 == nt::GRENADE {
                        let pos = [x[n::POSITION], x[n::POSITION + 1], x[n::POSITION + 2]];
                        let quat = [x[n::QUATERNION], x[n::QUATERNION + 1], x[n::QUATERNION + 2], x[n::QUATERNION + 3]];
                        self.riders.grenade(slot, key, stamp, pos, quat);
                    }
                    x[n::LIFE] = scalar(77);
                    if self.trace {
                        let definition = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
                        eprintln!(
                            "ord: sample id={id} def={} type={} owner={} tick={stamp} shown={tick:.3} life={:.3} at={:.3?} vel={:.3?}{}",
                            self.names.get(definition).map_or("", String::as_str),
                            bytes[8],
                            u32::from_le_bytes(bytes[9..13].try_into().unwrap()),
                            x[n::LIFE],
                            &x[n::POSITION..n::POSITION + 3],
                            &x[n::VELOCITY..n::VELOCITY + 3],
                            if fresh { " new" } else { "" }
                        );
                    }
                    // ProjectilePresentation.receive: a round or grenade new
                    // to this client starts its TrailEffect where its first
                    // sample puts it, moving and turned as it is. The owner
                    // then says where the trail is each frame.
                    if fresh && bytes[8] as u32 != nt::BEAM {
                        let look = &self.styles[style];
                        let trail = if self.enhanced_rockets { look.enhanced_trail.or(look.trail) } else { look.trail };
                        if let Some(group) = trail {
                            let position = std::array::from_fn(|i| x[n::POSITION + i]);
                            let velocity = std::array::from_fn(|i| x[n::VELOCITY + i]);
                            let turn = std::array::from_fn(|i| x[n::QUATERNION + i]);
                            self.net[slot].trail = self.effects.start_turned(group, position, velocity, turn, id);
                        }
                    }
                    let mut flags = 0;
                    if self.styles[style].model.is_some() {
                        flags |= 1 << nf::MESH;
                    }
                    if self.net[slot].trail.is_some() {
                        flags |= 1 << nf::TRAIL;
                    }
                    x[n::FLAGS] = flags as f64;
                }
                net_count += 1;
            } else if schema == 8 {
                #[derive(Deserialize)]
                struct Event<'a> {
                    kind: &'a str,
                    #[serde(default)]
                    action: Option<&'a str>,
                    #[serde(default, rename = "weaponId")]
                    weapon: Option<f64>,
                    #[serde(default)]
                    name: Option<&'a str>,
                    #[serde(default)]
                    position: Option<[f64; 3]>,
                    #[serde(default)]
                    normal: Option<[f64; 3]>,
                    #[serde(default)]
                    forward: Option<[f64; 3]>,
                    #[serde(default)]
                    duration: Option<f64>,
                    #[serde(default, rename = "ownerId")]
                    owner_id: Option<f64>,
                    #[serde(default, rename = "ownerGeneration")]
                    owner_generation: Option<f64>,
                    #[serde(default, rename = "targetId")]
                    target_id: Option<u32>,
                    #[serde(default, rename = "targetGeneration")]
                    target_generation: Option<u32>,
                }
                // presentEntityEvent "effect": the named effect at the
                // record's point, its up axis along the record's normal (or
                // its +Z axis along `forward` for 2005 emitter beams/flames).
                // A record without a name or a point shows nothing.
                if let Ok(event) = serde_json::from_slice::<Event>(bytes) {
                    if let ("contact", Some(position), Some(action), Some(weapon), Some(mission)) =
                        (event.kind, event.position, event.action, event.weapon, &mut self.mission_effects)
                    {
                        let group = mission.contacts.contact(action, weapon as u32, stamp, position);
                        self.play(group, position, event.normal, id);
                    } else if let ("effect", Some(position)) = (event.kind, event.position) {
                        if self.family == bfe_family::GameFamily::Swbf1 {
                            let group = event.name.and_then(|name| lookup_effect_released(&self.effect_names, name));
                            self.play(group, position, event.normal, id);
                            // `if (event.name === "headshot")
                            // ordnance.presentHeadshot(point)`: the Enhanced
                            // sniper look's flourish.
                            if event.name == Some("headshot") && self.enhanced_sniper && self.rail_heads.len() < self.rail_heads.capacity() {
                                self.rail_heads.push(position);
                            }
                        } else {
                            let group = event
                                .name
                                .and_then(|name| self.resolve_effect_group("effect event", name));
                            if let (Some(group), Some(mission)) = (group, &mut self.mission_effects) {
                                if !mission.contacts.named(group, stamp, position) {
                                    continue;
                                }
                            }
                            let owner = match (event.owner_id, event.owner_generation) {
                                (Some(oid), Some(ogen)) => Some((oid as u32, ogen as u32)),
                                _ => None,
                            };
                            if let (Some(group), Some(dur)) = (group, event.duration.filter(|d| d.is_finite() && *d > 0.0)) {
                                let target = event.target_id.zip(event.target_generation);
                                let source = timed_source(&self.recon_charges, group, owner, target);
                                let stop_at = self.clock + dur;
                                if let Some(existing) = source.and_then(|key| {
                                    self.timed_effects
                                        .iter_mut()
                                        .find(|e| e.source == Some(key) && e.group == group)
                                }) {
                                    if let TimedPlayback::Playing(handle) = existing.playback {
                                        self.effects.sync(handle, position, None, None);
                                        existing.stop_at = existing.stop_at.max(stop_at);
                                    }
                                } else if matches!(source, Some(EffectSource::Remote(..))) && self.timed_effects.len() == self.timed_effects.capacity() {
                                    // Unconfirmed remotes cannot grow the event bank.
                                    self.refused += 1;
                                } else {
                                    let playback = TimedPlayback::Pending { position, normal: event.normal, seed: id };
                                    let index = self.timed_effects.len();
                                    self.timed_effects.push(TimedEffect { source, group, playback, stop_at });
                                    self.advance_timed(receiver, index);
                                }
                            } else if let (Some(group), Some(fwd)) = (group, event.forward) {
                                let mut dir = Vector3::new(fwd[0], fwd[1], fwd[2]);
                                let len = dir.length();
                                let mut q = Quaternion::default();
                                if len > 1e-6 {
                                    dir.divide_scalar(len);
                                    q.set_from_unit_vectors(&Vector3::new(0., 0., 1.), &dir);
                                }
                                if self.effects.start_turned(group, position, [0.; 3], [q.x, q.y, q.z, q.w], id).is_some() {
                                    self.total_effects += 1;
                                } else {
                                    self.refused += 1;
                                }
                            } else {
                                self.play(group, position, event.normal, id);
                            }
                            if event.name == Some("headshot") && self.enhanced_sniper && self.rail_heads.len() < self.rail_heads.capacity() {
                                self.rail_heads.push(position);
                            }
                        }
                    }
                }
            }
        }
        // NetworkCombatViews.present resolves a late launch at its first draw,
        // bounded by the launch presentation interval. Thereafter the bolt
        // flies on the displayed clock from that tick: frame frequency
        // cannot advance a second projectile flight clock.
        for (slot, bolt) in self.bolts[..self.top].iter_mut().enumerate() {
            if !bolt.active {
                continue;
            }
            if tick > bolt.expiry + 24. {
                self.bound.remove(&(bolt.id, bolt.generation));
                bolt.active = false;
                self.free.push(slot);
                continue;
            }
            if !bolt.started {
                bolt.started = true;
                if tick > bolt.flight {
                    bolt.flight = tick.min(bolt.flight.max(bolt.execution) + 24.);
                }
            }
        }
        while self.top > 0 && !self.bolts[self.top - 1].active {
            self.top -= 1;
        }
        // NetworkCombatViews.settle ties an impact to the visible flight,
        // not packet receipt. A lost launch retains the terminal's own tick.
        for slot in 0..self.bolts.len() {
            let bolt = &mut self.bolts[slot];
            if bolt.active && bolt.started && tick >= bolt.flight + bolt.life * 60. {
                if let Some((group, position)) = bolt.impact.take() {
                    let due = bolt.flight + bolt.life * 60.;
                    let id = bolt.id;
                    let rail = self.styles[bolt.style].rail.is_some() && !self.styles[bolt.style].classic;
                    if pending_within_window(tick, due) {
                        self.defer(group, position, id, due, rail);
                    }
                }
            }
        }
        let mut pending = 0;
        while pending < self.pending.len() {
            let (group, position, id, due, rail) = self.pending[pending];
            if tick >= due {
                self.pending.remove(pending);
                if pending_within_window(tick, due) {
                    if self.trace && group.is_some() {
                        eprintln!("ord: effect id={id} due={due:.3} shown={tick:.3} wall={:.1} at={position:.3?}", wall());
                    }
                    // NetworkCombatViews.impact: an Enhanced sniper round's
                    // impact waits for its drawn tracer to arrive
                    // (Ordnance.deferSniperImpact); the trace plays it.
                    if let Some(definition) = group.and_then(|g| g.checked_sub(ENHANCED_DEATH)) {
                        self.enhanced_death(definition, position);
                    } else if let Some(definition) = group.and_then(|g| g.checked_sub(CHUNK_BURST)) {
                        self.debris.burst(definition, position, id);
                    } else if rail && self.enhanced_sniper && self.rail_impacts.len() < self.rail_impacts.capacity() {
                        self.rail_impacts.push((group, position, id));
                    } else {
                        self.play(group, position, None, id);
                    }
                }
            } else {
                pending += 1;
            }
        }
        self.net_count = self.step_rockets(net_count);
        self.own_ends.retain(|(stamp, _, _)| *stamp + 30. > tick);
    }
    /// The frame's rounds as drawn, once its bodies are posed. `muzzle`
    /// says where the gun of a unit (id, generation) that fires a class of
    /// round (the wire's id) is drawn now, if it holds one: a bolt leaves
    /// that gun and joins its true path over MERGE metres
    /// (CombatPresentation.present, `bolt.visualMuzzle`). `own` is the
    /// player's unit, whose bolts the trace follows. `strike` gives the
    /// distance to the first drawn body other than the player's on a
    /// segment (from, direction, length): the player's own bolt, drawn
    /// ahead of the world, stops at the first soldier it crosses as this
    /// client shows him (PredictedShots.update), until the world's end
    /// record says where its round really stopped.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        dt: f64,
        own: (u32, u32),
        scoped_eye: bool,
        muzzle: &mut dyn FnMut((u32, u32), usize) -> Option<[f64; 3]>,
        strike: &dyn Fn([f64; 3], [f64; 3], f64) -> Option<f64>,
        lights: &mut super::lights::SceneLights,
        bridge: &mut Bridge,
    ) {
        let Some(mission) = &mut self.mission_effects else {
            return self.draw_shared(dt, own, scoped_eye, muzzle, strike, lights, bridge);
        };
        // These observed bolts occupy unused draw slots only while the view is submitted.
        let top = self.top;
        self.top += mission.rounds.display(self.tick, self.enhanced_bolts, &mut self.bolts[top..]);
        let beams = mission.rounds.take_beams(self.tick);
        swbf2::fade::apply(&mission.fades, self.tick, self.clock, &mut self.bolts[..self.top], &mut self.cosmetics);
        if self.trace {
            for bolt in self.bolts[..self.top].iter().filter(|b| b.active && b.owner == own) {
                let fading = mission.fades.iter().find_map(|f| f.base_of(bolt.style));
                if let (Some(class), Some(row)) = (fading, self.ordnance.style_row(bolt.style)) {
                    let glow = &row[s::GLOW_COLOR..s::GLOW_COLOR + 3];
                    eprintln!("ord: fade id={} age={:.3} class={class} style={} glow={glow:.4?}", bolt.id, (self.tick - bolt.flight) / 60., bolt.style);
                }
            }
            for cosmetic in &self.cosmetics {
                let fading = mission.fades.iter().find_map(|f| f.base_of(cosmetic.style));
                if let (Some(class), Some(row)) = (fading, self.ordnance.style_row(cosmetic.style)) {
                    let glow = &row[s::GLOW_COLOR..s::GLOW_COLOR + 3];
                    eprintln!("ord: fade key={} age={:.3} class={class} style={} glow={glow:.4?}", cosmetic.key, self.clock - cosmetic.born, cosmetic.style);
                }
            }
        }
        self.draw_shared_with_beams(dt, own, scoped_eye, muzzle, strike, lights, bridge, &beams);
        if let Some(mission) = &mut self.mission_effects {
            swbf2::fade::restore(&mission.fades, &mut self.bolts[..self.top], &mut self.cosmetics);
            mission.rounds.return_beams(beams);
            mission.rounds.draw_flashes(self.tick, &mut self.particles, bridge);
        }
        self.bolts[top..self.top].fill(Bolt::default());
        self.top = top;
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_shared(
        &mut self,
        dt: f64,
        own: (u32, u32),
        scoped_eye: bool,
        muzzle: &mut dyn FnMut((u32, u32), usize) -> Option<[f64; 3]>,
        strike: &dyn Fn([f64; 3], [f64; 3], f64) -> Option<f64>,
        lights: &mut super::lights::SceneLights,
        bridge: &mut Bridge,
    ) {
        self.draw_shared_with_beams(dt, own, scoped_eye, muzzle, strike, lights, bridge, &[]);
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_shared_with_beams(
        &mut self,
        dt: f64,
        own: (u32, u32),
        scoped_eye: bool,
        muzzle: &mut dyn FnMut((u32, u32), usize) -> Option<[f64; 3]>,
        strike: &dyn Fn([f64; 3], [f64; 3], f64) -> Option<f64>,
        lights: &mut super::lights::SceneLights,
        bridge: &mut Bridge,
        beams: &[swbf2::BeamDraw],
    ) {
        let tick = self.tick;
        let net_count = std::mem::take(&mut self.net_count);
        let mut count = 0;
        for (slot, bolt) in self.bolts[..self.top].iter_mut().enumerate() {
            if !bolt.active || bolt.predicted.is_some() {
                continue;
            }
            if !bolt.seen && tick >= bolt.flight {
                bolt.seen = true;
                bolt.flight = first_drawn_flight(bolt.flight, bolt.life, tick);
            }
            if !bolt.aimed {
                // Resolved at its first draw, against the shooter's body as
                // drawn now; a muzzle far from the launch (a respawn, a
                // seat) is ignored.
                bolt.aimed = true;
                if let Some(muzzle) = muzzle(bolt.owner, bolt.definition) {
                    let offset: [f64; 3] = std::array::from_fn(|i| muzzle[i] - bolt.position[i]);
                    bolt.offset = if offset.iter().map(|o| o * o).sum::<f64>() > 400. { [0.; 3] } else { offset };
                }
            }
            let x = &mut self.ordnance.input[f::STRIDE + count * r::STRIDE..][..r::STRIDE];
            x.fill(0.);
            x[r::KIND] = kind::BOLT as f64;
            x[r::KEY] = bolt.key as f64;
            x[r::STYLE] = bolt.style as f64;
            x[r::SOURCE] = slot as f64;
            // linearBoltFrame: a replicated bolt flies from its flight tick
            // at its speed for its life, on the displayed clock. Without
            // LINEAR the owner reads it as a stepped bolt that has flown
            // nothing, and draws it at the muzzle until its record expires.
            x[r::FLAGS] = ((1 << flag::LINEAR) | (1 << flag::HAS_CLOCK) | (1 << flag::HAS_OFFSET)) as f64;
            x[r::ALPHA] = 1.;
            x[r::CLOCK_TICK] = tick;
            x[r::FADE] = 1.;
            x[r::SPEED] = bolt.speed;
            x[r::LIFE] = bolt.life;
            x[r::MERGE] = bolt.merge.min(bolt.speed * bolt.life).max(1e-3);
            x[r::FLIGHT_TICK] = bolt.flight;
            x[r::POSITION..r::POSITION + 3].copy_from_slice(&bolt.position);
            x[r::DIRECTION..r::DIRECTION + 3].copy_from_slice(&bolt.direction);
            x[r::OFFSET..r::OFFSET + 3].copy_from_slice(&bolt.offset);
            count += 1;
            if self.trace && bolt.owner == own {
                let elapsed = (tick - bolt.flight) / 60.;
                if elapsed >= 0. && elapsed < bolt.life {
                    let flown = bolt.speed * elapsed;
                    let left = (1. - flown / bolt.merge).max(0.);
                    let head: [f64; 3] = std::array::from_fn(|i| bolt.position[i] + bolt.direction[i] * flown + bolt.offset[i] * left);
                    eprintln!("ord: draw id={} shown={tick:.3} wall={:.1} flown={flown:.3} head={head:.3?} offset={:.3?}", bolt.id, wall(), bolt.offset);
                }
            }
        }
        if let Some(mission) = &mut self.mission_effects {
            mission.flush_launches(tick, &self.bolts[..self.top], scoped_eye.then_some(own), &mut self.effects, |owner, def| {
                muzzle(owner, def)
            });
        }
        // PredictedShots.update and draw: the player's own bolts on the
        // frame clock, each until its flight (and fade) is over.
        let now = self.clock;
        self.cosmetics.retain(|cosmetic| now < cosmetic.until);
        for (at, cosmetic) in self.cosmetics.iter_mut().enumerate() {
            if cosmetic.refused {
                continue;
            }
            let reach = cosmetic.speed * (now - cosmetic.born).min(cosmetic.life);
            if reach > cosmetic.flown && !cosmetic.world_ended && !cosmetic.claimed_end() {
                let from: [f64; 3] = std::array::from_fn(|i| cosmetic.origin[i] + cosmetic.direction[i] * cosmetic.flown);
                if let Some(distance) = strike(from, cosmetic.direction, reach - cosmetic.flown) {
                    cosmetic.shorten((cosmetic.flown + distance) / cosmetic.speed);
                    if self.trace {
                        eprintln!("ord: stop key={} flown={:.3} wall={:.1}", cosmetic.key, cosmetic.flown + distance, wall());
                    }
                }
            }
            cosmetic.flown = cosmetic.speed * (now - cosmetic.born).min(cosmetic.life);
            if !cosmetic.aimed {
                cosmetic.aimed = true;
                if let Some(muzzle) = muzzle(own, cosmetic.definition) {
                    let offset: [f64; 3] = std::array::from_fn(|i| muzzle[i] - cosmetic.origin[i]);
                    cosmetic.offset = if offset.iter().map(|o| o * o).sum::<f64>() > 400. { [0.; 3] } else { offset };
                }
            }
            let x = &mut self.ordnance.input[f::STRIDE + count * r::STRIDE..][..r::STRIDE];
            x.fill(0.);
            x[r::KIND] = kind::BOLT as f64;
            x[r::KEY] = cosmetic.key as f64;
            x[r::STYLE] = cosmetic.style as f64;
            x[r::SOURCE] = (BOLTS + at) as f64;
            x[r::FLAGS] = ((1 << flag::LINEAR) | (1 << flag::HAS_CLOCK) | (1 << flag::HAS_OFFSET)) as f64;
            x[r::ALPHA] = 1.;
            x[r::CLOCK_TICK] = now * 60.;
            x[r::FADE] = 1.;
            x[r::SPEED] = cosmetic.speed;
            x[r::LIFE] = cosmetic.life;
            x[r::MERGE] = MERGE.min(cosmetic.speed * cosmetic.life).max(1e-3);
            x[r::FLIGHT_TICK] = cosmetic.born * 60.;
            x[r::POSITION..r::POSITION + 3].copy_from_slice(&cosmetic.origin);
            x[r::DIRECTION..r::DIRECTION + 3].copy_from_slice(&cosmetic.direction);
            x[r::OFFSET..r::OFFSET + 3].copy_from_slice(&cosmetic.offset);
            count += 1;
            if self.trace && now - cosmetic.born < cosmetic.life {
                let flown = cosmetic.speed * (now - cosmetic.born);
                let left = (1. - flown / x[r::MERGE]).max(0.);
                let head: [f64; 3] = std::array::from_fn(|i| cosmetic.origin[i] + cosmetic.direction[i] * flown + cosmetic.offset[i] * left);
                eprintln!("ord: draw key={} wall={:.1} flown={flown:.3} head={head:.3?} offset={:.3?}", cosmetic.key, wall(), cosmetic.offset);
            }
        }
        for beam in beams {
            if count + 1 >= limits::RECORDS {
                break;
            }
            let x = &mut self.ordnance.input[f::STRIDE + count * r::STRIDE..][..r::STRIDE];
            x.fill(0.);
            x[r::KIND] = kind::BEAM as f64;
            x[r::KEY] = beam.key as f64;
            x[r::STYLE] = beam.style as f64;
            x[r::LIFE] = beam.life;
            x[r::POSITION..r::POSITION + 3].copy_from_slice(&beam.position);
            x[r::END..r::END + 3].copy_from_slice(&beam.end);
            x[r::DIRECTION..r::DIRECTION + 3].copy_from_slice(&beam.direction);
            count += 1;
        }
        let x = &mut self.ordnance.input[f::STRIDE + count * r::STRIDE..][..r::STRIDE];
        x.fill(0.);
        x[r::KIND] = kind::NET as f64;
        x[r::CLOCK_TICK] = tick;
        count += 1;
        self.ordnance.input[f::VERSION] = VERSION as f64;
        self.ordnance.input[f::FRAME] = self.frame as f64;
        self.ordnance.input[f::RECORDS] = count as f64;
        self.ordnance.input[f::NET_COMMANDS] = net_count as f64;
        // `boltLook.enhanced = settings.get("boltEffects") !==
        // "classic"`; the owner draws either look from this one flag.
        self.ordnance.input[f::ENHANCED_BOLTS] = self.enhanced_bolts as u8 as f64;
        self.ordnance.input[f::ENHANCED_SNIPER] = self.enhanced_sniper as u8 as f64;
        self.ordnance.present();
        self.clock += dt;
        self.rail_touches.clear();
        for call in self.ordnance.calls().chunks_exact(call::STRIDE).take(self.ordnance.header[h::CALLS] as usize) {
            // lights.add: a bolt, round or beam asks for one of
            // the pool's lights where it is drawn this frame.
            if call[call::KIND] == ck::LIGHT as f64 {
                lights.add(
                    [call[call::A], call[call::A + 1], call[call::A + 2]],
                    [call[call::B], call[call::B + 1], call[call::B + 2]],
                    call[call::S0],
                    call[call::S1],
                );
                continue;
            }
            let slot = call[call::SOURCE] as usize;
            // Ordnance.drawBolt's `sniperTrace().touch(...)`: kept for the
            // trace's turn, which needs the frame's camera.
            if call[call::KIND] == ck::TOUCH as f64 {
                // The round it is of: a replicated bolt's slot, or past them a
                // cosmetic's place.
                let round = match slot.checked_sub(BOLTS) {
                    Some(at) => self.cosmetics.get(at).map(|cosmetic| (cosmetic.key, cosmetic.style)),
                    None => self.bolts.get(slot).map(|bolt| (bolt.key, bolt.style)),
                };
                if let (Some((key, style)), true) = (round, self.rail_touches.len() < self.rail_touches.capacity()) {
                    let mut touch = [0.; 15];
                    touch[0] = key as f64;
                    touch[1] = style as f64;
                    touch[2..5].copy_from_slice(&call[call::A..call::A + 3]);
                    touch[5..8].copy_from_slice(&call[call::B..call::B + 3]);
                    touch[8..11].copy_from_slice(&call[call::C..call::C + 3]);
                    touch[11..14].copy_from_slice(&call[call::E..call::E + 3]);
                    touch[14] = call[call::S0];
                    self.rail_touches.push(touch);
                }
                continue;
            }
            if let Some(net) = self.net.get_mut(slot) {
                if call[call::KIND] == ck::NET_MESH as f64 {
                    let mut matrix = Matrix4::default();
                    matrix.compose(
                        &Vector3::new(call[call::A], call[call::A + 1], call[call::A + 2]),
                        &Quaternion::new(call[call::D], call[call::D + 1], call[call::D + 2], call[call::D + 3]),
                        &Vector3::new(1., 1., 1.),
                    );
                    net.matrix = matrix.elements;
                    net.shown = true;
                    if self.trace {
                        eprintln!("ord: show id={} shown={tick:.3} wall={:.1} at={:.3?}", net.id, wall(), &call[call::A..call::A + 3]);
                    }
                } else if call[call::KIND] == ck::NET_TRAIL as f64 {
                    // drawProjectileView: `trail.move(drawnAt, quaternion, velocity)`.
                    if let Some(trail) = net.trail {
                        self.effects.sync(
                            trail,
                            std::array::from_fn(|i| call[call::A + i]),
                            Some(std::array::from_fn(|i| call[call::D + i])),
                            Some(std::array::from_fn(|i| call[call::E + i])),
                        );
                    }
                } else if call[call::KIND] == ck::NET_REMOVE as f64 {
                    // ProjectilePresentation.remove: `p.trail?.stop()`.
                    net.shown = false;
                    if let Some(trail) = net.trail.take() {
                        self.effects.stop(trail);
                    }
                }
            }
        }
        for (slot, net) in self.net.iter_mut().enumerate() {
            let extra = self.styles.get(net.style).map_or(0., |s| s.fade_out_ticks);
            if net.active && tick > net.expiry + 24. + extra {
                if let Some(trail) = net.trail.take() {
                    self.effects.stop(trail);
                }
                self.net_bound.remove(&(net.id, net.generation));
                self.riders.forget(slot);
                net.active = false;
                net.shown = false;
                self.net_free.push(slot);
            }
        }
        // Debris.update runs before Effects.update: a piece's trail moves
        // and its bounce plays in this frame's batch.
        self.debris.step(dt, &mut self.effects, &mut self.total_effects, &mut self.refused);
        self.map_effects.update(&mut self.effects, dt);
        for at in std::mem::take(&mut self.map_effects.blasts) {
            self.destruction.blast(at);
        }
        self.hull_fx.apply(&mut self.effects);
        // A wrecked hull's chunks, each from its node (else the root).
        for wreck in std::mem::take(&mut self.hull_fx.wrecks) {
            if self.trace {
                eprintln!("hull-wreck: {}", serde_json::json!({
                    "class": wreck.class, "origin": wreck.origin,
                    "body": wreck.matrix("bone_root").elements,
                    "carrier": wreck.matrix("").elements,
                }));
            }
            let starts: Vec<three::Matrix4> = self
                .debris
                .parts(wreck.class)
                .iter()
                .map(|part| wreck.matrix(&part.node))
                .collect();
            self.debris.blow_apart_wreck(wreck.class, &starts, wreck.origin, wreck.velocity);
        }
        if let Some(clock) = self.map_effects.report.as_mut() {
            *clock += dt;
            if *clock >= 10. {
                *clock = 0.;
                let particles = self.effects.owner.header[bfe_presentation::layout::header::PARTICLES];
                let (seen, lowest) = (self.hull_fx.seen, self.hull_fx.lowest);
                let live = self.hull_fx.live_count();
                eprintln!(
                    "fx-count map={} in-view={} hull={} stomps={} hull-frames={seen} lowest={lowest:.2} live={live} particles={particles} effects={}",
                    self.map_effects.started, self.map_effects.visible, self.hull_fx.started, self.hull_fx.stomps, self.total_effects
                );
                let (pieces, hot, smoke, arcs) = self.destruction.counts();
                eprintln!("fx-destruction enhanced={} deaths={} pieces={pieces} hot={hot} smoke={smoke} arcs={arcs} peak-heat={:.2}", self.destruction.enhanced, self.destruction.deaths, std::mem::take(&mut self.destruction.peak_heat));
            }
        }
        self.jets.publish(&mut self.effects);
        // The owners publish planar quad attributes and analytic particle
        // records. The retained renderer batches consume those publications;
        // creating one mesh per round would reintroduce resource admission
        // and allocation into the middle of a displayed battle frame.
        self.particles.begin(bridge);
        let arrays = self.ordnance.quad_arrays();
        for (handle, batch) in self.quads.iter().enumerate() {
            for i in 0..self.ordnance.counts()[handle] as usize {
                let index = handle * limits::QUADS_PER_HANDLE + i;
                let mut quad = [0.; 21];
                let mut at = 0;
                for (array, size) in arrays.iter().zip([3, 4, 4, 3, 3, 4]) {
                    quad[at..at + size].copy_from_slice(&array[index * size..index * size + size]);
                    at += size;
                }
                self.particles.quad(bridge, *batch, &quad);
                self.visible += 1;
                self.total_quads += 1;
            }
        }
        self.particles.effects(bridge, &self.effects.owner, &self.gpu_indices);
        self.particles.drop_shadows(bridge, &self.drop_feet, self.drop_sun);
        self.particles.finish(bridge);
        // BlasterBatch.load: the owner's capsules, plane after plane, then
        // the batch's value, which `project` fills once the lens is known.
        // Order 11 unless a nearer alpha particle must cover the capsule.
        let count = (self.ordnance.header[h::BLASTERS] as usize).min(limits::BLASTERS);
        self.blaster_count = count;
        let mut draws = bridge.r.effects.input[bfe_render::effects::IN_DRAWS] as usize;
        if count > 0 && draws < bfe_render::effects::MAX_DRAWS {
            use bfe_render::effects as render;
            let mut at = self.blasters_at;
            for (plane, size) in self.ordnance.blaster_arrays().into_iter().zip([3, 3, 4, 4]) {
                bridge.r.effects.data[at..at + count * size].copy_from_slice(&plane[..count * size]);
                at += count * size;
            }
            bridge.r.effects.data[at] = 0.002;
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.blasters as f64, count as f64, 0., self.blasters_at as f64, count as f64]);
            row[render::DRAW_KEY + 1] = 11.;
            row[render::DRAW_KEY + 5] = self.blasters as f64;
            draws += 1;
            bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
            self.total_blasters += count as u64;
        }
    }
    pub(crate) fn sniper_batches(&self) -> [u32; 2] {
        [self.streaks, self.flares]
    }

    /// SniperTrace's frame, once the camera is posed: this frame's rounds
    /// and waiting impacts go to the trace as commands (touch, headshot,
    /// defer), it collects them and steps, its callbacks play the impacts
    /// whose tracers arrived, and its capsules and flares are drawn.
    /// `camera` is the camera's world matrix. In first person the bolt
    /// leaves the camera's side.
    pub fn present_sniper(
        &mut self,
        camera: &Matrix4,
        projection: &[f64],
        height: f64,
        lights: &mut super::lights::SceneLights,
        bridge: &mut Bridge,
    ) {
        use bfe_presentation::sniper_layout::{sniper_command as c, sniper_counts as counts, sniper_frame as sf, sniper_kind as k};
        let live = self.sniper.counts[counts::RECORDS] > 0;
        if self.rail_touches.is_empty() && self.rail_impacts.is_empty() && self.rail_heads.is_empty() && !live {
            // "Empty frames still advance native time in end": nothing to
            // draw or to wait for, but the trace's clock keeps up.
            self.sniper.input[sf::TIME] = self.clock;
            self.sniper.input[sf::COMMANDS] = 0.;
            self.sniper.input[sf::HAS_CAMERA] = 0.;
            let rng = &mut self.rail_rng;
            self.sniper.frame(&mut || rng.uniform());
            // A previously unmatched headshot can still time out into a flash.
            self.rail_events(lights);
            return;
        }
        let mut inverse = *camera;
        inverse.invert();
        let x = &mut self.sniper.input;
        x[sf::TIME] = self.clock;
        x[sf::HAS_CAMERA] = 1.;
        x[sf::HAS_MUZZLE] = 0.;
        x[sf::EYE..sf::EYE + 3].copy_from_slice(&camera.elements[12..15]);
        x[sf::CAMERA..sf::CAMERA + 16].copy_from_slice(&camera.elements);
        x[sf::INVERSE..sf::INVERSE + 16].copy_from_slice(&inverse.elements);
        x[sf::BEGIN] = 1.;
        let mut count = 0;
        // The trace takes new sources in rising order of their ids: the
        // bolts' own serial numbers, oldest first.
        self.rail_touches.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for touch in &self.rail_touches {
            let Some((color, reach)) = self.styles.get(touch[1] as usize).and_then(|style| style.rail) else {
                continue;
            };
            let row = &mut x[sf::STRIDE + count * c::STRIDE..][..c::STRIDE];
            row.fill(0.);
            row[c::KIND] = k::TOUCH as f64;
            row[c::SOURCE] = touch[0];
            row[c::START..c::START + 3].copy_from_slice(&touch[2..5]);
            row[c::HEAD..c::HEAD + 3].copy_from_slice(&touch[5..8]);
            row[c::DIRECTION..c::DIRECTION + 3].copy_from_slice(&touch[8..11]);
            row[c::ORIGIN..c::ORIGIN + 3].copy_from_slice(&touch[11..14]);
            row[c::COLOR..c::COLOR + 3].copy_from_slice(&color);
            row[c::REACH] = reach;
            row[c::ENDED] = touch[14];
            count += 1;
        }
        for point in self.rail_heads.drain(..) {
            let row = &mut x[sf::STRIDE + count * c::STRIDE..][..c::STRIDE];
            row.fill(0.);
            row[c::KIND] = k::HEADSHOT as f64;
            row[c::POINT..c::POINT + 3].copy_from_slice(&point);
            count += 1;
        }
        // SniperTrace.defer: the impact's effect waits for the tracer whose
        // line it lies on. With no room to remember it, it plays at once.
        for at in 0..self.rail_impacts.len() {
            let (group, position, id) = self.rail_impacts[at];
            if self.rail_waiting.len() == self.rail_waiting.capacity() {
                self.present_effect(group, position, id);
                continue;
            }
            self.rail_token = if self.rail_token == u32::MAX { 1 } else { self.rail_token + 1 };
            self.rail_waiting.push((self.rail_token, group, position, id));
            let row = &mut self.sniper.input[sf::STRIDE + count * c::STRIDE..][..c::STRIDE];
            row.fill(0.);
            row[c::KIND] = k::DEFER as f64;
            row[c::TOKEN] = self.rail_token as f64;
            row[c::RECORD] = -1.;
            row[c::POINT..c::POINT + 3].copy_from_slice(&position);
            count += 1;
        }
        self.rail_impacts.clear();
        self.sniper.input[sf::COMMANDS] = count as f64;
        {
            let rng = &mut self.rail_rng;
            self.sniper.collect(&mut || rng.uniform());
        }
        self.rail_events(lights);
        self.sniper.input[sf::COMMANDS] = 0.;
        self.sniper.input[sf::BEGIN] = 0.;
        {
            let rng = &mut self.rail_rng;
            self.sniper.frame(&mut || rng.uniform());
        }
        self.rail_events(lights);
        // SniperTrace.end: the two publications are prefixes of the trace's
        // retained rows. Capsules draw with the bolts (render order 11),
        // flares over them (12).
        use bfe_render::effects as render;
        let (streaks, flares) = (
            (self.sniper.counts[counts::STREAKS] as usize).min(sn::STREAKS),
            (self.sniper.counts[counts::FLARES] as usize).min(sn::FLARES),
        );
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        if streaks > 0 && draws < render::MAX_DRAWS {
            let at = self.streaks_at;
            let floats = streaks * streak::STRIDE;
            bridge.r.effects.data[at..at + floats].copy_from_slice(&self.sniper.streaks[..floats]);
            let fov = 2. * (1. / projection[5]).atan().to_degrees();
            bridge.r.effects.data[at + floats] = style::bolt_view(fov, 1., height) as f32;
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.streaks as f64, streaks as f64, 0., at as f64, streaks as f64]);
            row[render::DRAW_KEY + 1] = 11.;
            row[render::DRAW_KEY + 5] = self.streaks as f64;
            draws += 1;
        }
        if flares > 0 && draws < render::MAX_DRAWS {
            let at = self.streaks_at + STREAK_FLOATS;
            let floats = flares * flare::STRIDE;
            bridge.r.effects.data[at..at + floats].copy_from_slice(&self.sniper.flares[..floats]);
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.flares as f64, flares as f64, 0., at as f64, flares as f64]);
            row[render::DRAW_KEY + 1] = 12.;
            row[render::DRAW_KEY + 5] = self.flares as f64;
            draws += 1;
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
        self.total_streaks += (streaks + flares) as u64;
    }
    // Both collect and frame start a fresh event list. Consume each once,
    // in publication order, alongside the impact and release callbacks.
    fn rail_events(&mut self, lights: &mut super::lights::SceneLights) {
        use bfe_presentation::sniper_layout::{sniper_counts as counts, sniper_event as e, sniper_event_kind as ek};
        let count = (self.sniper.counts[counts::EVENTS] as usize).min(sn::EVENTS);
        for at in 0..count {
            let event = &self.sniper.events[at * e::STRIDE..][..e::STRIDE];
            let kind = event[e::KIND];
            if rail_light(event, lights) {
                continue;
            }
            if kind != f64::from(ek::CALLBACK) && kind != f64::from(ek::RELEASE) {
                continue;
            }
            let token = event[e::TOKEN] as u32;
            let Some(held) = self.rail_waiting.iter().position(|waiting| waiting.0 == token) else {
                continue;
            };
            let (_, group, position, id) = self.rail_waiting.remove(held);
            if kind == f64::from(ek::CALLBACK) {
                self.present_effect(group, position, id);
            }
        }
    }
    /// BlasterBatch's onBeforeRender: a thin bolt is never drawn under a
    /// couple of pixels wide, which needs the lens (three's fov from the
    /// projection) and the frame's height.
    pub fn project(&mut self, bridge: &mut Bridge, projection: &[f64], height: f64) {
        if let Some(effects) = &mut self.mission_effects {
            effects.draw_environment(bridge, projection);
        }
        self.project_shared(bridge, projection, height);
    }
    fn project_shared(&self, bridge: &mut Bridge, projection: &[f64], height: f64) {
        if self.blaster_count > 0 {
            let fov = 2. * (1. / projection[5]).atan().to_degrees();
            bridge.r.effects.data[self.blasters_at + self.blaster_count * 14] = style::bolt_view(fov, 1., height) as f32;
        }
    }
    pub fn record_budget(&self) -> usize {
        self.net.iter().filter(|n| n.active && n.shown).filter_map(|n| self.styles[n.style].model.as_ref()).map(|m| m.rows.len()).sum::<usize>()
            + self.space_models.iter().filter_map(|(style, _)| self.styles[*style].model.as_ref()).map(|m| m.rows.len()).sum::<usize>()
            + self.debris.record_budget()
            + self.destruction.record_budget()
    }
    pub fn append(&mut self, bridge: &mut Bridge, mut records: usize, mut bones: usize) -> (usize, usize) {
        for net in &self.net {
            if net.active && net.shown {
                if let Some(model) = self.styles.get(net.style).and_then(|s| s.model.as_ref()) {
                    (records, bones) = model.append(bridge, &net.matrix, records, bones);
                }
            }
        }
        for (style, matrix) in &self.space_models {
            if let Some(model) = self.styles[*style].model.as_ref() {
                (records, bones) = model.append(bridge, matrix, records, bones);
            }
        }
        let (records, bones) = self.debris.append(bridge, records, bones);
        self.destruction.append(bridge, records, bones)
    }
}

#[cfg(test)]
mod record_tests {
    #[test]
    fn only_a_local_2005_rifle_waits_for_the_battles_ray_when_replay_has_no_spread() {
        use super::{needs_spread, Barrel};
        let def = bfe_content::json::parse(r#"{"YawSpread":0.4,"PitchSpread":0.3}"#).unwrap();
        let exact = bfe_content::json::parse(r#"{"YawSpread":0,"PitchSpread":0}"#).unwrap();
        let rifle = Barrel {
            mounted: false, tracer: false, needs_spread: needs_spread(&def, None, true, false, false),
            definition: 1, style: 1, speed: 100., span: 1., fade: 0., elevate: 0.,
        };
        assert!(rifle.can_predict(false, [0., 0.]));
        assert!(!rifle.can_predict(true, [0., 0.]));
        assert!(rifle.can_predict(true, [0., 0.001]));
        let single = bfe_content::json::parse(r#"{"TriggerSingle":1}"#).unwrap();
        assert!(!needs_spread(&def, Some(&single), true, false, false));
        assert!(!needs_spread(&def, Some(&exact), true, false, false));
        assert!(needs_spread(&exact, Some(&def), true, false, false));
        assert!(!needs_spread(&def, None, true, true, false));
        assert!(!needs_spread(&def, None, false, false, false));
        // Pellets the replay could not spread wait for the battle online too, whatever the trigger.
        let pellets = Barrel { tracer: true, needs_spread: needs_spread(&def, Some(&single), true, false, true), ..rifle };
        for local in [false, true] {
            assert!(!pellets.can_predict(local, [0., 0.]));
            assert!(pellets.can_predict(local, [0.01, 0.]));
        }
        let straight = Barrel { needs_spread: needs_spread(&exact, None, true, false, true), ..pellets };
        assert!(straight.can_predict(false, [0., 0.]));
    }

    #[test]
    fn mounted_round_keeps_bound_ordnance_and_infantry_keeps_charge_and_elevation() {
        let def = bfe_content::json::parse(r#"{"ordnance":{"base":"bolt"},"ShotElevate":0.4}"#).unwrap();
        let charge = bfe_content::json::parse(r#"{"ordnance":{"base":"grenade"},"ShotElevate":0.6}"#).unwrap();
        let (mounted, height) = super::predicted_round(&def, Some(&charge), true).unwrap();
        assert!(mounted.same(def.get("ordnance").unwrap()));
        assert_eq!(height, 0.);
        let (infantry, height) = super::predicted_round(&def, Some(&charge), false).unwrap();
        assert!(infantry.same(charge.get("ordnance").unwrap()));
        assert_eq!(height, 0.6);
    }

    #[test]
    fn predict_the_visible_bolt_for_every_pellet_but_never_guess_a_tracer_interval() {
        use super::{bolt_flight, predicted_bolt};
        use bfe_content::json::parse;
        let gun = parse(r#"{
            "ordnance":{"base":"bullet","Velocity":2000},
            "secondaryOrdnance":{"base":"bolt","Velocity":160,"LifeSpan":0.15,"FadeOutTime":0.15},
            "SecondaryOrdnancePeriod":1, "ShotsPerSalvo":8
        }"#).unwrap();
        let (tracer, _) = predicted_bolt(&gun, None, true, false).unwrap();
        assert!(tracer.same(gun.get("secondaryOrdnance").unwrap()));
        assert_eq!(bolt_flight(tracer), (160., 0.15));
        assert!(predicted_bolt(&gun, None, false, false).is_none());
        assert!(predicted_bolt(&gun, None, true, true).is_none());
        for level in [
            r#"{"SecondaryOrdnancePeriod":"5"}"#,
            r#"{"secondaryOrdnance":null}"#,
            r#"{"secondaryOrdnance":{"base":"beam"}}"#,
            r#"{"ordnance":{"base":"missile"}}"#,
        ] {
            assert!(predicted_bolt(&gun, Some(&parse(level).unwrap()), true, false).is_none());
        }
        let level = parse(r#"{"secondaryOrdnance":{"base":"bolt"},"ShotElevate":0.3}"#).unwrap();
        let (tracer, elevate) = predicted_bolt(&gun, Some(&level), true, false).unwrap();
        assert!(tracer.same(level.get("secondaryOrdnance").unwrap()));
        assert_eq!(elevate, 0.3);
        let bullet = parse(r#"{"ordnance":{"base":"bullet"}}"#).unwrap();
        assert!(predicted_bolt(&bullet, None, true, false).is_none());
        assert!(predicted_bolt(&bullet, Some(&level), true, false).is_some());
        let rifle = parse(r#"{"ordnance":{"base":"bolt"}}"#).unwrap();
        let (primary, _) = predicted_bolt(&gun, Some(&rifle), true, false).unwrap();
        assert!(primary.same(rifle.get("ordnance").unwrap()));
    }

    #[test]
    fn predicted_bolts_keep_their_authored_range_on_either_side_of_one_second() {
        use super::bolt_flight;
        for (span, range) in [(0.5, 60.), (2.75, 330.)] {
            let round = bfe_content::json::parse(&format!(r#"{{"base":"bolt","Velocity":120,"LifeSpan":{span}}}"#)).unwrap();
            let (speed, life) = bolt_flight(&round);
            assert_eq!((life, speed * life), (span, range));
        }
    }

    #[test]
    fn confirmed_bolt_stops_at_the_first_known_hit_in_either_delivery_order() {
        use super::{claim_bolt, reconcile_cosmetic_end, reconcile_cosmetic_launch, Bolt, Cosmetic};
        let shot = Cosmetic {
            key: 7, definition: 3, direction: [0., 0., 1.], speed: 120.,
            span: 3., life: 3., born: 10., until: 13., ..Default::default()
        };
        let launch = Bolt { life: 2.5, ..Default::default() };
        let hit = [0., 0., 180.];
        for early in [false, true] {
            let mut shots = [shot];
            assert_eq!(claim_bolt(&mut shots, 3, 0, 0., [0.; 3]), Some(7));
            assert_eq!(claim_bolt(&mut shots, 3, 0, 0., [0.; 3]), None);
            let c = &mut shots[0];
            reconcile_cosmetic_launch(c, &launch, early.then_some(hit));
            if !early {
                assert_eq!((c.life, c.until), (2.5, 12.5));
                reconcile_cosmetic_end(c, hit);
            }
            assert_eq!((c.life, c.until), (1.5, 11.5));
        }
        let mut blocked = Cosmetic { life: 0.25, ..shot };
        reconcile_cosmetic_launch(&mut blocked, &launch, Some(hit));
        assert_eq!((blocked.life, blocked.until), (0.25, 11.));
    }

    #[test]
    fn mounted_bolt_claims_the_closest_matching_definition_and_channel_once() {
        use super::{claim_bolt, Cosmetic};
        let round = |key, tick, definition, channel| Cosmetic { key, tick, definition, channel, ..Default::default() };
        let mut rounds = [
            round(1, 101., 90, 0),
            round(2, 101., 91, 1),
            round(3, 109., 91, 0),
            round(4, 102., 91, 0),
        ];
        assert_eq!(claim_bolt(&mut rounds, 91, 0, 101., [0.; 3]), Some(4));
        assert_eq!(claim_bolt(&mut rounds, 91, 0, 101., [0.; 3]), Some(3));
        assert_eq!(claim_bolt(&mut rounds, 91, 0, 101., [0.; 3]), None);
        assert_eq!(claim_bolt(&mut rounds, 91, 1, 132., [0.; 3]), None);
        assert_eq!(claim_bolt(&mut rounds, 91, 1, 101., [0.; 3]), Some(2));
        assert_eq!(claim_bolt(&mut rounds, 90, 0, 101., [0.; 3]), Some(1));
    }

    #[test]
    fn a_pellet_answers_to_its_own_launch_whatever_order_the_burst_arrives_in() {
        use super::{claim_bolt, ended_ray, Cosmetic};
        let ray = |yaw: f64| [yaw.sin(), 0., yaw.cos()];
        let shot = |key, tick, yaw| Cosmetic { key, tick, definition: 4, direction: ray(yaw), ..Default::default() };
        let mut burst = [shot(1, 100., 0.), shot(2, 100., 0.02), shot(3, 100., -0.03), shot(4, 160., 0.01)];
        assert_eq!(claim_bolt(&mut burst, 4, 0, 100., ray(-0.03)), Some(3));
        assert_eq!(claim_bolt(&mut burst, 4, 0, 100., ray(0.02)), Some(2));
        // The nearest tick still decides between two bursts.
        assert_eq!(claim_bolt(&mut burst, 4, 0, 101., ray(0.01)), Some(1));
        assert_eq!(claim_bolt(&mut burst, 4, 0, 160., ray(-0.03)), Some(4));
        assert_eq!(claim_bolt(&mut burst, 4, 0, 100., ray(0.)), None);
        // An end that overtakes its launch answers by the point it struck.
        let muzzle = [10., 2., 5.];
        let mut burst = [shot(1, 100., 0.), shot(2, 100., 0.02), shot(3, 100., -0.03), shot(4, 160., 0.01)];
        for c in &mut burst { c.origin = if c.tick == 100. { muzzle } else { [0.; 3] }; }
        let struck = ray(-0.03).map(|v| v * 8.);
        let ended = ended_ray(&burst, 4, 100., std::array::from_fn(|i| muzzle[i] + struck[i]));
        assert_eq!(claim_bolt(&mut burst, 4, 0, 100., ended), Some(3));
    }

    #[test]
    fn a_droid_round_is_drawn_once_even_when_its_answer_comes_after_its_flight() {
        use super::{claim_bolt, claim_recon, Cosmetic, FLOWN};
        let shot = |key, recon| Cosmetic { key, recon, tick: 100., definition: 5, ..Default::default() };
        let mut shots = [shot(8, 0), shot(9, 3)];
        // Another gun's round of the same tick never takes the droid's place.
        assert_eq!(claim_bolt(&mut shots, 5, 0, 100., [0.; 3]), Some(8));
        assert_eq!(claim_bolt(&mut shots, 5, 0, 100., [0.; 3]), None);
        assert_eq!(claim_recon(&mut shots, 3, 3), Some(9));
        assert!(shots[1].claimed);
        // Round 2 has flown and gone; round 4 was never drawn here.
        assert_eq!(claim_recon(&mut shots, 2, 3), Some(FLOWN));
        assert_eq!(claim_recon(&mut shots, 4, 3), None);
    }

    // Combat::draw writes every replicated bolt, every predicted one and the
    // closing NET record into the ordnance input in one frame.
    #[test]
    fn every_bolt_and_the_net_record_fit_the_ordnance_input() {
        assert!(super::BOLTS + super::COSMETICS + 1 <= super::limits::RECORDS);
    }
}

#[cfg(test)]
pub(super) fn census_color(def: &bfe_content::Value, key: &str) -> [f64; 3] {
    color(def, key)
}
#[cfg(test)]
pub(super) fn census_authored_look(def: &bfe_content::Value) -> serde_json::Value {
    authored_look(def)
}
#[cfg(test)]
pub(super) fn census_rail_color(def: &bfe_content::Value) -> [f64; 3] {
    rail_color(def)
}

/// The flight tick a round is drawn from once it first shows, at the shown
/// `tick`: by then it has flown one tick of its flight (all of a flight
/// shorter than a tick), so its first frame shows the bolt out of the gun
/// beside its muzzle flash, never a streak of no length that draws nothing.
/// A round already further along keeps its own tick.
fn first_drawn_flight(flight: f64, life: f64, tick: f64) -> f64 {
    let lead = (life * 60. - 1e-3).clamp(0., 1.);
    flight.min(tick - lead)
}

const PENDING_LATE_WINDOW: f64 = 42.;

fn pending_within_window(tick: f64, due: f64) -> bool {
    tick - due <= PENDING_LATE_WINDOW
}

fn rail_light(event: &[f64], lights: &mut super::lights::SceneLights) -> bool {
    use bfe_presentation::sniper_layout::{sniper_event as e, sniper_event_kind as ek};
    let flash = event[e::KIND] == f64::from(ek::FLASH);
    if !flash && event[e::KIND] != f64::from(ek::LIGHT) {
        return false;
    }
    super::lightning::effect_light(
        lights,
        std::array::from_fn(|axis| event[e::POSITION + axis]),
        std::array::from_fn(|axis| event[e::COLOR + axis]),
        event[e::REACH],
        if flash { event[e::TIME] } else { 1. },
        flash,
    );
    true
}

fn lookup_effect_released(effect_names: &[(String, usize)], name: &str) -> Option<usize> {
    effect_names.iter().find(|(n, _)| n == name).map(|(_, g)| *g)
}

fn lookup_effect_swbf2(effect_names: &[(String, usize)], name: &str) -> Option<usize> {
    effect_names.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, g)| *g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_a_shared_beam_cannot_displace_the_last_ordnance_image() {
        let layers = |count| (0..count).map(|image| (image, false)).chain([(1, true), (1, true)]);
        assert!(quad_handles_fit(layers(limits::HANDLES - 1)));
        assert!(!quad_handles_fit(layers(limits::HANDLES)));
        assert!(quad_handles_fit((0..limits::HANDLES).map(|image| (image, false))));
    }

    #[test]
    fn embedded_weapon_overrides_follow_the_selected_2004_owner() {
        let mut changes = bfe_content::mods_changes::ModChanges::default();
        let dir = "/maps/test/vehicles/one";
        for (file, section, owner) in [
            ("maps/test/vehicles/one/vehicles.json", "classes", "rig"),
            ("sides/army/units.json", "units", "pilot"),
        ] {
            changes.files.insert(file.into());
            changes.keys.entry(file.into()).or_default().insert(section.into(), Some([owner.into()].into()));
        }
        let vehicle = r#"["vehicles","classes","rig","seats","0","weapons","0","def","ordnance"]"#;
        assert!(replaced_owner(&changes, vehicle, "test", dir));
        assert!(!replaced_owner(&changes, vehicle, "test", "/maps/test/vehicles/two"));
        assert!(replaced_owner(&changes, r#"["sides","army","units","pilot","weapons","0","ordnance"]"#, "test", dir));
        assert!(!replaced_owner(&changes, r#"["sides","army","units","scout","weapons","0","ordnance"]"#, "test", dir));
    }

    #[test]
    fn turret_overrides_follow_only_the_active_maps_instances() {
        let mut changes = bfe_content::mods_changes::ModChanges::default();
        let file = "maps/city/props.json";
        changes.files.insert(file.into());
        changes.keys.entry(file.into()).or_default().insert("instances".into(), None);
        let turret = r#"["props","instances","0","weapon","ordnance"]"#;
        assert!(replaced_owner(&changes, turret, "city", ""));
        assert!(!replaced_owner(&changes, turret, "snow", ""));
        changes.keys.get_mut(file).unwrap().clear();
        assert!(!replaced_owner(&changes, turret, "city", ""));
    }

    fn charge_player() -> crate::online::effects::Spawner {
        use bfe_presentation::layout::frame as f;
        let mut content: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/fixtures/presentation.json")).unwrap();
        content["groups"] = serde_json::json!([[], [0]]);
        content["definitions"][0]["maxParticles"] = serde_json::json!([-1, -1]);
        let limits = bfe_presentation::Limits { effects: 8, emitters: 8, particles: 64, commands: 16, events: 256 };
        let mut effects = crate::online::effects::Spawner::new(bfe_presentation::Presentation::new(serde_json::from_value(content).unwrap(), limits));
        effects.owner.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
        effects.owner.input[f::PRESENT] = 1.;
        effects.owner.input[f::DT] = 1. / 60.;
        effects
    }

    fn charge_for(generation: u32) -> TimedEffect {
        TimedEffect {
            source: timed_source(&[1], 1, Some((12, 8)), Some((0, generation))),
            group: 1,
            playback: TimedPlayback::Pending { position: [1., 2., 3.], normal: None, seed: 1 },
            stop_at: 3.,
        }
    }

    fn remote(receiver: &mut Receiver, generation: u32, active: bool) {
        let mut row = [0.; wire::STRIDE];
        row[wire::KIND] = f64::from(wk::REMOTE);
        row[wire::GENERATION] = f64::from(generation);
        row[wire::ACTIVE] = f64::from(u8::from(active));
        receiver.set_test_row(0, row);
    }

    #[test]
    fn recon_charge_uses_only_the_remote_target_for_attachment() {
        let droid = bfe_content::json::parse(r#"{"base":"droid","DestructChargeEffect":"INV_Charge"}"#).unwrap();
        let registry = bfe_content::registry::EntityRegistry { deployed: vec![("remote".into(), droid)], ..Default::default() };
        let charges = recon_charge_groups(&registry, &[("inv_charge".into(), 1)]);
        assert_eq!(charges, [1]);
        let (pilot, droid) = (Some((12, 8)), Some((0, 4)));
        assert_eq!(timed_source(&charges, 1, pilot, droid), Some(EffectSource::Remote(0, 4)));
        assert_eq!(timed_source(&charges, 2, pilot, droid), Some(EffectSource::Owner(12, 8)));
        assert_eq!(timed_source(&charges, 1, pilot, None), Some(EffectSource::Owner(12, 8)));
        assert_eq!(timed_source(&charges, 1, None, None), None);
    }

    #[test]
    fn recon_charge_waits_for_a_delayed_snapshot_without_needing_a_repeat() {
        use bfe_presentation::layout::frame as f;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut effects = charge_player();
        let mut charge = charge_for(4);
        assert_eq!(charge.advance(&receiver, 0., &mut effects), TimedUpdate::Keep);
        remote(&mut receiver, 3, false);
        assert_eq!(charge.advance(&receiver, 0.1, &mut effects), TimedUpdate::Keep);
        assert_eq!(effects.owner.input[f::COMMANDS], 0.);
        remote(&mut receiver, 4, true);
        assert_eq!(charge.advance(&receiver, 0.2, &mut effects), TimedUpdate::Started);
        assert_eq!(charge.advance(&receiver, 0.3, &mut effects), TimedUpdate::Keep);
        assert_eq!(effects.owner.input[f::COMMANDS], 1.);
        assert_eq!(charge.advance(&receiver, 3., &mut effects), TimedUpdate::Finished);
    }

    #[test]
    fn recon_charge_never_starts_after_death_replacement_or_expiry() {
        use bfe_presentation::layout::frame as f;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut effects = charge_player();
        for (life, active) in [(4, false), (5, true)] {
            let mut charge = charge_for(4);
            remote(&mut receiver, 3, true);
            assert_eq!(charge.advance(&receiver, 0., &mut effects), TimedUpdate::Keep);
            remote(&mut receiver, life, active);
            assert_eq!(charge.advance(&receiver, 0.2, &mut effects), TimedUpdate::Finished);
            assert_eq!(charge_for(4).advance(&receiver, 0.3, &mut effects), TimedUpdate::Finished);
        }
        assert_eq!(charge_for(6).advance(&receiver, 3., &mut effects), TimedUpdate::Finished);
        assert_eq!(effects.owner.input[f::COMMANDS], 0.);
    }

    #[test]
    fn recon_charge_ends_with_its_remote_generation() {
        use bfe_presentation::layout::{frame as f, header as h};
        for (life, active) in [(4, false), (5, true)] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            let mut effects = charge_player();
            let mut charge = charge_for(4);
            receiver.own.remote = Some((0, 4, 1));
            assert_eq!(charge.advance(&receiver, 0.1, &mut effects), TimedUpdate::Started);
            let TimedPlayback::Playing(handle) = charge.playback else { panic!("pilot saw no charge") };
            effects.frame();
            effects.owner.input[f::COMMANDS] = 0.;
            assert!(effects.owner.header[h::PARTICLES] > 0.);
            remote(&mut receiver, 4, true);
            assert_eq!(charge.advance(&receiver, 0.2, &mut effects), TimedUpdate::Keep);
            // Even if the pilot's correction is stale, a retired slot is conclusive.
            remote(&mut receiver, life, active);
            assert_eq!(charge.advance(&receiver, 0.5, &mut effects), TimedUpdate::Finished);
            effects.frame();
            assert!(!effects.playing(handle));
            assert_eq!(effects.owner.header[h::PARTICLES], 0.);
        }
    }

    #[test]
    fn a_delayed_headshot_flash_can_arrive_without_a_live_tracer() {
        use bfe_presentation::sniper_layout::{sniper_command as c, sniper_counts as counts, sniper_frame as sf, sniper_kind as k};
        let mut trace = bfe_presentation::sniper::Sniper::default();
        trace.input[sf::COMMANDS] = 1.;
        trace.input[sf::STRIDE + c::KIND] = f64::from(k::HEADSHOT);
        trace.input[sf::STRIDE + c::POINT] = 8.;
        trace.collect(&mut || 0.5);
        assert_eq!(trace.counts[counts::EVENTS], 0);
        trace.input[sf::COMMANDS] = 0.;
        trace.input[sf::TIME] = 0.2;
        trace.frame(&mut || 0.5);
        assert_eq!(trace.counts[counts::RECORDS], 0);
        assert_eq!(trace.counts[counts::EVENTS], 1);
        let mut lights = crate::online::lights::SceneLights::new();
        assert!(rail_light(&trace.events, &mut lights));
        lights.frame(0., [0.; 3], 50.);
        assert_eq!(&lights.packed[..7], &[8., 0., 0., 8., 1.6, 1.4, 1.1]);
        trace.frame(&mut || 0.5);
        assert_eq!(trace.counts[counts::EVENTS], 0);
    }

    #[test]
    fn tracer_lights_expire_but_impact_flashes_keep_fading() {
        use bfe_presentation::sniper_layout::{sniper_event as e, sniper_event_kind as ek};
        let mut lights = crate::online::lights::SceneLights::new();
        let mut event = [0.; e::STRIDE];
        event[e::KIND] = f64::from(ek::LIGHT);
        event[e::COLOR..e::COLOR + 3].copy_from_slice(&[1.6, 1.4, 1.1]);
        event[e::REACH] = 4.;
        assert!(rail_light(&event, &mut lights));
        event[e::KIND] = f64::from(ek::CALLBACK);
        assert!(!rail_light(&event, &mut lights));
        event[e::KIND] = f64::NAN;
        assert!(!rail_light(&event, &mut lights));
        event[e::KIND] = f64::from(ek::FLASH);
        event[e::POSITION] = 5.;
        event[e::TIME] = 0.5;
        rail_light(&event, &mut lights);
        lights.frame(0., [0.; 3], 100.);
        assert_eq!(lights.count, 2);
        lights.frame(0.25, [0.; 3], 100.);
        assert_eq!(lights.count, 1);
        assert_eq!(&lights.packed[..7], &[5., 0., 0., 4., 0.8, 0.7, 0.55]);
        lights.frame(0.25, [0.; 3], 100.);
        assert_eq!(lights.count, 0);
    }

    #[test]
    fn a_round_first_shows_one_tick_into_its_flight() {
        // The player's own shot, judged three ticks before the shown tick and
        // started there: drawn as having flown one tick (5 m at 300 m/s).
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(first_drawn_flight(313.151, 0.0709, 313.151), 312.151));
        // A bot's bolt first shown a quarter of a tick after its launch.
        assert!(close(first_drawn_flight(357., 0.1, 357.25), 356.25));
        // A round further along keeps its own flight.
        assert!(close(first_drawn_flight(355., 0.1, 357.5), 355.));
        // A 2000 m/s round that strikes 21 m out (0.0106 s, under a tick):
        // drawn once at its end, still inside its flight.
        let flight = first_drawn_flight(334.933, 0.0106, 334.933);
        let elapsed = (334.933 - flight) / 60.;
        assert!(elapsed > 0.0105 && elapsed < 0.0106, "{elapsed}");
    }

    // Every launcher's rocket of both games leaves the launcher on the player's screen at the tick
    // his replay fires it, flying as its own world flies it; a rifle's bolt or a 2005 bullet does not
    // take this path (bolts have their own).
    #[test]
    fn every_launchers_own_rocket_is_drawn_ahead_in_both_games() {
        let parse = |text: &str| bfe_content::json::parse(text).unwrap();
        let flight = |text: &str, swbf2: bool| launcher_flight(&parse(text), swbf2).map(|l| (l.start, l.accel, l.top, l.fall, l.span));
        // The 2004 torpedo launchers' missile, the mortar's shell and the jet trooper's rocket.
        assert_eq!(flight(r#"{"base":"missile","Velocity":55,"LifeSpan":8}"#, false), Some((55., 0., 55., 0., 8.)));
        assert_eq!(flight(r#"{"base":"shell","Velocity":40,"Gravity":1.75,"LifeSpan":3}"#, false), Some((40., 0., 40., 9.8 * 1.75, 3.)));
        assert_eq!(flight(r#"{"base":"bullet","Velocity":40,"LifeSpan":8,"GeometryName":"com_weap_missile"}"#, false), Some((40., 0., 40., 0., 8.)));
        // The 2004 world reads no MinSpeed or Acceleration: such keys change nothing there.
        assert_eq!(flight(r#"{"base":"missile","Velocity":55,"MinSpeed":20,"Acceleration":80,"LifeSpan":8}"#, false), Some((55., 0., 55., 0., 8.)));
        // The 2005 rocket launcher's missile: MinSpeed, then Acceleration up to Velocity.
        assert_eq!(flight(r#"{"base":"missile","Velocity":100,"MinSpeed":20,"Acceleration":80,"LifeSpan":5}"#, true), Some((20., 80., 100., 0., 5.)));
        // Not drawn ahead here: bolts, a bullet without a model, any 2005 bullet.
        assert_eq!(flight(r#"{"base":"bolt","Velocity":150}"#, false), None);
        assert_eq!(flight(r#"{"base":"bullet","Velocity":40}"#, false), None);
        assert_eq!(flight(r#"{"base":"bullet","Velocity":400,"GeometryName":"x"}"#, true), None);
        // Thrown grenades and sticky grenades are drawn ahead in both games with gravity and default flight horizon.
        assert_eq!(flight(r#"{"base":"grenade","Velocity":18}"#, false), Some((18., 0., 18., 9.8, 20.)));
        assert_eq!(flight(r#"{"base":"grenade","Velocity":20,"Gravity":1.5}"#, true), Some((20., 0., 20., 9.8 * 1.5, 20.)));
        assert_eq!(flight(r#"{"base":"sticky","Velocity":14,"LifeSpan":5}"#, true), Some((14., 0., 14., 9.8, 5.)));
    }

    fn grenade_above_floor() -> (GrenadeWorld, Rocket) {
        use bfe_content::install::CollisionKernel;
        let mut collision = Box::new(bfe_sim::collision::CollisionOwner::new());
        let vertices = [-20., 0., -20., 0., 0., 20., 20., 0., -20.];
        let indices = [0, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        let world = collision.world(tree, -1, -1);
        let floor = GrenadeWorld { collision: std::rc::Rc::new(std::cell::RefCell::new(collision)), world };
        let launcher = Launcher {
            definition: 1,
            style: 2,
            start: 18.,
            accel: 0.,
            top: 18.,
            fall: 9.8,
            span: 20.,
            elevate: 0.2,
            grenade: true,
        };
        let grenade = Rocket {
            key: (1, u32::MAX),
            slot: 0,
            launcher,
            origin: [0., 1.5, 0.],
            direction: [0., 0., 1.],
            quaternion: [0., 0., 0., 1.],
            born: 10.0,
            last: 600.,
            world: None,
            offset: [0.; 3],
            goal: [0.; 3],
            eased: 10.0,
            reach: f64::INFINITY,
            anchored: false,
            anchor_time: 10.0,
            anchor_pos: [0., 1.5, 0.],
            anchor_vel: [0.; 3],
            last_pos: [0., 1.5, 0.],
            prev_server: None,
            carried: false,
        };
        (floor, grenade)
    }

    #[test]
    fn carried_predicted_grenade_moves_without_gravity_sag_and_falls_on_detach() {
        let (floor, mut grenade) = grenade_above_floor();
        let q = grenade.quaternion;
        // Two horizontal samples from a 15 m/s vehicle (constant vy = 0, no -g*dt drop).
        grenade.reconcile_grenade(10.10, 0.10, [0., 1.2, 0.], [15., 0., 0.], q, &floor);
        grenade.reconcile_grenade(10.15, 0.15, [0.75, 1.2, 0.], [15., 0., 0.], q, &floor);
        assert!(grenade.carried, "constant horizontal velocity must mark grenade as carried");
        grenade.offset = [0.; 3];
        let (later_pos, later_vel, _, _) = grenade.sample_at(10.20, &floor);
        assert!((later_pos[1] - 1.2).abs() < 1e-9, "no fake downward gravity sag: y={}", later_pos[1]);
        assert!((later_pos[0] - 1.5).abs() < 1e-9);
        assert_eq!(later_vel[1], 0.);

        // Next sample accelerates downward at -g (vehicle destroyed, grenade detached).
        grenade.reconcile_grenade(10.20, 0.20, [1.5, 1.18, 0.], [15., -0.49, 0.], q, &floor);
        assert!(!grenade.carried, "ballistic fall must clear carried flag");
        grenade.offset = [0.; 3];
        let (fall_pos, fall_vel, _, _) = grenade.sample_at(10.25, &floor);
        assert!(fall_pos[1] < 1.18 && fall_vel[1] < -0.49);
    }

    #[test]
    fn predicted_grenade_stops_at_the_floor_until_the_server_reports_the_bounce() {
        let (floor, mut grenade) = grenade_above_floor();
        grenade.direction = [0., -1., 0.];
        // The throw can reach the floor even before the first packet.
        let (touch, speed, _, _) = grenade.sample_at(10.12, &floor);
        assert!((touch[1] - 0.1).abs() < 1e-8);
        assert_eq!(speed, [0.; 3]);
        grenade.last_pos = touch;

        // A 150 ms projection of this delayed sample would land over a metre below the floor.
        let q = grenade.quaternion;
        grenade.reconcile_grenade(10.25, 0.10, [0., 0.5, 0.], [0., -10., 0.], q, &floor);
        assert!((grenade.anchor_pos[1] - 0.1).abs() < 1e-8);
        assert_eq!(grenade.anchor_vel, [0.; 3]);
        let (waiting, _, _, _) = grenade.sample_at(10.35, &floor);
        assert!((waiting[1] - touch[1]).abs() < 1e-8);

        grenade.reconcile_grenade(10.35, 0.35, [0., 0.1, 0.], [0., 4., 0.], q, &floor);
        let (up, velocity, _, _) = grenade.sample_at(10.40, &floor);
        assert!(up[1] > touch[1] && velocity[1] > 0.);
    }

    #[test]
    fn predicted_grenade_cannot_coast_through_the_floor_between_updates() {
        let (floor, mut grenade) = grenade_above_floor();
        grenade.direction = [0., -1., 0.];
        let q = grenade.quaternion;
        grenade.reconcile_grenade(10.05, 0.05, [0., 0.6, 0.], [0., -10., 0.], q, &floor);
        grenade.last_pos = grenade.sample_at(10.05, &floor).0;
        assert!(grenade.last_pos[1] > 0.5);
        let (touch, velocity, _, _) = grenade.sample_at(10.15, &floor);
        assert!((touch[1] - 0.1).abs() < 1e-8);
        assert_eq!(velocity, [0.; 3]);

        // A resting Battlefront II sticky still settles at the server's 1 cm offset.
        grenade.last_pos = touch;
        grenade.reconcile_grenade(10.16, 0.16, [0., 0.01, 0.], [0.; 3], q, &floor);
        grenade.offset = [0.; 3];
        assert_eq!(grenade.sample_at(10.5, &floor).0, [0., 0.01, 0.]);
    }

    #[test]
    fn predicted_grenade_reconciles_without_pop_and_anchors_when_resting() {
        let (floor, mut grenade) = grenade_above_floor();
        // Before server sample arrives (0.12 s into throw): flies ballistic arc and tumbles.
        let (before_pos, before_vel, before_q, _) = grenade.sample_at(10.12, &floor);
        assert!((before_pos[2] - 18. * 0.12).abs() < 1e-9);
        assert!((before_pos[1] - (1.5 - 0.5 * 9.8 * 0.12 * 0.12)).abs() < 1e-9);
        assert!((before_vel[1] + 9.8 * 0.12).abs() < 1e-9);
        assert!(before_q[3] < 1., "predicted grenade tumbles while airborne");

        // Authoritative sample arrives: grenade bounced off a wall and is now resting at [0.1, 0.2, 1.8].
        grenade.reconcile_grenade(10.12, 0.1, [0.1, 0.2, 1.8], [0., 0., 0.], [0., 0.5, 0., 0.8660254], &floor);
        assert!(grenade.anchored);
        // Zero pop on the reconciliation frame: drawn position matches pre-reconcile position.
        let (reconciled_pos, reconciled_vel, reconciled_q, _) = grenade.sample_at(10.12, &floor);
        for axis in 0..3 {
            assert!((reconciled_pos[axis] - before_pos[axis]).abs() < 1e-9);
        }
        assert_eq!(reconciled_vel, [0.; 3]);
        assert_eq!(reconciled_q, [0., 0.5, 0., 0.8660254]);

        // After offset decays, resting grenade stays anchored at [0.1, 0.2, 1.8] and never sinks through the floor.
        grenade.offset = [0.; 3];
        let (later_pos, later_vel, _, _) = grenade.sample_at(12.5, &floor);
        assert_eq!(later_pos, [0.1, 0.2, 1.8]);
        assert_eq!(later_vel, [0.; 3]);
    }

    #[test]
    fn effect_lookup_stays_exact_in_2004_and_case_insensitive_in_2005() {
        let names = vec![("spark_burst".to_string(), 7usize)];
        assert_eq!(lookup_effect_released(&names, "spark_burst"), Some(7));
        assert_eq!(lookup_effect_released(&names, "SPARK_BURST"), None);
        assert_eq!(lookup_effect_swbf2(&names, "SPARK_BURST"), Some(7));
    }

    #[test]
    fn a_list_and_a_line_of_numbers_give_one_look() {
        let parse = |text: &str| bfe_content::json::parse(text).unwrap();
        let list = parse(r#"{"base":"bolt","LaserGlowColor":[40,200,120,102],"LightColor":[10,20,30],"LaserLength":9,"LaserWidth":0.3,"GlowLength":4}"#);
        let line = parse(r#"{"base":"bolt","LaserGlowColor":"40 200 120 102","LightColor":"10 20 30","LaserLength":9,"LaserWidth":0.3,"GlowLength":4}"#);
        let row = |def| style::row(&serde_json::from_value(authored_look(def)).unwrap(), true);
        assert_eq!(row(&list), row(&line));
        // The default look is white and short: both keep the authored one.
        assert!(row(&line) != style::row(&style::Content::default(), true));
        assert_eq!(color(&list, "LaserGlowColor"), color(&line, "LaserGlowColor"));
        assert_eq!(color(&line, "LightColor"), [10. / 255., 20. / 255., 30. / 255.]);
        assert_eq!((rail_color(&list), rail_color(&line)), ([40., 200., 120.], [40., 200., 120.]));
    }

    #[test]
    fn an_absent_or_unreadable_colour_keeps_the_defaults() {
        let def = bfe_content::json::parse(r#"{"LightColor":"red","LaserGlowColor":7}"#).unwrap();
        assert_eq!((channels(&def, "LightColor"), channels(&def, "LaserGlowColor"), channels(&def, "Effect")), (None, None, None));
        assert_eq!(color(&def, "LightColor"), [1.; 3]);
        assert_eq!(rail_color(&def), [120., 160., 255.]);
    }

    #[test]
    fn only_the_secondary_bolt_is_a_tracer_in_the_combat_registry() {
        let weapon = bfe_content::json::parse(r#"{"levels":[{
            "ordnance":{"base":"bolt","Velocity":190,"LifeSpan":1,"FadeOutTime":0.4},
            "secondaryOrdnance":{"base":"bolt","Velocity":160,"LifeSpan":0.15,"FadeOutTime":0.15}
        }]}"#).unwrap();
        let entries = bfe_content::registry::combat_registry(&weapon).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(!secondary_bolt(true, "bolt", &entries[0].0));
        assert!(secondary_bolt(true, "bolt", &entries[1].0));
        assert!(!secondary_bolt(false, "bolt", &entries[1].0));
        assert!(!secondary_bolt(true, "beam", &entries[1].0));
    }

    #[test]
    fn a_2005_bolt_without_a_light_colour_lights_nothing() {
        // The vehicles' laser: a radius, no colour. The droids' rifle: both. A 2005 beam and
        // every 2004 round keep the rule they had (white when the class names no colour).
        let vehicle = bfe_content::json::parse(r#"{"LightRadius":5,"LaserGlowColor":"249 42 42 100"}"#).unwrap();
        let rifle = bfe_content::json::parse(r#"{"LightRadius":4,"LightColor":"253 43 43 150"}"#).unwrap();
        let unreadable = bfe_content::json::parse(r#"{"LightRadius":4,"LightColor":"253 43"}"#).unwrap();
        assert!(!carries_light(&vehicle, "bolt", true));
        assert!(!carries_light(&vehicle, "bullet", true));
        assert!(!carries_light(&unreadable, "bolt", true));
        assert!(carries_light(&rifle, "bolt", true));
        assert!(carries_light(&vehicle, "beam", true));
        assert!(carries_light(&vehicle, "bolt", false));
    }

    #[test]
    fn missing_effect_lookup_logs_once_per_name_and_skips_headshot() {
        let mut tracker = MissingEffects::default();
        assert_eq!(tracker.note("effect event", ""), None);
        assert_eq!(tracker.note("effect event", "headshot"), None);
        assert_eq!(tracker.note("effect event", "HEADSHOT"), None);
        let first = tracker.note("effect event", "fx_missing_spark").unwrap();
        assert!(first.contains("fx_missing_spark"), "{first}");
        assert!(first.contains("effect event"), "{first}");
        assert_eq!(tracker.note("effect event", "FX_MISSING_SPARK"), None);
        let second = tracker.note("mine trail", "fx_absent_blink").unwrap();
        assert!(second.contains("fx_absent_blink"), "{second}");
        assert!(second.contains("mine trail"), "{second}");
    }

    #[test]
    fn resent_explosion_arriving_after_resend_delay_is_still_played() {
        // Server RESEND is 30 ticks and explosion journal lifetime is 42 ticks:
        // a resent explosion arriving 30..42 ticks after its due tick must still play.
        assert!(pending_within_window(1030., 1000.), "resent explosion at +30 ticks must not be dropped");
        assert!(pending_within_window(1042., 1000.), "explosion at +42 tick expiry edge must still play");
        assert!(!pending_within_window(1043., 1000.), "stale explosion past expiry window must drop");
    }

    #[test]
    fn predicted_sniper_cosmetic_reconciles_origin_direction_and_both_shorter_and_longer_hits() {
        // 2004 sniper bolt: 2000 m/s, 0.15 s life (300 m), 1.0 s FadeOutTime.
        let mut c = Cosmetic {
            key: 1,
            origin: [0., 1.6, 0.],
            direction: [0., 0., 1.],
            offset: [0.3, -0.1, 0.9],
            speed: 2000.,
            span: 0.15,
            life: 0.15,
            born: 10.0,
            until: 11.15,
            aimed: true,
            fade: 1.0,
            ..Default::default()
        };
        // Authoritative launch shifts origin (moving shooter) and direction (kick/convergence):
        // muzzle world position stays continuous while the ray matches the server hitscan.
        let launch = Bolt { position: [0.4, 1.6, 0.1], direction: [0.05_f64.sin(), 0., 0.05_f64.cos()], ..Default::default() };
        reconcile_cosmetic_launch(&mut c, &launch, None);
        assert!((c.origin[0] - 0.4).abs() < 1e-9);
        assert!((c.origin[0] + c.offset[0] - 0.3).abs() < 1e-9, "visual muzzle must stay continuous");

        // Case 1: Predicted bolt flew past a moving enemy at 40 m; schema 2 arrives 60 ms late
        // (when now - born = 0.060 s = 120 m). Sniper streak must still pull back to 40 m!
        let hit_40: [f64; 3] = std::array::from_fn(|i| c.origin[i] + c.direction[i] * 40.0);
        reconcile_cosmetic_end(&mut c, hit_40);
        assert!(c.world_ended);
        assert!((c.life * c.speed - 40.0).abs() < 1e-6, "sniper bolt must pull back to 40 m hit, got {}", c.life * c.speed);

        // Case 2: Predicted bolt stopped early on a wall edge at 18 m (already past life at now=10.060);
        // server ray cleared the edge and hit an enemy at 180 m. Sniper streak must extend to 180 m!
        c.life = 18.0 / 2000.0;
        let hit_180: [f64; 3] = std::array::from_fn(|i| c.origin[i] + c.direction[i] * 180.0);
        reconcile_cosmetic_end(&mut c, hit_180);
        assert!((c.life * c.speed - 180.0).abs() < 1e-6, "sniper bolt must extend to 180 m hit, got {}", c.life * c.speed);
    }

    #[test]
    fn schema_1_and_2_reconcile_sniper_streaks_only_and_leave_ordinary_bolts_untouched() {
        use bfe_sim::wire::cosmetics::{decode_bolt_into, Compact};

        let make_schema_1 = |def: u32, pos: [f64; 3], dir: [f64; 3], speed: f64, life: f64, tick: u32| -> Vec<u8> {
            let mut b = Vec::with_capacity(130);
            b.extend_from_slice(&(tick + 60).to_le_bytes()); // expiry_tick
            b.extend_from_slice(&def.to_le_bytes());         // definition
            b.extend_from_slice(&1u32.to_le_bytes());        // owner
            b.extend_from_slice(&1u32.to_le_bytes());        // owner_generation
            b.extend_from_slice(&0u32.to_le_bytes());        // fire
            b.extend_from_slice(&(tick as f64).to_le_bytes()); // launch_tick
            for v in pos { b.extend_from_slice(&v.to_le_bytes()); }
            for v in dir { b.extend_from_slice(&v.to_le_bytes()); }
            b.push(0); // surface
            for v in [0.0f64; 3] { b.extend_from_slice(&v.to_le_bytes()); } // offset
            b.extend_from_slice(&speed.to_le_bytes());
            b.extend_from_slice(&life.to_le_bytes());
            b.extend_from_slice(&20.0f64.to_le_bytes()); // merge
            b.extend_from_slice(&tick.to_le_bytes());    // execution_tick
            b.push(0); // channel
            assert_eq!(b.len(), 130);
            b
        };
        let make_schema_2 = |def: u32, pos: [f64; 3], tick: u32| -> Vec<u8> {
            let mut b = Vec::with_capacity(82);
            b.extend_from_slice(&(tick + 60).to_le_bytes()); // expiry_tick
            b.extend_from_slice(&def.to_le_bytes());         // definition
            b.extend_from_slice(&1u32.to_le_bytes());        // owner
            b.extend_from_slice(&1u32.to_le_bytes());        // owner_generation
            b.extend_from_slice(&0u32.to_le_bytes());        // fire
            b.extend_from_slice(&100.0f64.to_le_bytes());    // launch_tick
            for v in pos { b.extend_from_slice(&v.to_le_bytes()); }
            for v in [0.0f64, 0.0, 1.0] { b.extend_from_slice(&v.to_le_bytes()); }
            b.push(1); // surface
            b.extend_from_slice(&100u32.to_le_bytes());      // execution_tick
            b.push(0); // channel
            assert_eq!(b.len(), 82);
            b
        };

        let mut cosmetics = vec![
            // Ordinary blaster rifle bolt: 100 m/s, 1.0 s life, fade == 0.
            Cosmetic {
                key: 10,
                channel: 0,
                definition: 5,
                tick: 100.,
                origin: [0., 1.6, 0.],
                direction: [0., 0., 1.],
                offset: [0.3, -0.1, 0.8],
                speed: 100.,
                span: 1.0,
                life: 0.10, // already ended at 10 m
                born: 10.0,
                until: 11.0,
                aimed: true,
                fade: 0.0,
                ..Default::default()
            },
            // Sniper streak: 2000 m/s, 0.15 s life, fade == 1.0.
            Cosmetic {
                key: 11,
                channel: 0,
                definition: 6,
                tick: 100.,
                origin: [0., 1.6, 0.],
                direction: [0., 0., 1.],
                offset: [0.3, -0.1, 0.8],
                speed: 2000.,
                span: 0.15,
                life: 0.009, // locally stopped early on a wall edge at 18 m
                born: 10.0,
                until: 11.009,
                aimed: true,
                fade: 1.0,
                ..Default::default()
            },
        ];

        let dir_shifted = [0.08_f64.sin(), 0., 0.08_f64.cos()];
        let pos_shifted = [0.5, 1.6, 0.2];
        let mut decoded = Compact::default();
        let launch = |data: &Compact| Bolt {
            position: data.view.position.unwrap(),
            direction: data.view.direction.unwrap(),
            life: data.view.life,
            ..Default::default()
        };

        // Ordinary bolt: schema 1 must NOT shift its predicted origin/direction,
        // and schema 2 after local end must NOT extend/resurrect it or set world_ended.
        let launch_ord = make_schema_1(5, pos_shifted, dir_shifted, 100., 1.0, 100);
        decode_bolt_into(1., 100., &launch_ord, &mut decoded).unwrap();
        let key_ord = claim_bolt(&mut cosmetics, decoded.definition as usize, decoded.channel as u32, decoded.execution_tick, [0.; 3]).unwrap();
        let ord = cosmetics.iter_mut().find(|c| c.key == key_ord).unwrap();
        reconcile_cosmetic_launch(ord, &launch(&decoded), None);
        assert_eq!(ord.origin, [0., 1.6, 0.], "ordinary bolt must keep its predicted launch origin");
        assert_eq!(ord.direction, [0., 0., 1.], "ordinary bolt must keep its predicted direction");

        let end_ord = make_schema_2(5, [0., 1.6, 50.], 105);
        decode_bolt_into(2., 105., &end_ord, &mut decoded).unwrap();
        reconcile_cosmetic_end(ord, decoded.view.position.unwrap());
        assert!(!ord.world_ended, "ordinary bolt must not set world_ended");
        assert!((ord.life - 0.10).abs() < 1e-9, "already-ended ordinary bolt must be cut-only, never resurrected to 50 m (got {} s)", ord.life);

        // Sniper streak: schema 1 reconciles launch ray (keeping muzzle continuous),
        // and schema 2 extends the ended streak to the true 180 m hit point.
        let launch_snp = make_schema_1(6, pos_shifted, dir_shifted, 2000., 0.15, 100);
        decode_bolt_into(1., 100., &launch_snp, &mut decoded).unwrap();
        let key_snp = claim_bolt(&mut cosmetics, decoded.definition as usize, decoded.channel as u32, decoded.execution_tick, [0.; 3]).unwrap();
        let snp = cosmetics.iter_mut().find(|c| c.key == key_snp).unwrap();
        reconcile_cosmetic_launch(snp, &launch(&decoded), None);
        assert!((snp.origin[0] - pos_shifted[0]).abs() < 1e-6, "sniper streak must take authoritative launch origin");
        assert!((snp.direction[0] - dir_shifted[0]).abs() < 1e-6, "sniper streak must take authoritative launch direction");

        let hit_180: [f64; 3] = std::array::from_fn(|i| snp.origin[i] + snp.direction[i] * 180.0);
        let end_snp = make_schema_2(6, hit_180, 105);
        decode_bolt_into(2., 105., &end_snp, &mut decoded).unwrap();
        reconcile_cosmetic_end(snp, decoded.view.position.unwrap());
        assert!(snp.world_ended);
        assert!((snp.life * snp.speed - 180.0).abs() < 1e-4, "sniper streak must extend to authoritative 180 m hit");
    }
}
