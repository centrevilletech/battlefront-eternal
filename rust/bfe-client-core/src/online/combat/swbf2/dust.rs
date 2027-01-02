//! Camera-relative dust streaks from the world's SpaceDust effect.
use super::{authored_json, BattleContent, Matrix4, Vector3};
use crate::local::space::{Frame, History};
use crate::render_bridge::Bridge;
use bfe_render::effects as draw;
use bfe_sim::space::flight::SpaceFlightState;
use jsrt::Mulberry32;
use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Settings {
    spawn_distance: f64,
    max_random_side_offset: f64,
    center_dead_zone_radius: f64,
    min_particle_scale: f64,
    max_particle_scale: f64,
    spawn_delay: f64,
    reference_speed: f64,
    dust_particle_speed: f64,
    speed_particle_min_length: f64,
    speed_particle_max_length: f64,
    particle_length_min_speed: f64,
    particle_length_max_speed: f64,
}
struct Mote {
    position: Vector3,
    axis: Vector3,
    width: f64,
    left: f64,
}
struct Field {
    settings: Settings,
    motes: Vec<Mote>,
    previous: Option<Vector3>,
    fraction: f64,
    random: Mulberry32,
}
impl Field {
    fn new(settings: Settings) -> Option<Self> {
        if settings.spawn_distance <= 0.
            || settings.spawn_delay <= 0.
            || settings.reference_speed <= 0.
        {
            return None;
        }
        // Crossing the full field at reference speed bounds the number born before the oldest exit.
        let capacity = (2. * settings.spawn_distance
            / (settings.reference_speed * settings.spawn_delay))
            .ceil()
            .clamp(1., 1024.) as usize;
        Some(Self {
            settings,
            motes: Vec::with_capacity(capacity),
            previous: None,
            fraction: 0.,
            random: Mulberry32::from_seed_u32(1),
        })
    }
    fn reset(&mut self) {
        self.motes.clear();
        self.previous = None;
        self.fraction = 0.;
        self.random = Mulberry32::from_seed_u32(1);
    }
    /// Moves the dust on. New streaks come by the craft's `velocity`; the eye only says where.
    fn advance(&mut self, eye: Vector3, velocity: Vector3, dt: f64) -> f64 {
        let Some(previous) = self.previous.replace(eye) else {
            return 0.;
        };
        if dt <= 0. || !dt.is_finite() {
            return 0.;
        }
        let s = &self.settings;
        let mut moved = eye;
        if moved.sub(&previous).length() > s.spawn_distance {
            // A camera cut.
            self.motes.clear();
            self.fraction = 0.;
            return 0.;
        }
        let drift = s.dust_particle_speed.max(0.);
        self.motes.retain_mut(|p| {
            p.left -= dt;
            p.position.add_scaled_vector(&p.axis, drift * dt);
            p.left > 0.
        });
        let speed = velocity.length();
        if speed <= 0. || !speed.is_finite() {
            return 0.;
        }
        let mut direction = velocity;
        direction.multiply_scalar(1. / speed);
        let interval = s.spawn_delay * s.reference_speed / speed;
        let due = self.fraction + dt / interval;
        self.fraction = due.fract();
        let births = (due.floor() as usize).min(self.motes.capacity() - self.motes.len());
        let mut right = Vector3::default();
        let reference = if direction.y.abs() < 0.99 {
            Vector3::new(0., 1., 0.)
        } else {
            Vector3::new(1., 0., 0.)
        };
        right.cross_vectors(&direction, &reference).normalize();
        let mut up = Vector3::default();
        up.cross_vectors(&right, &direction);
        let outer = s.max_random_side_offset.max(0.);
        let inner = s.center_dead_zone_radius.clamp(0., outer);
        let mut axis = direction;
        axis.multiply_scalar(-1.);
        for i in (0..births).rev() {
            // Backdate each birth within this draw, including the movement of its spawning plane.
            let age = (self.fraction + i as f64) * interval;
            let angle = self.random.next_f64() * std::f64::consts::TAU;
            let radius =
                (inner * inner + self.random.next_f64() * (outer * outer - inner * inner)).sqrt();
            let width = s.min_particle_scale
                + (s.max_particle_scale - s.min_particle_scale) * self.random.next_f64();
            let left = 2. * s.spawn_distance / (speed + drift) - age;
            if left > 0. {
                let mut position = eye;
                position
                    .add_scaled_vector(&direction, s.spawn_distance - (speed + drift) * age)
                    .add_scaled_vector(&right, radius * angle.cos())
                    .add_scaled_vector(&up, radius * angle.sin());
                self.motes.push(Mote {
                    position,
                    axis,
                    width,
                    left,
                });
            }
        }
        speed
    }
    fn length(&self, speed: f64) -> f64 {
        let s = &self.settings;
        let span = s.particle_length_max_speed - s.particle_length_min_speed;
        let t = if span > 0. {
            ((speed - s.particle_length_min_speed) / span).clamp(0., 1.)
        } else {
            0.
        };
        s.speed_particle_min_length
            + t * (s.speed_particle_max_length - s.speed_particle_min_length)
    }
}

/// The forward speed past which a craft raises dust for its gunners, in metres a second.
const GUNNER_SPEED: f64 = 20.;

/// The craft the camera belongs to in this frame.
struct Ride {
    /// Its slot, its life, and the seat (None for a spectator who follows it).
    seat: (usize, u32, Option<u8>),
    velocity: Vector3,
    /// Whether it flies fast enough to raise the dust: its own MinSpeed, or a fixed forward speed for a gunner.
    raises: bool,
}

impl Ride {
    /// `watched` is a spectator's view: the craft he follows, if any. None for a player, who sees dust only from
    /// his own seat in a craft: not on foot, at a ship's gun or at the spawn screen.
    fn of(frame: Option<&Frame>, watched: Option<Option<(usize, u32)>>) -> Option<Self> {
        let frame = frame?;
        let craft = match watched {
            Some(watched) => watched.and_then(|(id, life)| frame.hulls.iter().find(|h| h.id == id && h.generation == life)),
            None => frame.mount.and_then(|id| frame.hulls.iter().find(|h| h.id == id)),
        }?;
        // A parked craft goes nowhere, whatever carries it.
        let [x, y, z] = if craft.state == SpaceFlightState::Landed { [0.; 3] } else { craft.velocity };
        let velocity = Vector3::new(x, y, z);
        let gunner = watched.is_none() && frame.gunner_aim.is_some();
        let raises = if gunner {
            let [x, y, z, w] = craft.current.rotation;
            let mut forward = Vector3::new(0., 0., 1.);
            forward.apply_quaternion(&super::Quaternion::new(x, y, z, w));
            velocity.dot(&forward) > GUNNER_SPEED
        } else {
            velocity.length() + 1e-4 >= craft.min_speed
        };
        let seat = watched.is_none().then(|| frame.cockpit.map_or(u8::from(gunner), |c| c.seat));
        Some(Self { seat: (craft.id, craft.generation, seat), velocity, raises })
    }
}

pub(super) struct SpaceDust {
    field: Field,
    /// The craft of the last frame. Its `raises` stays set once it has flown fast enough, until the camera leaves
    /// that seat: the dust lasts while the craft slows down to land.
    ride: Option<Ride>,
    batch: u32,
    data: usize,
}

impl super::MissionEffects {
    pub(crate) fn dust_camera(&mut self, receiver: &super::Receiver, watched: Option<Option<(usize, u32)>>, aboard: bool) {
        if let Some(dust) = &mut self.dust {
            dust.camera(receiver.space.as_ref(), receiver.clock.shown, watched, aboard);
        }
    }
    pub(crate) fn space_dust_batch(&self) -> Option<u32> {
        self.dust.as_ref().map(|dust| dust.batch)
    }
}

impl SpaceDust {
    pub fn new(
        battle: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        at: &mut usize,
    ) -> Result<Option<Self>, String> {
        let Some(image) = battle.map["spaceDustImage"].as_u64() else {
            return Ok(None);
        };
        let raw = battle
            .visual_effects()
            .get("spaceDust")
            .ok_or("missing space dust settings")?;
        let settings = match serde_json::from_value(authored_json(raw)) {
            Ok(settings) => settings,
            Err(e) => {
                eprintln!("Skipping mission space dust: {e}");
                return Ok(None);
            }
        };
        let Some(field) = Field::new(settings) else {
            return Ok(None);
        };
        let capacity = field.motes.capacity();
        let texture = *textures
            .get(image as usize)
            .ok_or("invalid space dust image")?;
        let batch = bridge.effect_batch(
            bfe_render::effect_layout::CPU as u32,
            1,
            false,
            texture as i32,
            capacity as u32,
            -1,
            &[],
        )?;
        bridge.fx_batch_interleaved(batch);
        let data = *at;
        *at += capacity * 21;
        bridge.r.effects.reserve(*at);
        Ok(Some(Self { field, ride: None, batch, data }))
    }
    pub fn reset(&mut self) {
        self.ride = None;
        self.field.reset();
    }
    fn camera(&mut self, history: Option<&History>, shown: f64, watched: Option<Option<(usize, u32)>>, aboard: bool) {
        let frame = history.and_then(|space| match watched {
            Some(Some(_)) => space.sample(shown).map(|(frame, _)| frame),
            None if aboard => space.latest(),
            _ => None,
        });
        self.ride(frame, watched);
    }
    /// Follows the camera's craft (see [`Ride::of`]). Another seat, craft or life starts without dust.
    fn ride(&mut self, frame: Option<&Frame>, watched: Option<Option<(usize, u32)>>) {
        let mut ride = Ride::of(frame, watched);
        match (&self.ride, &mut ride) {
            (Some(last), Some(ride)) if last.seat == ride.seat => ride.raises |= last.raises,
            (None, _) => {}
            _ => self.reset(),
        }
        self.ride = ride;
    }
    pub fn frame(&mut self, bridge: &mut Bridge, camera: &[f64], dt: f64) {
        let Some(ride) = self.ride.as_ref().filter(|ride| ride.raises) else {
            return;
        };
        let velocity = ride.velocity;
        let Some(view) = camera.get(16..32) else {
            return;
        };
        let mut world = Matrix4::default();
        world.elements.copy_from_slice(view);
        world.invert();
        let m = &world.elements;
        let speed = self.field.advance(Vector3::new(m[12], m[13], m[14]), velocity, dt);
        let length = self.field.length(speed) as f32;
        let draws = bridge.r.effects.input[draw::IN_DRAWS] as usize;
        let count = self.field.motes.len();
        if count == 0 || draws >= draw::MAX_DRAWS {
            return;
        }
        let data = &mut bridge.r.effects.data[self.data..self.data + count * 21];
        for (out, p) in data.chunks_exact_mut(21).zip(&self.field.motes) {
            out.copy_from_slice(&[
                p.position.x as f32,
                p.position.y as f32,
                p.position.z as f32,
                1.,
                1.,
                1.,
                1.,
                p.width as f32,
                0.,
                length,
                1.,
                p.axis.x as f32,
                p.axis.y as f32,
                p.axis.z as f32,
                1.,
                0.,
                0.,
                0.,
                0.,
                1.,
                1.,
            ]);
        }
        let row = &mut bridge.r.effects.input[draw::DRAW_AT + draws * draw::DRAW_STRIDE..]
            [..draw::DRAW_STRIDE];
        row.fill(0.);
        row[..6].copy_from_slice(&[
            draw::KIND_BATCH as f64,
            self.batch as f64,
            count as f64,
            0.,
            self.data as f64,
            count as f64,
        ]);
        row[draw::DRAW_KEY + 1] = 10.;
        row[draw::DRAW_KEY + 5] = self.batch as f64;
        bridge.r.effects.input[draw::IN_DRAWS] = (draws + 1) as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::space::Hull;

    /// The player in slot 3's pilot seat, that craft moving at `velocity`, with a faster craft near.
    fn piloting(velocity: [f64; 3]) -> Frame {
        let hull = |id, velocity| {
            let mut hull = Hull { id, generation: 1, velocity, min_speed: 40., state: SpaceFlightState::Flying, ..Default::default() };
            hull.current.rotation = [0., 0., 0., 1.];
            hull
        };
        Frame { mount: Some(3), hulls: vec![hull(1, [0., 0., 90.]), hull(3, velocity)], ..Default::default() }
    }
    fn gunning(velocity: [f64; 3]) -> Frame {
        Frame { gunner_aim: Some([[0., 0., 1.]; 2]), ..piloting(velocity) }
    }
    fn dust() -> SpaceDust {
        let settings = Settings { spawn_distance: 90., spawn_delay: 0.05, reference_speed: 30., ..Default::default() };
        SpaceDust { field: Field::new(settings).unwrap(), ride: None, batch: 0, data: 0 }
    }
    /// A second of `frame` as `watched` sees it with the camera moving; how many streaks there are then.
    fn second(dust: &mut SpaceDust, frame: &Frame, watched: Option<Option<(usize, u32)>>) -> usize {
        for i in 0..60 {
            dust.ride(Some(frame), watched);
            if let Some(ride) = dust.ride.as_ref().filter(|ride| ride.raises) {
                let velocity = ride.velocity;
                dust.field.advance(Vector3::new(0., 0., f64::from(i) * 0.5), velocity, 1. / 60.);
            }
        }
        dust.field.motes.len()
    }

    #[test]
    fn only_the_seat_of_a_craft_in_flight_shows_dust() {
        let mut dust = dust();
        assert_eq!(second(&mut dust, &Frame { mount: None, ..piloting([0., 0., 90.]) }, None), 0, "on foot or at the spawn screen");
        assert_eq!(second(&mut dust, &piloting([0., 0., 25.]), None), 0, "below the craft's own MinSpeed");
        let flying = second(&mut dust, &piloting([0., 40., 0.]), None);
        assert!(flying > 0);
        assert!(second(&mut dust, &piloting([0., 0., 25.]), None) >= flying, "kept while the craft slows down to land");
        assert_eq!(second(&mut dust, &Frame { mount: None, ..piloting([0., 0., 25.]) }, None), 0, "gone with the seat");
        // A gunner's goes by the craft's way ahead, not by its MinSpeed.
        assert_eq!(second(&mut dust, &gunning([60., 0., 19.]), None), 0);
        assert!(second(&mut dust, &gunning([0., 0., 21.]), None) > 0);
    }

    #[test]
    fn another_seat_craft_or_life_starts_without_dust() {
        let slow = [0., 0., 10.];
        let mut other = piloting(slow);
        other.mount = Some(1);
        other.hulls[0].velocity = slow;
        let mut reborn = piloting(slow);
        reborn.hulls[1].generation = 2;
        // Each follows a flight directly, with no frame out of the seat between.
        for (what, next) in [("gunner's seat", gunning(slow)), ("craft", other), ("life", reborn)] {
            let mut dust = dust();
            assert!(second(&mut dust, &piloting([0., 0., 60.]), None) > 0);
            assert_eq!(second(&mut dust, &next, None), 0, "another {what}");
        }
        let mut dust = dust();
        assert!(second(&mut dust, &gunning([0., 0., 30.]), None) > 0);
        assert_eq!(second(&mut dust, &piloting([0., 0., 30.]), None), 0, "from the gun to the controls, below MinSpeed");
    }

    #[test]
    fn a_landed_craft_makes_no_new_dust_however_the_camera_moves() {
        let (mut dust, mut parked) = (dust(), dust());
        assert!(second(&mut dust, &piloting([0., 0., 60.]), None) > 0);
        let mut landed = piloting([0., 0., 60.]);
        landed.hulls[1].state = SpaceFlightState::Landed;
        for _ in 0..4 {
            second(&mut dust, &landed, None);
        }
        assert!(dust.field.motes.is_empty(), "the last streaks pass and none follow");
        assert_eq!(second(&mut parked, &landed, None), 0);
    }

    #[test]
    fn dust_follows_the_drawn_camera_through_a_switch_and_a_delayed_snapshot() {
        use crate::local::space::Counts;
        let mut history = History::new(Counts { fighters: 2, ..Default::default() });
        let mut shown = piloting([0., 0., 25.]);
        shown.tick = 3;
        history.publish(&mut shown);
        let mut latest = piloting([0., 0., 60.]);
        latest.tick = 6;
        latest.prev_tick = Some(3);
        latest.hulls[0].generation = 2;
        history.publish(&mut latest);
        let mut dust = dust();
        // Chase sees the displayed life; the next publication has already replaced it.
        dust.camera(Some(&history), 3., Some(Some((1, 1))), false);
        assert!(dust.ride.as_ref().is_some_and(|r| r.raises));
        dust.camera(Some(&history), 3., Some(Some((3, 1))), false);
        assert!(dust.ride.as_ref().is_some_and(|r| !r.raises));
        // The player's own view uses the latest seat, until a detached camera takes over.
        dust.camera(Some(&history), 3., None, true);
        assert!(dust.ride.as_ref().is_some_and(|r| r.raises));
        dust.camera(Some(&history), 3., None, false);
        assert!(dust.ride.is_none());
    }

    #[test]
    fn a_spectator_sees_the_dust_of_the_craft_he_follows_only() {
        let frame = Frame { mount: None, ..piloting([0., 0., 25.]) };
        let mut dust = dust();
        assert!(second(&mut dust, &frame, Some(Some((1, 1)))) > 0, "craft 1 flies at its speed");
        assert_eq!(second(&mut dust, &frame, Some(Some((3, 1)))), 0, "craft 3 does not");
        assert_eq!(second(&mut dust, &frame, Some(Some((1, 2)))), 0, "a life that is over");
        // The free camera, the map view, and a followed soldier: a replay's own seat does not count.
        assert_eq!(second(&mut dust, &piloting([0., 0., 60.]), Some(None)), 0);
    }

    #[test]
    fn travel_at_different_display_rates_gives_the_same_dust_before_a_camera_cut() {
        let sample = |frames| {
            let mut field = Field::new(Settings {
                spawn_distance: 95.,
                spawn_delay: 0.125,
                reference_speed: 8.,
                dust_particle_speed: 3.,
                max_random_side_offset: 12.,
                center_dead_zone_radius: 4.,
                ..Default::default()
            })
            .unwrap();
            for i in 0..=frames {
                field.advance(
                    Vector3::new(0., 0., i as f64 * 16. / frames as f64),
                    Vector3::new(0., 0., 16.),
                    1. / frames as f64,
                );
            }
            let mut depths: Vec<_> = field
                .motes
                .iter()
                .map(|p| [p.position.x, p.position.y, p.position.z])
                .collect();
            depths.sort_by(|a, b| a[2].total_cmp(&b[2]));
            field.advance(Vector3::new(0., 0., 240.), Vector3::new(0., 0., 16.), 1.);
            assert!(field.motes.is_empty());
            depths
        };
        let (a, b) = (sample(8), sample(128));
        assert_eq!(a.len(), 16);
        assert_eq!(a.len(), b.len());
        assert!(a
            .iter()
            .flatten()
            .zip(b.iter().flatten())
            .all(|(a, b)| (a - b).abs() < 1e-9));
    }
}
