//! The ship gun a joined player works from its chair, run on his own commands
//! by the server's own aim and fire steps. His gun, its shots and its report
//! follow his aim at once; the server's copy of a shot already shown is not
//! shown again. What a shot hits stays the server's to say.
use crate::local::{flight_view::OwnSpaceOverride, space::{Chair, Frame}};
use bfe_sim::{
    space::{
        combat::{SpaceOrdnancePool, SpaceRng},
        local::{terminal::{advance_chair_aim, chair_aim_direction}, PilotControls},
        objects::{aim_turret_toward, chair_yaw_wraps, step_turret_fire, SpaceTurretState, PROVISIONAL_TURRET_MUZZLE_PAD},
    },
    wire::space::OwnChairState,
};
use std::collections::{BTreeMap, VecDeque};
use three::{Matrix4, Vector3};

/// How far the server's shot may stand from the predicted one it answers: ticks, metres.
const ANSWER_TICKS: u32 = 8;
const ANSWER_REACH: f64 = 5.;
/// The gun's own space, where its aim and shots are predicted.
const GUN_SPACE: [f64; 16] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

/// A shot of the gun, in the gun's space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shot {
    pub serial: u32,
    pub tick: u32,
    pub weapon: u32,
    pub barrel: usize,
    pub tracer: bool,
    pub origin: [f64; 3],
    pub velocity: [f64; 3],
}

#[derive(Clone, Copy)]
struct Stamp {
    tick: u32,
    shots: u32,
    heat: f64,
    cooldown: f64,
}

struct Gun {
    chair: Chair,
    state: SpaceTurretState,
    weapon: u32,
    /// The last tick whose trigger was run.
    tick: u32,
}

pub(crate) struct ShipGun {
    guns: BTreeMap<usize, Gun>,
    active: Option<(usize, u32)>,
    stamps: VecDeque<Stamp>,
    shots: VecDeque<Shot>,
    serial: u32,
    rng: SpaceRng,
    pool: SpaceOrdnancePool,
}

impl ShipGun {
    /// Prepare the weapon strings, muzzle offsets and history before play.
    /// Switching seats during prediction must not allocate.
    pub fn new(meta: &super::space_receiver::SpaceClientMeta) -> Self {
        use bfe_sim::space::objects::SpaceTurretPilotType;
        let mut guns = BTreeMap::new();
        for b in &meta.data.buildings {
            let Some(state) = b.turret.as_ref().filter(|t| t.pilot_type == SpaceTurretPilotType::Remote) else { continue };
            let Some(t) = meta.turrets_by_building.get(&b.building_index) else { continue };
            guns.insert(b.building_index, Gun {
                chair: t.chair,
                state: state.clone(),
                weapon: audio_control::swbf2::zero_hash(&state.weapon.name),
                tick: 0,
            });
        }
        Self {
            guns,
            active: None,
            stamps: VecDeque::with_capacity(128),
            shots: VecDeque::with_capacity(64),
            serial: 0,
            rng: SpaceRng::new(Default::default()),
            pool: SpaceOrdnancePool::new(16),
        }
    }

    pub fn leave(&mut self) {
        self.active = None;
        self.shots.clear();
    }

    /// Takes the server's word on the gun as it stood after `tick`. The gun is
    /// ahead of it by the commands still on their way, so only what differed
    /// at that tick is put right.
    pub fn confirm(&mut self, own: &OwnChairState, life: u32, tick: u32) {
        let building = usize::from(own.turret_building);
        let Some(gun) = self.guns.get_mut(&building) else {
            self.leave();
            return;
        };
        let changed = self.active != Some((building, life));
        if changed {
            self.active = Some((building, life));
            self.shots.clear();
            self.stamps.clear();
            gun.state.clock = Default::default();
            gun.state.kick = Default::default();
            gun.state.warm_up = 0.;
            gun.state.trigger_was_held = false;
        }
        let (heat, cooldown) = (f64::from(own.heat), f64::from(own.cooldown));
        self.stamps.retain(|s| s.tick >= tick);
        if let Some(at) = self.stamps.front().copied().filter(|s| s.tick == tick) {
            let shots = i32::from(own.shots_fired.wrapping_sub(at.shots as u16) as i16);
            let (heat, cooldown) = (heat - at.heat, cooldown - at.cooldown);
            // Start from the server's latch, including a missed shot or a
            // refused one. Cooling unlocks the gun only at its threshold.
            gun.state.overheated = own.overheated;
            for s in &mut self.stamps {
                s.shots = s.shots.wrapping_add_signed(shots);
                s.heat += heat;
                s.cooldown += cooldown;
                if s.tick > tick {
                    if s.heat >= 1. {
                        gun.state.overheated = true;
                    } else if s.heat <= gun.state.weapon.heat_threshold {
                        gun.state.overheated = false;
                    }
                }
            }
            gun.state.shots_fired = gun.state.shots_fired.wrapping_add_signed(shots);
            gun.state.heat = (gun.state.heat + heat).clamp(0., 1.);
            gun.state.clock.cooldown = (gun.state.clock.cooldown + cooldown).max(0.);
        } else if changed || tick > gun.tick {
            gun.tick = tick;
            gun.state.shots_fired = own.shots_fired.into();
            gun.state.heat = heat;
            gun.state.clock.cooldown = cooldown;
        }
        if gun.tick == tick {
            gun.state.overheated = own.overheated;
        }
        [gun.state.yaw, gun.state.pitch] = [own.turret_yaw, own.turret_pitch];
        [gun.state.prev_yaw, gun.state.prev_pitch] = [own.turret_yaw, own.turret_pitch];
    }

    /// One tick of the gunner's controls: his aim `wish` moves and the gun turns
    /// after it at its own speed. A tick run before only turns it again.
    pub fn step(&mut self, tick: u32, wish: &mut [f64; 2], held: &PilotControls, dt: f64) {
        let Some((building, _)) = self.active else { return };
        let Some(gun) = self.guns.get_mut(&building) else { return };
        let t = &mut gun.state;
        let target = advance_chair_aim(wish, t.yaw, held,
            [t.yaw_min, t.yaw_max], [t.pitch_min, t.pitch_max], [t.turn_rate, t.pitch_rate], dt);
        let (_, along) = aim_turret_toward(t, &GUN_SPACE, chair_aim_direction(target, &GUN_SPACE), dt);
        if tick <= gun.tick {
            return;
        }
        gun.tick = tick;
        // A gun without marked barrels fires from its rim.
        let rim = std::array::from_fn(|k| gun.chair.center[k] + along[k] * (gun.chair.radius + PROVISIONAL_TURRET_MUZZLE_PAD));
        step_turret_fire(t, &GUN_SPACE, rim, along, 0, None, None, None, false,
            held.flight.fire_primary, dt, &mut self.rng, &mut self.pool);
        for round in self.pool.slots.iter_mut().filter(|r| r.active) {
            round.active = false;
            self.serial = self.serial.wrapping_add(1).max(1);
            if self.shots.len() == self.shots.capacity() {
                self.shots.pop_front();
            }
            self.shots.push_back(Shot {
                serial: self.serial,
                tick,
                weapon: gun.weapon,
                barrel: usize::from(round.beam_barrel) % t.muzzle_offsets.len().max(1),
                tracer: round.is_tracer,
                origin: round.position,
                velocity: round.velocity,
            });
        }
        if self.stamps.len() == self.stamps.capacity() {
            self.stamps.pop_front();
        }
        self.stamps.push_back(Stamp { tick, shots: t.shots_fired, heat: t.heat, cooldown: t.clock.cooldown });
    }

    /// The gun's yaw and pitch before and after its last tick.
    pub fn turn(&self) -> Option<[[f64; 2]; 2]> {
        let t = &self.guns.get(&self.active?.0)?.state;
        // Interpolate through the rear as the local view does. Only move the
        // start of the displayed turn, keeping the barrel's angle canonical.
        let mut previous = t.prev_yaw;
        let delta = t.yaw - previous;
        if chair_yaw_wraps([t.yaw_min, t.yaw_max]) && delta.abs() > std::f64::consts::PI {
            previous += std::f64::consts::TAU.copysign(delta);
        }
        Some([[previous, t.prev_pitch], [t.yaw, t.pitch]])
    }

    /// The gun where `frame` places it, while `own` is its player's view.
    pub fn placed(&self, own: Option<&OwnSpaceOverride>, frame: &Frame, alpha: f64) -> Option<Placed<'_>> {
        let Some(OwnSpaceOverride::Chair { chair, .. }) = own else { return None };
        if self.active?.0 != chair.building { return None }
        let elements = frame.placement(chair.instance, alpha).unwrap_or(chair.matrix);
        Some(Placed { shots: &self.shots, chair: *chair, base: Matrix4 { elements } })
    }
}

pub(crate) struct Placed<'a> {
    pub shots: &'a VecDeque<Shot>,
    pub chair: Chair,
    pub base: Matrix4,
}

impl Placed<'_> {
    /// The shots after `serial`, with their place in the world.
    pub fn since(&self, serial: u32) -> impl Iterator<Item = (Shot, [f64; 3], [f64; 3])> + '_ {
        self.shots.iter().filter(move |s| s.serial > serial).map(|s| (*s, self.at(s), self.along(s)))
    }

    fn at(&self, shot: &Shot) -> [f64; 3] {
        let [x, y, z] = shot.origin;
        let mut p = Vector3::new(x, y, z);
        p.apply_matrix4(&self.base);
        [p.x, p.y, p.z]
    }

    fn along(&self, shot: &Shot) -> [f64; 3] {
        let m = &self.base.elements;
        std::array::from_fn(|k| m[k] * shot.velocity[0] + m[4 + k] * shot.velocity[1] + m[8 + k] * shot.velocity[2])
    }
}

/// Launches already seen or heard, in world coordinates. A server report
/// can arrive after the player has left the chair or changed guns.
pub(crate) struct Reports {
    pub last: u32,
    pending: VecDeque<Shot>,
}

impl Default for Reports {
    fn default() -> Self {
        Self { last: 0, pending: VecDeque::with_capacity(64) }
    }
}

impl Reports {
    pub fn remember(&mut self, shot: Shot, origin: [f64; 3]) {
        if self.pending.len() == self.pending.capacity() {
            self.pending.pop_front();
        }
        self.pending.push_back(Shot { origin, ..shot });
    }

    /// A prediction can answer only one launch.
    pub fn take(&mut self, weapon: u32, ticks: [u32; 2], origin: [f64; 3]) -> Option<u32> {
        let (index, _) = self.pending.iter().enumerate()
            .filter(|(_, s)| s.weapon == weapon && s.tick >= ticks[0].saturating_sub(ANSWER_TICKS)
                && s.tick <= ticks[1].saturating_add(ANSWER_TICKS))
            .map(|(i, s)| (i, (0..3).map(|k| (s.origin[k] - origin[k]).powi(2)).sum::<f64>()))
            .filter(|(_, far)| *far <= ANSWER_REACH * ANSWER_REACH)
            .min_by(|(a, near), (b, far)| self.pending[*a].tick.abs_diff(ticks[1])
                .cmp(&self.pending[*b].tick.abs_diff(ticks[1])).then(near.total_cmp(far)))?;
        self.pending.remove(index).map(|s| s.serial)
    }
}
