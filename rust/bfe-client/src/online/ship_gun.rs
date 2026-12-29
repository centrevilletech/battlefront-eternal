//! The ship gun a joined player works from its chair, run on his own commands
//! by the server's own aim and fire steps. His gun, its shots and its report
//! follow his aim at once; the server's copy of a shot already shown is not
//! shown again. What a shot hits stays the server's to say.
use crate::local::{flight_view::OwnSpaceOverride, space::{Chair, Frame}};
use bfe_sim::{
    space::{
        combat::{SpaceOrdnancePool, SpaceRng},
        local::{terminal::{advance_chair_aim, chair_aim_direction}, PilotControls},
        objects::{aim_turret_toward, step_turret_fire, SpaceTurretState, PROVISIONAL_TURRET_MUZZLE_PAD},
    },
    wire::space::OwnChairState,
};
use std::collections::VecDeque;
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
    life: u32,
    state: SpaceTurretState,
    weapon: u32,
    /// The last tick whose trigger was run.
    tick: u32,
    stamps: VecDeque<Stamp>,
}

pub(crate) struct ShipGun {
    gun: Option<Gun>,
    shots: VecDeque<Shot>,
    serial: u32,
    rng: SpaceRng,
    pool: SpaceOrdnancePool,
}

impl Default for ShipGun {
    fn default() -> Self {
        Self {
            gun: None,
            shots: VecDeque::with_capacity(64),
            serial: 0,
            rng: SpaceRng::new(Default::default()),
            pool: SpaceOrdnancePool::new(16),
        }
    }
}

impl ShipGun {
    pub fn leave(&mut self) {
        self.gun = None;
    }

    /// Takes the server's word on the gun as it stood after `tick`. The gun is
    /// ahead of it by the commands still on their way, so only what differed
    /// at that tick is put right.
    pub fn confirm(&mut self, own: &OwnChairState, life: u32, tick: u32, class: &SpaceTurretState, chair: &Chair) {
        if !self.gun.as_ref().is_some_and(|g| g.chair.building == chair.building && g.life == life) {
            self.gun = Some(Gun {
                chair: *chair,
                life,
                state: class.clone(),
                weapon: audio_control::swbf2::zero_hash(&class.weapon.name),
                tick: 0,
                stamps: VecDeque::with_capacity(128),
            });
        }
        let gun = self.gun.as_mut().unwrap();
        let (heat, cooldown) = (f64::from(own.heat), f64::from(own.cooldown));
        gun.stamps.retain(|s| s.tick >= tick);
        if let Some(at) = gun.stamps.front().copied().filter(|s| s.tick == tick) {
            let shots = i32::from(own.shots_fired.wrapping_sub(at.shots as u16) as i16);
            let (heat, cooldown) = (heat - at.heat, cooldown - at.cooldown);
            for s in &mut gun.stamps {
                s.shots = s.shots.wrapping_add_signed(shots);
                s.heat += heat;
                s.cooldown += cooldown;
            }
            gun.state.shots_fired = gun.state.shots_fired.wrapping_add_signed(shots);
            gun.state.heat = (gun.state.heat + heat).clamp(0., 1.);
            gun.state.clock.cooldown = (gun.state.clock.cooldown + cooldown).max(0.);
        } else if tick > gun.tick {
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
        let Some(gun) = &mut self.gun else { return };
        let t = &mut gun.state;
        advance_chair_aim(wish, held.turret_look, held.turret_turn,
            [t.yaw_min, t.yaw_max], [t.pitch_min, t.pitch_max], [t.turn_rate, t.pitch_rate], dt);
        let (_, along) = aim_turret_toward(t, &GUN_SPACE, chair_aim_direction(*wish, &GUN_SPACE), dt);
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
        if gun.stamps.len() == gun.stamps.capacity() {
            gun.stamps.pop_front();
        }
        gun.stamps.push_back(Stamp { tick, shots: t.shots_fired, heat: t.heat, cooldown: t.clock.cooldown });
    }

    /// The gun's yaw and pitch before and after its last tick.
    pub fn turn(&self) -> Option<[[f64; 2]; 2]> {
        self.gun.as_ref().map(|g| [[g.state.prev_yaw, g.state.prev_pitch], [g.state.yaw, g.state.pitch]])
    }

    /// The gun where `frame` places it, while `own` is its player's view.
    pub fn placed(&self, own: Option<&OwnSpaceOverride>, frame: &Frame, alpha: f64) -> Option<Placed<'_>> {
        let Some(OwnSpaceOverride::Chair { chair, .. }) = own else { return None };
        self.gun.as_ref()?;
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

    /// The shot the server's launch of `weapon` within `ticks` at `origin` answers.
    pub fn answered(&self, weapon: u32, ticks: [u32; 2], origin: [f64; 3]) -> Option<u32> {
        self.shots.iter()
            .filter(|s| s.weapon == weapon && s.tick + ANSWER_TICKS >= ticks[0] && s.tick <= ticks[1] + ANSWER_TICKS)
            .map(|s| (s, (0..3).map(|k| (self.at(s)[k] - origin[k]).powi(2)).sum::<f64>()))
            .filter(|(_, far)| *far <= ANSWER_REACH * ANSWER_REACH)
            .min_by(|(a, near), (b, far)| a.tick.abs_diff(ticks[1]).cmp(&b.tick.abs_diff(ticks[1])).then(near.total_cmp(far)))
            .map(|(s, _)| s.serial)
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
