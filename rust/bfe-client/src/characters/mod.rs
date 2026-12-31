//! Live Battlefront II characters, sampled from the battle's published unit records.
mod addon;
pub(crate) mod assets;
mod avatar;
mod body;
pub(crate) mod cloth;
mod drape;
mod environment;
pub(crate) mod highlight;
pub(crate) mod near;
mod network;
#[cfg(test)]
mod probe;
#[cfg(test)]
mod reach_census;
#[cfg(test)]
pub(crate) mod trail_probe;
#[cfg(test)]
mod heronet;
mod preview;
mod rider;
mod saber;
use crate::{online::receiver::Receiver, render_bridge::Bridge};
use assets::Part;
use bfe_content_native::{
    animation2::{
        BODY_HEIGHT, BODY_RADIUS,
        player::{Arena, Player},
        state::{Action, State},
        Class,
    },
    loader::Blend,
};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_render::instances as draw;
use bfe_sim::wire::thrown::{Replay, Sample as ThrownSaberPose, Throw};
use three::{Matrix4, Quaternion, Vector3};

/// Where in time a slot is shown: the player's own 2005 soldier while he is
/// ahead at the prediction's clock, every other soldier at `base`, the clock
/// the replicated world is shown at.
/// Enhanced: how long a soldier taken off the field alive fades out, and his next body fades in (ticks).
const FADE_TICKS: f64 = 30.;

fn clock_of(ahead: Option<network::Ahead>, base: f64, id: Option<(u32, u32)>) -> f64 {
    ahead.filter(|ahead| id == Some(ahead.id)).map_or(base, |ahead| ahead.shown(base))
}

/// Whether a melee weapon's global blade switch is on for `state` (standing,
/// sprinting, jumping, hovering, active combo move, or thrown in flight).
/// Crouching, rolling, tumbling, seating, or dying retracts the blade.
fn saber_global_on(state: &State, combo_active: bool, flying: bool) -> bool {
    if flying {
        return true;
    }
    if state.action == Action::Death
        || state.seat.is_some()
        || state.tumble.is_some()
        || state.air == bfe_content_native::animation2::state::Air::Thrown
    {
        return false;
    }
    if combo_active {
        return true;
    }
    !state.crouch && state.roll.is_none()
}

const THROWN_HISTORY: usize = 16;
/// Lives remembered as come apart (a few battles' worth of droids).
const BLOWN: usize = 256;

#[derive(Clone, Copy, Default)]
struct ThrownSample {
    tick: u32,
    active: bool,
    launched_tick: u32,
    position: [f64; 3],
    prev_position: [f64; 3],
    /// Where the blade is heading while it returns: the release point at this tick.
    target: [f64; 3],
    returning: bool,
    spin_angle: f64,
    prev_spin_angle: f64,
}

struct ThrownTracker {
    samples: [ThrownSample; THROWN_HISTORY],
    newest: usize,
    count: usize,
    launched_tick: Option<u32>,
    base_rot: Matrix4,
    spin_axis: Vector3,
}

impl Default for ThrownTracker {
    fn default() -> Self {
        Self {
            samples: [ThrownSample::default(); THROWN_HISTORY],
            newest: 0,
            count: 0,
            launched_tick: None,
            base_rot: Matrix4::default(),
            spin_axis: Vector3::new(0., 1., 0.),
        }
    }
}

impl ThrownTracker {
    fn reset(&mut self) {
        self.count = 0;
        self.launched_tick = None;
    }

    fn publish(
        &mut self,
        tick: u32,
        thrown: Option<&ThrownSaberPose>,
        hand: Option<&Matrix4>,
        first_edge_socket: Option<&Matrix4>,
    ) {
        if self.count != 0 && self.samples[self.newest].tick >= tick {
            return;
        }
        let sample = if let Some(t) = thrown {
            if self.launched_tick != Some(t.launched_tick) {
                let mut base_rot = hand.copied().unwrap_or_default();
                base_rot.elements[12] = 0.;
                base_rot.elements[13] = 0.;
                base_rot.elements[14] = 0.;
                let mut blade_m = base_rot;
                if let Some(socket) = first_edge_socket {
                    blade_m.multiply(socket);
                }
                let mut blade_dir = Vector3::new(
                    blade_m.elements[8],
                    blade_m.elements[9],
                    blade_m.elements[10],
                );
                if blade_dir.length_sq() > 1e-12 {
                    blade_dir.normalize();
                } else {
                    blade_dir = Vector3::new(0., 1., 0.);
                }
                let mut fwd = Vector3::new(t.direction[0], t.direction[1], t.direction[2]);
                if fwd.length_sq() > 1e-12 {
                    fwd.normalize();
                } else {
                    fwd = Vector3::new(0., 0., 1.);
                }
                let mut axis = Vector3::default();
                axis.cross_vectors(&blade_dir, &fwd);
                if axis.length_sq() > 1e-12 {
                    axis.normalize();
                } else {
                    let ref_up = if fwd.y.abs() < 0.98 {
                        Vector3::new(0., 1., 0.)
                    } else {
                        Vector3::new(1., 0., 0.)
                    };
                    axis.cross_vectors(&ref_up, &fwd);
                    axis.normalize();
                }
                self.base_rot = base_rot;
                self.spin_axis = axis;
                self.launched_tick = Some(t.launched_tick);
            }
            ThrownSample {
                tick,
                active: true,
                launched_tick: t.launched_tick,
                position: t.position,
                prev_position: t.prev_position,
                target: t.target,
                returning: t.returning,
                spin_angle: t.spin_angle,
                prev_spin_angle: t.prev_spin_angle,
            }
        } else {
            ThrownSample { tick, ..ThrownSample::default() }
        };
        self.newest = (self.newest + 1) % THROWN_HISTORY;
        self.count = (self.count + 1).min(THROWN_HISTORY);
        self.samples[self.newest] = sample;
    }

    fn compose(&self, pos: [f64; 3], angle: f64) -> Matrix4 {
        let mut q = Quaternion::default();
        q.set_from_axis_angle(&self.spin_axis, angle);
        let mut m = Matrix4::default();
        m.make_rotation_from_quaternion(&q);
        m.multiply(&self.base_rot);
        m.set_position(pos[0], pos[1], pos[2]);
        m
    }

    fn matrix_at(&self, shown: f64) -> Option<Matrix4> {
        if self.count == 0 {
            return None;
        }
        let newest = self.samples[self.newest];
        if newest.active && shown > f64::from(newest.tick) + 2.0 {
            return None;
        }
        let mut later = self.newest;
        let mut earlier = later;
        for _ in 0..self.count.saturating_sub(1) {
            let prev = (later + THROWN_HISTORY - 1) % THROWN_HISTORY;
            if shown >= f64::from(self.samples[prev].tick) {
                earlier = prev;
                break;
            }
            later = prev;
            earlier = prev;
        }
        let a = self.samples[earlier];
        let b = self.samples[later];
        let span = f64::from(b.tick) - f64::from(a.tick);
        let frac = if span > 0. {
            ((shown - f64::from(a.tick)) / span).clamp(0., 1.)
        } else {
            1.
        };
        match (a.active, b.active) {
            (true, true) if a.launched_tick == b.launched_tick => {
                let pos = std::array::from_fn(|i| a.position[i] + (b.position[i] - a.position[i]) * frac);
                let angle = a.spin_angle + (b.spin_angle - a.spin_angle) * frac;
                Some(self.compose(pos, angle))
            }
            (true, true) => {
                let pos = std::array::from_fn(|i| {
                    b.prev_position[i] + (b.position[i] - b.prev_position[i]) * frac
                });
                let angle = b.prev_spin_angle + (b.spin_angle - b.prev_spin_angle) * frac;
                Some(self.compose(pos, angle))
            }
            (false, true) if shown >= f64::from(b.tick) => {
                Some(self.compose(b.position, b.spin_angle))
            }
            // The tick after the last one flown: the game's blade ends where its last update left
            // it and the hilt is in the hand from the catch on. A returning blade is drawn
            // on its straight way to the release point until then, as an update at a higher
            // rate would show it; a blade that never turned back stays where it stopped.
            (true, false) if frac < 1. => {
                let pos = if a.returning {
                    std::array::from_fn(|i| a.position[i] + (a.target[i] - a.position[i]) * frac)
                } else {
                    a.position
                };
                let angle = a.spin_angle + (a.spin_angle - a.prev_spin_angle) * frac;
                Some(self.compose(pos, angle))
            }
            _ => None,
        }
    }
}

type Row = [f64; draw::REC_STRIDE];
struct Weapon {
    registry: usize,
    mounts: Vec<Mount>,
    fire_point: Option<[f64; 3]>,
}
struct Mount {
    joint: usize,
    parts: Vec<Row>,
    edges: Vec<saber::Edge>,
}
struct Model {
    class: Class,
    registry: usize,
    bone_names: Vec<String>,
    attach_joint: Option<usize>,
    choke_default: Option<usize>,
    bone_l_hand: Option<usize>,
    bone_ribcage: Option<usize>,
    pelvis: Option<usize>,
    head: Option<usize>,
    aim_bones: [Option<usize>; 5],
    /// Ends with one skinned rest-shape row per cloth piece.
    body: Vec<Row>,
    addon: Option<addon::Mount>,
    /// The cloth pieces and their rows for the moving surface.
    cloth: Vec<cloth::Piece>,
    cloth_rows: Vec<Row>,
    weapons: Vec<Weapon>,
}
impl Model {
    fn body_parts(&self) -> usize {
        self.body.len() + self.addon.as_ref().map_or(0, |a| a.rows.len())
    }

    fn weapon_index(&self, registry: usize) -> Option<usize> {
        self.weapons.iter().position(|w| registry != 0 && w.registry == registry)
    }

    fn saber_weapon(&self, held: usize) -> Option<&Weapon> {
        self.weapons
            .get(held)
            .filter(|w| w.mounts.iter().any(|m| !m.edges.is_empty()))
            .or_else(|| {
                self.weapons
                    .iter()
                    .find(|w| w.mounts.iter().any(|m| !m.edges.is_empty()))
            })
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct WeaponPose {
    pub position: [f64; 3],
    pub forward: [f64; 3],
    pub head_y: Option<f64>,
    pub yaw: f64,
    pub pitch: f64,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct AimBones {
    pub quats: [Option<[f64; 4]>; 5],
}
#[derive(Clone, Copy)]
struct SeatPlacement {
    frame: Matrix4,
    animal: bool,
    quaternion: Quaternion,
}
struct Slot {
    actor: Player,
    id: Option<(u32, u32)>,
    model: usize,
    last_arc_model: Option<usize>,
    seen: bool,
    clocks: network::Clocks,
    edges: [saber::History; 4],
    thrown: ThrownTracker,
    /// The soldier's published throw and the replay of its flight, if the blade is out.
    throw: Throw,
    replay: Option<Replay>,
    /// Launch tick of the throw most recently started in `replay`, so retaining a
    /// completed throw field in the receiver does not restart flight after catch.
    last_throw_launch: Option<f64>,
    seat: Option<SeatPlacement>,
    bind: Option<(Matrix4, Matrix4)>,
    weapon_pose: Option<WeaponPose>,
    aim_bones: Option<AimBones>,
    /// The cloth restarts from its rest shape (a new life, a teleport, another body).
    cloth_cut: bool,
    /// Enhanced: the clock the soldier left the field alive (no corpse) and fades out from.
    leaving: Option<f64>,
    /// Enhanced: the clock the soldier came in and fades in from (the player's own next body after he left).
    arrive: Option<f64>,
    /// When this body's death began, if it has.
    died_at: Option<f64>,
    /// Visual fade (`0..=1`) applied by a 2005 stealth field for the current viewer.
    cloak_fade: f64,
    /// True when a stealthed enemy should hide attached buff glows from this viewer.
    cloak_hidden: bool,
    /// This frame's flight effect replaces the folded wing accessory.
    flying_wings: bool,
}
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Drawn {
    pub bodies: usize,
    pub body_parts: usize,
    pub held_parts: usize,
    pub blades: usize,
    pub trail_triangles: usize,
    pub ribbons: usize,
}
impl Slot {
    /// A published throw replaces what this slot knew: a flight is replayed from its launch,
    /// and a new launch restarts the replay.
    fn hear_throw(&mut self, throw: Throw) {
        match throw.launch {
            Some(l) if self.last_throw_launch == Some(l.tick) => {}
            Some(l) => {
                self.last_throw_launch = Some(l.tick);
                self.replay = Some(Replay::new(l));
            }
            None => {
                self.last_throw_launch = None;
                self.replay = None;
            }
        }
        self.throw = throw;
    }

    /// The blade at `tick`, while it is out: the battle's flight rule stepped from the launch.
    fn throw_sample(&mut self, tick: f64, position: [f64; 3], yaw: f64) -> Option<ThrownSaberPose> {
        let sample = self.replay.as_mut()?.at(tick, position, yaw);
        if self.replay.as_ref().is_some_and(Replay::is_finished) {
            self.replay = None;
        }
        sample
    }

    /// Seconds since the throw animation began, while it still plays.
    fn throw_windup(&self, tick: u32) -> Option<f64> {
        let press = self.throw.press?;
        let elapsed = (f64::from(tick) - press) / 60.;
        (0. ..2.).contains(&elapsed).then_some(elapsed)
    }

    fn visible(
        &self,
        shown: f64,
        hidden: Option<(u32, u32)>,
        hidden_crew: &[(u32, u32)],
        blown: &[(u32, u32)],
        camera: &near::Sight,
    ) -> Option<State> {
        let id = self.id?;
        if hidden == Some(id) || hidden_crew.contains(&id) || blown.contains(&id) {
            return None;
        }
        let state = self.actor.state_at(shown);
        if state.seat.is_some() {
            state.seat_clip?;
            self.seat?;
        }
        let mut p = self.feet(&state);
        p[1] += 1.;
        camera.sphere(&p, 2.7 + self.actor.reach_at(shown)).then_some(state)
    }
    /// Where the soldier stands: its seat's place when seated.
    fn feet(&self, state: &State) -> [f64; 3] {
        // A remote terminal has a placed chair but no vehicle seat lease.
        match self.seat {
            Some(seat) => [seat.frame.elements[12], seat.frame.elements[13], seat.frame.elements[14]],
            None => state.position,
        }
    }
    fn place(&mut self, model: &Model, shown: f64, pose: &mut bfe_content_native::animation2::player::Pose<'_>) -> Matrix4 {
        match self.seat {
            Some(seat) if seat.animal => {
                self.actor.place_on_animal(&model.class, shown, seat.frame, seat.quaternion, model.pelvis, pose)
            }
            Some(seat) => self.actor.place_on(&model.class, shown, seat.frame, pose),
            None => self.actor.place_at(&model.class, shown, false, pose),
        }
    }

    fn jetting(state: &State) -> bool {
        state.air == bfe_content_native::animation2::state::Air::Jet
            && state.action != Action::Death
            && state.seat.is_none()
    }

    fn ribcage(&mut self, model: &Model, shown: f64, pose: &mut bfe_content_native::animation2::player::Pose<'_>, chest: usize) -> ([f64; 3], [f64; 4]) {
        self.place(model, shown, pose);
        let (mut position, mut turn, mut scale) = (Vector3::default(), Quaternion::default(), Vector3::default());
        pose.world[chest].decompose(&mut position, &mut turn, &mut scale);
        ([position.x, position.y, position.z], [turn.x, turn.y, turn.z, turn.w])
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct CarrierPose {
    pub matrix: Matrix4,
    pub attached: bool,
    pub hidden: bool,
}

pub(crate) struct Characters {
    pub drawn: Drawn,
    pub fallback_deaths: usize,
    models: Vec<Model>,
    poses: Arena,
    ribbons: saber::Pool,
    cloth: cloth::Pool,
    leases: crate::online::index::Index,
    vacant: Vec<usize>,
    classes: Vec<Option<usize>>,
    slots: Vec<Slot>,
    shown: f64,
    /// The player's own soldier's life, whose body is written to the shared
    /// record bank first so a full bank can never leave it undrawn.
    own: Option<(u32, u32)>,
    hidden_own: Option<(u32, u32)>,
    /// The player's own 2005 soldier while this client predicts him: his poses
    /// are of the prediction's ticks and his clock is its displayed one, as
    /// the camera follows him (`network::Ahead`).
    ahead: Option<network::Ahead>,
    hidden_crew: Vec<(u32, u32)>,
    /// Lives that came apart (a droid's pieces fly instead): never drawn again.
    blown: Vec<(u32, u32)>,
    chairs: Vec<rider::ChairSeat>,
    /// Soldiers working a remote turret chair: the soldier, its seat's world
    /// frame and the chair's seat.
    chair_riders: Vec<((u32, u32), Matrix4, usize)>,
    light: crate::online::unit_light::UnitLight,
    /// The spawn launcher's class body.
    preview: preview::Preview,
    /// Record the own soldier's weapon and aim bones for the developer trace only.
    telemetry: bool,
    /// Whether the game's soldier near rule applies to this frame's view (not in first person).
    near_rule: bool,
    near_blends: near::Blends,
    /// Enhanced: a soldier taken off the field alive fades out, and the player's own next body fades in.
    arrivals: bool,
    /// When the player's own soldier last left the field alive.
    own_left: Option<f64>,
}
fn register(bridge: &mut Bridge, textures: &[u32], part: Part, skin: bool) -> Result<Row, String> {
    let surface = (&part.material).into();
    let (mut row, key) = material_row(bridge, textures, part.material, skin)?;
    let id = part.geometry.register(&mut bridge.r, &key)?;
    bridge.actors.admit(id, &part.geometry, surface);
    row[draw::REC_GEOMETRY] = f64::from(id);
    Ok(row)
}
fn material_row(
    bridge: &mut Bridge,
    textures: &[u32],
    material: bfe_content_native::loader::Material,
    skin: bool,
) -> Result<(Row, String), String> {
    let key = crate::static_scene::prop_key_extended(
        &material,
        bridge.shadow_cascades(),
        skin,
        material.bump.is_some(),
        false,
    )?;
    let program = bridge.add_owned_program(&key)?;
    let mut row = [0.; draw::REC_STRIDE];
    row[draw::REC_KIND] = if skin { 1. } else { 2. };
    row[draw::REC_PROGRAM] = program as f64;
    row[draw::REC_TEXTURES..draw::REC_TEXTURES + 4].fill(-1.);
    row[draw::REC_TEXTURES] = material.texture.map_or(-1., |id| textures[id] as f64);
    row[draw::REC_GROUPS] = 1.;
    row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&Matrix4::default().elements);
    row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16]
        .copy_from_slice(&Matrix4::default().elements);
    row[draw::REC_SPHERE + 1] = BODY_HEIGHT;
    row[draw::REC_SPHERE + 3] = BODY_RADIUS;
    row[draw::REC_LOOK] = 1.;
    row[draw::REC_LOOK + 3] = 1.;
    row[draw::REC_RECEIVE_SHADOW] = 1.;
    row[draw::REC_FLAGS] = (8
        | if material.double_sided { 2 } else { 0 }
        | if material.cutout { 4 } else { 0 }) as f64;
    crate::static_scene::model_uv_row(&mut row, &material, textures);
    if let Some(id) = material.bump {
        row[draw::REC_BUMP] = (textures[id] + 1) as f64;
    }
    if let Some(scroll) = material.record["scroll"].as_array() {
        for (dst, value) in row[draw::REC_EXTRA..draw::REC_EXTRA + 2]
            .iter_mut()
            .zip(scroll)
        {
            *dst = value.as_f64().unwrap_or(0.);
        }
    }
    if let Some(s) = material.record["specular"]
        .as_array()
        .filter(|v| v.len() == 4)
    {
        for (d, v) in row[draw::REC_SPECULAR..draw::REC_SPECULAR + 4]
            .iter_mut()
            .zip(s)
        {
            *d = v.as_f64().unwrap_or(0.);
        }
    }
    if material.blend != Blend::Opaque {
        let dest = if material.blend == Blend::Additive {
            glow::ONE
        } else {
            glow::ONE_MINUS_SRC_ALPHA
        };
        let blend = [
            1,
            glow::FUNC_ADD,
            glow::FUNC_ADD,
            glow::SRC_ALPHA,
            dest,
            glow::ONE,
            dest,
        ];
        let passes = if material.double_sided {
            vec![program, 1, program, 0]
        } else {
            vec![program, 0]
        };
        row[draw::REC_KIND] = if skin {
            draw::KIND_BLENDED
        } else {
            draw::KIND_BLENDED_RIGID
        };
        row[draw::REC_BLEND] = bridge.inst_add_blend(&blend, 1, glow::LEQUAL, &passes) as f64;
    }
    Ok((row, key))
}
pub(crate) fn motion_id(id: u32) -> f64 {
    8589934592. + f64::from(id)
}
/// The order soldiers claim the shared record bank: the player's own slot
/// first, then every other slot in its own order, each exactly once. Bank
/// order does not set draw order (the renderer packs and sorts records),
/// so this only decides who is left out when the bank fills.
pub(crate) fn slot_order(own: Option<usize>, slots: usize) -> impl Iterator<Item = usize> {
    let own = own.filter(|&i| i < slots);
    own.into_iter().chain((0..slots).filter(move |&i| Some(i) != own))
}

fn emit(
    bridge: &mut Bridge,
    records: &mut usize,
    template: &Row,
    world: &Matrix4,
    bones: Option<(usize, usize, &Matrix4)>,
    id: (u32, u32),
    part: usize,
) {
    let r = &mut bridge.r;
    emit_into(
        &mut r.core.input,
        &mut r.instances.overflow,
        records,
        template,
        world,
        bones,
        (id, part),
    );
}

/// One soldier part into the shared bank, counted there when the bank is
/// full. Split from `emit` so a test can drive the real writer over plain
/// bank arrays, as the buildings tests drive theirs.
pub(crate) fn emit_into(
    input: &mut [f64],
    overflow: &mut draw::InstanceOverflow,
    records: &mut usize,
    template: &[f64; draw::REC_STRIDE],
    world: &Matrix4,
    bones: Option<(usize, usize, &Matrix4)>,
    (id, part): ((u32, u32), usize),
) {
    if *records >= draw::MAX_RECORDS {
        overflow.note_record_drop(1);
        return;
    }
    let mut row = *template;
    row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&world.elements);
    if let Some((offset, count, inverse)) = bones {
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
        row[draw::REC_BONE_AT] = offset as f64;
        row[draw::REC_BONES] = count as f64;
    }
    row[draw::REC_MOTION_ID] = motion_id(id.0);
    row[draw::REC_MOTION_GENERATION] = id.1 as f64;
    row[draw::REC_MOTION_PART] = part as f64;
    let at = draw::IN_RECORDS + *records * draw::REC_STRIDE;
    input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
    *records += 1;
}
impl Characters {
    /// The 2005 soldier registry is separate from the 2004 replica list.
    /// Use displayed feet even for a hidden first-person body.
    pub(crate) fn water_contacts(&self, out: &mut Vec<(u32, [f64; 3], [f64; 3])>) {
        for slot in &self.slots {
            let Some(id) = slot.id else { continue };
            if slot.leaving.is_some() || self.hidden_crew.contains(&id) || self.blown.contains(&id) {
                continue;
            }
            let state = slot.actor.state_at(clock_of(self.ahead, self.shown, slot.id));
            if state.action != Action::Death && state.seat.is_none() {
                out.push((id.0, slot.feet(&state), state.velocity));
            }
        }
    }

    /// The battle's characters, one model a loading step at a time.
    pub async fn new(
        data: assets::Prepared,
        bridge: &mut Bridge,
        textures: &[u32],
    ) -> Result<Self, String> {
        let mut models = Vec::new();
        let mut ribbons = saber::Pool::default();
        let mut largest = 0;
        let joints = data.models.iter().map(|m| m.class.animation.rig.joints.len()).max();
        let stage_cloth = cloth::Pool::new(data.models.iter().map(|m| m.cloth.as_slice()), bridge, "interface/model", 1)?;
        let mut preview = preview::Preview::new(joints.unwrap_or(1), stage_cloth)?;
        let glow_texture = saber::shared_glow_texture(bridge, data.saber_glow.map(|i| textures[i]))?;
        let mut cloth_key = None;
        for m in data.models {
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            largest = largest.max(m.class.animation.rig.joints.len());
            preview.admit(bridge, textures, glow_texture, &m)?;
            let mut body = body::register(bridge, textures, &m.geometry, m.materials)?;
            let mut cloth_rows = Vec::with_capacity(m.cloth.len());
            for p in m.parts {
                let moving = drape::material(p.material.texture, p.material.cutout, p.material.blend != Blend::Opaque);
                body.push(register(bridge, textures, p, true)?);
                let (row, key) = material_row(bridge, textures, moving, false)?;
                cloth_rows.push(row);
                cloth_key.get_or_insert(key);
            }
            let mut weapons = Vec::new();
            for w in m.gear {
                let mut mounts = Vec::new();
                for mount in w.mounts {
                    let mut parts = Vec::new();
                    let mut edges = Vec::new();
                    for p in mount.parts {
                        parts.push(register(bridge, textures, p, false)?);
                    }
                    for edge in mount.edges {
                        edges.push(saber::Edge::new(edge, bridge, textures, glow_texture, &mut ribbons)?);
                    }
                    mounts.push(Mount {
                        joint: mount.joint,
                        parts,
                        edges,
                    });
                }
                weapons.push(Weapon {
                    registry: w.registry,
                    mounts,
                    fire_point: w.fire_point,
                });
            }
            let default_choke_crc = bfe_content::zero_hash::crc("human_choking");
            let choke_default = m
                .class
                .animation
                .clips
                .iter()
                .position(|c| c.crc == default_choke_crc);
            let bone_l_hand = m.class.animation.rig.joint("bone_l_hand");
            let bone_ribcage = m.class.animation.rig.joint("bone_ribcage");
            let pelvis = m
                .class
                .animation
                .rig
                .joint("bone_pelvis")
                .or_else(|| m.class.animation.rig.joint("bone_root"));
            let head = m.class.animation.rig.joint("bone_head");
            let aim_bones = [
                "bone_a_spine",
                "bone_b_spine",
                "bone_ribcage",
                "bone_neck",
                "bone_head",
            ]
            .map(|n| m.class.animation.rig.joint(n));
            models.push(Model {
                class: m.class,
                registry: m.registry,
                bone_names: m.bone_names,
                attach_joint: m.attach_joint,
                choke_default,
                bone_l_hand,
                bone_ribcage,
                pelvis,
                head,
                aim_bones,
                body,
                addon: m.addon.map(|a| a.register(bridge, textures)).transpose()?,
                cloth: m.cloth,
                cloth_rows,
                weapons,
            });
        }
        let cloth = match &cloth_key {
            Some(key) => cloth::Pool::new(models.iter().map(|m| m.cloth.as_slice()), bridge, key, cloth::INSTANCES)?,
            None => cloth::Pool::default(),
        };
        Self::assemble(models, largest, ribbons, cloth, preview, data.light, data.chairs)
    }
    /// The characters with their animation and cloth pieces but nothing registered for drawing: what the
    /// headless probes pose (`probe.rs`).
    #[cfg(test)]
    pub(crate) fn headless(data: assets::Prepared) -> Result<Self, String> {
        let largest = data.models.iter().map(|m| m.class.animation.rig.joints.len()).max().unwrap_or(1);
        let mut models = Vec::new();
        for m in data.models {
            let rig = &m.class.animation.rig;
            let (bone_l_hand, bone_ribcage, head) = (rig.joint("bone_l_hand"), rig.joint("bone_ribcage"), rig.joint("bone_head"));
            let pelvis = rig.joint("bone_pelvis").or_else(|| rig.joint("bone_root"));
            let aim_bones = ["bone_a_spine", "bone_b_spine", "bone_ribcage", "bone_neck", "bone_head"].map(|n| rig.joint(n));
            let default_choke_crc = bfe_content::zero_hash::crc("human_choking");
            let choke_default = m.class.animation.clips.iter().position(|c| c.crc == default_choke_crc);
            let weapons = m
                .gear
                .iter()
                .map(|w| Weapon {
                    registry: w.registry,
                    mounts: w
                        .mounts
                        .iter()
                        .map(|mt| Mount {
                            joint: mt.joint,
                            parts: Vec::new(),
                            edges: mt.edges.iter().map(saber::Edge::unregistered).collect(),
                        })
                        .collect(),
                    fire_point: w.fire_point,
                })
                .collect();
            models.push(Model {
                class: m.class,
                registry: m.registry,
                bone_names: m.bone_names,
                attach_joint: m.attach_joint,
                choke_default,
                bone_l_hand,
                bone_ribcage,
                pelvis,
                head,
                aim_bones,
                body: Vec::new(),
                addon: None,
                cloth: m.cloth,
                cloth_rows: Vec::new(),
                weapons,
            });
        }
        let preview = preview::Preview::new(largest, cloth::Pool::default())?;
        Self::assemble(models, largest, saber::Pool::default(), cloth::Pool::default(), preview, data.light, data.chairs)
    }
    fn assemble(
        models: Vec<Model>,
        largest: usize,
        ribbons: saber::Pool,
        cloth: cloth::Pool,
        preview: preview::Preview,
        light: crate::online::unit_light::UnitLight,
        chairs: Vec<rider::ChairSeat>,
    ) -> Result<Self, String> {
        let capacity = bfe_presentation::layout::unit_limits::ACTORS;
        let poses = Arena::new(capacity, largest)?;
        let mut classes = vec![None; models.iter().map(|m| m.registry).max().unwrap_or(0) + 1];
        for (i, m) in models.iter().enumerate() {
            if m.registry != 0 {
                classes[m.registry] = Some(i);
            }
        }
        let slots = (0..capacity)
            .map(|_| Slot {
                actor: Player::default(),
                id: None,
                model: 0,
                last_arc_model: None,
                seen: false,
                clocks: Default::default(),
                edges: [saber::History::default(); 4],
                thrown: ThrownTracker::default(),
                throw: Throw::IDLE,
                replay: None,
                last_throw_launch: None,
                seat: None,
                bind: None,
                weapon_pose: None,
                aim_bones: None,
                cloth_cut: false,
                leaving: None,
                arrive: None,
                died_at: None,
                cloak_fade: 0.,
                cloak_hidden: false,
                flying_wings: false,
            })
            .collect();
        Ok(Self {
            drawn: Default::default(),
            fallback_deaths: 0,
            models,
            poses,
            ribbons,
            cloth,
            classes,
            leases: crate::online::index::Index::new(capacity),
            vacant: (0..capacity).rev().collect(),
            slots,
            light,
            preview,
            shown: 0.,
            own: None,
            hidden_own: None,
            ahead: None,
            telemetry: std::env::var_os("BFE_BENCH").is_some(),
            near_rule: true,
            near_blends: near::Blends::default(),
            arrivals: false,
            own_left: None,
            hidden_crew: Vec::with_capacity(64),
            blown: Vec::with_capacity(BLOWN),
            chair_riders: Vec::with_capacity(chairs.len()),
            chairs,
        })
    }
    /// Poses the class with registry id `class` on the spawn launcher's stage and
    /// submits it to the interface pass; returns the records submitted.
    #[allow(clippy::too_many_arguments)]
    pub fn preview(
        &mut self,
        bridge: &mut Bridge,
        class: usize,
        parent: &[f64; 16],
        dt: f64,
        view: &Matrix4,
        projection: &Matrix4,
        theme: usize,
        build: f64,
    ) -> std::ops::Range<usize> {
        let Some(model) = self.classes.get(class).copied().flatten() else {
            return 0..0;
        };
        self.preview.draw(bridge, class, model, &self.models[model], parent, dt, view, projection, theme, build)
    }
    /// The next draw of the stage shows its body from the start.
    pub fn restart_preview(&mut self) {
        self.preview.restart();
    }
    /// The saberEffects setting: Enhanced tints each blade's glow strip with
    /// its colour and lengthens the swing trail, on the stage and in battle.
    /// Enhanced: soldiers taken off the field alive fade out and the player's own next body fades in.
    pub fn set_arrivals(&mut self, enhanced: bool) {
        self.arrivals = enhanced;
    }
    pub fn set_saber_enhanced(&mut self, enhanced: bool) {
        self.ribbons.enhanced = enhanced;
        self.preview.saber_enhanced = enhanced;
    }
    /// The soldiers working an exposed remote turret chair this frame.
    pub(crate) fn set_chair_riders(&mut self, riders: &[crate::local::space::ChairRider]) {
        self.chair_riders.clear();
        for r in riders {
            let Some(seat) = self.chairs.iter().position(|c| c.instance == r.instance) else { continue };
            if self.chair_riders.len() == self.chair_riders.capacity() {
                break;
            }
            let mut frame = Matrix4::default();
            frame.elements = r.matrix;
            frame.multiply(&self.chairs[seat].local);
            self.chair_riders.push((r.unit, frame, seat));
        }
    }
    pub fn visible_budget(&self, bridge: &Bridge) -> usize {
        let camera = near::Sight::new(&bridge.r.core.input, None);
        let mut ribbons = 0;
        let ordinary = self
            .slots
            .iter()
            .filter_map(|s| {
                s.id?;
                let shown = clock_of(self.ahead, self.shown, s.id);
                let model = &self.models[s.model];
                let body_state = s.visible(shown, self.hidden_own, &self.hidden_crew, &self.blown, &camera);
                let thrown_visible = s.thrown.matrix_at(shown).is_some_and(|m| {
                    camera.sphere(&[m.elements[12], m.elements[13], m.elements[14]], 2.7)
                });
                if body_state.is_none() && !thrown_visible {
                    return None;
                }
                let state = body_state.unwrap_or_else(|| s.actor.state_at(shown));
                let mut records = if body_state.is_some() {
                    model.body_parts()
                } else {
                    0
                };
                if state.action != Action::Death && state.seat.is_none() {
                    if let Some(weapon) = model
                        .weapons
                        .get(state.weapon)
                        .filter(|_| body_state.is_some() && s.seat.is_none())
                    {
                        let mut index = 0;
                        for (mount_idx, mount) in weapon.mounts.iter().enumerate() {
                            if (mount_idx != 0 || !thrown_visible) && !mount.parts.is_empty() {
                                records += mount.parts.len();
                                for edge in &mount.edges {
                                    if let Some(h) = s.edges.get(index) {
                                        let (blade, trail) = h.budget(edge, shown, self.ribbons.trail_lifetime_for(edge));
                                        records += blade;
                                        ribbons += trail;
                                    }
                                    index += 1;
                                }
                            } else {
                                index += mount.edges.len();
                            }
                        }
                    }
                    if thrown_visible {
                        if let Some(mount) = model.saber_weapon(state.weapon).and_then(|w| w.mounts.first()) {
                            records += mount.parts.len();
                            for (index, edge) in mount.edges.iter().enumerate() {
                                if let Some(h) = s.edges.get(index) {
                                    let (blade, trail) = h.budget(edge, shown, self.ribbons.trail_lifetime_for(edge));
                                    records += blade;
                                    ribbons += trail;
                                }
                            }
                        }
                    }
                }
                Some(records)
            })
            .sum::<usize>();
        (ordinary + ribbons.min(saber::MAX_RIBBONS)).min(draw::MAX_RECORDS)
    }
    pub fn max_bones(&self) -> usize {
        self.models
            .iter()
            .map(|m| m.class.animation.rig.mesh_joints.max(m.addon.as_ref().map_or(0, addon::Mount::count)))
            .max()
            .unwrap_or(1)
    }
    pub fn clear(&mut self) {
        self.leases.clear();
        self.blown.clear();
        self.vacant.clear();
        self.vacant.extend((0..self.slots.len()).rev());
        for slot in &mut self.slots {
            slot.id = None;
        }
        self.cloth.clear();
    }
    pub fn registry(&self, model: usize) -> usize {
        self.models[model].registry
    }
    pub fn named(&self, name: &str) -> Option<usize> {
        self.models
            .iter()
            .position(|m| m.class.name.eq_ignore_ascii_case(name))
    }
    fn lease(&mut self, id: (u32, u32), model: usize) -> Option<usize> {
        let i = if let Some(&i) = self.leases.get(&id) {
            i
        } else {
            let i = self.vacant.pop()?;
            if !self.leases.insert(id, i) {
                self.vacant.push(i);
                return None;
            }
            i
        };
        let s = &mut self.slots[i];
        if s.id != Some(id) || s.model != model {
            s.actor.reset();
            s.id = Some(id);
            s.model = model;
            s.clocks = Default::default();
            s.edges = [saber::History::default(); 4];
            s.thrown.reset();
            s.throw = Throw::IDLE;
            s.replay = None;
            s.last_throw_launch = None;
            s.seat = None;
            s.bind = None;
            s.weapon_pose = None;
            s.aim_bones = None;
            s.cloth_cut = true;
            s.cloak_fade = 0.;
            s.cloak_hidden = false;
            s.leaving = None;
            s.arrive = None;
            s.died_at = None;
        }
        s.leaving = None;
        s.seen = true;
        Some(i)
    }
    pub fn publish(&mut self, id: (u32, u32), model: usize, state: State) {
        if let Some(i) = self.lease(id, model) {
            self.sample(i, state, None);
        }
    }
    fn sample(&mut self, i: usize, state: State, thrown: Option<&ThrownSaberPose>) {
        let slot = &mut self.slots[i];
        if state.action == Action::Death {
            slot.died_at.get_or_insert(f64::from(state.tick));
        }
        let model = &self.models[slot.model];
        let mut pose = self.poses.slot(i, model.class.animation.rig.joints.len());
        let before = slot.actor.fallback_deaths;
        if slot.actor.publish(&model.class, state, &mut pose) {
            slot.edges = [saber::History::default(); 4];
            slot.thrown.reset();
            slot.replay = None;
            slot.last_throw_launch = None;
            slot.bind = None;
            slot.seat = None;
            slot.cloth_cut = true;
        }
        self.fallback_deaths += slot.actor.fallback_deaths - before;
        let thrown = thrown.filter(|_| state.action != Action::Death && state.seat.is_none());
        let weapon = model.weapons.get(state.weapon);
        let edge_weapon = weapon
            .filter(|w| w.mounts.iter().any(|m| !m.edges.is_empty()))
            .or_else(|| thrown.and_then(|_| model.saber_weapon(state.weapon)));
        let has_edges = edge_weapon.is_some();
        if has_edges || thrown.is_some() {
            slot.actor
                .place_at(&model.class, state.tick as f64, false, &mut pose);
        }
        let primary_mount = edge_weapon
            .or(weapon)
            .and_then(|w| w.mounts.first());
        let mount0_hand = primary_mount.map(|m| &pose.world[m.joint]);
        let mount0_socket = primary_mount.and_then(|m| m.edges.first()).map(saber::Edge::socket);
        slot.thrown
            .publish(state.tick, thrown, mount0_hand, mount0_socket);
        if let Some(w) = edge_weapon {
            let thrown_m = slot.thrown.matrix_at(f64::from(state.tick));
            let combo_active = state
                .combo
                .is_some_and(|c| model.class.tables.combo_active(state.weapon, c));
            let in_hand_global_on = saber_global_on(&state, combo_active, false);
            let mut index = 0;
            for (mount_idx, m) in w.mounts.iter().enumerate() {
                let flying = mount_idx == 0 && thrown_m.is_some();
                let xform = if flying {
                    thrown_m.as_ref().unwrap()
                } else {
                    &pose.world[m.joint]
                };
                let attack = slot.actor.trail || flying;
                let global_on = flying || in_hand_global_on;
                for edge in &m.edges {
                    if let Some(h) = slot.edges.get_mut(index) {
                        let state_on = flying || state.blades_off & (1 << index) == 0;
                        h.publish(state.tick, xform, edge, global_on, state_on, attack);
                    }
                    index += 1;
                }
            }
        }
    }
    pub fn network(
        &mut self,
        receiver: &Receiver,
        replay: &crate::online::replay::Replay,
        resources: &crate::online::replicas::Replicas,
        eyes: bool,
    ) {
        self.near_rule = !resources.cameras.eye_view;
        self.present_records(receiver, Some(replay), Some(resources), eyes);
    }
    pub fn present_records(
        &mut self,
        receiver: &Receiver,
        replay: Option<&crate::online::replay::Replay>,
        resources: Option<&crate::online::replicas::Replicas>,
        eyes: bool,
    ) {
        let snapshot_tick = receiver.network.borrow().header
            [bfe_presentation::network_layout::net_header::ACK_TICK]
            as u32;
        self.hidden_own = eyes.then_some((receiver.own.id as u32, receiver.own.generation as u32));
        // The player's own 2005 soldier, while this client predicts him, is
        // drawn at the prediction's ticks in both Instant Action and online play.
        let soldier = replay.filter(|_| receiver.control_family == bfe_family::GameFamily::Swbf2);
        let predicted = soldier.and_then(|replay| Some((replay.body.as_ref()?, replay.predicted_ticks()?, replay.smoother.offset)));
        let own_life = (receiver.own.id as u32, receiver.own.generation as u32);
        self.own = Some(own_life);
        self.ahead = soldier.and_then(|_| network::Ahead::frame(self.ahead, receiver.epoch, own_life, receiver.own.tick, receiver.clock.shown,
            predicted.map(|(_, (tick, displayed), _)| network::Predicted { tick, displayed, root: Matrix4::default() })));
        // Share the shot policy with muzzle flashes and sounds. In particular,
        // an arc caster is an emitter: the world supplies its release even
        // when the client is replaying other weapons on the same soldier.
        let shots = replay.filter(|r| receiver.control_family == bfe_family::GameFamily::Swbf2 && r.shots_ahead()).zip(resources)
            .map(|(replay, resources)| {
                let guns = resources.shot_weapons();
                network::ShotReplay { rounds: &replay.shots, ids: &guns.ids, ahead: &guns.ahead }
            })
            .unwrap_or_default();
        let own_throw_ahead = self.ahead.is_some()
            && replay.is_some_and(|r| r.ahead())
            && resources.is_some();
        let own_throwing = own_throw_ahead
            .then(|| {
                let replay = replay?;
                let guns = resources?.shot_weapons();
                replay
                    .weapons()
                    .filter(|weapon| weapon.busy())
                    .filter_map(|weapon| {
                        let idx = (weapon.def.0 as usize).checked_sub(1)?;
                        let is_grenade = (*guns.thrown.get(idx)?)?;
                        let reg_id = guns.ids.get(idx).copied().unwrap_or(0);
                        Some((idx, weapon.throw_time, is_grenade, weapon.charge, reg_id))
                    })
                    .next()
            })
            .flatten();
        let own_charging = replay.zip(resources).is_some_and(|(replay, resources)| {
            matches!(resources.predicted_primary_charge(replay), Some(Some(_)))
        });
        let own_zoomed = soldier.is_some_and(|replay| replay.zoomed_on_foot(&receiver.own));
        // Where the camera follows him: the prediction and its smoothing offset.
        let (ahead_body, ahead_offset) = (predicted.map(|(body, ..)| body), predicted.map_or([0.; 3], |(.., offset)| offset));
        for s in &mut self.slots {
            s.seen = false;
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
        {
            if let Some(&i) = self
                .leases
                .get(&(row[r::ID] as u32, row[r::GENERATION] as u32))
            {
                self.slots[i].seen = self
                    .classes
                    .get(row[r::CLASS_ID] as usize)
                    .is_some_and(Option::is_some);
            }
        }
        let (shown, arrivals) = (self.shown, self.arrivals);
        let mut own_left = self.own_left.filter(|at| shown - at < 600.);
        for (i, s) in self.slots.iter_mut().enumerate().filter(|(_, s)| !s.seen) {
            let Some(id) = s.id else { continue };
            // Enhanced: a soldier gone without a corpse (alive, or dead for under half a second: taken off
            // for the hero or a change of unit) fades out before his slot goes.
            if arrivals {
                match s.leaving {
                    None if s.died_at.is_none_or(|at| shown - at < FADE_TICKS) => {
                        s.leaving = Some(shown);
                        if id == own_life {
                            own_left = Some(shown);
                        }
                        continue;
                    }
                    Some(at) if shown - at < FADE_TICKS => continue,
                    _ => {}
                }
            }
            s.id = None;
            self.leases.remove(&id);
            self.vacant.push(i);
        }
        // The player's own next body after he left the field alive fades in.
        if let Some(&i) = own_left.and_then(|_| self.leases.get(&own_life)) {
            let s = &mut self.slots[i];
            if s.leaving.is_none() {
                s.arrive.get_or_insert(shown);
                own_left = None;
            }
        }
        self.own_left = own_left;
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
        {
            let Some(model) = self
                .classes
                .get(row[r::CLASS_ID] as usize)
                .copied()
                .flatten()
            else {
                continue;
            };
            self.lease((row[r::ID] as u32, row[r::GENERATION] as u32), model);
        }
        for field in receiver.publications.iter() {
            if let Some((life, awarded)) = field.awarded_hero() {
                if let Some(&i) = self.leases.get(&life) {
                    self.slots[i].clocks.awarded_hero = awarded;
                }
            }
            if let Some((id, throw)) = network::throw(field) {
                if let Some(&i) = self.leases.get(&id) {
                    self.slots[i].hear_throw(throw);
                }
            }
            if let Some((victim, bearing)) = network::impact(field, receiver) {
                if let Some(&i) = self.leases.get(&victim) {
                    self.slots[i]
                        .clocks
                        .incoming(field.row[r::TICK] as u32, bearing);
                }
            }
            if let Some((victim, tick, dir)) = network::contact_impact(field) {
                if let Some(&i) = self.leases.get(&victim) {
                    self.slots[i].clocks.contact_impact(tick, dir);
                }
            }
            if let Some(mut e) = network::action_event(field) {
                let Some(&i) = self.leases.get(&e.owner) else { continue };
                let slot = &mut self.slots[i];
                let model = &self.models[slot.model];
                let weapon = model.weapon_index(e.weapon_id);
                let predicted = e.owner == own_life && if e.prepare {
                    own_throw_ahead
                } else {
                    shots.predicts(e.weapon_id)
                };
                if let Some(ahead) = self.ahead.filter(|a| a.id == e.owner) {
                    // World events (reloads, throws, world-only rounds) must begin on the predicted body clock.
                    e.tick = ahead.newest(f64::from(e.tick));
                }
                slot.clocks.published(e, &model.class, weapon, predicted);
            }
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
        {
            let id = (row[r::ID] as u32, row[r::GENERATION] as u32);
            let Some(&i) = self.leases.get(&id) else {
                continue;
            };
            let slot = &mut self.slots[i];
            let own =
                receiver.own.id == row[r::ID] && receiver.own.generation == row[r::GENERATION];
            let friendly_or_self = own || {
                let unit_team = row[r::TEAM] as usize;
                let viewer_team = receiver.own.team;
                if let Some(resources) = resources {
                    resources.hud.team_relation(viewer_team, unit_team) >= 0.
                } else {
                    viewer_team == 0 || unit_team == usize::from(viewer_team)
                }
            };
            slot.cloak_fade = receiver.swbf2_cloak_fade(id, friendly_or_self);
            slot.cloak_hidden = !friendly_or_self && receiver.swbf2_stealthed(id);
            let ahead = self.ahead.filter(|ahead| own && ahead.id == id);
            let mut ahead_row;
            let row = match ahead {
                Some(ahead) => {
                    ahead_row = ahead.record(row, ahead_body);
                    // A confirmed death lies where the server has it.
                    if !network::dead(row) {
                        for axis in 0..3 {
                            ahead_row[r::POSITION + axis] += ahead_offset[axis];
                        }
                    }
                    &ahead_row
                }
                None => row,
            };
            let time = match ahead {
                Some(ahead) => f64::from(ahead.newest(receiver.own.tick)),
                None if own => receiver.own.tick,
                None => row[r::TICK],
            };
            let record_tick = time as u32;
            let model = &self.models[slot.model];
            let held = row[r::WEAPON] as usize;
            let weapon = model.weapon_index(held).unwrap_or(0);
            if own {
                if own_throw_ahead {
                    slot.clocks.predict_throw(
                        own_throwing.map(|(idx, throw_time, is_grenade, charge, reg_id)| {
                            (idx, throw_time, is_grenade, charge, model.weapon_index(reg_id))
                        }),
                        &model.class,
                        record_tick.max(snapshot_tick),
                    );
                }
                // A render frame can fire between two publications of the same
                // body tick. Record it before the duplicate pose is skipped.
                shots.apply(
                    &mut slot.clocks,
                    &model.class,
                    |id| model.weapon_index(id),
                    row,
                    record_tick.max(snapshot_tick),
                    ahead.is_some(),
                );
            }
            // A stealth field switched on plays its weapon's fire clip.
            if let Some(device) = soldier.and_then(|replay| replay.stealth_cue(receiver, id, row[r::CLASS_ID] as usize)) {
                let weapon = model.weapon_index(device.weapon);
                slot.clocks.round(&model.class, weapon, device.channel as u8, record_tick.max(snapshot_tick));
            }
            let Some(tick) = slot.clocks.sample_tick(row, record_tick, snapshot_tick) else {
                continue;
            };
            // The receiver retains unchanged fields across delta packets and removes
            // an expired field even when there is no new pose to decode. A slot
            // leased after the first packet must also inherit the current pose.
            if receiver.control_family == bfe_family::GameFamily::Swbf2 || receiver.swbf2_plan.is_some() {
                slot.clocks.sync_combat(receiver.swbf2_combat_display(id.0, id.1));
                if let Some(throw) = receiver.swbf2_throw(id.0, id.1) {
                    slot.hear_throw(throw);
                }
            }
            let mut local = receiver.infantry.filter(|s| s.id == id.0 && s.generation == row[r::GENERATION]);
            // Match the legs to the movement tick. Keep the local world's combo,
            // saber and contact records, which movement cannot predict.
            if let Some(sample) = &mut local {
                if let Some(movement) = soldier.filter(|_| own && predicted.is_some()).and_then(|r| r.swbf2_state()) {
                    sample.sprint = movement.sprint_time.is_some();
                    sample.roll = movement.roll;
                    sample.jump_count = movement.jump_count;
                }
            }
            let ahead_swbf2 = if local.is_none() && ahead.is_some() {
                replay.and_then(|r| r.swbf2_state())
            } else {
                None
            };
            let ahead_melee = if local.is_none() && ahead.is_some() {
                replay.and_then(|r| r.swbf2_melee())
            } else {
                None
            };
            if let Some(local) = local {
                slot.clocks.note_jump_count(local.jump_count, tick, row[r::STATE] as u8);
            } else if let Some(swbf2) = ahead_swbf2 {
                slot.clocks.note_jump_count(swbf2.jump_count, tick, row[r::STATE] as u8);
            }
            // Damage and melee records keep world time even when prediction
            // has put the player's animation clock several ticks ahead.
            let world_tick = snapshot_tick.max(if own { receiver.own.tick as u32 } else { row[r::TICK] as u32 });
            if let Some(contacts) = receiver.contacts.as_deref() {
                slot.clocks.local_contacts(contacts.since(0), row, world_tick);
            }
            // Looking through a zoomed weapon keeps it raised, and for 2.5 s after.
            if own && own_zoomed && !network::dead(row) {
                slot.clocks.refresh_alert(tick);
            }
            let mut state = slot.clocks.state_at(row, tick, world_tick, weapon, &model.class);
            // Stances without alert rows stay relaxed at all times. Ordinary weapons hold the
            // player's own soldier alert only in the eye view; in the chase view everyone
            // relaxes 2.5 s plus the weapon's shot delay after their last round (2.5 s after a zoom).
            if !model.class.tables.has_alert(weapon) {
                state.alert = false;
            } else if own && (eyes || own_charging) {
                state.alert = true;
            }
            if local.is_none() {
                let window = replay
                    .and_then(|replay| replay.swbf2_classes.get(row[r::CLASS_ID] as usize)?.as_ref())
                    .map_or(0., |tuning| tuning.roll_seconds());
                if let Some(swbf2) = ahead_swbf2 {
                    // Own predicted 2005 soldier uses his own prediction's sprint, roll and
                    // multi-jump count so movement animations do not wait on a round trip.
                    state.jump_count = swbf2.jump_count;
                    network::movement(
                        &mut state,
                        swbf2.sprint_time.is_some(),
                        swbf2.roll.map(|roll| (roll.direction, roll.elapsed, window)),
                    );
                } else if let Some(display) = receiver.swbf2_display(id.0, id.1) {
                    // Every other 2005 soldier (and own when not predicted) uses his
                    // authoritative display field at the shown clock.
                    network::movement(&mut state, display.sprint, display.roll.map(|(direction, start, _)| {
                        (direction, f64::from(tick.saturating_sub(start) + 1) / 60., window)
                    }));
                }
            }
            if let Some(local) = local {
                use bfe_sim::movement::soldier::swbf2::RollDirection;
                use bfe_content_native::animation2::state::Direction;
                state.sprint = local.sprint;
                state.jump_count = local.jump_count;
                state.roll = local.roll.map(|roll| match roll.direction {
                    RollDirection::Forward => Direction::Forward, RollDirection::Left => Direction::Left, RollDirection::Right => Direction::Right,
                });
                if let Some(roll) = local.roll {
                    state.phase_time = Some(roll.elapsed);
                    state.roll_seconds = Some(local.roll_seconds);
                }
                state.combo = local.combo.map(usize::from);
                // A combo row plays on its own clip clock. Hits and death keep theirs.
                if state.combo.is_some() { state.anim_time = local.anim_time; state.blades_off = local.blades_off; state.swing_turn = local.swing_turn; }
                if let Some((clip,time)) = local.saber.and_then(|s| s.reaction) {
                    state.contact_clip = Some(clip);
                    state.anim_time = time;
                }
            } else if let Some(melee) = ahead_melee {
                state.combo = Some(usize::from(melee.state));
                state.anim_time = melee.anim_time;
                state.blades_off = melee.blades_off;
                state.swing_turn = melee.swing_turn;
                if let Some((clip, time)) = slot
                    .clocks
                    .melee
                    .filter(|p| p.state == melee.state)
                    .and_then(|p| p.reaction_at(f64::from(world_tick)))
                {
                    state.contact_clip = Some(clip);
                    state.anim_time = time;
                }
            } else if let Some(pose) = slot.clocks.melee {
                network::published_combo(&mut state, &pose);
                if state.contact_clip.is_none() {
                    state.anim_time = slot.clocks.swing.time(&pose, state.tick, state.anim_time);
                }
            }
            let mut choked_active = false;
            // A push's tumble comes from the local battle's PowerFrame in Instant Action,
            // and from the published COMBAT_DISPLAY tumble part online; the choke that
            // holds a soldier and the pose of a power it casts always come from the
            // published combat display.
            let decode_tumble_phase = |phase: u8| {
                use bfe_content_native::animation2::state::TumblePhase;
                match phase {
                    1 => Some(TumblePhase::Thrown),
                    2 => Some(TumblePhase::Tumble),
                    3 => Some(TumblePhase::Landed),
                    4 => Some(TumblePhase::GetUp),
                    5 => Some(TumblePhase::Recover),
                    6 => Some(TumblePhase::RestDead),
                    _ => None,
                }
            };
            let tumbling = if state.seat.is_some() {
                None
            } else if let Some(powers) = receiver.powers.as_deref() {
                powers
                    .unit(id.0, row[r::GENERATION])
                    .filter(|pose| pose.tumble_phase != 0)
                    .and_then(|pose| {
                        use bfe_content_native::animation2::state::TumblePose;
                        Some(TumblePose {
                            phase: decode_tumble_phase(pose.tumble_phase)?,
                            front: pose.tumble_flags & 1 != 0,
                            bounce: pose.tumble_flags & 2 != 0,
                            fly_dir: (pose.tumble_flags >> 2) & 3,
                            elapsed: f64::from(pose.tumble_elapsed),
                            angle: f64::from(pose.tumble_angle),
                            heading: f64::from(pose.tumble_heading),
                        })
                    })
            } else if let Some(swbf2) = ahead_swbf2 {
                swbf2.tumble.and_then(|tumble| {
                    use bfe_content_native::animation2::state::{Air, TumblePhase, TumblePose};
                    let phase_code = tumble.display_phase(
                        state.action != Action::Death && !tumble.dead,
                        state.air == Air::Ground,
                        state.velocity,
                    );
                    decode_tumble_phase(phase_code).map(|phase| TumblePose {
                        phase,
                        front: tumble.front,
                        bounce: tumble.bounce,
                        fly_dir: tumble.fly_dir & 3,
                        elapsed: tumble.elapsed,
                        angle: if phase == TumblePhase::Thrown { tumble.angle } else { 0.0 },
                        heading: tumble.heading_offset,
                    })
                })
            } else {
                slot.clocks.tumble.and_then(|pose| {
                    use bfe_content_native::animation2::state::TumblePose;
                    let phase = decode_tumble_phase(pose.phase)?;
                    let (elapsed, angle, heading) = pose.at(f64::from(tick));
                    Some(TumblePose {
                        phase,
                        front: pose.front(),
                        bounce: pose.bounce(),
                        fly_dir: pose.fly_dir(),
                        elapsed,
                        angle,
                        heading,
                    })
                })
            };
            if let Some(tumble_pose) = tumbling {
                state.tumble = Some(tumble_pose);
                state.combo = None;
                state.contact_clip = None;
                if state.action != Action::Death {
                    state.action = Action::None;
                }
            } else if let Some(anim) = slot.clocks.choke.filter(|_| state.action != Action::Death && state.seat.is_none()) {
                let default_crc = bfe_content::zero_hash::crc("human_choking");
                let crc = if anim != 0 { anim } else { default_crc };
                if let Some((_, elapsed)) = slot.clocks.choke_elapsed(Some(crc), tick) {
                    let clip = if crc == default_crc {
                        model.choke_default
                    } else {
                        model
                            .class
                            .animation
                            .clips
                            .iter()
                            .position(|c| c.crc == crc)
                            .or(model.choke_default)
                    };
                    if let Some(id) = clip {
                        state.choke_clip = Some(id);
                        state.choke_time = elapsed;
                        state.action = Action::None;
                        state.combo = None;
                        choked_active = true;
                    }
                }
            } else if let Some(cast) = slot.clocks.cast.filter(|_| state.action != Action::Death && state.seat.is_none()) {
                let action = network::cast_action(&cast);
                let elapsed = cast.elapsed(f64::from(state.tick));
                let duration = model.class.tables.action_duration(
                    &model.class.animation,
                    state.weapon,
                    state.crouch,
                    action,
                );
                if duration > 0. && (cast.holding || elapsed < duration) {
                    state.action = action;
                    state.elapsed = elapsed;
                }
            }
            if !choked_active {
                slot.clocks.choke_elapsed(None, tick);
            }
            if let Some(seat) = state.seat.and_then(|id| rider::seat(resources?, id)) {
                seat.pose(&model.class, &mut state, &mut slot.clocks.rider_heading);
            } else if state.seat.is_none() && state.action != Action::Death {
                if let Some(clip) = self.chair_riders.iter().find(|r| r.0 == id)
                    .and_then(|r| rider::chair_clip(&model.class, &self.chairs[r.2].pose))
                {
                    let duration = model.class.animation.clips[clip].duration();
                    state.seat_clip = Some(clip);
                    state.seat_time = if duration > 0. { (f64::from(tick) / 60.).rem_euclid(duration) } else { 0. };
                }
            }
            let thrown = self.slots[i].throw_sample(f64::from(state.tick), state.position, state.yaw);
            if let Some(elapsed) = self.slots[i].throw_windup(state.tick) {
                let model = &self.models[self.slots[i].model];
                let duration = model.class.tables.action_duration(
                    &model.class.animation,
                    state.weapon,
                    state.crouch,
                    Action::Throw,
                );
                if state.action != Action::Death
                    && state.seat.is_none()
                    && state.tumble.is_none()
                    && state.choke_clip.is_none()
                    && elapsed < duration
                {
                    state.action = Action::Throw;
                    state.elapsed = elapsed;
                }
            }
            self.sample(i, state, thrown.as_ref());
        }
        self.shown = receiver.clock.shown;
        let chairs = &self.chair_riders;
        // Visibility follows the displayed seat on every camera change. Keep
        // sampling its pose so chase view can show it again on the same tick.
        self.hidden_crew.clear();
        if let Some(resources) = resources {
            self.hidden_crew.extend_from_slice(&resources.hidden_crew);
        }
        let cockpit = resources.map(|r| r.hulls.cockpit()).unwrap_or_default();
        for slot in &mut self.slots {
            let Some(id) = slot.id else { continue };
            let displayed = slot.actor.state_at(clock_of(self.ahead, self.shown, slot.id));
            if cockpit.hides(displayed.seat) {
                self.hidden_crew.push(id);
            }
            slot.seat = displayed
                .seat
                .and_then(|id| rider::seat(resources?, id))
                .map(|s| SeatPlacement {
                    frame: s.source.frame,
                    animal: s.source.animal,
                    quaternion: s.source.quaternion,
                })
                .or_else(|| {
                    displayed.seat.is_none().then_some(())?;
                    displayed.seat_clip?;
                    chairs.iter().find(|r| Some(r.0) == slot.id).map(|r| SeatPlacement {
                        frame: r.1,
                        animal: false,
                        quaternion: Quaternion::default(),
                    })
                });
        }
    }
    pub fn at(&mut self, tick: f64) {
        self.shown = tick;
    }
    fn place_slot(&mut self, i: usize) {
        let s = &mut self.slots[i];
        let m = &self.models[s.model];
        let mut pose = self.poses.slot(i, m.class.animation.rig.joints.len());
        s.place(m, clock_of(self.ahead, self.shown, s.id), &mut pose);
    }
    pub(crate) fn class_registry(&self, id: (u32, u32)) -> Option<usize> {
        let &i = self.leases.get(&id)?;
        let s = &self.slots[i];
        (s.id == Some(id)).then(|| self.models[s.model].registry)
    }
    pub(crate) fn body_hidden(&self, id: (u32, u32)) -> bool {
        self.hidden_own == Some(id)
            || self.hidden_crew.contains(&id)
            || self.blown.contains(&id)
            || self
                .leases
                .get(&id)
                .is_some_and(|&i| self.slots[i].id == Some(id) && self.slots[i].cloak_hidden)
    }
    pub(crate) fn weapon_fire_matrix(
        &mut self,
        id: (u32, u32),
        weapon_registry: usize,
        fallback_local: Option<[f64; 3]>,
    ) -> Option<Matrix4> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id)
            || self.hidden_own == Some(id)
            || self.hidden_crew.contains(&id)
        {
            return None;
        }
        let shown = clock_of(self.ahead, self.shown, self.slots[i].id);
        let state = self.slots[i].actor.state_at(shown);
        if state.action == Action::Death || state.seat.is_some() || self.slots[i].seat.is_some() {
            return None;
        }
        let m_idx = self.slots[i].model;
        let (joint, local) = {
            let m = &self.models[m_idx];
            let weapon = (weapon_registry != 0)
                .then(|| m.weapons.iter().find(|w| w.registry == weapon_registry))
                .flatten()
                .or_else(|| m.weapons.get(state.weapon));
            let joint = weapon
                .and_then(|w| w.mounts.first().map(|mt| mt.joint))
                .or(m.attach_joint)?;
            let local = weapon
                .and_then(|w| w.fire_point)
                .or(fallback_local)
                .unwrap_or([0., 0., 0.]);
            (joint, local)
        };
        self.place_slot(i);
        let joints = self.models[m_idx].class.animation.rig.joints.len();
        let pose = self.poses.slot(i, joints);
        let mut matrix = *pose.world.get(joint)?;
        let mut offset = Matrix4::default();
        offset.make_translation(local[0], local[1], local[2]);
        matrix.multiply(&offset);
        Some(matrix)
    }
    pub(crate) fn weapon_fire_point_world(
        &mut self,
        id: (u32, u32),
        weapon_registry: usize,
        fallback_local: Option<[f64; 3]>,
    ) -> Option<[f64; 3]> {
        let m = self.weapon_fire_matrix(id, weapon_registry, fallback_local)?;
        Some([m.elements[12], m.elements[13], m.elements[14]])
    }
    /// The lives drawn now that are dead: each one's class (registry id) and
    /// where it lies, for a droid's coming apart.
    pub(crate) fn dead(&self) -> Vec<((u32, u32), usize, [f64; 3])> {
        self.slots
            .iter()
            .filter_map(|s| {
                let id = s.id?;
                let state = s.actor.state_at(clock_of(self.ahead, self.shown, s.id));
                (state.action == Action::Death && !self.blown.contains(&id)).then(|| (id, self.models[s.model].registry, state.position))
            })
            .collect()
    }
    /// A life came apart: its body is never drawn again (the oldest such
    /// life is forgotten when the list is full).
    pub(crate) fn blow_away(&mut self, id: (u32, u32)) {
        if self.blown.contains(&id) {
            return;
        }
        if self.blown.len() == BLOWN {
            self.blown.remove(0);
        }
        self.blown.push(id);
    }
    /// A life's skeleton as posed now: each joint's name hash, its parent
    /// (-1 none) and its world matrix (16 numbers a joint).
    pub(crate) fn skeleton(&mut self, id: (u32, u32)) -> Option<(Vec<u32>, Vec<i32>, Vec<f64>)> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id) {
            return None;
        }
        self.place_slot(i);
        let rig = &self.models[self.slots[i].model].class.animation.rig;
        let joints = rig.joints.len();
        let crcs = rig.joints.iter().map(|j| j.crc).collect();
        let parents = rig.joints.iter().map(|j| j.parent.map_or(-1, |p| p as i32)).collect();
        let pose = self.poses.slot(i, joints);
        let world = pose.world.iter().take(joints).flat_map(|m| m.elements).collect();
        Some((crcs, parents, world))
    }
    pub(crate) fn is_alive(&self, id: (u32, u32)) -> bool {
        let Some(&i) = self.leases.get(&id) else {
            return false;
        };
        let s = &self.slots[i];
        s.id == Some(id) && s.actor.state_at(clock_of(self.ahead, self.shown, s.id)).action != Action::Death
    }
    pub(crate) fn feet_world(&self, id: (u32, u32)) -> Option<[f64; 3]> {
        let &i = self.leases.get(&id)?;
        let s = &self.slots[i];
        if s.id != Some(id) {
            return None;
        }
        let state = s.actor.state_at(clock_of(self.ahead, self.shown, s.id));
        Some(s.feet(&state))
    }
    /// Heights above the displayed body origin. The player's own body in first person has none,
    /// as in the 2005 game: he steps by distance then, and so does a rig without both feet.
    pub(crate) fn foot_heights(&mut self, id: (u32, u32)) -> Option<[f64; 2]> {
        let &i = self.leases.get(&id)?;
        let slot = &mut self.slots[i];
        if self.hidden_own == Some(id) || slot.id != Some(id) || slot.seat.is_some() || slot.leaving.is_some() {
            return None;
        }
        let model = &self.models[slot.model];
        let rig = &model.class.animation.rig;
        let feet = [rig.joint("bone_l_foot")?, rig.joint("bone_r_foot")?];
        let mut pose = self.poses.slot(i, rig.joints.len());
        let root = slot.place(model, clock_of(self.ahead, self.shown, slot.id), &mut pose);
        Some(feet.map(|j| pose.world[j].elements[13] - root.elements[13]))
    }
    /// How far below where the simulation has him the soldier is drawn now (metres, never positive): non-zero only
    /// while his jump's take-off holds him on the ground he left. The player's drawn view follows it.
    pub(crate) fn take_off_lift(&self, id: (u32, u32)) -> f64 {
        let Some(&i) = self.leases.get(&id) else {
            return 0.;
        };
        let s = &self.slots[i];
        if s.id != Some(id) {
            return 0.;
        }
        s.actor.take_off_lift(clock_of(self.ahead, self.shown, s.id))
    }
    pub(crate) fn aim_angles(&self, id: (u32, u32)) -> Option<(f64, f64)> {
        let &i = self.leases.get(&id)?;
        let s = &self.slots[i];
        if s.id != Some(id) {
            return None;
        }
        let state = s.actor.state_at(clock_of(self.ahead, self.shown, s.id));
        Some((state.yaw, state.pitch))
    }
    pub(crate) fn bone_world(&mut self, id: (u32, u32), bone_crc: u32) -> Option<[f64; 3]> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id) {
            return None;
        }
        let m_idx = self.slots[i].model;
        let joint = self.models[m_idx]
            .class
            .animation
            .rig
            .joints
            .iter()
            .position(|j| j.crc == bone_crc)
            .or(self.models[m_idx].bone_ribcage)?;
        self.place_slot(i);
        let joints = self.models[m_idx].class.animation.rig.joints.len();
        let pose = self.poses.slot(i, joints);
        let e = &pose.world[joint].elements;
        Some([e[12], e[13], e[14]])
    }
    pub(crate) fn hand_world(&mut self, id: (u32, u32)) -> Option<[f64; 3]> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id) {
            return None;
        }
        let m_idx = self.slots[i].model;
        let joint = self.models[m_idx]
            .bone_l_hand
            .or(self.models[m_idx].bone_ribcage);
        if let Some(joint) = joint {
            self.place_slot(i);
            let joints = self.models[m_idx].class.animation.rig.joints.len();
            let pose = self.poses.slot(i, joints);
            let e = &pose.world[joint].elements;
            Some([e[12], e[13], e[14]])
        } else {
            let mut p = self.feet_world(id)?;
            p[1] += 1.35;
            Some(p)
        }
    }
    pub(crate) fn chest_world(&mut self, id: (u32, u32)) -> Option<[f64; 3]> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id) {
            return None;
        }
        let m_idx = self.slots[i].model;
        if let Some(joint) = self.models[m_idx].bone_ribcage {
            self.place_slot(i);
            let joints = self.models[m_idx].class.animation.rig.joints.len();
            let pose = self.poses.slot(i, joints);
            let e = &pose.world[joint].elements;
            Some([e[12], e[13], e[14]])
        } else {
            let mut p = self.feet_world(id)?;
            p[1] += 1.0;
            Some(p)
        }
    }
    /// Pose of a flag carrier: attaches to `attach_bone` when authored (`SoldierAttachBone`),
    /// otherwise `bone_ribcage` (where 2005 carried flag models are authored in bind space),
    /// or the character root when neither bone exists (e.g. non-humanoid classes).
    pub(crate) fn carrier_pose(
        &mut self,
        id: (u32, u32),
        attach_bone: Option<&str>,
    ) -> Option<CarrierPose> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id) {
            return None;
        }
        let hidden = self.hidden_own == Some(id) || self.hidden_crew.contains(&id);
        let m_idx = self.slots[i].model;
        let joint = attach_bone
            .and_then(|name| self.models[m_idx].class.animation.rig.joint(name))
            .or(self.models[m_idx].bone_ribcage);
        self.place_slot(i);
        let joints = self.models[m_idx].class.animation.rig.joints.len();
        let pose = self.poses.slot(i, joints);
        if let Some(joint) = joint.filter(|&j| j < pose.world.len()) {
            Some(CarrierPose {
                matrix: pose.world[joint],
                attached: true,
                hidden,
            })
        } else {
            let matrix = pose.world.first().copied()?;
            Some(CarrierPose {
                matrix,
                attached: false,
                hidden,
            })
        }
    }
    /// The tick of the publication his drawn pose is of, or moves on from.
    pub(crate) fn drawn_tick(&self, id: (u32, u32)) -> Option<u32> {
        let slot = &self.slots[*self.leases.get(&id)?];
        (slot.id == Some(id)).then(|| slot.actor.state_at(clock_of(self.ahead, self.shown, slot.id)).tick)
    }
    pub(crate) fn head_world(&mut self, id: (u32, u32)) -> Option<[f64; 3]> {
        let &i = self.leases.get(&id)?;
        if self.slots[i].id != Some(id) {
            return None;
        }
        let m_idx = self.slots[i].model;
        let head = self.models[m_idx]
            .class
            .animation
            .rig
            .joint("bone_head");
        if let Some(joint) = head {
            self.place_slot(i);
            let joints = self.models[m_idx].class.animation.rig.joints.len();
            let pose = self.poses.slot(i, joints);
            let e = &pose.world[joint].elements;
            return Some([e[12], e[13] + 0.45, e[14]]);
        }
        let mut p = self.feet_world(id)?;
        p[1] += 2.25;
        Some(p)
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_for_arcs(
        &mut self,
        receiver: &Receiver,
        guns: &crate::online::lightning::Guns,
        arms: Option<&crate::online::first_person2::Views>,
        own_charge: Option<Option<(usize, f64, f64)>>,
        cone_of: impl Fn(usize) -> Option<f64>,
        arcs: &mut crate::online::lightning::Arcs,
    ) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        for i in 0..self.slots.len() {
            let Some(id) = self.slots[i].id else {
                continue;
            };
            let m_idx = self.slots[i].model;
            if self.slots[i].last_arc_model != Some(m_idx) {
                arcs.clear_actor(i);
                self.slots[i].last_arc_model = Some(m_idx);
            }
            let state = self.slots[i].actor.state_at(clock_of(self.ahead, self.shown, self.slots[i].id));
            let dead = state.action == Action::Death;
            let mounted = state.seat.is_some() || self.slots[i].seat.is_some();
            let root = self.slots[i].feet(&state);
            let class = self.models[m_idx].registry;
            let caster = guns.casters.get(class).copied().flatten();
            let cone = caster.map(|(_, length)| length).or_else(|| cone_of(class));
            let muzzle = match caster {
                _ if dead || mounted || cone.is_none() => None,
                Some((weapon, _)) if id == own && arms.is_some_and(|a| a.is_visible()) => {
                    arms.and_then(|a| a.fire_point_world_with_fallback(weapon, guns.muzzles[weapon]))
                }
                Some((weapon, _)) => self.weapon_fire_point_world(id, weapon, guns.muzzles[weapon]),
                None => self.hand_world(id),
            };
            let (pressed, max_pressed) = match caster {
                Some((weapon, _)) => {
                    let row = receiver.record(k::SOLDIER, id.0.into(), id.1.into());
                    arc_charge_state(
                        dead,
                        mounted,
                        id == own,
                        own_charge,
                        weapon,
                        row.map(|r| r[r::WEAPON] as usize),
                        row.map_or(0., |r| r[r::CHARGE]),
                        &guns.holds,
                    )
                }
                None => (0., 1.),
            };
            let hidden = self.hidden_own == Some(id) || self.hidden_crew.contains(&id) || self.blown.contains(&id)
                || (mounted && (state.seat_clip.is_none() || self.slots[i].seat.is_none()));
            let facts = crate::online::lightning::Unit {
                identity: id,
                held: false,
                dead,
                mounted,
                walker: false,
                first_person: id == own && self.hidden_own == Some(id),
                own: id == own,
                shown: !hidden,
                root,
                origin: muzzle,
                muzzle,
                current_muzzle: muzzle,
                cone,
                color: caster.and_then(|(weapon, _)| guns.colors[weapon]),
                charging: !dead && !mounted && pressed > 0. && muzzle.is_some(),
                pressed,
                max_pressed,
                shield: None,
            };
            arcs.list(i, &facts);
        }
    }
    pub(crate) fn pose_for_arcs(&mut self, arcs: &mut crate::online::lightning::Arcs) {
        for i in 0..self.slots.len() {
            if self.slots[i].id.is_none() || !arcs.wants_pose(i) {
                continue;
            }
            self.place_slot(i);
            let m = &self.models[self.slots[i].model];
            let joints = m.class.animation.rig.joints.len();
            let pose = self.poses.slot(i, joints);
            let names = &m.bone_names[..joints.min(m.bone_names.len())];
            let parent = |bone: usize| m.class.animation.rig.joints[bone].parent;
            arcs.pose(i, names, parent, |bone| pose.world[bone].elements);
        }
    }
    pub fn own_clip(
        &self,
        own: (u32, u32),
    ) -> Option<bfe_content_native::animation2::player::ClipFrame<'_>> {
        let &i = self.leases.get(&own)?;
        let slot = &self.slots[i];
        let model = &self.models[slot.model];
        slot.actor.clip_at(&model.class, clock_of(self.ahead, self.shown, slot.id))
    }
    pub fn own_weapon_pose(&self, own: (u32, u32)) -> Option<WeaponPose> {
        let &i = self.leases.get(&own)?;
        self.slots[i].weapon_pose
    }
    pub fn own_aim_bones(&self, own: (u32, u32)) -> Option<AimBones> {
        let &i = self.leases.get(&own)?;
        self.slots[i].aim_bones
    }
    /// Wings take the place of the folded mesh in this frame's body draw.
    /// Pose them before Combat::draw publishes the attached model particles.
    pub(crate) fn collect_wings(
        &mut self,
        jets: &crate::online::jetpacks::Jetpacks,
        combat: &mut crate::online::combat::Combat,
    ) {
        for i in 0..self.slots.len() {
            let Some(id) = self.slots[i].id else { continue };
            let model = &self.models[self.slots[i].model];
            let Some(group) = jets.wing_group(model.registry) else { continue };
            if self.body_hidden(id) { continue; }
            let slot = &mut self.slots[i];
            let Some(chest) = model.bone_ribcage else { continue };
            let shown = clock_of(self.ahead, self.shown, slot.id);
            let state = slot.actor.state_at(shown);
            if !Slot::jetting(&state) { continue; }
            let mut pose = self.poses.slot(i, model.class.animation.rig.joints.len());
            let (position, turn) = slot.ribcage(model, shown, &mut pose, chest);
            combat.wings(id, group, position, state.velocity, turn);
        }
    }

    pub fn present_jets(
        &mut self,
        jets: &mut crate::online::jetpacks::Jetpacks,
        combat: &mut crate::online::combat::Combat,
        dt: f64,
    ) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            slot.flying_wings = false;
            let Some(id) = slot.id else { continue };
            let shown = clock_of(self.ahead, self.shown, slot.id);
            let model = &self.models[slot.model];
            if jets.wing_group(model.registry).is_some() {
                slot.flying_wings = combat.wings_drawn(id);
                continue;
            }
            let Some(chest) = model.bone_ribcage else { continue };
            let state = slot.actor.state_at(shown);
            let active = Slot::jetting(&state);
            if !active && !jets.tracks(id) {
                continue;
            }
            let mut pose = self.poses.slot(i, model.class.animation.rig.joints.len());
            let (position, turn) = slot.ribcage(model, shown, &mut pose, chest);
            let class = model.registry;
            jets.update(id, class, active, position, turn, state.velocity, dt);
            if active && !jets.enhanced_for(class) {
                if let Some(group) = jets.classic(class) {
                    combat.flame(id, group, position, state.velocity, turn);
                }
            }
        }
    }
    pub fn append(&mut self, bridge: &mut Bridge, records: usize, bones: usize, arcs: Option<&crate::online::lightning::Arcs>) -> (usize, usize) {
        self.append_visible(bridge, records, bones, None, arcs)
    }

    pub(crate) fn append_visible(
        &mut self,
        bridge: &mut Bridge,
        mut records: usize,
        mut bones: usize,
        eyes: Option<&[crate::scene::View; 2]>,
        arcs: Option<&crate::online::lightning::Arcs>,
    ) -> (usize, usize) {
        let mut drawn = Drawn::default();
        self.cloth.begin();
        let camera = near::Sight::new(&bridge.r.core.input, eyes).with_reflections(bridge.actors.reflected);
        let eye = camera.midpoint();
        let own_slot = self.own.and_then(|id| self.leases.get(&id).copied());
        for i in slot_order(own_slot, self.slots.len()) {
            let s = &mut self.slots[i];
            let Some(id) = s.id else { continue };
            let shown = clock_of(self.ahead, self.shown, s.id);
            let m = &self.models[s.model];
            let body_visible = s.visible(shown, self.hidden_own, &self.hidden_crew, &self.blown, &camera);
            let fade = match &body_visible {
                Some(state) if self.near_rule => camera.fade(near::torso(s.feet(state), usize::from(state.crouch))),
                _ => 0.,
            };
            // Enhanced: leaving the field alive and arriving (see `Slot::leaving`), over half a second.
            let fade = match (s.leaving, s.arrive) {
                (Some(at), _) => fade.max(((self.shown - at) / FADE_TICKS).clamp(0., 1.)),
                (None, Some(at)) => fade.max(1. - ((self.shown - at) / FADE_TICKS).clamp(0., 1.)),
                _ => fade,
            }
            .max(s.cloak_fade);
            let body_visible = body_visible.filter(|_| fade < 1.);
            let raw_thrown = s.thrown.matrix_at(shown);
            let hide_primary_in_hand = raw_thrown.is_some();
            let draw_thrown = raw_thrown.filter(|tm| {
                camera.sphere(&[tm.elements[12], tm.elements[13], tm.elements[14]], 2.7)
            });
            if body_visible.is_none() && draw_thrown.is_none() {
                continue;
            }
            let state = body_visible.unwrap_or_else(|| s.actor.state_at(shown));
            if body_visible.is_some() {
                let count = m.class.animation.rig.mesh_joints;
                let extra = m.addon.as_ref().map_or(0, addon::Mount::count);
                // A body that cannot fit is counted, never silently left
                // undrawn: the overflow state is how a full bank is seen.
                if records + m.body_parts() > draw::MAX_RECORDS {
                    bridge.r.instances.overflow.note_record_drop(m.body_parts());
                } else if bones + count + extra > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_bone_drop(1);
                }
                if bones + count + extra <= draw::MAX_BONES && records + m.body_parts() <= draw::MAX_RECORDS {
                    let mut pose = self.poses.slot(i, m.class.animation.rig.joints.len());
                    let world = s.place(m, shown, &mut pose);
                    if self.telemetry {
                        s.aim_bones = Some(AimBones {
                            quats: m.aim_bones.map(|slot| {
                                slot.map(|j| {
                                    let (mut p, mut q, mut sc) = (
                                        three::Vector3::default(),
                                        three::Quaternion::default(),
                                        three::Vector3::default(),
                                    );
                                    pose.model_space[j].decompose(&mut p, &mut q, &mut sc);
                                    [q.x, q.y, q.z, q.w]
                                })
                            }),
                        });
                    }
                    let inverse = match s.bind {
                        Some((root, inv)) if root == world => inv,
                        _ => {
                            let mut inv = world;
                            inv.invert();
                            s.bind = Some((world, inv));
                            inv
                        }
                    };
                    let reaction = arcs.and_then(|arcs| arcs.reaction(i, id));
                    let skin = &mut bridge.r.core.bones[bones * 16..(bones + count) * 16];
                    skin.copy_from_slice(&pose.palette[..count * 16]);
                    if let Some(offset) = reaction {
                        offset.apply_palette(skin);
                    }
                    let start = bones;
                    let first = records;
                    drawn.bodies += 1;
                    // Reserve the complete model as on the ground, but count
                    // only the parts drawn while the flying wings replace the addon.
                    let addon = m.addon.as_ref().filter(|_| !s.flying_wings);
                    drawn.body_parts += m.body.len() + addon.map_or(0, |a| a.rows.len());
                    bones += count;
                    // Moving cloth replaces the skinned rest shape of the same pieces.
                    let moved = if m.cloth.is_empty() {
                        None
                    } else {
                        if self.cloth.tracing_frames() {
                            // The body the cloth hangs on: its tumble phase and clock, and the
                            // root bone's place and turn (the thrown somersault turns it).
                            let root = m.class.animation.rig.root.map(|r| {
                                let (mut p, mut q, mut sc) = (Vector3::default(), Quaternion::default(), Vector3::default());
                                pose.world[r].decompose(&mut p, &mut q, &mut sc);
                                [p.x, p.y, p.z, q.x, q.y, q.z, q.w]
                            });
                            eprintln!(
                                "cloth: body shown={:.3} slot={i} tumble={:?} action={:?} root={root:.3?}",
                                shown,
                                state.tumble.map(|t| (t.phase, t.front, (t.elapsed * 1000.).round() / 1000.)),
                                state.action,
                            );
                        }
                        let cut = std::mem::take(&mut s.cloth_cut);
                        self.cloth.update(i, id, s.model, &m.cloth, &pose.world[..], shown, cut, bridge)
                    };
                    let skinned = m.body.len() - moved.map_or(0, |_| m.cloth.len());
                    let body = records;
                    for (part_i, r) in m.body[..skinned].iter().enumerate() {
                        emit(
                            bridge,
                            &mut records,
                            r,
                            &world,
                            Some((start, count, &inverse)),
                            id,
                            part_i,
                        );
                    }
                    if let Some(addon) = addon {
                        let mut parent = pose.world[addon.joint];
                        if let Some(offset) = reaction {
                            offset.place(addon.joint, &mut parent);
                        }
                        let palette = &mut bridge.r.core.bones[bones * 16..(bones + extra) * 16];
                        addon.palette(parent, s.actor.clip_at(&m.class, shown), shown, palette.as_chunks_mut::<16>().0);
                        for (i, row) in addon.rows.iter().enumerate() {
                            emit(bridge, &mut records, row, &world, Some((bones, extra, &inverse)), id, m.body.len() + i);
                        }
                        bones += extra;
                    }
                    let reach = s.actor.reach_at(shown);
                    if reach > 0. {
                        let bank = &mut bridge.r.core.input[draw::IN_RECORDS + body * draw::REC_STRIDE..];
                        for row in bank.as_chunks_mut::<{ draw::REC_STRIDE }>().0.iter_mut().take(records - body) {
                            row[draw::REC_SPHERE + 3] += reach;
                        }
                    }
                    bridge.actors.shocks.body(body..records, || arcs.and_then(|a| a.overlay(i, id)));
                    if let Some(k) = moved {
                        for (c, template) in m.cloth_rows.iter().enumerate() {
                            let (geometry, frame, reach) = self.cloth.piece(k, c);
                            let mut row = *template;
                            row[draw::REC_GEOMETRY] = f64::from(geometry);
                            row[draw::REC_SPHERE..draw::REC_SPHERE + 3].fill(0.);
                            row[draw::REC_SPHERE + 3] = f64::from(reach);
                            emit(bridge, &mut records, &row, frame, None, id, skinned + c);
                        }
                    }
                    if fade > 0. {
                        self.near_blends.apply(bridge, first, records, fade);
                    }
                    s.weapon_pose = None;
                    if let Some(w) = m
                        .weapons
                        .get(state.weapon)
                        // Exposed turret chairs have a placement without a network seat.
                        .filter(|_| state.action != Action::Death && state.seat.is_none() && s.seat.is_none())
                    {
                        let mut part = m.body_parts();
                        let mut index = 0;
                        for (mount_idx, mount) in w.mounts.iter().enumerate() {
                            if mount_idx == 0 && hide_primary_in_hand {
                                part += mount.parts.len() + mount.edges.len() * saber::EDGE_PARTS;
                                index += mount.edges.len();
                                continue;
                            }
                            let mut held = pose.world[mount.joint];
                            if let Some(offset) = reaction {
                                offset.place(mount.joint, &mut held);
                            }
                            let hand = &held;
                            if self.telemetry && s.weapon_pose.is_none() {
                                let e = &hand.elements;
                                let len = (e[8] * e[8] + e[9] * e[9] + e[10] * e[10]).sqrt();
                                if len > 1e-9 {
                                    s.weapon_pose = Some(WeaponPose {
                                        position: [e[12], e[13], e[14]],
                                        forward: [e[8] / len, e[9] / len, e[10] / len],
                                        head_y: m.head.map(|h| pose.world[h].elements[13]),
                                        yaw: state.yaw,
                                        pitch: state.pitch,
                                    });
                                }
                            }
                            let hilt = records;
                            for r in &mount.parts {
                                drawn.held_parts += usize::from(records < draw::MAX_RECORDS);
                                let at = records;
                                emit(bridge, &mut records, r, hand, None, id, part);
                                if fade > 0. {
                                    self.near_blends.apply(bridge, at, records, fade);
                                }
                                part += 1;
                            }
                            for edge in &mount.edges {
                                if let Some(h) = s.edges.get(index).filter(|_| records > hilt) {
                                    drawn.blades += usize::from(h.draw(
                                        edge,
                                        hand,
                                        fade,
                                        shown,
                                        &eye,
                                        bridge,
                                        &mut records,
                                        id,
                                        part,
                                        &mut self.ribbons,
                                    ));
                                }
                                index += 1;
                                part += saber::EDGE_PARTS;
                            }
                        }
                    }
                    let light = self
                        .light
                        .at([world.elements[12], world.elements[13], world.elements[14]]);
                    let start = draw::IN_RECORDS + first * draw::REC_STRIDE;
                    let end = draw::IN_RECORDS + records * draw::REC_STRIDE;
                    let (rows, _) =
                        bridge.r.core.input[start..end].as_chunks_mut::<{ draw::REC_STRIDE }>();
                    for row in rows {
                        if row[draw::REC_FLAGS] as u32 & draw::NO_SHADOW == 0 {
                            row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&light);
                        }
                        if s.cloak_fade > 0.25 {
                            row[draw::REC_FLAGS] = f64::from(row[draw::REC_FLAGS] as u32 | draw::NO_SHADOW);
                        }
                    }
                }
            }
            if let Some(tm) = draw_thrown.filter(|_| state.action != Action::Death && state.seat.is_none()) {
                if let Some(mount) = m.saber_weapon(state.weapon).and_then(|w| w.mounts.first()) {
                    let thrown_first = records;
                    let mut part = m.body_parts();
                    for r in &mount.parts {
                        drawn.held_parts += usize::from(records < draw::MAX_RECORDS);
                        emit(bridge, &mut records, r, &tm, None, id, part);
                        part += 1;
                    }
                    let light = self
                        .light
                        .at([tm.elements[12], tm.elements[13], tm.elements[14]]);
                    let start = draw::IN_RECORDS + thrown_first * draw::REC_STRIDE;
                    let end = draw::IN_RECORDS + records * draw::REC_STRIDE;
                    let (rows, _) =
                        bridge.r.core.input[start..end].as_chunks_mut::<{ draw::REC_STRIDE }>();
                    for row in rows {
                        if row[draw::REC_FLAGS] as u32 & draw::NO_SHADOW == 0 {
                            row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&light);
                        }
                    }
                    for (index, edge) in mount.edges.iter().enumerate() {
                        if let Some(h) = s.edges.get(index) {
                            drawn.blades += usize::from(h.draw(
                                edge,
                                &tm,
                                0., // The flying hilt is independent of the wielder's fade.
                                shown,
                                &eye,
                                bridge,
                                &mut records,
                                id,
                                part,
                                &mut self.ribbons,
                            ));
                        }
                        part += saber::EDGE_PARTS;
                    }
                }
            }
        }
        (drawn.ribbons, drawn.trail_triangles) = self.ribbons.emit(bridge, &mut records);
        self.drawn = drawn;
        (records, bones)
    }
}

/// The first blade a soldier shows, as `append_visible` places it.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BladeShown {
    pub flying: bool,
    pub attacking: bool,
    /// How far its trail reaches (metres), if one is drawn.
    pub trail: Option<f64>,
}
#[cfg(test)]
impl Characters {
    /// The action soldier `id` is drawn in and the name hash of the clip that plays it.
    pub(crate) fn clip_shown(&self, id: (u32, u32), shown: f64) -> Option<(Action, u32)> {
        let s = &self.slots[*self.leases.get(&id)?];
        let shown = clock_of(self.ahead, shown, Some(id));
        let clip = s.actor.clip_at(&self.models[s.model].class, shown)?;
        Some((s.actor.state_at(shown).action, clip.crc))
    }
    /// A soldier as drawn now: his state, and how far a roll has turned his body.
    #[cfg(test)]
    pub(crate) fn pose_shown(&self, id: (u32, u32)) -> Option<(bfe_content_native::animation2::state::State, f64)> {
        let s = &self.slots[*self.leases.get(&id)?];
        let shown = clock_of(self.ahead, self.shown, Some(id));
        Some((s.actor.state_at(shown), s.actor.body_turn_at(shown)))
    }
    pub(crate) fn blade_shown(&mut self, id: (u32, u32), enhanced: bool) -> Option<BladeShown> {
        let i = *self.leases.get(&id)?;
        let shown = clock_of(self.ahead, self.shown, Some(id));
        let s = &mut self.slots[i];
        let m = &self.models[s.model];
        let state = s.actor.state_at(shown);
        let thrown = s.thrown.matrix_at(shown);
        let weapon = if thrown.is_some() { m.saber_weapon(state.weapon) } else { m.weapons.get(state.weapon) };
        let mount = weapon?.mounts.iter().find(|mount| !mount.edges.is_empty())?;
        let mut pose = self.poses.slot(i, m.class.animation.rig.joints.len());
        s.place(m, shown, &mut pose);
        let edge = &mount.edges[0];
        self.ribbons.enhanced = enhanced;
        let lifetime = self.ribbons.trail_lifetime_for(edge);
        let trail = s.edges[0].trail_reach(edge, thrown.as_ref().unwrap_or(&pose.world[mount.joint]), shown, lifetime);
        Some(BladeShown { flying: thrown.is_some(), attacking: s.actor.trail, trail })
    }
}

#[allow(clippy::too_many_arguments)]
fn arc_charge_state(
    dead: bool,
    mounted: bool,
    is_own: bool,
    own_charge: Option<Option<(usize, f64, f64)>>,
    caster_weapon: usize,
    wire_weapon: Option<usize>,
    wire_charge_step: f64,
    holds: &[f64],
) -> (f64, f64) {
    if dead || mounted {
        return (0., 1.);
    }
    if is_own {
        if let Some(predicted) = own_charge {
            return match predicted {
                Some((weapon, held, most)) if weapon == caster_weapon && held > 0. && most > 0. => {
                    (held, most)
                }
                _ => (0., 1.),
            };
        }
    }
    let most = holds.get(caster_weapon).copied().unwrap_or(0.);
    if wire_weapon == Some(caster_weapon) && most > 0. && wire_charge_step > 0. {
        (wire_charge_step / 63. * most, most)
    } else {
        (0., 1.)
    }
}

#[cfg(test)]
mod thrown_tests {
    use super::*;

    #[test]
    fn the_players_own_soldier_claims_the_record_bank_first() {
        // Own slot first, every other slot once, in its own order after it:
        // a bank filled by buildings and craft can crowd out later
        // soldiers, never the player's own body.
        assert_eq!(slot_order(Some(2), 5).collect::<Vec<_>>(), [2, 0, 1, 3, 4]);
        assert_eq!(slot_order(Some(0), 3).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(slot_order(None, 3).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(slot_order(Some(0), 1).collect::<Vec<_>>(), [0]);
        assert_eq!(slot_order(Some(7), 2).collect::<Vec<_>>(), [0, 1], "a stale own index yields no slot twice and none out of range");
    }

    #[test]
    fn a_thrown_blade_turns_its_tip_toward_the_way_it_flies() {
        // The game turns the blade by the right-hand rotation about normalize(blade x throw), so
        // its tip moves toward the throw direction: a blade held up spins forward over the top, a
        // blade held across to the left sweeps forward and then to the right.
        for blade in [[0., 1., 0.], [1., 0., 0.]] {
            let [bx, by, bz] = blade;
            let mut x = Vector3::new(0., 0., 1.);
            let b = Vector3::new(bx, by, bz);
            let mut y = Vector3::default();
            y.cross_vectors(&b, &x);
            x.cross_vectors(&y, &b);
            let mut hand = Matrix4::default();
            hand.elements = [x.x, x.y, x.z, 0., y.x, y.y, y.z, 0., bx, by, bz, 0., 0., 1.2, 0., 1.];
            let mut tracker = ThrownTracker::default();
            let pose = ThrownSaberPose {
                launched_tick: 11,
                position: [0.0, 1.2, 0.0],
                prev_position: [0.0, 1.2, 0.0],
                direction: [0.0, 0.0, 1.0],
                spin_angle: 0.0,
                prev_spin_angle: 0.0,
                returning: false,
                target: [0.0, 1.2, 0.0],
            };
            tracker.publish(11, Some(&pose), Some(&hand), None);
            let turned = tracker.compose([0., 1.2, 0.], 0.3);
            let tip = [turned.elements[8], turned.elements[9], turned.elements[10]];
            assert!((tip[2] - 0.3f64.sin()).abs() < 1e-9, "{blade:?}: the tip goes toward +z: {tip:?}");
            assert!((tip[0] * bx + tip[1] * by - 0.3f64.cos()).abs() < 1e-9, "{blade:?}: {tip:?}");
        }
    }

    #[test]
    fn thrown_tracker_interpolates_subtick_position_and_spin_plane() {
        let mut tracker = ThrownTracker::default();
        // Hand holds blade tilted in XY along (0.6, 0.8, 0.0), thrown forward along +Z.
        let mut hand = Matrix4::default();
        hand.elements = [
            0.8, -0.6, 0., 0., // X
            0., 0., -1., 0., // Y
            0.6, 0.8, 0., 0., // Z (blade axis in world space)
            0., 1.2, 0., 1., // hand origin
        ];
        tracker.publish(10, None, Some(&hand), None);
        assert!(tracker.matrix_at(10.0).is_none());

        let t1 = ThrownSaberPose {
            launched_tick: 11,
            position: [0.0, 1.2, 0.0],
            prev_position: [0.0, 1.2, 0.0],
            direction: [0.0, 0.0, 1.0],
            spin_angle: 0.0,
            prev_spin_angle: 0.0,
            returning: false,
            target: [0.0, 1.2, 0.0],
        };
        let t2 = ThrownSaberPose {
            position: [0.0, 1.2, 0.5],
            prev_position: [0.0, 1.2, 0.0],
            spin_angle: 0.4,
            prev_spin_angle: 0.0,
            ..t1
        };
        tracker.publish(11, Some(&t1), Some(&hand), None);
        tracker.publish(12, Some(&t2), Some(&hand), None);

        // Spin axis is normalize(blade_dir x throw_dir) = (0.6, 0.8, 0) x (0, 0, 1) = (0.8, -0.6, 0).
        assert!((tracker.spin_axis.x - 0.8).abs() < 1e-6);
        assert!((tracker.spin_axis.y + 0.6).abs() < 1e-6);
        assert!(tracker.spin_axis.z.abs() < 1e-6);
        // Zero spin preserves the release hand rotation intact without re-alignment.
        let m0 = tracker.compose([0., 1.2, 0.], 0.);
        for idx in 0..12 {
            assert!((m0.elements[idx] - hand.elements[idx]).abs() < 1e-6, "idx={idx}");
        }
        let b0 = Vector3::new(m0.elements[8], m0.elements[9], m0.elements[10]);
        assert!(b0.dot(&tracker.spin_axis).abs() < 1e-6);

        // Before launch tick 11.0 the hand holds the saber; at 11.0 it leaves from the release pose.
        assert!(tracker.matrix_at(10.5).is_none());
        let at_launch = tracker.matrix_at(11.0).expect("active at launch tick");
        assert!(at_launch.elements[14].abs() < 1e-6);

        // Sub-tick sampling at 144 Hz / 500 Hz produces distinct interpolated positions & orientations.
        let m_a = tracker.matrix_at(11.25).expect("subtick 11.25");
        let m_b = tracker.matrix_at(11.50).expect("subtick 11.50");
        let m_c = tracker.matrix_at(11.75).expect("subtick 11.75");
        assert!((m_a.elements[14] - 0.125).abs() < 1e-6);
        assert!((m_b.elements[14] - 0.250).abs() < 1e-6);
        assert!((m_c.elements[14] - 0.375).abs() < 1e-6);
        assert!((m_a.elements[8] - m_b.elements[8]).abs() > 1e-3);
        assert!((m_b.elements[8] - m_c.elements[8]).abs() > 1e-3);

        // Catch tick clears the thrown transform once reached, restoring the hilt to the hand.
        tracker.publish(13, None, Some(&hand), None);
        assert!(tracker.matrix_at(12.5).is_some());
        assert!(tracker.matrix_at(13.0).is_none());
    }

    #[test]
    fn thrown_tracker_expires_stale_entries_and_handles_rethrow_and_short_bounce() {
        let mut tracker = ThrownTracker::default();
        let hand = Matrix4::default();
        let t1 = ThrownSaberPose {
            launched_tick: 20,
            position: [0.0, 1.35, 1.5],
            prev_position: [0.0, 1.35, 1.0],
            direction: [0.0, 0.0, 1.0],
            spin_angle: 0.4,
            prev_spin_angle: 0.0,
            returning: false,
            target: [0.0, 1.35, 0.0],
        };
        tracker.publish(19, None, Some(&hand), None);
        tracker.publish(20, Some(&t1), Some(&hand), None);
        assert!(tracker.matrix_at(20.0).is_some());
        assert!(tracker.matrix_at(21.5).is_some());
        // If no further updates arrive while shown advances past the grace window, never freeze in air.
        assert!(tracker.matrix_at(22.1).is_none());

        // Short 1-tick wall bounce clears cleanly on the catch tick.
        tracker.publish(21, None, Some(&hand), None);
        assert!(tracker.matrix_at(20.5).is_some());
        assert!(tracker.matrix_at(21.0).is_none());

        // A second throw on a new direction re-initializes the spin plane cleanly.
        let t2 = ThrownSaberPose {
            launched_tick: 30,
            position: [2.0, 1.35, 0.0],
            prev_position: [1.5, 1.35, 0.0],
            direction: [1.0, 0.0, 0.0],
            ..t1
        };
        tracker.publish(30, Some(&t2), Some(&hand), None);
        assert!(tracker.spin_axis.x.abs() < 1e-6);
        let m2 = tracker.matrix_at(30.0).expect("second throw active");
        assert!((m2.elements[12] - 2.0).abs() < 1e-6);
    }

    #[test]
    fn thrown_tracker_ends_the_blade_on_its_way_to_the_release_point_without_a_speed_spike() {
        let release = [10.0, 1.35, 30.0];
        let mut hand = Matrix4::default();
        hand.set_position(11.0, 1.5, 29.0);
        let dist_to_release = |m: &Matrix4| {
            let d = [m.elements[12] - release[0], m.elements[13] - release[1], m.elements[14] - release[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        };

        // A return at 0.833 m a tick toward the release point, caught on tick 105.
        let mut tracker = ThrownTracker::default();
        tracker.publish(99, None, Some(&hand), None);
        for (idx, z) in [34.20, 33.36, 32.53, 31.70, 30.86].iter().enumerate() {
            let tick = 100 + idx as u32;
            let pose = ThrownSaberPose {
                launched_tick: 100,
                position: [10.0, 1.35, *z],
                prev_position: [10.0, 1.35, *z + 0.833],
                direction: [0.0, 0.0, 1.0],
                spin_angle: 0.4 * f64::from(idx as u32 + 1),
                prev_spin_angle: 0.4 * f64::from(idx as u32),
                returning: true,
                target: release,
            };
            tracker.publish(tick, Some(&pose), Some(&hand), None);
        }
        let step: f64 = 60.0 / 144.0;
        let mut shown: f64 = 100.0;
        let mut published = 104u32;
        let (mut previous, mut biggest, mut last_distance) = (None::<f64>, 0.0f64, f64::MAX);
        let (mut flying, mut held) = (0usize, 0usize);
        while shown <= 150.0 {
            while published < (shown.floor() as u32 + 2).min(155) {
                published += 1;
                tracker.publish(published, None, Some(&hand), None);
            }
            match tracker.matrix_at(shown) {
                Some(m) => {
                    assert!(shown < 105.0, "shown={shown:.3}: the blade is gone from the catch tick on");
                    let d = dist_to_release(&m);
                    if let Some(p) = previous {
                        assert!(d <= p + 1e-9, "shown={shown:.3}: the blade moved away from the release point");
                        biggest = biggest.max((p - d) / step);
                    }
                    assert!(m.elements[14] >= 30.0 - 1e-9, "never past the release point");
                    previous = Some(d);
                    last_distance = d;
                    flying += 1;
                }
                None => {
                    assert!(shown >= 105.0, "shown={shown:.3}: the blade vanished before the catch tick");
                    held += 1;
                }
            }
            shown += step;
        }
        // The last tick moves at the speed of the ones before it (0.833 m a tick), not faster.
        assert!(biggest < 0.9, "no speed spike at the catch: {biggest:.3} m a tick");
        assert!(flying >= 12 && held >= 100);
        assert!(last_distance < 0.4, "the blade is within one frame of the release point when the hilt takes over: {last_distance:.3} m");

        // A blade that ended its outbound pass on a wall and was caught the next tick never turned
        // back: it stays where it stopped instead of moving on into the wall.
        let mut bounce = ThrownTracker::default();
        bounce.publish(19, None, Some(&hand), None);
        let stopped = ThrownSaberPose {
            launched_tick: 20,
            position: [10.0, 1.35, 30.6],
            prev_position: [10.0, 1.35, 30.0],
            direction: [0.0, 0.0, 1.0],
            spin_angle: 0.4,
            prev_spin_angle: 0.0,
            returning: false,
            target: release,
        };
        bounce.publish(20, Some(&stopped), Some(&hand), None);
        bounce.publish(21, None, Some(&hand), None);
        for frac in [0.25, 0.50, 0.75, 0.95] {
            let m = bounce.matrix_at(20.0 + frac).expect("drawn until the catch tick");
            assert!((m.elements[14] - 30.6).abs() < 1e-9, "stays at the wall: z={}", m.elements[14]);
        }
        assert!(bounce.matrix_at(21.0).is_none());
    }

    #[test]
    fn saber_global_switch_follows_posture_combo_and_throw() {
        use bfe_content_native::animation2::state::{Air, Direction, TumblePhase, TumblePose};
        let base = State::default();

        // Stand, sprint, jump, fall, land, jet all keep the blade lit.
        assert!(saber_global_on(&base, false, false));
        assert!(saber_global_on(&State { sprint: true, ..base }, false, false));
        for air in [Air::Jump, Air::Fall, Air::Land, Air::Jet] {
            assert!(saber_global_on(&State { air, ..base }, false, false));
        }

        // Crouch, roll, tumble, thrown-air, seat, and death extinguish the blade.
        assert!(!saber_global_on(&State { crouch: true, ..base }, false, false));
        assert!(!saber_global_on(&State { roll: Some(Direction::Forward), ..base }, false, false));
        assert!(!saber_global_on(&State { air: Air::Thrown, ..base }, false, false));
        let tumbling = State {
            tumble: Some(TumblePose {
                phase: TumblePhase::Thrown,
                front: true,
                bounce: false,
                fly_dir: 0,
                elapsed: 0.1,
                angle: 0.,
                heading: 0.,
            }),
            ..base
        };
        assert!(!saber_global_on(&tumbling, false, false));
        assert!(!saber_global_on(&State { seat: Some((1, 1, 0)), ..base }, false, false));
        assert!(!saber_global_on(&State { action: Action::Death, ..base }, false, false));

        // Active combo move keeps the blade lit unless tumbling, seated, or dead.
        assert!(saber_global_on(&State { crouch: true, ..base }, true, false));
        assert!(!saber_global_on(&tumbling, true, false));
        assert!(!saber_global_on(&State { action: Action::Death, ..base }, true, false));

        // While thrown in flight, the blade stays lit even if the wielder crouches or tumbles.
        assert!(saber_global_on(&State { crouch: true, ..base }, false, true));
        assert!(saber_global_on(&State { air: Air::Thrown, ..base }, false, true));
    }

    #[test]
    fn remote_and_bot_saber_wielders_follow_wire_posture_roll_and_blade_mask() {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{state::Tables, Archive, Character, Class};
        use bfe_presentation::network_layout::net_record as r;
        use bfe_sim::{
            combat::combo::LoopMode,
            movement::soldier::swbf2::RollDirection,
            wire::melee::MeleePose,
        };

        let mesh = json::parse(
            r#"{"bones":[{"name":"pivot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let bone = zero_hash::crc_hex("pivot");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for suffix in ["stand_idle", "crouch_idle", "sprint", "stand_attack"] {
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("cobalt_sabre_{suffix}")),
                "flags": 0,
                "offset": samples.len(),
                "frames": 2,
                "tracks": [bone]
            }));
            samples.extend([0f32, 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 0., 1., 0.]);
        }
        let meta = json::parse(
            &serde_json::json!({"fps": 10, "banks": {"cobalt": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &serde_json::json!({
                "weapons": [
                    {
                        "AnimationBank": "sabre",
                        "comboBindings": [{
                            "combo": "quad",
                            "bank": "cobalt_sabre",
                            "mode": "melee",
                            "stateAnimations": {
                                "IDLE": [],
                                "STRIKE": [{"key": "Animation", "name": "stand_attack", "playback": "once"}]
                            },
                            "clipTiming": {
                                "stand_attack": {
                                    "bank": "cobalt",
                                    "crc": zero_hash::crc_hex("cobalt_sabre_stand_attack"),
                                    "frames": 2,
                                    "fps": 10
                                }
                            }
                        }]
                    },
                    {"AnimationBank": "sabre"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            r#"{"quad":{"states":[
                {"values":["IDLE"],"children":[]},
                {"values":["STRIKE"],"children":[{"key":"Animation","values":["stand_attack"]}]}
            ]}}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "duelist",
            &def,
            &["cobalt".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &machines).unwrap();
        let class = Class {
            name: "duelist".into(),
            side: String::new(),
            model: String::new(),
            animation,
            tables,
        };
        assert!(!class.tables.has_alert(0), "combo weapon has no alert stance");
        assert!(!class.tables.has_alert(1), "secondary saber-stance weapon has no alert stance");

        let mut clocks = network::Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 100.;

        // Stand idle with two rear blades masked off (quad-blade idle) via wire MeleePose only.
        let idle_pose = MeleePose {
            state: 0,
            origin: 10.,
            loop_mode: LoopMode::Wrap,
            clip_len: 1.0,
            blades_off: 0b1100,
            reaction: None,
            swing_turn: 0.,
        };
        let mut s = clocks.state(&row, 10, 0, &class);
        if !class.tables.has_alert(0) {
            s.alert = false;
        }
        network::published_combo(&mut s, &idle_pose);
        assert!(!s.alert);
        assert!(!class.tables.combo_active(0, s.combo.unwrap()));
        assert!(saber_global_on(&s, false, false));
        assert_eq!(s.blades_off, 0b1100);

        // Crouching via wire posture turns all blades off globally.
        row[r::POSTURE] = 1.;
        let mut crouched = clocks.state(&row, 20, 0, &class);
        network::published_combo(&mut crouched, &idle_pose);
        assert!(!saber_global_on(&crouched, false, false));

        // Rolling via wire soldier display turns blades off even while posture stands.
        row[r::POSTURE] = 0.;
        let mut rolling = clocks.state(&row, 30, 0, &class);
        network::movement(&mut rolling, false, Some((RollDirection::Left, 0.1, 0.5)));
        network::published_combo(&mut rolling, &idle_pose);
        assert!(!saber_global_on(&rolling, false, false));

        // Force-push airborne state (wire state 3) turns blades off while in hand, stays lit if thrown.
        row[r::STATE] = 3.;
        let mut pushed = clocks.state(&row, 40, 0, &class);
        network::published_combo(&mut pushed, &idle_pose);
        assert!(!saber_global_on(&pushed, false, false));
        assert!(saber_global_on(&pushed, false, true));

        // Active strike combo (all 4 blades unmasked) lights every blade even if posture crouches.
        row[r::STATE] = 0.;
        row[r::POSTURE] = 1.;
        let strike_pose = MeleePose { state: 1, origin: 50., blades_off: 0, ..idle_pose };
        let mut striking = clocks.state(&row, 50, 0, &class);
        network::published_combo(&mut striking, &strike_pose);
        let active = class.tables.combo_active(0, striking.combo.unwrap());
        assert!(active);
        assert!(saber_global_on(&striking, active, false));
        assert_eq!(striking.blades_off, 0);
    }

    #[test]
    fn own_ahead_swbf2_state_drives_sprint_roll_and_tumble_immediately_while_remote_stays_authoritative() {
        use bfe_content_native::animation2::state::{Direction, State, TumblePhase};
        use bfe_sim::movement::soldier::swbf2::{
            body::Display as SoldierDisplay, Roll, RollDirection, State as Swbf2State, Tumble,
            TumblePhase as SimTumblePhase,
        };
        use bfe_sim::wire::melee::TumblePose as WireTumblePose;

        // Predicted own state is mid-roll + sprinting, while delayed server display is still idle.
        let mut own_swbf2 = Swbf2State {
            energy: 100.0,
            exhausted: false,
            sprint_time: Some(0.25),
            roll: Some(Roll {
                direction: RollDirection::Forward,
                elapsed: 0.12,
            }),
            land_cooldown: 0.0,
            unsupported_time: None,
            jump_count: 2,
            tumble: None,
        };
        let delayed_server = SoldierDisplay {
            max_health: None,
            energy: 100.0,
            sprint: false,
            exhausted: false,
            roll: None,
        };
        let mut own_state = State::default();
        own_state.jump_count = own_swbf2.jump_count;
        network::movement(
            &mut own_state,
            own_swbf2.sprint_time.is_some(),
            own_swbf2.roll.map(|r| (r.direction, r.elapsed, 0.5)),
        );
        assert!(own_state.sprint);
        assert_eq!(own_state.jump_count, 2);
        assert_eq!(own_state.roll, Some(Direction::Forward));
        assert_eq!(own_state.phase_time, Some(0.12));
        assert!(!saber_global_on(&own_state, false, false), "predicted own roll retracts saber at once");

        // Remote player with delayed server display stays strictly on authoritative display.
        let mut remote_state = State::default();
        network::movement(
            &mut remote_state,
            delayed_server.sprint,
            delayed_server.roll.map(|(d, start, _)| (d, f64::from(100u32.saturating_sub(start) + 1) / 60., 0.5)),
        );
        assert!(!remote_state.sprint && remote_state.roll.is_none());

        // Remote tumble replays from COMBAT_DISPLAY rev 3 without receiver.powers.
        let wire_tumble = WireTumblePose {
            phase: SimTumblePhase::GetUp as u8,
            flags: 1,
            origin: 100.0,
            angle_origin: 0.0,
            spin_rate: 0.0,
            heading: 0.3,
        };
        let (elapsed, angle, heading) = wire_tumble.at(115.0);
        assert!((elapsed - 0.25).abs() < 1e-12);
        assert_eq!(angle, 0.0);
        assert!((heading - 0.3).abs() < 1e-6);

        // Own predicted tumble overrides stale wire tumble when present, and clears immediately when None.
        let own_tumble = Tumble {
            phase: SimTumblePhase::Recover,
            elapsed: 0.2,
            air_time: 0.0,
            angle: 0.0,
            spin_rate: 0.0,
            front: true,
            bounce: false,
            fly_dir: 0,
            heading_offset: 0.0,
            cycle_phase: 0.0,
            dead: false,
        };
        own_swbf2.tumble = Some(own_tumble);
        assert_eq!(own_swbf2.tumble.unwrap().phase as u8, TumblePhase::Recover as u8);
        own_swbf2.tumble = None;
        assert!(own_swbf2.tumble.is_none());
    }

    #[test]
    fn weapon_fire_point_follows_posed_attach_joint_and_hides_when_dead_or_hidden() {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{state::Tables, Archive, Character, Class};
        use bfe_content_native::geometry::Geometry;

        let mesh = json::parse(
            r#"{"bones":[{"name":"hp_weapons","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let bone = zero_hash::crc_hex("hp_weapons");
        let clip_crc = zero_hash::crc_hex("cobalt_rifle_stand_idle");
        let samples = [0f32, 0., 0., 1., 0.25, 1.30, 0.40, 0., 0., 0., 1., 0.25, 1.30, 0.40];
        let meta = json::parse(
            &serde_json::json!({
                "fps": 10,
                "banks": {"cobalt": {"clips": [{
                    "crc": clip_crc,
                    "flags": 0,
                    "offset": 0,
                    "frames": 2,
                    "tracks": [bone]
                }]}}
            })
            .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"rifle"}]}"#).unwrap();
        let animation = Character::bind(
            "trooper",
            &def,
            &["cobalt".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class {
            name: "trooper".into(),
            side: String::new(),
            model: String::new(),
            animation,
            tables,
        };
        let prepared = assets::Prepared {
            light: crate::online::unit_light::UnitLight::new(&bfe_content::Value::Null, None),
            chairs: Vec::new(),
            saber_glow: None,
            models: vec![assets::Model {
                class,
                registry: 7,
                bone_names: vec!["hp_weapons".into()],
                attach_joint: Some(0),
                geometry: Geometry {
                    buffers: Vec::new(),
                    attributes: Vec::new(),
                    vertices: 0,
                    indices: Vec::new(),
                    groups: Vec::new(),
                },
                materials: Vec::new(),
                parts: Vec::new(),
                cloth: Vec::new(),
                addon: None,
                gear: vec![assets::Loadout {
                    registry: 11,
                    mounts: Vec::new(),
                    fire_point: Some([0.05, 0.10, 0.60]),
                }],
            }],
        };
        let mut chars = Characters::headless(prepared).unwrap();
        let unit = (42, 1);
        let mut state = State::default();
        state.position = [10.0, 2.0, 20.0];
        state.tick = 10;
        chars.publish(unit, 0, state);
        chars.shown = 10.0;

        assert_eq!(chars.class_registry(unit), Some(7));
        let p = chars.weapon_fire_point_world(unit, 11, None).expect("live weapon fire point");
        assert!((p[0] - 10.30).abs() < 1e-4, "x={}", p[0]);
        assert!((p[1] - 3.40).abs() < 1e-4, "y={}", p[1]);
        assert!((p[2] - 21.00).abs() < 1e-4, "z={}", p[2]);

        // Hidden own soldier (first-person/scoped) suppresses 3P fire point.
        chars.hidden_own = Some(unit);
        assert!(chars.weapon_fire_point_world(unit, 11, None).is_none());
        chars.hidden_own = None;

        // An exposed remote terminal places the body at the chair without
        // assigning a network vehicle seat. Its soldier gun is stowed.
        let i = *chars.leases.get(&unit).unwrap();
        let mut frame = Matrix4::default();
        frame.make_translation(25., 4., -7.);
        chars.slots[i].seat = Some(SeatPlacement { frame, animal: false, quaternion: Quaternion::default() });
        assert_eq!(chars.feet_world(unit), Some([25., 4., -7.]));
        assert!(chars.weapon_fire_point_world(unit, 11, None).is_none());
        chars.slots[i].seat = None;
        assert_eq!(chars.feet_world(unit), Some(state.position));

        // Dead soldier suppresses 3P fire point.
        state.tick = 11;
        state.action = Action::Death;
        chars.publish(unit, 0, state);
        chars.shown = 11.0;
        assert!(chars.weapon_fire_point_world(unit, 11, None).is_none());
    }

    fn flag_carrier() -> (Characters, (u32, u32)) {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{state::Tables, Archive, Character, Class};
        use bfe_content_native::geometry::Geometry;
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"bone_pelvis","parent":-1,"local":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,1.0,0,1]},
                {"name":"bone_ribcage","parent":0,"local":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0.48,-0.02,1]},
                {"name":"bone_l_foot","parent":0,"local":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,-0.9,0,1]},
                {"name":"bone_r_foot","parent":0,"local":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,-0.7,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let clip_crc = zero_hash::crc_hex("flagtest_rifle_stand_idle");
        let pelvis_crc = zero_hash::crc_hex("bone_pelvis");
        let samples = [0f32, 0., 0., 1., 0., 1.0, 0., 0., 0., 0., 1., 0., 1.0, 0.];
        let meta = json::parse(
            &serde_json::json!({
                "fps": 10,
                "banks": {"flagtest": {"clips": [{
                    "crc": clip_crc,
                    "flags": 0,
                    "offset": 0,
                    "frames": 2,
                    "tracks": [pelvis_crc]
                }, {
                    "crc": zero_hash::crc_hex("flagtest_rifle_stand_shoot_full"),
                    "flags": 0,
                    "offset": 0,
                    "frames": 2,
                    "tracks": [pelvis_crc]
                }]}}
            })
            .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"rifle"}]}"#).unwrap();
        let animation = Character::bind(
            "carrier",
            &def,
            &["flagtest".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class {
            name: "carrier".into(),
            side: String::new(),
            model: String::new(),
            animation,
            tables,
        };
        let prepared = assets::Prepared {
            light: crate::online::unit_light::UnitLight::new(&bfe_content::Value::Null, None),
            chairs: Vec::new(),
            saber_glow: None,
            models: vec![assets::Model {
                class,
                registry: 3,
                bone_names: vec!["bone_pelvis".into(), "bone_ribcage".into(), "bone_l_foot".into(), "bone_r_foot".into()],
                attach_joint: None,
                geometry: Geometry {
                    buffers: Vec::new(),
                    attributes: Vec::new(),
                    vertices: 0,
                    indices: Vec::new(),
                    groups: Vec::new(),
                },
                materials: Vec::new(),
                parts: Vec::new(),
                cloth: Vec::new(),
                addon: None,
                gear: Vec::new(),
            }],
        };
        let mut chars = Characters::headless(prepared).unwrap();
        let unit = (9, 1);
        let state = State {
            position: [5.0, 0.0, -2.0],
            tick: 4,
            ..State::default()
        };
        chars.publish(unit, 0, state);
        chars.shown = 4.0;
        (chars, unit)
    }

    #[test]
    fn foot_heights_follow_the_shown_body_and_first_person_has_none() {
        let (mut chars, id) = flag_carrier();
        chars.publish(id, 0, State { position: [5., 12., -2.], tick: 5, ..State::default() });
        chars.shown = 5.;
        let [left, right] = chars.foot_heights(id).unwrap();
        assert!((left - 0.1).abs() < 1e-5 && (right - 0.3).abs() < 1e-5, "{left} {right}");
        assert!(chars.foot_heights((id.0, id.1 + 1)).is_none());
        chars.hidden_own = Some(id);
        assert!(chars.foot_heights(id).is_none());
    }

    #[test]
    fn a_stealth_field_switched_on_plays_the_soldiers_fire_clip() {
        use crate::online::replay::{invented_content, Replay, StealthDevice};
        let dir = std::env::temp_dir().join(format!("bfe-client-stealth-body-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        let (mut chars, _) = flag_carrier();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.own.id, receiver.own.generation, receiver.own.class, receiver.own.alive) = (5., 1., 3, true);
        let ids = [(5, 1), (20, 2)];
        let mut frame = |tick: f64, own, other| {
            replay.set_test_stealth(3, StealthDevice { def: 0, weapon: 9, channel: 0 }, own);
            receiver.own.tick = tick;
            for (slot, (id, life)) in ids.into_iter().enumerate() {
                let mut row = [0.; r::STRIDE];
                row[r::KIND] = f64::from(k::SOLDIER);
                (row[r::ID], row[r::GENERATION], row[r::CLASS_ID]) = (f64::from(id), f64::from(life), 3.);
                (row[r::HEALTH], row[r::TICK]) = (100., tick);
                receiver.set_test_row(slot, row);
            }
            receiver.set_test_cloaks(0, if other { &[(20, 2, 0, 2)] } else { &[] });
            chars.present_records(&receiver, Some(&replay), None, false);
            receiver.publications.clear();
            ids.map(|id| chars.slots[*chars.leases.get(&id).unwrap()].actor.state_at(tick).action == Action::Fire)
        };
        assert_eq!(frame(10., false, false), [false, false]);
        assert_eq!(frame(11., true, false), [true, false], "his own press");
        assert_eq!(frame(12., false, true), [true, true], "another soldier's, as reported");
        drop(content);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_zoomed_sight_keeps_the_players_own_weapon_raised_in_the_chase_view() {
        use crate::online::replay::{invented_content, Replay};
        let dir = std::env::temp_dir().join(format!("bfe-client-zoom-stance-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let replay = Replay::new(&content).unwrap();
        let (mut chars, _) = flag_carrier();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.own.id, receiver.own.generation, receiver.own.class, receiver.own.alive) = (5., 1., 3, true);
        let ids = [(5, 1), (20, 2)];
        let mut frame = |tick: u32, zoom: f64| {
            (receiver.own.tick, receiver.own.zoom) = (f64::from(tick), zoom);
            for (slot, (id, life)) in ids.into_iter().enumerate() {
                let mut row = [0.; r::STRIDE];
                row[r::KIND] = f64::from(k::SOLDIER);
                (row[r::ID], row[r::GENERATION], row[r::CLASS_ID]) = (f64::from(id), f64::from(life), 3.);
                (row[r::HEALTH], row[r::TICK]) = (100., f64::from(tick));
                receiver.set_test_row(slot, row);
            }
            chars.present_records(&receiver, Some(&replay), None, false);
            receiver.publications.clear();
            ids.map(|id| chars.slots[*chars.leases.get(&id).unwrap()].actor.state_at(f64::from(tick)).alert)
        };
        assert_eq!(frame(10, 1.), [false, false], "at rest");
        for tick in 11..400 {
            assert_eq!(frame(tick, 2.5), [true, false], "zoomed at {tick}");
        }
        // It comes down 2.5 s after the zoom ends.
        for tick in 400..549 {
            assert_eq!(frame(tick, 1.), [true, false], "{tick}");
        }
        assert_eq!(frame(549, 1.), [false, false]);
        drop(content);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn space_flag_indicator_uses_network_seats_until_the_exit_pose_is_shown() {
        use crate::local::space::{Counts, History};
        use crate::online::flags::{carried_world, worn, Flags};
        use crate::online::space_receiver::{OnlineSpace, SpaceClientMeta};
        use bfe_sim::battle::ctf::FlagSight;
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::space::{bounds::SpaceBounds, SpaceClientData};
        use bfe_sim::wire::{buffered::Encoder, space, PositionBounds};

        let (mut chars, unit) = flag_carrier();
        let mut flags = Flags::empty();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.space = Some(History::new(Counts { fighters: 1, ..Default::default() }));
        let mut flag = FlagSight {
            team: 0,
            position: [8., 1., -2.],
            carrier: Some((3, 1)),
            dropped: false,
            home_in: None,
            map_icon: None,
            map_scale: None,
            geometry: None,
        };
        let marker = |flags: &mut Flags, receiver: &Receiver, chars: &mut Characters, flag: &FlagSight| {
            let carrier = flag.carrier.map(|_| unit);
            let left_behind = flags.left_behind(0, receiver, chars, carrier, flag);
            Flags::indicator_world(receiver, chars, carrier, left_behind, flag)
        };
        // The drawn flag, where no hull carries it.
        let model = |flags: &mut Flags, receiver: &Receiver, chars: &mut Characters, flag: &FlagSight| {
            let left_behind = flags.left_behind(0, receiver, chars, Some(unit), flag);
            let world = carried_world(None, worn(chars.carrier_pose(unit, None), left_behind), flag.position, [0.; 3]);
            [12, 13, 14].map(|i| world.elements[i] as f32)
        };
        // Instant Action hides enclosed pilots but still samples their live bodies.
        chars.hidden_crew.push(unit);
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [5., 2.25, -2.]);
        chars.hidden_crew.clear();

        let data = SpaceClientData {
            bounds: SpaceBounds::from_world_json(&bfe_content::Value::Null),
            world_anims: Default::default(),
            profiles: vec![Default::default()],
            pads: vec![],
            fighter_pad_indices: vec![0],
            fighter_slots: 1,
            buildings: vec![],
            turret_buildings: vec![],
            doors: vec![],
            weapon_hashes: vec![],
        };
        receiver.space_online = Some(Box::new(OnlineSpace::new(
            SpaceClientMeta::from_client_data(data, None), PositionBounds::LEGACY,
        )));
        let seats = |receiver: &mut Receiver, tick, entries: &[space::SeatEntry]| {
            let mut payload = space::REVISION.to_le_bytes().to_vec();
            space::write_seats(entries, &mut payload).unwrap();
            let field = WireField {
                id: f64::from(space::SEATS_FIELD_ID),
                schema: f64::from(space::FIGHTER_SCHEMA),
                generation: 1.,
                payload,
            };
            let snapshot = WireSnapshot { tick, epoch: 1., slots: vec![], world: vec![field] };
            let mut encoder = Encoder::new(8);
            for part in encoder.encode(&snapshot, None, 3., PositionBounds::LEGACY.width()).unwrap() {
                receiver.message(false, part, tick * 1000. / 60.);
            }
            assert_eq!(receiver.error(), None);
            assert_eq!(receiver.swbf2_summary_tick(), tick);
        };
        let pilot = space::SeatEntry { unit_slot: unit.0 as u16, is_chair: false, seat: 0, mount_index: 0 };
        seats(&mut receiver, 6., &[space::SeatEntry { is_chair: true, ..pilot }]);
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [5., 2.25, -2.]);
        seats(&mut receiver, 9., &[pilot]);
        assert!(receiver.is_space_seated(unit.0));
        flag.position = [80., 20., 40.];
        // An available pilot hull wins even while the latest flag sample is ahead.
        use crate::local::space::{Frame, Hull, Pose};
        let history = receiver.space.as_mut().unwrap();
        let pose = |x| Pose { position: [x, 0., 0.], rotation: [0., 0., 0., 1.], ..Default::default() };
        let mut frame = Frame { tick: 12, prev_tick: Some(9), ..Default::default() };
        frame.hulls.push(Hull { pilot_unit: Some(unit.0), previous: pose(10.), current: pose(20.), ..Default::default() });
        history.publish(&mut frame);
        receiver.clock.shown = 10.5;
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [15., 2.35, 0.]);
        receiver.space.as_mut().unwrap().reset();
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [80., 22.35, 40.]);
        seats(&mut receiver, 12., &[space::SeatEntry { seat: 1, ..pilot }]);
        flag.position = [90., 0., 50.];
        let (landed, calls) = bfe_test_alloc::measure_thread(|| marker(&mut flags, &receiver, &mut chars, &flag));
        assert_eq!(calls, 0);
        assert_eq!(landed, [90., 2.35, 50.]);

        // The seat field can arrive first. A long move cuts the animation
        // history as soon as the soldier's position record arrives.
        seats(&mut receiver, 15., &[]);
        assert!(!receiver.is_space_seated(unit.0));
        flag.position = [94., 0., 50.];
        // A completed snapshot between draws can confirm the frozen
        // boarding position with a newer tick before the exit row arrives.
        chars.publish(unit, 0, State { position: [5., 0., -2.], tick: 14, ..State::default() });
        chars.shown = 14.;
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [94., 2.35, 50.]);
        assert_eq!(model(&mut flags, &receiver, &mut chars, &flag), [94., 0., 50.]);
        chars.publish(unit, 0, State { position: flag.position, tick: 15, discontinuity: true, ..State::default() });
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [94., 2.25, 50.]);

        // A short exit interpolates. Keep the marker off the old sample
        // until the display clock reaches the exit, but only for this life.
        seats(&mut receiver, 18., &[pilot]);
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [94., 2.35, 50.]);
        seats(&mut receiver, 21., &[]);
        flag.position = [96., 0., 50.];
        // The display can still show the pilot while the seat list has
        // already cleared. Remember this exit even if another packet arrives.
        let mut frame = Frame { tick: 18, prev_tick: Some(15), ..Default::default() };
        frame.hulls.push(Hull { pilot_unit: Some(unit.0), previous: pose(10.), current: pose(20.), ..Default::default() });
        receiver.space.as_mut().unwrap().publish(&mut frame);
        receiver.clock.shown = 16.5;
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [15., 2.35, 0.]);
        receiver.space.as_mut().unwrap().reset();
        seats(&mut receiver, 22., &[]);
        chars.publish(unit, 0, State { position: flag.position, tick: 21, ..State::default() });
        chars.shown = 18.;
        assert_eq!(chars.feet_world(unit), Some([95., 0., 50.]));
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [96., 2.35, 50.]);
        assert_eq!(model(&mut flags, &receiver, &mut chars, &flag), [96., 0., 50.]);
        chars.shown = 21.;
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [96., 2.25, 50.]);
        let worn = model(&mut flags, &receiver, &mut chars, &flag);
        assert!(worn.iter().zip([96., 1.48, 49.98]).all(|(a, b)| (a - b).abs() < 1e-4), "{worn:?}");
        seats(&mut receiver, 24., &[pilot]);
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [96., 2.35, 50.]);
        seats(&mut receiver, 27., &[]);
        let next = (unit.0, unit.1 + 1);
        chars.publish(next, 0, State { position: [97., 0., 50.], tick: 24, ..State::default() });
        assert!(!flags.left_behind(0, &receiver, &chars, Some(next), &flag));
        assert_eq!(Flags::indicator_world(&receiver, &mut chars, Some(next), false, &flag), [97., 2.25, 50.]);
        // A joining player first sees him seated, then the snapshot that cuts
        // his move away from the boarding pose is lost.
        let mut flags = Flags::empty();
        seats(&mut receiver, 30., &[space::SeatEntry { unit_slot: next.0 as u16, ..pilot }]);
        chars.publish(next, 0, State { position: [97., 0., 50.], tick: 30, ..State::default() });
        assert!(flags.left_behind(0, &receiver, &chars, Some(next), &flag));
        // He gets out, boards again and gets out before any of it is drawn.
        for tick in [33., 36., 39.] {
            seats(&mut receiver, tick, if tick == 36. { std::slice::from_ref(&pilot) } else { &[] });
            assert!(flags.left_behind(0, &receiver, &chars, Some(next), &flag));
        }
        chars.publish(next, 0, State { position: [150., 0., 50.], tick: 39, ..State::default() });
        chars.shown = 38.;
        assert!(flags.left_behind(0, &receiver, &chars, Some(next), &flag));
        chars.shown = 39.;
        assert!(!flags.left_behind(0, &receiver, &chars, Some(next), &flag));
        flag.carrier = None;
        flag.dropped = true;
        assert_eq!(marker(&mut flags, &receiver, &mut chars, &flag), [96., 0.95, 50.]);
    }

    #[test]
    fn carrier_pose_attaches_to_ribcage_or_named_bone_and_hides_in_first_person() {
        let (mut chars, unit) = flag_carrier();

        // Default attaches to bone_ribcage (y = 1.48, z = -2.02).
        let rib = chars.carrier_pose(unit, None).expect("ribcage pose");
        assert!(rib.attached && !rib.hidden);
        assert!((rib.matrix.elements[12] - 5.0).abs() < 1e-4);
        assert!((rib.matrix.elements[13] - 1.48).abs() < 1e-4);
        assert!((rib.matrix.elements[14] - (-2.02)).abs() < 1e-4);

        // Explicit SoldierAttachBone overrides to bone_pelvis (y = 1.0, z = -2.0).
        let pel = chars.carrier_pose(unit, Some("bone_pelvis")).expect("pelvis pose");
        assert!(pel.attached && !pel.hidden);
        assert!((pel.matrix.elements[13] - 1.0).abs() < 1e-4);

        // Own first-person view marks the carrier hidden; 3P / other players / spectators see it.
        chars.hidden_own = Some(unit);
        assert!(chars.carrier_pose(unit, None).unwrap().hidden);
        chars.hidden_own = None;
        assert!(!chars.carrier_pose(unit, None).unwrap().hidden);
    }

    #[test]
    fn arc_charge_state_tracks_predicted_own_and_remote_wire_and_clears_on_end() {
        let holds = [0., 3.0];
        // Local predicted charge ramps immediately and ignores stale 0 on wire.
        assert_eq!(
            arc_charge_state(false, false, true, Some(Some((1, 1.5, 3.0))), 1, Some(1), 0., &holds),
            (1.5, 3.0)
        );
        // Local release or cancel clears immediately even while wire still carries stale charge.
        assert_eq!(
            arc_charge_state(false, false, true, Some(None), 1, Some(1), 63., &holds),
            (0., 1.)
        );
        // Switching away from the caster weapon clears immediately.
        assert_eq!(
            arc_charge_state(false, false, true, Some(Some((2, 1.0, 3.0))), 1, Some(1), 63., &holds),
            (0., 1.)
        );
        // Remote soldier reads replicated charge step when holding the caster.
        assert_eq!(
            arc_charge_state(false, false, false, None, 1, Some(1), 42., &holds),
            (2.0, 3.0)
        );
        // Dead or seated clears immediately.
        assert_eq!(
            arc_charge_state(true, false, true, Some(Some((1, 2.0, 3.0))), 1, Some(1), 63., &holds),
            (0., 1.)
        );
        assert_eq!(
            arc_charge_state(false, true, false, None, 1, Some(1), 63., &holds),
            (0., 1.)
        );
    }

    #[test]
    fn late_leased_remote_hero_inherits_active_swbf2_throw_and_does_not_restart_after_catch() {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{state::Tables, Archive, Character, Class};
        use bfe_content_native::geometry::Geometry;
        use bfe_sim::wire::thrown::{Launch, Throw};

        let mesh = json::parse(
            r#"{"bones":[{"name":"hp_weapons","parent":-1,"local":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,1.2,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let bone = zero_hash::crc_hex("hp_weapons");
        let clip_crc = zero_hash::crc_hex("cobalt_sabre_stand_idle");
        let samples = [0f32, 0., 0., 1., 0., 1.2, 0., 0., 0., 0., 1., 0., 1.2, 0.];
        let meta = json::parse(
            &serde_json::json!({
                "fps": 10,
                "banks": {"cobalt": {"clips": [{
                    "crc": clip_crc,
                    "flags": 0,
                    "offset": 0,
                    "frames": 2,
                    "tracks": [bone]
                }]}}
            })
            .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"sabre"}]}"#).unwrap();
        let animation = Character::bind(
            "jedi",
            &def,
            &["cobalt".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class {
            name: "jedi".into(),
            side: String::new(),
            model: String::new(),
            animation,
            tables,
        };
        let prepared = assets::Prepared {
            light: crate::online::unit_light::UnitLight::new(&bfe_content::Value::Null, None),
            chairs: Vec::new(),
            saber_glow: None,
            models: vec![assets::Model {
                class,
                registry: 5,
                bone_names: vec!["hp_weapons".into()],
                attach_joint: Some(0),
                geometry: Geometry {
                    buffers: Vec::new(),
                    attributes: Vec::new(),
                    vertices: 0,
                    indices: Vec::new(),
                    groups: Vec::new(),
                },
                materials: Vec::new(),
                parts: Vec::new(),
                cloth: Vec::new(),
                addon: None,
                gear: vec![assets::Loadout {
                    registry: 11,
                    mounts: vec![assets::Mount {
                        joint: 0,
                        parts: Vec::new(),
                        edges: vec![assets::Edge {
                            emitter: saber::Emitter { socket: three::Matrix4::default(), width: 0.08, length: 1. },
                            color: [0, 0, 255, 255],
                            trail: Some([0, 0, 255, 128]),
                            turn_on_time: 0.,
                            texture: None,
                            own: false,
                        }],
                    }],
                    fire_point: None,
                }],
            }],
        };
        let mut chars = Characters::headless(prepared).unwrap();
        let mut receiver = Receiver::new(serde_json::json!({}));
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        receiver.own.id = 99.;
        receiver.own.generation = 1.;
        let launch = Launch {
            tick: 100.,
            origin: [0., 1.5, 1.],
            direction: [0., 0., 1.],
            speed: 24.,
            out_time: 0.25,
            return_time: 0.25,
            rotation_rate: 4.,
            release: [0., 1.2, 0.2],
        };
        // Populate retained throw state without pushing to transient publications (late-lease / missed delta).
        receiver.set_test_swbf2_throw(12, 3, Throw { press: Some(85.), launch: Some(launch) });

        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::SOLDIER as f64;
        row[r::ID] = 12.;
        row[r::GENERATION] = 3.;
        row[r::CLASS_ID] = 5.;
        row[r::HEALTH] = 100.;
        row[r::WEAPON] = 11.;
        row[r::TICK] = 106.;
        receiver.set_test_row(0, row);
        receiver.clock.shown = 106.;
        chars.present_records(&receiver, None, None, false);

        let slot_idx = *chars.leases.get(&(12, 3)).expect("remote hero leased");
        assert!(
            chars.slots[slot_idx].thrown.matrix_at(106.).is_some(),
            "late-leased remote hero must show active thrown saber from retained receiver state"
        );

        // Once the replay finishes at tick 135 (after 0.25s out + 0.25s back = 30 ticks),
        // keeping the same launch in receiver.swbf2_throw must NOT restart the replay.
        let mut trails = 0;
        for t in 107..=150 {
            row[r::TICK] = f64::from(t);
            receiver.set_test_row(0, row);
            receiver.clock.shown = f64::from(t);
            chars.present_records(&receiver, None, None, false);
            let blade = chars.blade_shown((12, 3), false).expect("the hero holds a saber");
            assert!(blade.flying || t >= 130, "in flight at {t}");
            trails += u32::from(blade.flying && blade.trail.is_some());
            // The last of the flight fades behind the caught blade, and nothing is left of it after.
            assert!(t < 144 || blade.trail.is_none(), "{t}: {blade:?}");
        }
        assert!(trails >= 20, "the slash follows the saber out and back, not {trails} frames");
        assert!(
            chars.slots[slot_idx].thrown.matrix_at(150.).is_none(),
            "finished throw must not restart while receiver still retains the completed launch"
        );
    }
}
