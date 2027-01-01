//! Direct joins use the same camera selector and seat camera owner as the
//! page. The host contributes published hull matrices and collision queries;
//! obstruction, eye/chase selection, easing and lenses remain in Phase.
use super::{hulls::Hulls, receiver::Receiver, replay::Collision};
use bfe_presentation::{
    cameras::{
        lens::{Arms, Group, Lens},
        math::V8,
        Cast, Content, Phase,
    },
    layout::{camera_eye as eyes, camera_frame as f, camera_output as o, VERSION},
    network_layout::{net_kind as k, net_record as r},
};
use three::{Matrix4, Quaternion, Vector3};

/// How the battle turns the gun the player works, which its sight must slow.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turning {
    /// By the class speeds: keys and stick ask for a speed.
    Rates,
    /// By a server from before those speeds: only its keys turn it so.
    Servo,
    /// A ship's gun, worked from a chair.
    Chair,
}

mod infantry;
struct FootFov {
    first: f64,
    third: f64,
}

pub struct Cameras {
    owner: Phase,
    gunner: bfe_presentation::camera_effects::Gunner,
    turret_zoom: Option<super::turrets::Zoom>,
    collision: Collision,
    world: u32,
    ignored: i32,
    life: Option<(u32, u32, usize)>,
    remote_life: Option<(u16, u32, usize)>,
    body: Option<(f64, f64, usize)>,
    definitions: Vec<usize>,
    remote_defs: Vec<Option<(usize, [f64; 3], f64)>>,
    pub(super) recon_turns: Vec<(usize, super::replay::ReconTurn)>,
    remote_aim: Option<[f64; 3]>,
    foot_fovs: Vec<FootFov>,
    eye_heights: Vec<f64>,
    zoom_eyes: Vec<bool>,
    weapon_channels: Vec<usize>,
    pub eye_view: bool,
    pub scoped_eye: bool,
    was_dead: bool,
    death_serial: u32,
    death_hfov: f64,
    /// The deathCamera setting: Classic draws the original's rules, else Enhanced.
    pub death_classic: bool,
    /// The footCamera setting: Classic trails the 2004 soldier as the original does, else Enhanced.
    pub foot_classic: bool,
    /// The player's lens (the field of view settings): how every camera's
    /// horizontal angle becomes the drawn picture.
    pub lens: Lens,
    /// The weaponFieldOfView setting: first-person arms and weapon follow
    /// the on-foot scale; otherwise they keep the class's own angle.
    pub weapon_scales: bool,
    /// This frame's projection of first-person arms.
    pub arms: Arms,
    /// The open ends of the player's arms can be closed (`graphics/actors/sleeve.rs`).
    pub arms_close: bool,
    /// The drawn weapon is held like a launcher, its rear against the eye.
    pub arms_bazooka: bool,
    /// The hull and the turret the player sits in this frame.
    pub mounted: [Option<usize>; 2],
    killer: Option<(u32, u32, i32)>,
    killer_tick: f64,
    /// The 2005 side roll his camera motion belongs to.
    roll: super::first_person2::RollInput,
}
/// What DeathShot.frame reads from the bodies this client draws.
#[derive(Clone, Copy, Default)]
pub struct DrawnDeath {
    /// The dead player's ribcage bone.
    pub chest: Option<[f64; 3]>,
    /// The killer's actor root, while he is drawn.
    pub killer_feet: Option<[f64; 3]>,
    /// A creature holds the player; its flag selects the death view immediately.
    pub held_camera: Option<bool>,
}
struct Queries {
    collision: Collision,
    world: u32,
    ignored: i32,
    /// Nothing holds the camera in: a ship's gun stands on its own hull, which would pull
    /// the view behind it into the gun.
    open: bool,
}
impl Cast for Queries {
    fn cast(&mut self, origin: Vector3, direction: Vector3, far: f64, _: bool) -> Option<f64> {
        if self.open {
            return None;
        }
        let ray = bfe_sim::collision::Ray { ox: origin.x, oy: origin.y, oz: origin.z, dx: direction.x, dy: direction.y, dz: direction.z };
        self.collision.borrow_mut().ray_hit_masked(self.world, ray, far, self.ignored, bfe_content::collision::mask::SOLDIER).map(|(_, h)| h.distance)
    }
}
fn view_rotation(view: &crate::scene::View) -> Quaternion {
    let mut world = Matrix4::default();
    world.elements.copy_from_slice(&view.values[16..32]);
    world.invert();
    let mut rotation = Quaternion::default();
    rotation.set_from_rotation_matrix(&world);
    // Matrix round trips introduce small length errors. Feeding them back
    // through chase slerp amplifies them into a skewed, turning camera.
    rotation.normalize();
    rotation
}
fn zoom_first_person_released(weapon: &bfe_content::Value) -> bool {
    weapon.get("ZoomFirstPerson").is_some_and(|value| value.truthy())
}

fn zoom_first_person_swbf2(weapon: &bfe_content::Value) -> bool {
    match weapon.get("ZoomFirstPerson") {
        Some(bfe_content::Value::Bool(b)) => *b,
        other => bfe_content::odf::num(other, 0.) != 0.,
    }
}

fn zoom_first_person_for_family(family: bfe_family::GameFamily, weapon: &bfe_content::Value) -> bool {
    match family {
        bfe_family::GameFamily::Swbf1 => zoom_first_person_released(weapon),
        bfe_family::GameFamily::Swbf2 => zoom_first_person_swbf2(weapon),
    }
}

impl Cameras {
    pub fn new(content: &bfe_content_native::BattleContent, collision: Collision, world: u32) -> Result<Self, String> {
        let defs = content.defs()?;
        let mut cameras = Content::default();
        // constructs SoldierCamera with common.cameraMotions. These
        // curves belong to visual motion, never authority or prediction replay.
        for name in ["RollLeft", "RollRight", "StandToProne", "CrouchToProne", "ProneToStand", "CrouchToStand", "Land"] {
            let keys = content.content.battle.common.get("cameraMotions").and_then(|tables| tables.get(name));
            cameras.motions.push(match keys {
                Some(keys) => serde_json::from_value(bfe_content_native::loader::authored_json(keys))
                    .map_err(|error| format!("camera motion {name}: {error}"))?,
                None => Default::default(),
            });
        }
        let mut definitions = vec![usize::MAX; defs.registry.classes.len() + 1];
        let mut foot_fovs = Vec::new();
        let mut eye_heights = Vec::new();
        let mut body_scales = Vec::new();
        for class in &defs.classes {
            if let Some(id) = class.registry_id {
                definitions[id as usize] = cameras.definitions.len();
                // The chase camera pulls in toward a point inside a body of this size.
                body_scales.push((
                    cameras.definitions.len(),
                    bfe_content::odf::num(class.record.get("CollisionRootScale"), 1.),
                ));
                let def = bfe_sim::units::class::camera_def(&class.record);
                foot_fovs.push(FootFov { first: def.first, third: def.third });
                // Droideka.eyeHeight: the standing camera section's EyePointOffset.
                let eye_h = class
                    .record
                    .get("cameras")
                    .and_then(|cameras| cameras.get("STAND"))
                    .and_then(|stand| stand.get("EyePointOffset"))
                    .and_then(bfe_content::Value::as_array)
                    .and_then(|a| a.get(1))
                    .map_or(1.8, |v| bfe_content::js::to_number(Some(v)));
                eye_heights.push(eye_h);
                cameras.definitions.push(def);
            }
        }
        let mut remote_defs = vec![None; defs.registry.combat.len() + 1];
        let mut recon_turns = Vec::new();
        for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
            if def.get("base").and_then(bfe_content::Value::as_str) != Some("droid") {
                continue;
            }
            let (cam_def, eye, zoom_min) = remote_definition(def);
            if !def.get("GuidedMissile").is_some_and(bfe_content::Value::truthy) {
                recon_turns.push((i + 1, super::replay::ReconTurn::read(def, zoom_min)));
            }
            let idx = cameras.definitions.len();
            cameras.definitions.push(cam_def);
            remote_defs[i + 1] = Some((idx, eye, zoom_min));
        }
        let family = content.content.battle.family;
        let zoom_eyes = defs
            .weapons
            .iter()
            .map(|weapon| zoom_first_person_for_family(family, &weapon.record))
            .collect();
        let weapon_channels = defs
            .weapons
            .iter()
            .map(|weapon| bfe_content::odf::num(weapon.record.get("channel"), 0.).min(1.) as usize)
            .collect();
        let mut owner = Phase::new(cameras);
        for (definition, scale) in body_scales {
            owner.set_chase_scale(definition, scale);
        }
        Ok(Self {
            owner,
            gunner: Default::default(),
            turret_zoom: None,
            collision,
            world,
            ignored: -1,
            life: None,
            remote_life: None,
            body: None,
            definitions,
            remote_defs,
            recon_turns,
            remote_aim: None,
            foot_fovs,
            eye_heights,
            zoom_eyes,
            weapon_channels,
            eye_view: false,
            scoped_eye: false,
            was_dead: false,
            death_serial: 0,
            death_hfov: 0.837758,
            death_classic: false,
            foot_classic: false,
            lens: Lens::player(1.0, 1.0, 1.0),
            weapon_scales: false,
            arms: Arms::OWN,
            arms_close: false,
            arms_bazooka: false,
            mounted: [None; 2],
            killer: None,
            killer_tick: f64::NEG_INFINITY,
            roll: Default::default(),
        })
    }
    /// The unit the death camera turns to, for the caller to find where it is drawn.
    pub fn killer(&self) -> Option<(u32, u32)> {
        self.killer.map(|(id, generation, _)| (id, generation))
    }
    /// Whether something solid stands between the camera and a target of this radius. The
    /// player's own craft and the target itself do not count.
    pub(crate) fn covered(&self, view: &crate::scene::View, target: [f64; 3], radius: f64) -> bool {
        self.obstructed(view, target, radius.max(1.), None)
    }

    /// Trace all the way to the body for a name, even beside thin cover.
    /// A hit on the named vehicle itself is a clear view of that vehicle.
    pub(crate) fn name_visible(&self, view: &crate::scene::View, target: [f64; 3], hull: Option<u32>) -> bool {
        !self.obstructed(view, target, 0., hull)
    }

    fn obstructed(&self, view: &crate::scene::View, target: [f64; 3], inset: f64, hull: Option<u32>) -> bool {
        let eye: [f64; 3] = std::array::from_fn(|i| view.values[32 + i]);
        let d: [f64; 3] = std::array::from_fn(|i| target[i] - eye[i]);
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let far = length - inset;
        if !far.is_finite() || far <= 0. {
            return false;
        }
        let ray = bfe_sim::collision::Ray { ox: eye[0], oy: eye[1], oz: eye[2], dx: d[0] / length, dy: d[1] / length, dz: d[2] / length };
        self.collision.borrow_mut().ray_hit_masked(self.world, ray, far, self.ignored, bfe_content::collision::mask::ORDNANCE)
            .is_some_and(|(body, _)| hull.is_none_or(|id| id as i32 != body))
    }
    pub(crate) fn turret_input(&mut self, commands: &mut crate::input::BattleCommands, actions: &crate::input::Swbf2Actions, turning: Turning) {
        use crate::generated_input::ClientAction;
        if let Some(sight) = &mut self.turret_zoom {
            let (command, look, flight, _) = commands;
            sight.step(command.actions & (1 << ClientAction::Zoom as u8) != 0, actions.zoom_in, actions.zoom_out);
            sight.look(look);
            match turning {
                Turning::Rates => sight.rates(command, flight),
                Turning::Chair => sight.chair(command, look),
                Turning::Servo => {}
            }
        }
    }

    /// The gunner looks through the sight of the gun he works.
    pub(crate) fn sighted(&self) -> bool {
        self.turret_zoom.is_some_and(|sight| sight.factor > 1.)
    }

    /// The gun worked in the last frame.
    pub(crate) fn gun(&self) -> Option<usize> {
        self.mounted[1]
    }

    /// Mouse counts between ticks are previewed before the next command takes them.
    pub(crate) fn turret_look(&self, look: &mut crate::generated_input::ClientLook) {
        if let Some(sight) = self.turret_zoom {
            sight.look(look);
        }
    }

    fn select_turret_zoom(&mut self, sight: Option<super::turrets::Zoom>, changed: bool) {
        let reset = changed || self.turret_zoom.is_some() != sight.is_some();
        if reset {
            self.turret_zoom = sight;
        }
        self.owner.set_turret_zoom(self.turret_zoom.map(|s| s.factor), reset);
    }

    /// The headset owns its field of view. Carry over only the current
    /// optical magnification, without the desktop aspect or camera preset.
    pub(crate) fn sight_zoom(&self) -> f64 {
        use bfe_presentation::layout::camera_mode as mode;
        match self.owner.output[o::MODE] as u32 {
            mode::SOLDIER => self.owner.input[f::ZOOM],
            mode::REMOTE => self.owner.input[f::REMOTE_ZOOM],
            mode::TURRET => self.turret_zoom.map_or(1., |s| s.factor),
            _ => 1.,
        }
    }
    pub fn frame(
        &mut self,
        receiver: &Receiver,
        prediction: &super::replay::Replay,
        hulls: &mut Hulls,
        turrets: &mut super::turrets::Turrets,
        camera: &mut crate::scene::MapCamera,
        rider_eye: Option<[f64; 3]>,
        drawn: DrawnDeath,
        dt: f64,
    ) -> f64 {
        let lease = receiver.own.mount;
        camera.set_flight_mode(receiver.uses_flight_controls());
        self.frame_after_flight(receiver, prediction, Some(hulls), Some(turrets), camera, rider_eye, drawn, dt, lease, None)
    }

    #[cfg(test)]
    pub(crate) fn frame_unmounted(
        &mut self,
        receiver: &Receiver,
        prediction: &super::replay::Replay,
        camera: &mut crate::scene::MapCamera,
        dt: f64,
    ) -> f64 {
        camera.set_flight_mode(receiver.uses_flight_controls());
        self.frame_after_flight(receiver, prediction, None, None, camera, None, DrawnDeath::default(), dt, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn frame_after_flight(
        &mut self,
        receiver: &Receiver,
        prediction: &super::replay::Replay,
        mut hulls: Option<&mut Hulls>,
        mut turrets: Option<&mut super::turrets::Turrets>,
        camera: &mut crate::scene::MapCamera,
        rider_eye: Option<[f64; 3]>,
        drawn: DrawnDeath,
        dt: f64,
        lease: Option<(u32, u32, usize)>,
        views: Option<&super::first_person2::Views>,
    ) -> f64 {
        let zoom = prediction.display_zoom(&receiver.own);
        // PlayerCombat.usesEyeView also selects eyes for an authored scoped
        // weapon; zooming must not change the player's saved perspective.
        let scoped_eye = drawn.held_camera.is_none()
            && zoom > 1.
            && prediction
                .weapons()
                .filter(|weapon| {
                    self.weapon_channels
                        .get(weapon.def.0.saturating_sub(1) as usize)
                        .copied()
                        .unwrap_or(0)
                        == 0
                })
                .nth(prediction.selected()[0] as usize)
                .and_then(|weapon| self.zoom_eyes.get(weapon.def.0.saturating_sub(1) as usize))
                .copied()
                .unwrap_or(false);
        self.scoped_eye = scoped_eye;
        // The droideka's clip as it is drawn (the newest correction's without a drawn sample).
        let walker = receiver.own.walker.then(|| prediction.walker.map_or((receiver.own.walker_mode, receiver.own.walker_time), |w| (w.mode, w.pose[3])));
        // As in the 2004 game, a droideka hands its own eyes to the chase camera while it folds, rolls and
        // unfolds, and takes them back once it stands; the player's choice of view is kept for then.
        let rolled = walker.is_some_and(|(mode, _)| mode >= 11);
        camera.forced_view = match lease {
            Some((id, generation, seat))
                if receiver.own.mount_kind == bfe_presentation::network_layout::net_kind::VEHICLE =>
            {
                hulls.as_deref().map_or(0, |h| h.seat_force_mode(id as f64, generation as f64, seat))
            }
            Some((id, generation, _))
                if receiver.own.mount_kind == bfe_presentation::network_layout::net_kind::TURRET =>
            {
                turrets.as_deref().and_then(|t| Some(t.seat_view(t.source(id.into(), generation.into())?).0)).unwrap_or(0)
            }
            _ => 0,
        };
        // The ship gun worked from a chair.
        let chair = prediction.chair(receiver);
        let chair_gun = chair.and_then(|building| turrets.as_deref()?.building(building));
        if let (Some(gun), Some(turrets)) = (chair_gun, turrets.as_deref()) {
            let (force, class) = turrets.seat_view(gun);
            camera.forced_view = views.map_or(force, |views| views.cockpit_mode((class, 0), force));
        }
        if let (Some(views), Some((id, generation, seat))) = (views, lease) {
            let key = match receiver.own.mount_kind {
                k::VEHICLE => hulls.as_deref().and_then(|h| h.overlaid_seat((id, generation), seat)),
                k::TURRET => turrets.as_deref().and_then(|t| t.cockpit_class(id, generation)).map(|class| (class, 0)),
                _ => None,
            };
            if let Some(key) = key {
                camera.forced_view = views.cockpit_mode(key, camera.forced_view);
            }
        }
        // Through its sight a gunner looks from the gun's own eye, whatever view the gun holds him to.
        let gun = lease
            .filter(|_| receiver.own.mount_kind == k::TURRET)
            .and_then(|(id, generation, _)| turrets.as_deref()?.source(id.into(), generation.into()))
            .or(chair_gun);
        if self.sighted() && gun.is_some() && self.life == lease && self.mounted[1] == gun {
            camera.forced_view = 2;
        }
        let first_person = drawn.held_camera.is_none() && camera.effective_first_person();
        self.eye_view = receiver.own.alive && receiver.own.remote.is_none() && (first_person || scoped_eye) && !rolled;
        if let Some(hulls) = hulls.as_deref_mut() {
            hulls.hidden = None;
        }
        if let Some(turrets) = turrets.as_deref_mut() {
            turrets.hidden = None;
            turrets.sighted = false;
        }
        let body = (receiver.own.id, receiver.own.generation, receiver.own.class);
        if self.body != Some(body) {
            self.killer = None;
            self.killer_tick = f64::NEG_INFINITY;
        }
        // noteAttacker tracks the last attacker from damage (schema 3)
        // and death (schema 4) feedback so the death camera can frame the killer.
        for field in receiver.publications.iter() {
            if field.row[r::KIND] == k::COMBAT as f64
                && (field.row[r::SCHEMA] == 3. || field.row[r::SCHEMA] == 4.)
                && field.length >= 52
            {
                let b = &field.bytes[..field.length];
                let tid = u32::from_le_bytes(b[4..8].try_into().unwrap());
                let tgen = u32::from_le_bytes(b[8..12].try_into().unwrap());
                let aid = u32::from_le_bytes(b[12..16].try_into().unwrap());
                let agen = u32::from_le_bytes(b[16..20].try_into().unwrap());
                let ateam = i32::from_le_bytes(b[48..52].try_into().unwrap());
                let fatal = field.row[r::SCHEMA] == 4.;
                let tick = field.row[r::TICK];
                if tid as f64 == receiver.own.id && tgen as f64 == receiver.own.generation {
                    if fatal || tick >= self.killer_tick {
                        self.killer_tick = self.killer_tick.max(tick);
                        self.killer = (aid != 0).then_some((aid, agen, ateam));
                    }
                }
            }
        }
        let view = camera.snapshot();
        let q = view_rotation(view);
        let prev_fov = if self.owner.output[o::FOV] > 0. {
            self.owner.output[o::FOV]
        } else {
            60.
        };
        let x = &mut self.owner.input;
        x.fill(0.);
        x[f::VERSION] = VERSION as f64;
        x[f::DT] = dt;
        x[f::FIRST_PERSON] = (first_person && !rolled) as u8 as f64;
        x[f::OWN_EYES] = (self.eye_view && lease.is_none()) as u8 as f64;
        x[f::ZOOM] = zoom;
        x[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&camera.position);
        x[f::CAMERA_QUATERNION..f::CAMERA_QUATERNION + 4].copy_from_slice(&[q.x, q.y, q.z, q.w]);
        x[f::CAMERA_UP + 1] = 1.;
        x[f::CAMERA_FOV] = prev_fov;
        x[f::CAMERA_ASPECT] = camera.aspect();
        x[f::CAMERA_NEAR] = 0.3;
        x[f::CAMERA_FAR] = 20000.;
        let def_idx = self.definitions.get(receiver.own.class).copied().unwrap_or(usize::MAX);
        x[f::SOLDIER_DEF] = def_idx as f64;
        let returning = receiver.control_family == bfe_family::GameFamily::Swbf2
            && self.remote_life.is_some() && receiver.own.remote.is_none();
        x[f::SOLDIER_RESET] = (self.body != Some(body) || self.life != lease || returning) as u8 as f64;
        x[f::RESPONSIVE] = 1.;
        x[f::SOLDIER_CLASSIC] = self.foot_classic as u8 as f64;
        x[f::HAS_EYE] = 1.;
        // The displayed view can still be a mounted chase/cockpit pose on
        // exit. Infantry eyes come from the current body, not that old view.
        x[f::EYE..f::EYE + 3].copy_from_slice(&camera.subject_eye());
        x[f::FEET..f::FEET + 3].copy_from_slice(&receiver.own.position);
        x[f::YAW] = camera.aim()[0];
        x[f::PITCH] = camera.aim()[1];
        x[f::POSTURE] = receiver.own.posture as f64;
        x[f::BODY_POSTURE] = receiver.own.posture as f64;
        x[f::AIR] = receiver.own.air as f64;
        x[f::DIVE] = receiver.own.dive;
        x[f::VELOCITY..f::VELOCITY + 3].copy_from_slice(&receiver.own.velocity);
        if let Some(body) = &prediction.displayed {
            x[f::FEET..f::FEET + 3].copy_from_slice(&body.position);
            x[f::YAW] = body.aim_yaw;
            x[f::PITCH] = body.aim_pitch;
            x[f::BODY_POSTURE] = body.posture as u8 as f64;
            x[f::AIR] = body.air.map_or(0., |air| air as u8 as f64 + 1.);
            x[f::DIVE] = body.dive;
            x[f::POSTURE] = if body.air.is_some() { 0. } else { body.posture as u8 as f64 };
            x[f::VELOCITY..f::VELOCITY + 3].copy_from_slice(&body.velocity);
        }
        // A 2005 body has no dive of its own: his side roll plays the same camera
        // motion, so nothing else (the head bob, getting up) plays over it.
        let mut roll = None;
        if x[f::SOLDIER_RESET] != 0. {
            // The poses are still the last body's, and its roll is not this one's.
            self.roll = Default::default();
        } else if let Some(views) = views.filter(|_| lease.is_none()) {
            let shown = prediction
                .swbf2_predicted_ticks()
                .map_or(receiver.clock.shown, |(_, s)| s);
            (x[f::DIVE], roll) = self.roll.frame(views.side_roll(shown));
        }
        if let Some(walker) = &prediction.walker {
            x[f::FEET..f::FEET + 3].copy_from_slice(&walker.position);
            x[f::VELOCITY..f::VELOCITY + 3].copy_from_slice(&walker.velocity);
        }
        x.copy_within(f::FEET..f::FEET + 3, f::BODY_POSITION);
        if let Some((mode, time)) = walker {
            x[f::EYE_KIND] = eyes::DROIDEKA as f64;
            // Its camera takes the standing section, eased into the rolled one (CROUCH) by this share.
            x[f::POSTURE] = 0.;
            x[f::EYE_ROLLED] = rolled_share(mode, time);
            x[f::EYE_HEIGHT] = self.eye_heights.get(def_idx).copied().unwrap_or(1.8);
        } else {
            x[f::EYE_KIND] = eyes::INFANTRY as f64;
        }
        // startDeathCamera: while the dead soldier's corpse remains in
        // the world (4 s linger, non-walker), DeathShot frames the body and killer.
        let dead_active = (receiver.own.dead || drawn.held_camera == Some(true))
            && !receiver.own.removed && !receiver.own.walker;
        if dead_active && !self.was_dead {
            self.death_serial = self.death_serial.wrapping_add(1);
            // startDeathCamera measures the world's camera (simulationCamera),
            // not the drawn one. Only the drawn camera takes the class lens, so
            // the world's is still at its 60 degree default when he dies and
            // the shot settles wider than the chase view. Kept it.
            let aspect = camera.aspect().max(1e-6);
            let across = if self.lens.widen {
                self.lens.across::<V8>(60., aspect, aspect, Group::Foot)
            } else {
                2. * ((60_f64.to_radians() * 0.5).tan() * aspect).atan()
            };
            let first = self.foot_fovs.get(def_idx).map_or(70_f64.to_radians(), |fov| fov.first);
            let base = if zoom > 1. { first } else { across };
            // deadFov: one world step of 1/60 s toward DEAD_FOV at FOV_RATE.
            self.death_hfov = 0.837758 + (base - 0.837758) * (-25_f64 / 60.).exp();
        }
        self.was_dead = dead_active;
        if dead_active {
            x[f::DEATH_ACTIVE] = 1.;
            x[f::DEATH_SERIAL] = self.death_serial as f64;
            x[f::DEATH_HFOV] = self.death_hfov;
            x[f::DEATH_CLASSIC] = self.death_classic as u8 as f64;
            if let Some(chest) = drawn.chest {
                x[f::HAS_CHEST] = 1.;
                x[f::CHEST..f::CHEST + 3].copy_from_slice(&chest);
            }
            if let Some((kid, kgen, kteam)) = self.killer {
                if let Some(row) = receiver.active().find(|row| {
                    row[r::ID] == kid as f64 && row[r::GENERATION] == kgen as f64
                }) {
                    // drawnKiller, for a killer on foot: his
                    // eyes standing, crouched or prone, a walker's, or the
                    // middle of a corpse, above the feet as drawn. A killer in
                    // a seat is framed at his own row, not at the seat's eye.
                    let living = row[r::DEAD] == 0. && row[r::HEALTH] > 0.;
                    let walker = row[r::KIND] == k::DROIDEKA as f64;
                    let eyes = if !living {
                        0.5
                    } else if walker {
                        1.
                    } else {
                        match row[r::POSTURE] as u8 {
                            2 => 0.6,
                            1 => 1.2,
                            _ => 1.7,
                        }
                    };
                    let feet = drawn
                        .killer_feet
                        .unwrap_or([row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]]);
                    x[f::KILLER_PRESENT] = 1.;
                    x[f::KILLER_POINT..f::KILLER_POINT + 3].copy_from_slice(&[feet[0], feet[1] + eyes, feet[2]]);
                    x[f::KILLER_SIZE] = if walker { 1.6 } else { 1.9 };
                    x[f::KILLER_LIVING] = living as u8 as f64;
                    x[f::KILLER_FRIENDLY] = (kteam == receiver.own.team as i32) as u8 as f64;
                }
            }
        }
        self.remote_aim = None;
        if let Some((_, _, rdef)) = receiver.own.remote {
            let (cam_def, eye_offset, zoom_min) = self
                .remote_defs
                .get(rdef)
                .copied()
                .flatten()
                .unwrap_or((usize::MAX, [0., 0.5, 0.], 1.));
            let zoom = prediction.recon.map_or_else(|| if receiver.own.remote_zoom_step != 0 { zoom_min } else { 1. }, |d| d.zoom);
            let own_eye = first_person || zoom > 1.;
            let [ryaw, rpitch] = prediction.recon.map_or_else(|| camera.aim(), |d| d.aim);
            let pos = prediction.recon.map_or(receiver.own.remote_position, |d| d.position);
            let eye = [pos[0] + eye_offset[0], pos[1] + eye_offset[1], pos[2] + eye_offset[2]];
            let dir = [
                bfe_pose::rig::math::sin(ryaw) * bfe_pose::rig::math::cos(rpitch),
                bfe_pose::rig::math::sin(rpitch),
                bfe_pose::rig::math::cos(ryaw) * bfe_pose::rig::math::cos(rpitch),
            ];
            x[f::REMOTE_ACTIVE] = 1.;
            x[f::REMOTE_DEF] = cam_def as f64;
            x[f::REMOTE_RESET] = (self.remote_life != receiver.own.remote) as u8 as f64;
            x[f::REMOTE_FEET..f::REMOTE_FEET + 3].copy_from_slice(&pos);
            x[f::REMOTE_YAW] = ryaw;
            x[f::REMOTE_PITCH] = rpitch;
            x[f::REMOTE_ZOOM] = zoom;
            x[f::REMOTE_FIRST] = own_eye as u8 as f64;
            if own_eye {
                x[f::REMOTE_HAS_EYE] = 1.;
                x[f::REMOTE_EYE..f::REMOTE_EYE + 3].copy_from_slice(&eye);
                x[f::REMOTE_AIM..f::REMOTE_AIM + 3].copy_from_slice(&dir);
                x[f::REMOTE_BACK] = if zoom > 1. { 0.5 } else { 0.3 };
            }
            self.remote_aim = Some(std::array::from_fn(|k| eye[k] + 1024. * dir[k]));
        }
        self.remote_life = receiver.own.remote;
        x[f::VEHICLE_RESET] = (self.life != lease) as u8 as f64;
        // A turret id can also name a live vehicle. The correction's mount
        // kind selects the camera owner before either resource bank is queried.
        let hull = lease
            .filter(|_| receiver.own.mount_kind == bfe_presentation::network_layout::net_kind::VEHICLE)
            .and_then(|lease| hulls.as_deref().and_then(|h| h.camera(lease.0 as f64, lease.1 as f64, lease.2, x)));
        let turret = lease
            .filter(|_| receiver.own.mount_kind == bfe_presentation::network_layout::net_kind::TURRET)
            .and_then(|lease| turrets.as_deref().and_then(|t| t.camera(lease.0 as f64, lease.1 as f64, x)));
        let turret = turret.or(chair_gun);
        if let (Some(gun), Some(turrets)) = (chair_gun, turrets.as_deref()) {
            turrets.chair_camera(gun, x);
        }
        if let Some(eye) = rider_eye.filter(|_| hull.is_some()) {
            x[f::VEHICLE_HAS_EYE] = 1.;
            x[f::VEHICLE_EYE..f::VEHICLE_EYE + 3].copy_from_slice(&eye);
        }
        if receiver.control_family == bfe_family::GameFamily::Swbf2 {
            let changed = self.body != Some(body) || self.life != lease || self.mounted[1] != turret;
            self.select_turret_zoom(turret.and_then(|i| {
                let turrets = turrets.as_deref()?;
                if chair_gun.is_some() { turrets.chair_zoom(i, receiver) } else { turrets.zoom(i, receiver) }
            }), changed);
        }
        self.mounted = [hull, turret];
        self.body = Some(body);
        self.life = lease;
        let ignored = prediction.mounted_body(receiver)
            .or_else(|| prediction.built_body(chair.filter(|_| chair_gun.is_some())?))
            .map_or(-1, |body| body as i32);
        if ignored != self.ignored && std::env::var_os("BFE_HUD_TRACE").is_some() {
            eprintln!("camera subject: mount={lease:?} kind={} ignored={ignored}", receiver.own.mount_kind);
        }
        self.ignored = ignored;
        let swbf2 = receiver.control_family == bfe_family::GameFamily::Swbf2;
        self.owner.set_near_clearance(swbf2);
        self.owner.set_roll_clock(roll);
        self.owner.set_responsive_remote(prediction.recon.is_some());
        self.owner.set_authored_pilot_chase(true);
        self.owner.set_lens(self.lens);
        self.arms = if self.eye_view { self.lens.arms(self.weapon_scales, self.arms_close, self.arms_bazooka) } else { Arms::OWN };
        let open = chair_gun.is_some() && receiver.own.alive;
        let mut queries = Queries { collision: self.collision.clone(), world: self.world, ignored, open };
        self.owner.frame::<V8, _>(&mut queries);
        if self.owner.output[o::STATUS] == 0. {
            camera.accept_camera(&self.owner.output);
            if self.in_cockpit() {
                if let Some(hulls) = hulls {
                    hulls.hidden = hull;
                }
            }
            let sighted = self.sighted();
            if first_person && (sighted || self.owner.output[o::TURRET_ENCLOSED] != 0.) {
                if let Some(turrets) = turrets {
                    (turrets.hidden, turrets.sighted) = (turret, sighted);
                }
            }
        }
        if self.owner.output[o::STATUS] == 0. { self.owner.output[o::CUE] } else { 0. }
    }
    pub(crate) fn mounted_view(&self, hulls: &Hulls, turrets: &super::turrets::Turrets) -> Option<(u32, usize)> {
        use bfe_presentation::layout::camera_mode as mode;
        let (id, generation, seat) = self.life?;
        // A sight fills the view: the gun's inside is not drawn round it.
        if self.owner.input[f::FIRST_PERSON] == 0. || self.owner.output[o::STATUS] != 0. || self.sighted() {
            return None;
        }
        match self.owner.output[o::MODE] as u32 {
            mode::VEHICLE => Some((hulls.cockpit_class(id, generation)?, seat)),
            mode::TURRET => Some((turrets.cockpit_class(id, generation)?, 0)),
            _ => None,
        }
    }

    // The vehicle camera retains its enclosure when a death or remote
    // camera takes over, even if the last seat lease is still present.
    fn in_cockpit(&self) -> bool {
        self.owner.output[o::MODE] == f64::from(bfe_presentation::layout::camera_mode::VEHICLE)
            && self.owner.input[f::FIRST_PERSON] != 0.
            && self.owner.output[o::ENCLOSED] != 0.
    }

    /// The 2005 chase solver stops the near plane at an obstruction and keeps
    /// the eye at least the near distance from TrackCenter. Hide the local
    /// third-person silhouette only when the soldier's torso target point is
    /// nearer the eye than the near plane (`depth < near`), the 2005 game's
    /// cutoff for drawing the soldier.
    pub fn hides_infantry(
        &self, receiver: &Receiver, camera: &crate::scene::MapCamera, scale: f64,
    ) -> bool {
        if self.eye_view {
            return true;
        }
        if !receiver.own.alive || receiver.own.mount.is_some() || receiver.own.remote.is_some() {
            return false;
        }
        let input = &self.owner.input;
        let feet = Vector3::new(input[f::FEET], input[f::FEET + 1], input[f::FEET + 2]);
        let snapshot = camera.snapshot();
        obstructs_body(
            feet, input[f::POSTURE] as u8, scale,
            camera.position, &snapshot.values[..16], &snapshot.values[16..32],
        )
    }

    /// The displayed ground seat, emplacement or ship gun when a Space battle uses
    /// the ordinary vehicle or turret camera. The camera can trail well behind this point.
    pub(crate) fn mounted_chase_origin(&self) -> Option<[f64; 3]> {
        use bfe_presentation::layout::camera_mode as mode;
        let a = &self.owner.input;
        if a[f::FIRST_PERSON] != 0. || self.owner.output[o::STATUS] != 0. {
            return None;
        }
        let (root, pivot) = match self.owner.output[o::MODE] as u32 {
            mode::VEHICLE if a[f::VEHICLE_SEAT] == 0. => return Some(std::array::from_fn(|i| a[f::VEHICLE_POSITION + i])),
            mode::VEHICLE => (f::VEHICLE_HULL, f::SEAT_PIVOT),
            mode::TURRET => (f::TURRET_ROOT, f::TURRET_PIVOT),
            _ => return None,
        };
        Some(bfe_sim::collision::apply_matrix4(
            &std::array::from_fn(|i| a[root + i]), std::array::from_fn(|i| a[pivot + i]),
        ))
    }

    // PlayerCombat.updateHud projects a mounted direction from the displayed
    // camera. Ground seats project both axes; a flying pilot keeps x centered.
    pub fn mounted_aim(&mut self, camera: &crate::scene::MapCamera) -> Option<super::hud::Aim> {
        use bfe_presentation::layout::camera_mode as mode;
        use bfe_presentation::visual_effects_layout::gunner_frame as g;
        let a = &self.owner.input;
        let kind = self.owner.output[o::MODE] as u32;
        if kind == mode::REMOTE {
            return self.remote_aim.map(|point| super::hud::Aim { point, project_x: false, detached_pilot: false });
        }
        if kind == mode::VEHICLE {
            let pilot = a[f::VEHICLE_FLYING] != 0. && a[f::VEHICLE_SEAT] == 0.;
            let direction = if pilot {
                let q = &a[f::VEHICLE_FLIGHT_FRAME..f::VEHICLE_FLIGHT_FRAME + 4];
                let mut direction = Vector3::new(0., 0., 1.);
                direction.apply_quaternion(&Quaternion::new(q[0], q[1], q[2], q[3]));
                direction
            } else {
                let (yaw, pitch) = (a[f::SEAT_YAW], a[f::SEAT_PITCH]);
                Vector3::new(
                    bfe_pose::rig::math::sin(yaw) * bfe_pose::rig::math::cos(pitch),
                    bfe_pose::rig::math::sin(pitch),
                    bfe_pose::rig::math::cos(yaw) * bfe_pose::rig::math::cos(pitch),
                )
            };
            return Some(super::hud::Aim {
                point: std::array::from_fn(|k| {
                    camera.position[k] + 1024. * [direction.x, direction.y, direction.z][k]
                }),
                project_x: !pilot,
                detached_pilot: false,
            });
        }
        // A chair's gun is aimed by the ship's own view (`Fleet::pilot_aim`).
        if kind != mode::TURRET || self.life.is_none() {
            return None;
        }
        // Gunner.reticleDirection converges from the authored aim origin,
        // including the chase rest when obstruction has moved the drawn eye.
        let x = &mut self.gunner.input;
        x.fill(0.);
        x[g::ACTIVE] = 1.;
        x[g::YAW] = a[f::TURRET_FACING] + a[f::TURRET_YAW];
        x[g::PITCH] = a[f::TURRET_PITCH];
        x[g::FACING] = a[f::TURRET_FACING];
        x[g::FIRST] = camera.effective_first_person() as u8 as f64;
        x[g::TILT] = a[f::TURRET_TILT];
        x[g::CAMERA..g::CAMERA + 3].copy_from_slice(&camera.position);
        for (from, to, count) in [
            (f::TURRET_ROOT, g::ROOT, 16),
            (f::TURRET_PIVOT, g::PIVOT, 3),
            (f::TURRET_UP, g::UP, 3),
            (f::TURRET_EYE, g::EYE_OFFSET, 3),
            (f::TURRET_CENTER, g::CENTER_OFFSET, 3),
            (f::TURRET_OFFSET, g::TRACK_OFFSET, 3),
        ] {
            x[to..to + count].copy_from_slice(&a[from..from + count]);
        }
        self.gunner.frame();
        let x = &mut self.gunner.input;
        let ray = bfe_sim::collision::Ray {
            ox: x[g::ORIGIN],
            oy: x[g::ORIGIN + 1],
            oz: x[g::ORIGIN + 2],
            dx: x[g::DIRECTION],
            dy: x[g::DIRECTION + 1],
            dz: x[g::DIRECTION + 2],
        };
        if let Some((_, hit)) =
            self.collision
                .borrow_mut()
                .ray_hit_masked(self.world, ray, x[g::REACH], self.ignored, bfe_content::collision::mask::ORDNANCE)
        {
            x[g::WALL] = 1.;
            x[g::WALL_DISTANCE] = hit.distance;
        }
        self.gunner.wall();
        self.gunner.resolve();
        let x = &self.gunner.input;
        let direction = &x[g::RETICLE..g::RETICLE + 3];
        Some(super::hud::Aim {
            point: std::array::from_fn(|k| camera.position[k] + 1024. * direction[k]),
            project_x: false,
            detached_pilot: false,
        })
    }
}

fn obstructs_body(
    feet: Vector3, posture: u8, scale: f64, eye: [f64; 3], projection: &[f64], view: &[f64],
) -> bool {
    let target_y = match posture {
        2 => 0.2,
        1 => 0.6,
        _ => 1.4,
    } * scale.max(0.1);
    let dx = feet.x - eye[0];
    let dy = (feet.y + target_y) - eye[1];
    let dz = feet.z - eye[2];
    // Row 2 of the column-major view matrix is camera +Z (back); negate for forward depth.
    let depth = -(dx * view[2] + dy * view[6] + dz * view[10]);
    let near = projection[14] / (projection[10] - 1.);
    depth < near
}

// RemoteDroids.enter builds a SoldierCamera from the droid's STAND parameters.
fn remote_definition(def: &bfe_content::Value) -> (bfe_presentation::cameras::soldier::Def, [f64; 3], f64) {
    use bfe_content::Value;
    use bfe_presentation::cameras::soldier::{Def, Section};
    let vector = |value: Option<&Value>, default: [f64; 3]| {
        value
            .and_then(Value::as_array)
            .filter(|v| v.len() >= 3)
            .map_or(default, |v| std::array::from_fn(|i| bfe_content::js::to_number(Some(&v[i]))))
    };
    let center = vector(def.get("TrackCenter").or_else(|| def.get("EyePointOffset")), [0., 0.5, 0.]);
    let eye = vector(def.get("EyePointOffset"), center);
    let offset = vector(def.get("TrackOffset"), [0., -0.25, 1.5]);
    let tilt = bfe_content::odf::num(def.get("TiltValue"), 5.) * std::f64::consts::PI / 180.;
    let section = Section { eye, center, offset, tilt };
    let first = bfe_content::odf::num(def.get("FirstPersonFOV"), 48.) * std::f64::consts::PI / 180.;
    let third = bfe_content::odf::num(def.get("ThirdPersonFOV"), 48.) * std::f64::consts::PI / 180.;
    // A 2005 droid's guns are kept beside the registry (DEPLOYED_KEY).
    let zoom_min = bfe_sim::world::admit::rows::recon::droid_guns(def)
        .and_then(Value::as_array)
        .and_then(|w| w.first())
        .and_then(|w| w.get("ZoomMin"))
        .map_or(1., |v| bfe_content::js::to_number(Some(v)))
        .max(1.);
    (Def { first, third, sections: [section; 6] }, eye, zoom_min)
}

/// How far a droideka's chase camera has gone from its standing section to its rolled one (CROUCH), 0 to 1, at
/// `time` into its drawn mode. The 2004 game takes the rolled section for the fold and the ball and the standing
/// one again as the unfold begins, its camera place following at 27/s (as ours does); here each change of section
/// is also spread over a tenth of a second, so the camera does not set off with a jolt.
fn rolled_share(mode: u8, time: f64) -> f64 {
    let ease = |x: f64| {
        let x = (x / 0.1).clamp(0., 1.);
        x * x * (3. - 2. * x)
    };
    match mode {
        11 => ease(time),
        12 => 1.,
        13 => 1. - ease(time),
        _ => 0.,
    }
}

#[cfg(test)]
mod lens_settings_tests {
    use super::*;
    use bfe_interface::{options::option_entry, settings::default_for};
    use bfe_presentation::cameras::lens;

    // The settings' defaults and slider ends are the lens's: the default profile
    // draws the default lens exactly, and every slider end is a lens limit.
    #[test]
    fn the_field_of_view_settings_name_the_lenss_limits() {
        let number = |key: &str| default_for(key).unwrap().to_setting_value().as_f64().unwrap();
        let foot = option_entry("fieldOfView").unwrap();
        assert_eq!((foot.min, foot.max), (lens::FOOT_MIN, lens::FOOT_MAX));
        assert_eq!(number("fieldOfView"), lens::FOOT_DEFAULT);
        for key in ["vehicleFieldOfView", "flightFieldOfView"] {
            let spec = option_entry(key).unwrap();
            assert_eq!((spec.min, spec.max), (lens::GROUP_MIN, lens::GROUP_MAX));
            assert_eq!(number(key), 1.0);
        }
        let defaults = Lens::from_settings(number("fieldOfView"), number("vehicleFieldOfView"), number("flightFieldOfView"));
        assert_eq!(defaults, Lens::player(1.0, 1.0, 1.0));
    }
}

#[cfg(test)]
mod mounted_tests {
    // A short turn, from the player's input to the server's mailbox.
    mod short_turns;

    use super::*;
    use bfe_content::install::CollisionKernel;

    fn view_looking_at(eye: [f64; 3], target: [f64; 3]) -> [f64; 16] {
        let mut back = Vector3::new(eye[0] - target[0], eye[1] - target[1], eye[2] - target[2]);
        let len = back.length();
        if len > 1e-9 {
            back.multiply_scalar(1. / len);
        } else {
            back = Vector3::new(0., 0., 1.);
        }
        let mut view = [0.; 16];
        view[2] = back.x;
        view[6] = back.y;
        view[10] = back.z;
        view[15] = 1.;
        view
    }

    #[test]
    fn chase_hides_the_subject_when_the_near_plane_reaches_its_body() {
        let mut projection = [0.; 16];
        projection[0] = 1.;
        projection[5] = 1.8;
        projection[10] = -1.;
        projection[14] = -0.6;
        let mut forward_neg_z = [0.; 16];
        forward_neg_z[0] = 1.;
        forward_neg_z[5] = 1.;
        forward_neg_z[10] = 1.;
        forward_neg_z[15] = 1.;
        // Eye 0.20 m behind torso along -Z (depth 0.20 m < near 0.30 m): hidden.
        assert!(obstructs_body(Vector3::default(), 0, 1., [0.3, 1.8, 0.2], &projection, &forward_neg_z));
        // Normal chase and overhead views looking at the soldier stay visible.
        assert!(!obstructs_body(Vector3::default(), 0, 1., [0., 2.9, 5.], &projection, &view_looking_at([0., 2.9, 5.], [0., 1.7, 0.])));
        assert!(!obstructs_body(Vector3::default(), 0, 1., [0., 5., 0.], &projection, &view_looking_at([0., 5., 0.], [0., 1.4, 0.])));
    }

    #[test]
    fn chase_keeps_soldier_visible_when_wall_pulls_camera_within_one_metre() {
        let mut projection = [0.; 16];
        projection[0] = 1.;
        projection[5] = 1.8;
        projection[10] = -1.;
        projection[14] = -0.6;
        let blocked = |posture, eye: [f64; 3], aim_y: f64| {
            let view = view_looking_at(eye, [0., aim_y, 0.]);
            obstructs_body(Vector3::default(), posture, 1., eye, &projection, &view)
        };
        // Wall pullback distances (0.35 m..1.40 m behind standing torso) stay above the 0.30 m near plane.
        assert!(!blocked(0, [0., 1.73, 0.28], 1.70), "soldier should stay visible when backed flush against wall");
        assert!(!blocked(0, [0., 1.85, 0.65], 1.70), "soldier should stay visible at 0.65 m wall pullback");
        assert!(!blocked(0, [0., 1.90, 1.00], 1.70), "soldier should stay visible at 1.0 m wall pullback");
        assert!(!blocked(0, [0., 2.00, 1.40], 1.70), "soldier should stay visible at 1.4 m wall pullback");
        // Crouch (0.6 m) and prone (0.2 m) targets stay visible at 0.65 m and hide when depth < 0.30 m.
        assert!(!blocked(1, [0., 1.15, 0.65], 1.10));
        assert!(!blocked(2, [0., 0.55, 0.65], 0.50));
        assert!(blocked(0, [0., 1.40, 0.20], 1.40));
    }

    // A finite wall catches convergence from an obstructed camera without
    // retail content or a GL context. It faces the turret's +Z sight line.
    #[inline(never)]
    fn cameras() -> Cameras {
        let mut collision = Box::new(bfe_sim::collision::CollisionOwner::new());
        let vertices = [-10., -10., 20., 10., -10., 20., 0., 10., 20.];
        let index = [0, 2, 1];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &index);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &index, &bvh);
        let world = collision.world(tree, -1, -1);
        Cameras {
            owner: Phase::new(Content::default()),
            gunner: Default::default(),
            turret_zoom: None,
            collision: std::rc::Rc::new(std::cell::RefCell::new(collision)),
            world,
            ignored: -1,
            life: None,
            remote_life: None,
            body: None,
            definitions: vec![],
            remote_defs: vec![],
            recon_turns: vec![],
            remote_aim: None,
            foot_fovs: vec![],
            eye_heights: vec![],
            zoom_eyes: vec![],
            weapon_channels: vec![],
            eye_view: false,
            scoped_eye: false,
            was_dead: false,
            death_serial: 0,
            death_hfov: 0.837758,
            death_classic: false,
            foot_classic: false,
            lens: Lens::player(1.0, 1.0, 1.0),
            weapon_scales: false,
            arms: Arms::OWN,
            arms_close: false,
            arms_bazooka: false,
            mounted: [None; 2],
            killer: None,
            killer_tick: f64::NEG_INFINITY,
            roll: Default::default(),
        }
    }

    #[test]
    fn free_camera_uses_the_saved_view_and_lens_even_halfway_into_a_scope() {
        use crate::scene::MapCamera;

        let mut cameras = cameras();
        let first = 78_f64.to_radians();
        let third = 66_f64.to_radians();
        let arms = 63_f64.to_radians();
        cameras.definitions = vec![usize::MAX, 0];
        cameras.foot_fovs.push(FootFov { first, third });
        cameras.owner.input[f::ZOOM] = 4.;
        let scoped = 2. * ((first * 0.5).tan() / 4.).atan();
        for lens in [Lens::RELEASED, Lens::from_settings(103., 1., 1.)] {
            cameras.lens = lens;
            for width in [900, 1280, 2560] {
                let aspect = f64::from(width) / 720.;
                for (eyes, base) in [(false, third), (true, arms)] {
                    for frozen in [scoped, (first + scoped) * 0.5] {
                        let mut player = MapCamera::new([0.; 3], [width, 720]).unwrap();
                        player.first_person = eyes;
                        let mut view = *player.snapshot();
                        let vertical = lens.vertical::<V8>(frozen, aspect, aspect, Group::Foot);
                        view.values[5] = 1. / (vertical.to_radians() * 0.5).tan();
                        view.values[0] = view.values[5] / aspect;
                        player.drawn_view(view);
                        player.fit_first_person_lens(first, arms, lens.widen);
                        let before = *player.snapshot();
                        let mut detached = player.clone();
                        cameras.eye_view = true;
                        cameras.scoped_eye = true;
                        cameras.free_camera(&mut detached, 1, Some(arms));
                        let released = if eyes && !lens.widen { 4. / 3. } else { aspect };
                        let expected = lens.half_tan((base * 0.5).tan(), aspect, released, Group::Foot);
                        assert!((1. / detached.snapshot().values[5] - expected).abs() < 1e-12);
                        assert!((detached.aspect() - aspect).abs() < 1e-12);
                        assert_eq!(detached.snapshot().values[6..], before.values[6..]);
                        assert!(!cameras.eye_view && !cameras.scoped_eye);
                        assert_eq!(cameras.owner.input[f::ZOOM], 4.);
                        assert_eq!(player.snapshot().values, before.values);
                        assert_eq!(player.first_person, eyes);
                    }
                }
            }
        }
    }

    #[test]
    fn idle_chase_keeps_its_heading_across_view_matrix_round_trips() {
        use bfe_presentation::cameras::math::slerp;
        let camera = crate::scene::MapCamera::new([181., -1.2, -19.8], [1280, 720]).unwrap();
        let mut view = *camera.snapshot();
        let mut target = Quaternion::default();
        target.set_from_euler(&three::Euler::new(-0.35, 1.86, 0., three::EulerOrder::YXZ));
        let mut rotation = target;
        rotation.x *= 1. + f64::EPSILON;
        for _ in 0..1800 {
            let mut matrix = Matrix4::default();
            matrix.compose(&Vector3::new(181., -1.2, -19.8), &rotation, &Vector3::new(1., 1., 1.));
            matrix.invert();
            view.values[16..32].copy_from_slice(&matrix.elements);
            rotation = slerp::<V8>(view_rotation(&view), target, 1. - (-9. / 60_f64).exp());
            assert!((rotation.length_sq() - 1.).abs() < 1e-12);
            assert!((rotation.dot(&target).abs() - 1.).abs() < 1e-12);
        }
    }

    #[test]
    fn mounted_camera_excludes_its_body_but_keeps_the_map_wall() {
        let cameras = cameras();
        let body = {
            let mut collision = cameras.collision.borrow_mut();
            let vertices = [-10., -10., 2., 10., -10., 2., 0., 10., 2.];
            let index = [0, 2, 1];
            let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &index);
            let positions = collision.positions(&vertices);
            let tree = collision.tree(positions, &index, &bvh);
            let body = collision.body_new(tree, 0) as u32;
            collision.io_mut()[20..26].copy_from_slice(&[-10., -10., 2., 10., 10., 2.]);
            collision.body_set(body);
            let world = &mut collision.state.worlds[cameras.world as usize];
            world.order.push(body);
            world.version += 1;
            collision.enable_body(body, true);
            body
        };
        let view = crate::scene::View { values: [0.; bfe_render::shader::FRAME_FLOATS] };
        assert!(cameras.name_visible(&view, [0., 0., 1.], None));
        assert!(!cameras.name_visible(&view, [0., 0., 2.1], None), "even cover 10 cm from the soldier counts");
        assert!(cameras.name_visible(&view, [0., 0., 3.], Some(body)), "a label over the hull itself");
        assert!(!cameras.name_visible(&view, [0., 0., 3.], Some(body + 1)), "another hull is in the way");
        let mut queries = Queries { collision: cameras.collision, world: cameras.world, ignored: -1, open: false };
        let from = Vector3::new(0., 0., 0.);
        let ahead = Vector3::new(0., 0., 1.);
        assert_eq!(queries.cast(from, ahead, 30., false), Some(2.));
        queries.ignored = body as i32;
        assert_eq!(queries.cast(from, ahead, 30., false), Some(20.));
        queries.ignored = -1;
        assert_eq!(queries.cast(from, ahead, 30., false), Some(2.));
        queries.open = true;
        assert_eq!(queries.cast(from, ahead, 30., false), None, "a ship gun's camera keeps its place by the hull");
    }

    #[test]
    fn cockpit_visibility_tracks_the_active_view_across_seats_and_camera_changes() {
        let mut c = cameras();
        let mut world = Queries { collision: c.collision.clone(), world: c.world, ignored: -1, open: false };
        let x = &mut c.owner.input;
        x[f::VERSION] = VERSION as f64;
        x[f::DT] = 1. / 60.;
        x[f::CAMERA_ASPECT] = 16. / 9.;
        x[f::CAMERA_FAR] = 2000.;
        x[f::CAMERA_NEAR] = 0.3;
        x[f::VEHICLE_ACTIVE] = 1.;
        x[f::VEHICLE_FLYING] = 1.;
        x[f::VEHICLE_HULL..f::VEHICLE_HULL + 16].copy_from_slice(&Matrix4::default().elements);
        x[f::VEHICLE_BOUNDS..f::VEHICLE_BOUNDS + 6].copy_from_slice(&[-2., -1., -3., 2., 1., 3.]);
        x[f::VEHICLE_HAS_EYE] = 1.;
        x[f::VEHICLE_DRAWN + 3] = 1.;
        x[f::VEHICLE_FLIGHT_FRAME + 3] = 1.;
        x[f::SEAT_UP + 1] = 1.;
        x[f::SEAT_FIRST] = 60_f64.to_radians();
        x[f::SEAT_THIRD] = 48_f64.to_radians();
        x[f::FIRST_PERSON] = 1.;
        c.owner.frame::<V8, _>(&mut world);
        assert!(c.in_cockpit(), "pilot");
        c.owner.input[f::FIRST_PERSON] = 0.;
        c.owner.frame::<V8, _>(&mut world);
        assert!(!c.in_cockpit(), "chase");
        c.owner.input[f::FIRST_PERSON] = 1.;
        c.owner.input[f::VEHICLE_SEAT] = 1.;
        c.owner.input[f::SEAT_YAW] = std::f64::consts::PI;
        c.owner.frame::<V8, _>(&mut world);
        assert!(c.in_cockpit(), "rear gunner");
        c.owner.input[f::DEATH_ACTIVE] = 1.;
        c.owner.input[f::DEATH_HFOV] = 48_f64.to_radians();
        c.owner.frame::<V8, _>(&mut world);
        assert!(!c.in_cockpit(), "death camera with the old seat lease");
        c.owner.input[f::DEATH_ACTIVE] = 0.;
        c.owner.input[f::VEHICLE_FLYING] = 0.;
        c.owner.input[f::VEHICLE_EYE + 1] = 2.;
        c.owner.frame::<V8, _>(&mut world);
        assert!(!c.in_cockpit(), "open seat above the hull");
    }

    #[test]
    fn space_hover_uses_the_displayed_vehicle_and_emplacement_pivots() {
        use bfe_presentation::layout::camera_mode as mode;
        let mut cameras = cameras();
        cameras.owner.output[o::MODE] = mode::VEHICLE as f64;
        cameras.owner.input[f::VEHICLE_POSITION..f::VEHICLE_POSITION + 3].copy_from_slice(&[2., 3., 4.]);
        assert_eq!(cameras.mounted_chase_origin(), Some([2., 3., 4.]));
        let mut root = Matrix4::default();
        root.set_position_v3(&Vector3::new(2., 3., 4.));
        cameras.owner.input[f::VEHICLE_SEAT] = 1.;
        cameras.owner.input[f::VEHICLE_HULL..f::VEHICLE_HULL + 16].copy_from_slice(&root.elements);
        cameras.owner.input[f::SEAT_PIVOT + 2] = 2.;
        assert_eq!(cameras.mounted_chase_origin(), Some([2., 3., 6.]));
        cameras.owner.output[o::MODE] = mode::TURRET as f64;
        cameras.owner.input[f::TURRET_ROOT..f::TURRET_ROOT + 16].copy_from_slice(&root.elements);
        cameras.owner.input[f::TURRET_PIVOT + 1] = 1.;
        assert_eq!(cameras.mounted_chase_origin(), Some([2., 4., 4.]));
        cameras.owner.input[f::FIRST_PERSON] = 1.;
        assert_eq!(cameras.mounted_chase_origin(), None);
    }

    #[test]
    fn ground_seat_and_flight_pilot_use_their_own_aim_frames() {
        let mut cameras = cameras();
        let camera = crate::scene::MapCamera::new([1., 2., 3.], [1280, 720]).unwrap();
        cameras.owner.output[o::MODE] = bfe_presentation::layout::camera_mode::VEHICLE as f64;
        cameras.owner.input[f::SEAT_YAW] = std::f64::consts::FRAC_PI_2;
        let ground = cameras.mounted_aim(&camera).unwrap();
        assert!(ground.project_x);
        assert!((ground.point[0] - 1025.).abs() < 1e-9);
        assert!((ground.point[2] - 3.).abs() < 1e-9);
        // A pilot's reticle follows the shown nose, independently of the
        // retained gunner/infantry angles, and stays horizontally centered.
        cameras.owner.input[f::VEHICLE_FLYING] = 1.;
        cameras.owner.input[f::VEHICLE_FLIGHT_FRAME + 3] = 1.;
        let flight = cameras.mounted_aim(&camera).unwrap();
        assert!(!flight.project_x);
        assert_eq!(flight.point, [1., 2., 1027.]);
    }

    #[test]
    fn turret_reticle_meets_the_world_hit_after_camera_obstruction() {
        let mut cameras = cameras();
        let camera = crate::scene::MapCamera::new([1., 1., -2.], [1280, 720]).unwrap();
        cameras.owner.output[o::MODE] = bfe_presentation::layout::camera_mode::TURRET as f64;
        cameras.life = Some((7, 1, 0));
        let x = &mut cameras.owner.input;
        x[f::TURRET_ROOT..f::TURRET_ROOT + 16].copy_from_slice(&Matrix4::default().elements);
        x[f::TURRET_UP + 1] = 1.;
        x[f::TURRET_EYE..f::TURRET_EYE + 3].copy_from_slice(&[0., 1.5, 1.]);
        x[f::TURRET_CENTER..f::TURRET_CENTER + 3].copy_from_slice(&[0., 1.5, -2.]);
        x[f::TURRET_OFFSET..f::TURRET_OFFSET + 3].copy_from_slice(&[0., 0.5, 1.5]);
        let aim = cameras.mounted_aim(&camera).unwrap();
        let mut actual = Vector3::new(aim.point[0] - 1., aim.point[1] - 1., aim.point[2] + 2.);
        actual.normalize();
        let mut expected = Vector3::new(-1., 1., 22.);
        expected.normalize();
        assert!(actual.distance_to(&expected) < 1e-10);
        assert!(!aim.project_x);
    }

    #[test]
    fn turret_zoom_uses_the_guns_limits_and_only_the_current_gunners_input() {
        use crate::input::BattleInput;
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        use bfe_interface::{hotkeys::ControlContext, Settings};
        use super::super::turrets::Zoom;
        use winit::{event::MouseButton, keyboard::KeyCode};

        let building = bfe_content::json::parse(r#"{"weapon":{"ZoomMin":"1.75","ZoomMax":5.5,"ZoomRate":1.5}}"#).unwrap();
        let sight = Zoom::read(Swbf2, &building);
        let mut c = cameras();
        c.owner.output[o::MODE] = bfe_presentation::layout::camera_mode::TURRET as f64;
        c.owner.input[f::ZOOM] = 3.; // the soldier's own sight must never be borrowed
        let mut input = BattleInput::default();
        input.set_profile(Swbf2, &Settings::new());
        input.set_context(ControlContext::Turret);
        let step = |c: &mut Cameras, input: &mut BattleInput| {
            let (mut commands, extra) = input.sample_battle(1, 1, true, 1.6, 1., false);
            c.turret_input(&mut commands, &extra, Turning::Rates);
            c.select_turret_zoom(sight, false);
            c.sight_zoom()
        };
        c.select_turret_zoom(sight, true);
        use crate::input::controller::PadKey;
        input.controller.occupy(Swbf2, ControlContext::Turret);
        for key in [PadKey::Ls, PadKey::Rs] {
            for expected in [1.75, 1.] {
                input.pad_button(key, true);
                assert_eq!(step(&mut c, &mut input), expected);
                assert_eq!(step(&mut c, &mut input), expected);
                input.pad_button(key, false);
                assert_eq!(step(&mut c, &mut input), expected);
            }
        }
        input.key(KeyCode::KeyW, true);
        assert_eq!(step(&mut c, &mut input), 1., "hold adjusts only an active sight");
        input.key(KeyCode::KeyW, false);
        input.key(KeyCode::KeyZ, true);
        assert_eq!(step(&mut c, &mut input), 1.75);
        assert_eq!(step(&mut c, &mut input), 1.75, "one toggle per press");
        input.key(KeyCode::KeyZ, false);
        input.key(KeyCode::KeyW, true);
        let (_, calls) = bfe_test_alloc::measure_thread(|| {
            for _ in 0..30 {
                step(&mut c, &mut input);
            }
        });
        assert_eq!(calls, 0);
        let power = 1.75 * (1. + 1.5 / 60_f64).powi(30);
        assert!((c.sight_zoom() - power).abs() < 1e-10, "each second adds a share of the power");
        input.key(KeyCode::KeyS, true);
        assert!((step(&mut c, &mut input) - power).abs() < 1e-10);
        input.key(KeyCode::KeyS, false);
        for _ in 0..180 {
            step(&mut c, &mut input);
        }
        assert_eq!(c.sight_zoom(), 5.5);
        input.key(KeyCode::KeyW, false);
        input.key(KeyCode::KeyS, true);
        for _ in 0..180 {
            step(&mut c, &mut input);
        }
        assert_eq!(c.sight_zoom(), 1.75);
        input.key(KeyCode::KeyS, false);
        input.mouse(MouseButton::Middle, true);
        assert_eq!(step(&mut c, &mut input), 1.);
        input.mouse(MouseButton::Middle, false);
        input.key(KeyCode::KeyZ, true);
        assert_eq!(step(&mut c, &mut input), 1.75);
        c.select_turret_zoom(sight, true);
        assert_eq!(c.sight_zoom(), 1., "new gunner or generation");
        c.select_turret_zoom(None, true);
        input.set_context(ControlContext::Infantry);
        input.key(KeyCode::KeyZ, false);
        input.key(KeyCode::KeyZ, true);
        let ((cmd, ..), _) = input.sample_battle(2, 1, true, 1.6, 1., false);
        assert_ne!(cmd.actions & (1 << crate::generated_input::ClientAction::Zoom as u8), 0);
        c.owner.output[o::MODE] = bfe_presentation::layout::camera_mode::SOLDIER as f64;
        assert_eq!(c.sight_zoom(), 3.);
        assert!(Zoom::read(Swbf1, &building).is_none());
    }

    #[test]
    fn a_gunners_commands_and_between_tick_look_take_the_same_sensitivity() {
        use super::super::turrets::Zoom;
        use crate::generated_input::{ClientAction, ClientHeld, ClientLook};
        use crate::input::{BattleCommands, Swbf2Actions};
        use bfe_family::GameFamily::Swbf2;

        let gun = bfe_content::json::parse(r#"{"weapon":{"ZoomMin":8}}"#).unwrap();
        let mut c = cameras();
        c.select_turret_zoom(Zoom::read(Swbf2, &gun), true);
        let right = 1 << ClientHeld::TurnRight as u8;
        let fire = 1 << ClientHeld::Primary as u8;
        let mut sample = BattleCommands::default();
        sample.0.held = right | fire;
        sample.1 = ClientLook { x: 1., y: -12. };
        sample.2.pad_axes = [-0.25, -0.5, 0., 0.];
        let extra = Swbf2Actions::default();
        let mut normal = sample.clone();
        c.turret_input(&mut normal, &extra, Turning::Rates);
        assert_eq!(normal, sample);

        let mut zoomed = sample.clone();
        zoomed.0.actions = 1 << ClientAction::Zoom as u8;
        c.turret_input(&mut zoomed, &extra, Turning::Rates);
        let mut loose = sample.1.clone();
        c.turret_look(&mut loose);
        assert_eq!(loose, ClientLook { x: 0.125, y: -1.5 });
        assert_eq!(zoomed.1, loose);
        assert_eq!(zoomed.0.held, fire);
        assert_eq!(zoomed.2.pad_axes, [0.75 / 8., -0.5 / 8., 0., 0.]);

        let mut servo = sample.clone();
        c.turret_input(&mut servo, &extra, Turning::Servo);
        assert_eq!(servo.1, loose);
        assert_eq!(servo.0.held, sample.0.held);
        assert_eq!(servo.2, sample.2);

        // A ship gun turns 1/60 of its speed a tick by key: an eighth of it, as mouse movement.
        let mut chair = sample.clone();
        chair.0.actions = 1 << ClientAction::Zoom as u8;
        chair.0.mouse_scale = 1024.;
        c.select_turret_zoom(Zoom::read(Swbf2, &gun), true);
        c.turret_input(&mut chair, &extra, Turning::Chair);
        assert_eq!((chair.0.held, chair.0.actions), (fire, 0), "the soldier's own sight stays down");
        let controls = crate::local::space::controls(&chair.0, &chair.1, &chair.2, Default::default());
        assert!((controls.turret_look[0] - (-0.125 * 0.5 - 1. / 480.)).abs() < 1e-12, "{controls:?}");
        assert_eq!(controls.turret_turn, 0.);

        c.select_turret_zoom(None, true);
        c.turret_input(&mut normal, &extra, Turning::Rates);
        assert_eq!(normal, sample);
    }

    #[test]
    fn a_turret_without_a_magnifying_weapon_ignores_zoom() {
        use super::super::turrets::Zoom;
        use bfe_family::GameFamily::Swbf2;
        let mut c = cameras();
        c.owner.output[o::MODE] = bfe_presentation::layout::camera_mode::TURRET as f64;
        let mut commands = crate::input::BattleCommands::default();
        commands.0.actions = 1 << crate::generated_input::ClientAction::Zoom as u8;
        for raw in [
            r#"{}"#,
            r#"{"weapon":{}}"#,
            r#"{"weapon":{"ZoomMin":1,"ZoomMax":1}}"#,
            r#"{"weapon":{"ZoomMin":"bad","ZoomMax":5}}"#,
            r#"{"weapon":{"ZoomMin":3,"ZoomMax":2}}"#,
        ] {
            c.select_turret_zoom(Zoom::read(Swbf2, &bfe_content::json::parse(raw).unwrap()), true);
            c.turret_input(&mut commands, &crate::input::Swbf2Actions { zoom_in: true, ..Default::default() }, Turning::Rates);
            assert_eq!(c.sight_zoom(), 1., "{raw}");
        }
    }

    #[test]
    fn the_headset_takes_magnification_only_from_the_active_sight() {
        use bfe_presentation::layout::camera_mode as mode;
        let mut c = cameras();
        c.owner.input[f::ZOOM] = 4.;
        c.owner.input[f::REMOTE_ZOOM] = 2.5;
        for (active, zoom) in [
            (mode::SOLDIER, 4.), (mode::REMOTE, 2.5), (mode::TURRET, 1.),
            (mode::VEHICLE, 1.), (mode::DEATH, 1.),
        ] {
            c.owner.output[o::MODE] = f64::from(active);
            assert_eq!(c.sight_zoom(), zoom);
        }
    }

    #[test]
    fn zoom_first_person_keeps_released_truthy_for_2004_and_parses_strings_for_2005() {
        let parse = |text: &str| bfe_content::json::parse(text).unwrap();
        let flag_true = parse(r#"{"ZoomFirstPerson":true}"#);
        let str_zero = parse(r#"{"ZoomFirstPerson":"0"}"#);
        let str_one = parse(r#"{"ZoomFirstPerson":"1"}"#);
        assert!(zoom_first_person_for_family(bfe_family::GameFamily::Swbf1, &flag_true));
        // Released 2004 truthy() treats any non-empty string as truthy.
        assert!(zoom_first_person_for_family(bfe_family::GameFamily::Swbf1, &str_zero));
        assert!(zoom_first_person_for_family(bfe_family::GameFamily::Swbf1, &str_one));
        // 2005 parses numeric strings and booleans accurately.
        assert!(zoom_first_person_for_family(bfe_family::GameFamily::Swbf2, &flag_true));
        assert!(!zoom_first_person_for_family(bfe_family::GameFamily::Swbf2, &str_zero));
        assert!(zoom_first_person_for_family(bfe_family::GameFamily::Swbf2, &str_one));
    }
}
