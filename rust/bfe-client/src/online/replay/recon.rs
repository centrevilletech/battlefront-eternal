//! The 2005 recon droid steers from its own correction. Look can be shown
//! immediately. The droid and its chase pivot share one smoothed position.
use super::{History, Receiver, Sender, COMMANDS, SNAP};
use crate::generated_input::{ClientAction, ClientHeld};
use crate::online::receiver::Own;

#[derive(Clone, Copy)]
pub(crate) struct ReconTurn {
    speed: f64,
    pitch: [f64; 2],
    zoom: f64,
    can_zoom: bool,
}

impl ReconTurn {
    pub(crate) fn read(def: &bfe_content::Value, zoom: f64) -> Self {
        use bfe_content::{odf::num, Value};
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
        let loose = &self.loose;
        if loose.x != 0. || loose.y != 0. {
            let x = loose.x.clamp(-10000., 10000.) * loose.scale;
            let y = loose.y.clamp(-10000., 10000.) * loose.scale;
            apply(&mut aim, [x, if loose.invert { y } else { -y }], zoom);
        }
        (aim, zoom)
    }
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
    pub(super) fn sample(previous: Option<Self>, receiver: &Receiver, sender: &Sender, dt: f64) -> Option<Self> {
        let own = &receiver.own;
        let zoom = sender.recon_zoom?;
        let owner = [receiver.epoch, own.id, own.generation];
        let remote = own.remote?;
        let mut position = own.remote_position;
        if let Some(old) = previous.filter(|old| old.owner == owner && old.remote == remote && own.tick >= old.tick) {
            let delta: [f64; 3] = std::array::from_fn(|i| old.position[i] - position[i]);
            if delta.iter().map(|d| d * d).sum::<f64>() <= SNAP * SNAP {
                // Only translation trails. Turning the view about the droid
                // must move the end of the chase boom in the same frame.
                let remaining = (-30. * dt.max(0.)).exp();
                position = std::array::from_fn(|i| position[i] + delta[i] * remaining);
            }
        }
        Some(Self { owner, remote, tick: own.tick, position, aim: [sender.yaw, sender.pitch], zoom })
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
    fn recon_replacement_and_teleport_drop_lag_and_2004_keeps_its_own_camera() {
        let mut r = Receiver::new(serde_json::Value::Null);
        r.own = Own { alive: true, remote: Some((4, 2, 5)), tick: 10., ..Default::default() };
        let mut s = Sender::default();
        s.recon_turns.push((5, ReconTurn::read(&bfe_content::Value::Null, 1.)));
        s.preview(&r);
        assert!(ReconView::sample(None, &r, &s, 0.).is_none());
        r.control_family = GameFamily::Swbf2;
        s.preview(&r);
        let first = ReconView::sample(None, &r, &s, 0.);
        r.own.remote_position[0] = 1.;
        r.own.remote = Some((4, 3, 5));
        let next = ReconView::sample(first, &r, &s, 0.).unwrap();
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
