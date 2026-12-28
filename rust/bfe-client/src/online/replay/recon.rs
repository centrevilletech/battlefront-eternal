//! Recon droid client prediction (both 2004 and 2005).
//! Replays pending commands through `ClientMode::Recon` over the client's
//! native collision world so movement, yaw/pitch, zoom and primary shots
//! respond at the same latency as moving on foot, both offline and online.
use super::{recon_shots::ReconShots, History, Loose, Receiver, Sender, Shot, COMMANDS, SNAP};
use crate::generated_input::{ClientAction, ClientHeld};
use crate::online::receiver::Own;
use bfe_content::{Object, Value};
use bfe_content_native::BattleContent;
use bfe_sim::{
    client::ClientPrediction,
    collision::State as CollisionState,
    gen::{
        ClientArsenalTail, ClientFrame, ClientMode, ClientReconClass, ClientReconState,
        ClientResult, ClientWeapons, ReconCamera, ReconSalvo, Weapon,
    },
    prediction::corrections::{
        decode_own_player, decode_recon_camera, decode_recon_header, decode_recon_payload,
        decode_recon_salvo_header, decode_recon_salvo_values, decode_recon_vector,
        restore_arsenal_weapon,
    },
    store::DefId,
};

#[derive(Clone, Copy)]
pub(crate) struct ReconTurn {
    speed: f64,
    pitch: [f64; 2],
    zoom: f64,
    can_zoom: bool,
}

impl ReconTurn {
    pub(crate) fn read(def: &Value, zoom: f64) -> Self {
        use bfe_content::odf::num;
        let defaults = bfe_sim::recon::DroidDef::default();
        let limits = def.get("PitchLimits").and_then(Value::as_array).unwrap_or_default();
        let gun = bfe_sim::world::admit::rows::recon::droid_guns(def)
            .and_then(Value::as_array)
            .and_then(|guns| guns.first());
        Self {
            speed: num(def.get("MaxTurnSpeed"), defaults.turn),
            pitch: std::array::from_fn(|i| num(limits.get(i), defaults.pitch[i]) * std::f64::consts::PI / 180.),
            zoom,
            can_zoom: num(gun.and_then(|w| w.get("ZoomMax")), 1.) > 1.,
        }
    }

    fn apply_loose(&self, aim: &mut [f64; 2], loose: &Loose, zoom: f64) {
        if loose.x == 0. && loose.y == 0. {
            return;
        }
        let rate = self.speed / 2048.;
        let x = loose.x.clamp(-10000., 10000.) * loose.scale;
        let y = loose.y.clamp(-10000., 10000.) * loose.scale * if loose.invert { 1. } else { -1. };
        aim[0] -= x * rate;
        aim[1] = (aim[1] + y * rate / zoom.max(1.)).max(self.pitch[0]).min(self.pitch[1]);
    }
}

impl History {
    /// Only commands after the applied correction remain here. As in
    /// Authority::fly, the turn keys apply once a tick and only pitch takes
    /// the droid gun's zoom. A soldier's scope, posture and lock have no say.
    pub(crate) fn recon_aim(&self, own: &Own, controls: ReconTurn) -> ([f64; 2], f64) {
        let mut aim = [own.remote_yaw, own.remote_pitch];
        let mut zoom = if own.remote_zoom_step == 0 { 1. } else { controls.zoom };
        let mut held = self.held(own.generation);
        let rate = controls.speed / 2048.;
        let apply = |aim: &mut [f64; 2], [x, y]: [f64; 2], zoom: f64| {
            aim[0] -= x * rate;
            aim[1] = (aim[1] + y * rate / zoom).max(controls.pitch[0]).min(controls.pitch[1]);
        };
        let mut tick = own.tick;
        // Keep the same two-second replay limit as the recon controller.
        let mut pending = (0..self.count)
            .map(|n| (self.at + n) % COMMANDS)
            .filter(|&i| self.rows[i].generation == own.generation && self.rows[i].tick <= own.tick + 120.)
            .peekable();
        while pending.peek().is_some() && tick < own.tick + 120. {
            tick += 1.;
            let mut actions = 0;
            let mut look = [0.; 2];
            while let Some(i) = pending.next_if(|&i| self.rows[i].tick <= tick) {
                let cmd = &self.rows[i];
                actions |= cmd.actions;
                held = cmd.held;
                let scale = if cmd.has_mouse_scale && cmd.mouse_scale.is_finite() && cmd.mouse_scale > 0. {
                    cmd.mouse_scale.min(2.)
                } else {
                    1.
                };
                look[0] += self.looks[i].x.clamp(-10000., 10000.) * scale;
                look[1] += self.looks[i].y.clamp(-10000., 10000.) * scale * if cmd.invert == Some(true) { 1. } else { -1. };
            }
            let pressed = |a: ClientAction| actions & (1 << a as u8) != 0;
            // A return takes the controls before flight. Wait for the actual
            // handoff before choosing a different camera or body.
            if [ClientAction::Use, ClientAction::NextPrimary, ClientAction::PreviousPrimary, ClientAction::NextSecondary]
                .into_iter().any(pressed) {
                return (aim, zoom);
            }
            if pressed(ClientAction::Zoom) && controls.can_zoom {
                zoom = if zoom > 1. { 1. } else { controls.zoom };
            }
            let key = |k: ClientHeld| f64::from(held & (1 << k as u8) != 0);
            aim[0] -= (key(ClientHeld::TurnRight) - key(ClientHeld::TurnLeft)) * controls.speed * (1. / 60.);
            apply(&mut aim, look, zoom);
        }
        controls.apply_loose(&mut aim, &self.loose, zoom);
        (aim, zoom)
    }
}

/// A round fired by the player's piloted recon droid during client prediction.
#[derive(Clone, Copy, Debug)]
pub struct ReconShot {
    /// This round in the replay's account of them (`ReconShots`).
    pub serial: u32,
    /// Combat registry definition id of the bolt ordnance.
    pub round: usize,
    pub channel: u32,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
}

#[derive(Clone, Copy)]
pub(crate) struct ReconView {
    owner: [f64; 3],
    pub remote: (u16, u32, usize),
    tick: f64,
    pub position: [f64; 3],
    pub aim: [f64; 2],
    pub zoom: f64,
}

impl ReconView {
    /// Fallback pose when no binary recon checkpoint is available to replay
    /// (for instance in synthetic unit fixtures).
    pub(super) fn sample(previous: Option<Self>, receiver: &Receiver, sender: &Sender, dt: f64) -> Option<Self> {
        let own = &receiver.own;
        let zoom = sender.recon_zoom?;
        let owner = [receiver.epoch, own.id, own.generation];
        let remote = own.remote?;
        let mut position = own.remote_position;
        if let Some(old) = previous.filter(|old| old.owner == owner && old.remote == remote && own.tick >= old.tick) {
            let delta: [f64; 3] = std::array::from_fn(|i| old.position[i] - position[i]);
            if delta.iter().map(|d| d * d).sum::<f64>() <= SNAP * SNAP {
                let remaining = (-30. * dt.max(0.)).exp();
                position = std::array::from_fn(|i| position[i] + delta[i] * remaining);
            }
        }
        Some(Self { owner, remote, tick: own.tick, position, aim: [sender.yaw, sender.pitch], zoom })
    }
}

struct ReconGun {
    round: usize,
    initial: Weapon,
}

struct ReconClass {
    controls: ReconTurn,
    guns: Vec<ReconGun>,
    strikes: Vec<(u8, u8)>,
    owner: ClientPrediction,
}

pub(super) struct ReconReplay {
    classes: Vec<Option<ReconClass>>,
    identity: Option<([f64; 3], (u16, u32, usize))>,
    shown_tick: f64,
    shown_position: [f64; 3],
    smoother: bfe_pose::smoothing::SmootherState,
    before: Option<ClientReconState>,
    current: Option<ClientReconState>,
    active_class: Option<usize>,
    /// The droid the rounds shown so far belong to. It outlives a frame
    /// without a usable checkpoint, so no press is shown again after one.
    droid: Option<([f64; 3], (u16, u32, usize))>,
    droids: u32,
    weapons_scratch: Vec<Weapon>,
}

impl ReconReplay {
    pub(super) fn new(content: &BattleContent) -> Result<Self, String> {
        let defs = content.defs()?;
        let mut classes: Vec<Option<ReconClass>> = (0..=defs.registry.combat.len()).map(|_| None).collect();
        let mut words = Vec::new();
        // The world's droids ride on its water: the same cells the hulls use.
        let water = crate::online::hull_replay::build_map_rules(&content.content.battle.world, -500.)?.water;
        for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
            if def.get("base").and_then(Value::as_str) != Some("droid") {
                continue;
            }
            if def.get("GuidedMissile").is_some_and(Value::truthy) {
                continue;
            }
            let guns_val = bfe_sim::world::admit::rows::recon::droid_guns(def)
                .and_then(Value::as_array)
                .unwrap_or_default();
            // Wrap as `{ "droid": { ...def, "weapons": guns } }` so `sim::client::recon::Session`
            // sees the same structure for both 2004 and 2005 droids.
            let mut droid_obj = Object::new();
            if let Some(obj) = def.as_object() {
                for (k, v) in obj.entries() {
                    droid_obj.set(std::rc::Rc::from(k), v.clone());
                }
            }
            if let Some(guns_node) = bfe_sim::world::admit::rows::recon::droid_guns(def) {
                droid_obj.set(std::rc::Rc::from("weapons"), guns_node.clone());
            }
            let mut wrapper = Object::new();
            wrapper.set(std::rc::Rc::from("droid"), Value::Object(std::rc::Rc::new(droid_obj)));
            let wrapped = Value::Object(std::rc::Rc::new(wrapper));

            let muzzle = bfe_sim::world::admit::rows::recon::muzzle(&content.content.battle, def);
            let count = guns_val.len();
            words.clear();
            words.resize(ClientReconClass::WORDS, 0.);
            let ids_at = words.len() as u32;
            for slot in 0..count {
                words.push((slot + 1) as f64);
            }
            let definition_at = words.len() as u32;
            crate::online::checkpoint::value(&wrapped, &mut words);
            let header = ClientReconClass {
                count: count as u32,
                ids_at,
                definition_at,
                muzzle,
            };
            header.put(&mut words[..ClientReconClass::WORDS], &mut Vec::new());

            let mut owner = ClientPrediction::default();
            if owner.configure_recon(&words, content.content.battle.family).is_err() {
                continue;
            }
            owner.set_recon_water(water.clone());
            let mut guns = Vec::with_capacity(count);
            let mut strikes = Vec::new();
            let mut ok = true;
            for (slot, gun) in guns_val.iter().enumerate() {
                let Some(initial) = owner.recon_initial_weapon(DefId((slot + 1) as u32)) else {
                    ok = false;
                    break;
                };
                let round = gun
                    .get("ordnance")
                    .and_then(|o| defs.registry.definitions().position(|(_, d)| d.same(o)))
                    .map_or(0, |at| at + 1);
                guns.push(ReconGun { round, initial });
                let charges = gun.get("charges").and_then(Value::as_array).unwrap_or_default();
                for level in 0..=charges.len() {
                    let has_strike = if level == 0 {
                        gun.get("strike").is_some_and(Value::truthy)
                    } else {
                        charges[level - 1]
                            .get("strike")
                            .or_else(|| gun.get("strike"))
                            .is_some_and(Value::truthy)
                    };
                    if has_strike {
                        strikes.push((slot as u8, level as u8));
                    }
                }
            }
            if !ok {
                continue;
            }
            let zoom_min = guns_val
                .first()
                .and_then(|w| w.get("ZoomMin"))
                .map_or(1., |v| bfe_content::js::to_number(Some(v)))
                .max(1.);
            let controls = ReconTurn::read(def, zoom_min);
            classes[i + 1] = Some(ReconClass { controls, guns, strikes, owner });
        }
        Ok(Self {
            classes,
            identity: None,
            shown_tick: 0.,
            shown_position: [0.; 3],
            smoother: Default::default(),
            before: None,
            current: None,
            active_class: None,
            droid: None,
            droids: 0,
            weapons_scratch: Vec::with_capacity(4),
        })
    }

    pub(super) fn reset(&mut self) {
        self.identity = None;
        self.shown_tick = 0.;
        self.shown_position = [0.; 3];
        self.smoother.reset();
        self.before = None;
        self.current = None;
        self.active_class = None;
    }

    pub(super) fn active(&self) -> bool {
        self.current.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn predict(
        &mut self,
        r: &Receiver,
        sender: &Sender,
        words: &mut Vec<f64>,
        flags: &[f64],
        world: u32,
        water_level: Option<f64>,
        collision: &mut CollisionState,
        out_shots: &mut Vec<Shot>,
        account: &mut ReconShots,
    ) -> bool {
        let Some(remote @ (_, _, rdef)) = r.own.remote else {
            self.reset();
            return false;
        };
        if !r.own.alive || r.checkpoint_length == 0 {
            self.reset();
            return false;
        }
        let Some(class) = self.classes.get_mut(rdef).and_then(Option::as_mut) else {
            self.reset();
            return false;
        };
        let bytes = &r.checkpoint[..r.checkpoint_length];
        let Ok(own_state) = decode_own_player(Some(bytes), true) else {
            self.reset();
            return false;
        };
        let Some(rem_bytes) = own_state.remote.and_then(|rem| rem.payload.get(bytes)) else {
            self.reset();
            return false;
        };
        let Ok(header) = decode_recon_header(Some(rem_bytes)) else {
            self.reset();
            return false;
        };
        if header.bits & 2 == 0 || header.bits & 1 != 0 {
            self.reset();
            return false;
        }
        let mut cursor = header.cursor;
        self.weapons_scratch.clear();
        for slot in 0..header.weapon_count as usize {
            let Ok(wp) = decode_recon_payload(rem_bytes, cursor) else {
                self.reset();
                return false;
            };
            cursor = wp.cursor;
            let Some(gun) = class.guns.get(slot) else {
                self.reset();
                return false;
            };
            let Some(payload) = wp.payload.get(rem_bytes) else {
                self.reset();
                return false;
            };
            let Ok(restored) = restore_arsenal_weapon(payload, &gun.initial) else {
                self.reset();
                return false;
            };
            self.weapons_scratch.push(restored);
        }
        let Ok(salvo_head) = decode_recon_salvo_header(rem_bytes, cursor) else {
            self.reset();
            return false;
        };
        cursor = salvo_head.cursor;
        let salvo = if let Some((w_idx, l_idx)) = salvo_head.definition {
            let Ok(sv) = decode_recon_salvo_values(rem_bytes, cursor) else {
                self.reset();
                return false;
            };
            cursor = sv.cursor;
            let mut vecs = [[0.; 3]; 4];
            for v in &mut vecs {
                let Ok(rv) = decode_recon_vector(rem_bytes, cursor, 3) else {
                    self.reset();
                    return false;
                };
                cursor = rv.cursor;
                v.copy_from_slice(&rv.values[..3]);
            }
            let strike = class
                .strikes
                .iter()
                .position(|&pair| pair == (w_idx, l_idx))
                .unwrap_or(0) as u32;
            Some(ReconSalvo {
                strike,
                at: vecs[0],
                x: vecs[1],
                y: vecs[2],
                z: vecs[3],
                left: f64::from(sv.left),
                wait: sv.wait,
            })
        } else {
            None
        };
        let Ok(cam_seg) = decode_recon_camera(rem_bytes, cursor) else {
            self.reset();
            return false;
        };
        let (camera, aspect, has_camera) = match cam_seg.camera {
            Some(cam) => (
                ReconCamera {
                    position: cam.position,
                    rotation: cam.quaternion,
                    fov: cam.fov,
                    reach: cam.reach,
                    fresh: cam.fresh,
                },
                cam.aspect,
                true,
            ),
            None => (
                ReconCamera { rotation: [0., 0., 0., 1.], reach: 1., fresh: true, ..Default::default() },
                16. / 9.,
                false,
            ),
        };

        let owner = [r.epoch, r.own.id, r.own.generation];
        let key = (owner, remote);
        let same_remote = self.identity == Some(key);
        if !same_remote {
            self.identity = Some(key);
            self.shown_tick = 0.;
            self.shown_position = header.position;
            self.smoother.reset();
            self.before = None;
            self.current = None;
        }
        if self.droid != Some(key) {
            self.droid = Some(key);
            self.droids = self.droids.wrapping_add(1).max(1);
        }
        let prev_tick = self.shown_tick;
        let prev_before = self.before.take();

        let state = ClientReconState {
            position: header.position,
            velocity: header.velocity,
            eye: [0.; 3],
            aim: [0.; 3],
            target: [0.; 3],
            yaw: header.numbers[0],
            pitch: header.numbers[1],
            health: header.numbers[2],
            dead: header.bits & 1 != 0,
            countdown: header.numbers[3],
            team: r.own.team as f64,
            piloted: header.bits & 2 != 0,
            seed: header.random_seed,
            look_x: header.numbers[4],
            look_y: header.numbers[5],
            zoom: header.zoom_step != 0,
            first_person: Some(header.bits & 4 != 0),
            camera,
            has_camera,
            aspect,
            salvo,
            view_first: None,
            view_aspect: aspect,
            has_view_aspect: false,
            water_level: water_level.unwrap_or(0.),
            has_water_level: water_level.is_some(),
            needs_aim: true,
        };

        words.clear();
        words.resize(ClientFrame::WORDS, 0.);
        let recon_at = words.len() as u32;
        words.resize(words.len() + ClientReconState::WORDS, 0.);
        state.put(&mut words[recon_at as usize..], &mut Vec::new());

        let weapons_at = words.len() as u32;
        words.resize(words.len() + ClientWeapons::WORDS, 0.);
        ClientWeapons { count: self.weapons_scratch.len() as u32 }
            .put(&mut words[weapons_at as usize..], &mut Vec::new());
        for w in &self.weapons_scratch {
            let at = words.len();
            words.resize(at + Weapon::WORDS, 0.);
            w.put(&mut words[at..], &mut Vec::new());
        }
        let tail_at = words.len();
        words.resize(tail_at + ClientArsenalTail::WORDS, 0.);
        ClientArsenalTail {
            primary: f64::from(header.selected[0]),
            secondary: f64::from(header.selected[1]),
            zoom_step: 0.,
            barrels_count: 0,
        }
        .put(&mut words[tail_at..], &mut Vec::new());
        let weapons_words = words.len() as u32 - weapons_at;

        let (commands_at, commands_count) = sender.history.write(words);
        let flags_at = words.len() as u32;
        let flags_count = flags.len() as u32;
        words.extend_from_slice(flags);

        let frame = ClientFrame {
            mode: ClientMode::Recon,
            epoch: r.epoch,
            identity: r.own.id,
            generation: r.own.generation,
            source: f64::from(self.droids),
            authority_tick: r.own.tick,
            world,
            ignored: -1.,
            recon_at,
            weapons_at,
            weapons_words,
            flags_at,
            flags_count,
            commands_at,
            commands_count,
            held: sender.history.held(r.own.generation),
            mouse_scale: 1.,
            check_tick: self.shown_tick,
            ..Default::default()
        };
        frame.put(&mut words[..ClientFrame::WORDS], &mut Vec::new());

        if class.owner.predict_session(words, collision).is_err() {
            self.reset();
            return false;
        }
        if class.owner.output.len() < ClientResult::WORDS {
            self.reset();
            return false;
        }
        let result = ClientResult::take(&class.owner.output, &[]);
        if result.recon_words as usize != ClientReconState::WORDS {
            self.reset();
            return false;
        }
        let current = ClientReconState::take(&class.owner.output[result.recon_at as usize..], &[]);
        if result.check_found {
            let note = self.smoother.note(self.shown_position, result.check_position, SNAP);
            if note.reset {
                self.smoother.reset();
            }
        }
        self.shown_tick = result.tick;
        self.shown_position = current.position;
        if result.ticks != 0 && result.before_at != 0 {
            let at = result.before_at as usize;
            self.before = class
                .owner
                .output
                .get(at..at + ClientReconState::WORDS)
                .map(|row| ClientReconState::take(row, &[]));
        } else if same_remote && result.tick == prev_tick {
            self.before = prev_before;
        }
        self.current = Some(current);
        self.active_class = Some(rdef);

        for shot in class.owner.recon_shots() {
            let Some(gun) = class.guns.get(shot.weapon as usize).filter(|gun| gun.round != 0) else {
                continue;
            };
            if out_shots.len() == out_shots.capacity() {
                break;
            }
            let serial = account.fired(r.own.generation, gun.round, shot.channel, shot.tick, shot.sequence);
            out_shots.push(Shot {
                tick: shot.tick,
                weapon: shot.weapon as usize,
                level: shot.level as usize,
                button: shot.channel,
                spread: [0.; 2],
                position: shot.origin,
                aim: [0.; 2],
                fire: [0.; 2],
                posture: 0,
                air: false,
                walker: false,
                gun: 0.,
                vehicle: None,
                recon: Some(ReconShot {
                    serial,
                    round: gun.round,
                    channel: shot.channel,
                    origin: shot.origin,
                    direction: shot.direction,
                }),
                suppressed: Default::default(),
                origin: std::cell::Cell::new(Some(shot.origin)),
                direction: std::cell::Cell::new(Some(shot.direction)),
            });
        }
        true
    }

    pub(super) fn present(&mut self, alpha: f64, dt: f64, loose: &Loose) -> Option<ReconView> {
        let (owner, remote) = self.identity?;
        let current = self.current.as_ref()?;
        let class = self.classes.get(self.active_class?)?.as_ref()?;
        if self.smoother.decay(0.05, dt) {
            self.smoother.reset();
        }
        let a = alpha.clamp(0., 1.);
        let mut position = match &self.before {
            Some(before) => std::array::from_fn(|i| before.position[i] + (current.position[i] - before.position[i]) * a),
            None => current.position,
        };
        for (axis, offset) in position.iter_mut().zip(self.smoother.offset) {
            *axis += offset;
        }
        let zoom = if current.zoom && class.controls.can_zoom { class.controls.zoom } else { 1. };
        let mut aim = [current.yaw, current.pitch];
        if current.piloted && !current.dead {
            class.controls.apply_loose(&mut aim, loose, zoom);
        }
        Some(ReconView {
            owner,
            remote,
            tick: self.shown_tick,
            position,
            aim,
            zoom,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated_input::{ClientCommand, ClientLook};
    use bfe_family::GameFamily;

    #[test]
    fn recon_turns_once_a_tick_and_returns_before_zoom_or_look() {
        let controls = ReconTurn { speed: 3., pitch: [-0.25, 0.5], zoom: 3., can_zoom: true };
        let own = Own { generation: 4., tick: 10., remote_yaw: 1., ..Default::default() };
        let mut history = History::default();
        let right = ClientCommand { held: 1 << ClientHeld::TurnRight as u8, ..Default::default() };
        history.push(&right, &Default::default(), &Default::default(), 10., 4., 1.);
        history.acknowledge(1.);
        // Neither a different soldier nor a command beyond the replay window advances the keys.
        history.push(&right, &Default::default(), &Default::default(), 11., 3., 2.);
        history.push(&right, &Default::default(), &Default::default(), 131., 4., 3.);
        assert_eq!(history.recon_aim(&own, controls), ([1., 0.], 1.));
        let zoom = ClientCommand { actions: 1 << ClientAction::Zoom as u8, ..right };
        history.push(&zoom, &ClientLook { x: 64., y: -512. }, &Default::default(), 13., 4., 4.);
        history.push(&zoom, &ClientLook { x: 64., y: 256. }, &Default::default(), 13., 4., 5.);
        let ([yaw, pitch], factor) = history.recon_aim(&own, controls);
        assert!((yaw - (1. - 3. * 3. / 60. - 128. * 3. / 2048.)).abs() < 1e-12);
        assert_eq!((pitch, factor), (0.125, 3.));
        history.push(&Default::default(), &ClientLook { x: 0., y: 5000. }, &Default::default(), 14., 4., 6.);
        assert_eq!(history.recon_aim(&own, controls), ([yaw, -0.25], 3.));
        let exit = ClientCommand { actions: zoom.actions | 1 << ClientAction::Use as u8, ..Default::default() };
        history.push(&exit, &ClientLook { x: 512., y: -5000. }, &Default::default(), 15., 4., 7.);
        history.loose.x = 256.;
        history.loose.scale = 1.;
        assert_eq!(history.recon_aim(&own, controls), ([yaw, -0.25], 3.));
    }

    #[test]
    fn recon_replacement_and_teleport_drop_lag_for_both_games() {
        let mut r = Receiver::new(serde_json::Value::Null);
        r.own = Own { alive: true, remote: Some((4, 2, 5)), tick: 10., ..Default::default() };
        let mut s = Sender::default();
        s.recon_turns.push((5, ReconTurn::read(&Value::Null, 1.)));
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            r.control_family = family;
            r.own.alive = true;
            r.own.remote = Some((4, 2, 5));
            r.own.remote_position = [0.; 3];
            s.preview(&r);
            let first = ReconView::sample(None, &r, &s, 0.).expect("both games sample recon");
            r.own.remote_position[0] = 1.;
            r.own.remote = Some((4, 3, 5));
            let next = ReconView::sample(Some(first), &r, &s, 0.).unwrap();
            assert_eq!(next.position[0], 1.);
            r.own.remote_position[0] = 21.;
            let jumped = ReconView::sample(Some(next), &r, &s, 0.).unwrap();
            assert_eq!(jumped.position[0], 21.);
            r.own.remote_position[0] = 22.;
            r.epoch += 1.;
            assert_eq!(ReconView::sample(Some(jumped), &r, &s, 0.).unwrap().position[0], 22.);
            r.own.alive = false;
            s.preview(&r);
            assert!(ReconView::sample(Some(jumped), &r, &s, 0.).is_none());
        }
    }
}
