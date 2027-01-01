//! One surface step per presented frame. Geometry and the clocks are shared by
//! the two eyes. Submersion and mirror admission are evaluated for each lens.
use crate::{online::replay::Collision, scene::View, water_host::WaterHost};
use bfe_environment::{
    layout::{
        surface as lim, surface_command as cmd, surface_command_kind as kind,
        surface_frame as input, surface_result as out,
    },
    shore::Queries,
    surface_math::V8,
    surface_policy::Policy,
    surfaces::Phase,
};
use bfe_render::cameras::layout::shader_frame as camera;
use bfe_sim::{collision::spheres::Gathered, units::water::WaterState};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

type Soldier = (u32, [f64; 3], [f64; 3]);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Quality {
    Low,
    #[default]
    High,
    Ultra,
}

impl Quality {
    fn from_scale(scale: f64) -> Self {
        if scale == 0. {
            Self::Low
        } else if scale == 1. {
            Self::Ultra
        } else {
            Self::High
        }
    }

    pub(super) fn limits(self) -> (f64, f64) {
        match self {
            Self::Low => (0., 512.),
            Self::High => (0.5, 1024.),
            Self::Ultra => (1., 2048.),
        }
    }
}

/// A dry cell can be below the water plane. The underside of a surface uses
/// height alone, but the screen effect also needs the map's horizontal test.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Mode {
    pub quality: Quality,
    pub ocean: bool,
    pub shore: f64,
    pub rings: bool,
    pub level: f64,
}

impl Mode {
    pub(super) fn underwater(self, state: &WaterState, [x, y, z]: [f64; 3]) -> (bool, bool) {
        let submerged = y < self.level && state.over(x, z);
        let low = self.quality == Quality::Low;
        (submerged && low, submerged && !low && !self.ocean)
    }
}

/// Admitted once per map, including the live groundReach correction already
/// applied by the scene. The policy only borrows its scratch during planning.
pub(super) struct Source {
    pub state: WaterState,
    pub far: f64,
    pub water_far: f64,
    pub ground: [f32; 4],
    /// Whether its near water takes the scene's fog (a 2005 battle).
    pub near_fog: bool,
    pub tint: [f32; 4],
    pub policy: RefCell<Policy>,
}

impl Source {
    pub(super) fn new(state: &WaterState, data: &Value, far: f64, tint: [f64; 4]) -> Self {
        let mut policy = Policy::default();
        policy.configure(data);
        let look = &data["look"];
        let ground = &look["groundReach"];
        let ground = if ground.as_array().is_some_and(|v| v.len() == 4) {
            std::array::from_fn(|i| {
                ground[i].as_f64().filter(|v| v.is_finite()).unwrap_or(0.) as f32
            })
        } else {
            [0.; 4]
        };
        Self {
            state: state.clone(),
            near_fog: look["nearFog"].as_bool().unwrap_or(false),
            far,
            water_far: look["FarSceneRange"][0].as_f64().unwrap_or(0.),
            ground,
            tint: tint.map(|v| v as f32),
            policy: RefCell::new(policy),
        }
    }
}

#[derive(Default)]
pub(crate) struct Frame {
    /// Same sampling preference as the other tiled map materials.
    pub(crate) anisotropy: u16,
    pub(super) ripple: Option<usize>,
    pub(super) published: Option<Box<Published>>,
}

pub(super) struct Published {
    pub source: Rc<Source>,
    pub mode: Mode,
    pub phase: Phase,
    pub previous_wave: f32,
    pub views: [Option<(View, [u32; 2])>; 2],
    previous_time: Option<f64>,
    wakes: Vec<Wake>,
    shore: Option<ShoreScratch>,
}

struct ShoreScratch {
    gathered: Gathered,
    terrain: Vec<u32>,
}

struct Wake {
    id: u32,
    elapsed: f64,
    seen: bool,
}

impl Published {
    pub(super) fn new(source: Source, config: &[f64]) -> Self {
        let mut phase = Phase::new(false);
        phase.config.copy_from_slice(config);
        Self {
            source: Rc::new(source),
            mode: Mode::default(),
            phase,
            previous_wave: 0.,
            previous_time: None,
            views: [None; 2],
            wakes: Vec::with_capacity(lim::WADERS),
            shore: None,
        }
    }

    pub(super) fn prepare(&mut self, view: &View, soldiers: &[Soldier]) {
        let size = std::array::from_fn(|i| (view.values[camera::RESOLUTION + i] as u32).max(1));
        self.views = [Some((*view, size)), None];
        let dt = step(&mut self.previous_time, view.values[camera::TIME]);
        self.previous_wave = self.phase.result[out::WAVE] as f32;
        let phase = &mut self.phase;
        contacts(phase, &mut self.wakes, &self.source.state, dt, soldiers);
        let f = &mut phase.frame;
        f[input::DT] = dt;
        f[input::LEVEL] = self.mode.level;
        f[input::EYE..input::EYE + 3].copy_from_slice(&view.values[camera::EYE..camera::TIME]);
        let v = &view.values[camera::VIEW..];
        f[input::FORWARD..input::FORWARD + 3].copy_from_slice(&[-v[2], -v[6], -v[10]]);
        f[input::SUN..input::SUN + 3].copy_from_slice(&view.sun_direction());
        f[input::OCEAN] = f64::from(self.mode.ocean);
        f[input::SHORE_QUALITY] = if self.mode.ocean { 0. } else { self.mode.shore };
    }
}

impl Frame {
    /// The live texture table preserves library IDs. Static captures have no
    /// moving soldiers and need no wake texture.
    pub(crate) fn set_ripple(&mut self, image: Option<usize>) {
        self.ripple = image;
    }

    pub(crate) fn publish(
        &mut self,
        view: &View,
        host: Option<&WaterHost>,
        soldiers: &[Soldier],
        collision: Option<(&Collision, u32)>,
    ) {
        let Some(host) = host else {
            self.published = None;
            return;
        };
        let (state, data, config, far, tint) = host.surface_source();
        let water = self.published.get_or_insert_with(|| {
            let source = Source::new(state, data, far, tint);
            Box::new(Published::new(source, config))
        });
        let (scale, rings, shore) = host.surface_quality();
        water.mode = Mode {
            quality: Quality::from_scale(scale),
            ocean: !host.flat(),
            rings,
            shore: if collision.is_some() { shore } else { 0. },
            level: state.level(),
        };
        water.prepare(view, soldiers);
        if let Some((owner, world)) =
            collision.filter(|_| water.phase.frame[input::SHORE_QUALITY] > 0.)
        {
            // Only active shoreline needs the tile cache and polygon scratch.
            // Retain both across settings changes, even when the sea takes over.
            let phase = &mut water.phase;
            let scratch = water.shore.get_or_insert_with(|| {
                phase.shore = bfe_environment::shore::Shore::new(true);
                let mut gathered = Gathered::default();
                gathered.reserve(256, 16);
                gathered.prepare_dense(&owner.borrow().state, world as usize, 16);
                ShoreScratch {
                    gathered,
                    terrain: Vec::with_capacity(lim::SHORE_TRIANGLES),
                }
            });
            let mut queries =
                host.shore_queries((owner, world), &mut scratch.gathered, &mut scratch.terrain);
            phase.update::<V8, _>(&mut queries);
        } else {
            water.phase.update::<V8, _>(&mut Dry);
        }
    }

    /// Supply actual XR render extents (or the desktop render size) before
    /// the mirror pass. Looking up these views never advances the phase.
    pub(crate) fn set_views(
        &mut self,
        view: &View,
        eyes: Option<&[View; 2]>,
        sizes: [[u32; 2]; 2],
    ) {
        if let Some(water) = &mut self.published {
            water.views = match eyes {
                Some(pair) => std::array::from_fn(|i| Some((pair[i], sizes[i]))),
                None => [Some((*view, sizes[0])), None],
            };
        }
    }

    pub(crate) fn result(&self) -> Option<&[f64]> {
        self.published.as_ref().map(|p| p.phase.result.as_slice())
    }

    pub(crate) fn time(&self) -> f64 {
        self.result().map_or(0., |r| r[out::TIME])
    }

    pub(crate) fn ocean(&self) -> bool {
        self.published.as_ref().is_some_and(|p| p.mode.ocean)
    }

    pub(crate) fn underwater(&self, eye: [f64; 3]) -> (bool, bool) {
        self.published
            .as_ref()
            .map_or((false, false), |p| p.mode.underwater(&p.source.state, eye))
    }

    pub(in crate::graphics::world) fn audit(&self) -> Value {
        let Some(water) = self.published.as_deref() else {
            return Value::Null;
        };
        let eye = water.views[0].as_ref().map(|(view, _)| {
            let eye = std::array::from_fn(|i| view.values[camera::EYE + i]);
            self.underwater(eye)
        });
        // Read only the published phase. Capturing an audit must not step a
        // clock or choose a different pair of frames for the second eye.
        let r = &water.phase.result;
        let waders = r[out::WADERS..out::STORM_FLASH]
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|row| row[3] > 0.)
            .count();
        serde_json::json!({
            "level": water.mode.level,
            "quality": format!("{:?}", water.mode.quality),
            "ocean": water.mode.ocean,
            "nearFar": [water.source.far, water.source.water_far],
            "groundReach": water.source.ground,
            "underwater": eye,
            "surfaceTime": r[out::TIME],
            "wave": r[out::WAVE],
            "normalFrames": &r[out::NORMAL_A..=out::NORMAL_MIX],
            "bumpFrames": &r[out::BUMP_A..=out::BUMP_MIX],
            "maskFrames": &r[out::MASK_A..=out::MASK_MIX],
            "waders": waders,
            "wakeQuads": r[out::QUADS] as usize,
            "ringsEnabled": water.mode.rings,
            "shoreTiles": water.phase.shore.tiles(),
            "shorePatches": water.phase.shore.count,
        })
    }
}

fn step(previous: &mut Option<f64>, clock: f64) -> f64 {
    if !clock.is_finite() {
        *previous = None;
        return 0.;
    }
    previous
        .replace(clock)
        .map_or(0., |old| (clock - old).clamp(0., 8. / 60.))
}

/// Mirror WaterHost::soldiers' birth order and speed-dependent interval. Keep
/// the clocks sorted by stable ID, independent of changing replica slot order.
fn contacts(
    phase: &mut Phase,
    wakes: &mut Vec<Wake>,
    state: &WaterState,
    dt: f64,
    soldiers: &[Soldier],
) {
    let level = state.level();
    let mut count = 0;
    let mut dropped = 0;
    let mut push = |row: [f64; cmd::STRIDE]| {
        if count == lim::COMMANDS {
            dropped += 1;
            return;
        }
        phase.commands[count * cmd::STRIDE..][..cmd::STRIDE].copy_from_slice(&row);
        count += 1;
    };
    for wake in wakes.iter_mut() {
        wake.seen = false;
    }
    for &(id, feet, velocity) in soldiers {
        if !(level > feet[1] && state.over(feet[0], feet[2]))
            || !feet.into_iter().chain(velocity).all(f64::is_finite)
        {
            continue;
        }
        let mut row = [0.; cmd::STRIDE];
        row[cmd::KIND] = kind::WADER;
        row[cmd::ID] = f64::from(id) + 1.;
        row[cmd::POSITION..cmd::POSITION + 3].copy_from_slice(&feet);
        row[cmd::VELOCITY..cmd::VELOCITY + 3].copy_from_slice(&velocity);
        row[cmd::DEPTH] = level - feet[1];
        push(row);

        let index = match wakes.binary_search_by_key(&id, |w| w.id) {
            Ok(i) => i,
            Err(i) if wakes.len() < lim::WADERS => {
                wakes.insert(
                    i,
                    Wake {
                        id,
                        elapsed: 0.,
                        seen: true,
                    },
                );
                i
            }
            Err(_) => continue,
        };
        let wake = &mut wakes[index];
        wake.seen = true;
        wake.elapsed += dt;
        let speed2 = velocity.iter().map(|v| v * v).sum::<f64>();
        let interval = 1. / (0.3 * speed2 + 4.);
        if wake.elapsed > interval && speed2 > 0. {
            wake.elapsed = (wake.elapsed - interval).min(interval);
            let mut ripple = [0.; cmd::STRIDE];
            ripple[cmd::KIND] = kind::RIPPLE;
            for i in 0..3 {
                ripple[cmd::POSITION + i] = feet[i] + velocity[i] * 0.03;
                ripple[cmd::VELOCITY + i] = velocity[i];
            }
            ripple[cmd::HAS_VELOCITY] = 1.;
            ripple[cmd::LIFE] = 2.;
            ripple[cmd::RADIUS] = 0.25;
            push(ripple);
        }
    }
    wakes.retain(|w| w.seen);
    phase.frame[input::COMMAND_START] = 0.;
    phase.frame[input::COMMANDS] = count as f64;
    phase.frame[input::COMMAND_DROPPED] = f64::from(dropped);
}

struct Dry;
impl Queries for Dry {
    fn triangles(&mut self, _: f64, _: f64, _: f64, _: &mut [f64]) -> usize {
        0
    }
    fn exposed(&mut self, _: f64, _: f64, _: f64) -> bool {
        false
    }
}
