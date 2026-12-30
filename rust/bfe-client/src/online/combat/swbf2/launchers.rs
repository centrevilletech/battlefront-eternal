//! The shot names the firing weapon and barrel even when the projectile has
//! already hit something or its first sample is metres downrange.
use super::{duplicate_salvo_origin, Flash, FlashSource, LaunchPoint, MissionEffects, PendingLaunch, Salvo, SalvoFlash, Value};
use crate::online::mounted_feedback::MountedFeedback;

pub(super) fn ordnance(gun: &Value) -> Option<&Value> {
    let round = gun.get("ordnance").or_else(|| gun.get("droid"))?;
    (matches!(round.get("base").and_then(Value::as_str), Some("bullet" | "missile" | "shell" | "sticky" | "grenade"))
        || round.get("GuidedMissile").is_some_and(Value::truthy))
        .then_some(round)
}

#[derive(Clone, Copy)]
pub(in crate::online) struct LauncherShot {
    pub id: u32,
    pub owner: (u32, u32),
    pub mount: (u32, u32, usize),
    pub weapon: usize,
    pub channel: usize,
    pub tick: f64,
    pub position: [f64; 3],
    pub direction: [f64; 3],
}

/// A flash can be shorter than the time between two frames. A shot first drawn
/// less than this many ticks late flashes from that frame.
const FIRST_DRAW: f64 = 4.;

impl PendingLaunch {
    pub(super) fn first_drawn(mut self, tick: f64) -> Self {
        let late = tick - self.start;
        if matches!(self.point, LaunchPoint::Launcher { .. }) && late < FIRST_DRAW {
            self.start = tick;
            self.end += late;
        }
        self
    }
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Predicted,
    Own,
    Remote,
}

impl LauncherShot {
    fn pending(
        self, flash: &Flash, definition: usize, feedback: &mut MountedFeedback,
        owners: &mut Vec<SalvoFlash>, view: View, shown: f64,
    ) -> Option<PendingLaunch> {
        if flash.muzzle.radius <= 0. && flash.groups.is_empty() {
            return None;
        }
        let start = if view == View::Predicted { shown } else { self.tick };
        let end = start + flash.muzzle.ticks;
        // An own answer too late to draw must still use up its prediction.
        let expired = end.max(start + FIRST_DRAW) <= shown;
        if expired && view != View::Own {
            return None;
        }
        // Group pellets on their firing tick, even across frames. Record a
        // confirmation too, so its later pellets cannot claim another press.
        let salvo = if view == View::Predicted { Salvo::Predicted(self.weapon) } else { Salvo::Shot(self.weapon) };
        if duplicate_salvo_origin(owners, self.owner, self.tick, salvo, self.position) {
            return None;
        }
        owners.push((self.owner, self.tick, salvo, self.position));
        if view == View::Predicted {
            feedback.remember(self.owner.1, self.mount, self.weapon, self.channel, self.tick);
        } else if view == View::Own && feedback.claim(self.owner.1, self.mount, self.weapon, self.channel, self.tick) || expired {
            return None;
        }
        Some(PendingLaunch {
            point: LaunchPoint::Launcher { definition, position: self.position, direction: self.direction },
            id: self.id, generation: 0, owner: self.owner,
            weapon: if self.mount.0 == 0 { self.weapon } else { 0 },
            start, end, source: FlashSource::Weapon(self.weapon),
        })
    }
}

impl MissionEffects {
    pub(in crate::online) fn launcher(&self, weapon: usize) -> bool {
        self.launcher_rounds.get(weapon).is_some_and(Option::is_some)
    }

    pub(in crate::online) fn launch(
        &mut self, shot: LauncherShot, feedback: &mut MountedFeedback, own: (u32, u32),
        predicted: bool, shown: f64,
    ) {
        let Some(definition) = self.launcher_rounds.get(shot.weapon).copied().flatten() else { return };
        let flash = &self.weapon_flash[shot.weapon].0;
        if self.owners.len() == self.owners.capacity() || self.pending_launches.len() == self.pending_launches.capacity() {
            self.refused = self.refused.saturating_add(1);
            return;
        }
        let view = if predicted { View::Predicted } else if shot.owner == own { View::Own } else { View::Remote };
        let Some(launch) = shot.pending(flash, definition, feedback, &mut self.owners, view, shown) else { return };
        self.pending_launches.push(launch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{flush_launches_in, rounds::Muzzle, FlashAnchor, LaunchOut, Spawner};

    const OWN: (u32, u32) = (8, 3);
    const TUBE: [f64; 3] = [2., 3., 4.];

    fn shot() -> LauncherShot {
        LauncherShot {
            id: 19, owner: (7, 2), mount: (42, 1, 0), channel: 1, weapon: 1,
            tick: 12., position: TUBE, direction: [1., 0., 0.],
        }
    }

    fn flash() -> Flash {
        Flash {
            groups: vec![0], deployed: false,
            muzzle: Muzzle { radius: 0.15, ticks: 6., color: [1.; 4], light: None },
        }
    }

    fn draw(shot: LauncherShot, predicted: bool, scoped: bool, pose: Option<[f64; 3]>) -> Option<([f64; 3], usize)> {
        let content = serde_json::from_value(serde_json::json!({"definitions": [], "groups": [[]]})).unwrap();
        let mut effects = Spawner::new(bfe_presentation::Presentation::new(
            content,
            bfe_presentation::Limits { effects: 16, emitters: 16, particles: 32, commands: 64, events: 64 },
        ));
        let weapons = [(Flash::default(), Vec::new()), (flash(), vec![9])];
        let mut out = LaunchOut {
            weapon_flash: &weapons, round_flash: &[], barrel_flashes: &mut Vec::with_capacity(1),
            stopping: &mut Vec::with_capacity(1), bursts: &mut 0, refused: &mut 0,
        };
        let mut feedback = MountedFeedback::default();
        let mut pending = Vec::with_capacity(1);
        let mut owners = Vec::with_capacity(1);
        let view = if predicted { View::Predicted } else { View::Remote };
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            pending.extend(shot.pending(&weapons[1].0, 9, &mut feedback, &mut owners, view, 10.));
            for tick in [10., 12., 13.] {
                flush_launches_in(&mut pending, &mut out, tick, &[], scoped.then_some(OWN), &mut effects, |owner, round| {
                    assert_eq!((owner, round), (shot.owner, 9));
                    pose
                });
                if tick == 10. && !predicted {
                    assert!(out.barrel_flashes.is_empty());
                }
            }
        });
        assert_eq!(allocations, 0);
        assert_eq!(*out.refused, 0);
        assert!(pending.is_empty());
        assert_eq!(*out.bursts as usize, out.barrel_flashes.len());
        out.barrel_flashes.first().map(|(actor, mesh)| {
            let Some(FlashAnchor::Actor(owner, weapon)) = *actor else { panic!("missing shooter") };
            assert_eq!(owner, shot.owner);
            assert_eq!(mesh.tick(), if predicted { 10. } else { 12. });
            (mesh.position(), weapon)
        })
    }

    #[test]
    fn instant_action_bot_missile_keeps_its_barrel_when_no_actor_is_posed() {
        assert_eq!(draw(shot(), false, false, None), Some((TUBE, 0)));
    }

    #[test]
    fn online_soldier_rocket_uses_the_weapon_pose_even_while_viewer_is_scoped() {
        let soldier = LauncherShot { mount: (0, 0, 0), ..shot() };
        let muzzle = [2., 3., 5.];
        assert_eq!(draw(soldier, false, true, Some(muzzle)), Some((muzzle, 1)));
    }

    #[test]
    fn own_launcher_flashes_on_prediction_even_if_refused_and_never_replays_a_late_answer() {
        for mount in [(0, 0, 0), (42, 1, 0)] {
            let local = LauncherShot { owner: OWN, mount, ..shot() };
            assert!(draw(local, true, false, None).is_some());
            assert!(draw(local, true, true, None).is_none());
            let mut feedback = MountedFeedback::default();
            let mut owners = Vec::with_capacity(3);
            let f = flash();
            assert!(local.pending(&f, 9, &mut feedback, &mut owners, View::Predicted, 1.).is_some());
            let answer = LauncherShot { tick: 15., ..local };
            assert!(answer.pending(&f, 9, &mut feedback, &mut owners, View::Own, 16.).is_none());
            // The claim belongs to one shot. An unpredicted follow-up is still visible.
            let next = LauncherShot { id: 20, tick: 19., ..local };
            assert!(next.pending(&f, 9, &mut feedback, &mut owners, View::Own, 20.).is_some());
        }
    }

    #[test]
    fn bot_and_remote_bullet_pellets_share_one_flash_per_barrel_and_tick() {
        let mut feedback = MountedFeedback::default();
        let mut owners = Vec::with_capacity(3);
        let f = flash();
        let gun = LauncherShot { mount: (0, 0, 0), ..shot() };
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            for pellet in 0..8 {
                let event = LauncherShot { id: 20 + pellet, ..gun };
                let shown = if pellet < 4 { 13. } else { 14. };
                let flash = event.pending(&f, 9, &mut feedback, &mut owners, View::Remote, shown);
                assert_eq!(flash.is_some(), pellet == 0);
            }
            let other = LauncherShot { position: [5., 3., 4.], ..gun };
            assert!(other.pending(&f, 9, &mut feedback, &mut owners, View::Remote, 14.).is_some());
            let next = LauncherShot { tick: 15., ..gun };
            assert!(next.pending(&f, 9, &mut feedback, &mut owners, View::Remote, 16.).is_some());
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn own_shotgun_claims_one_prediction_even_if_the_answer_has_more_pellets() {
        let mut feedback = MountedFeedback::default();
        let mut owners = Vec::with_capacity(3);
        let f = flash();
        let gun = LauncherShot { owner: OWN, mount: (0, 0, 0), ..shot() };
        for i in 0..2 {
            let flash = gun.pending(&f, 9, &mut feedback, &mut owners, View::Predicted, 10.);
            assert_eq!(flash.is_some(), i == 0);
        }
        let answer = LauncherShot { tick: 14., position: [3., 3., 4.], ..gun };
        for shown in [15., 16., 16.] {
            assert!(answer.pending(&f, 9, &mut feedback, &mut owners, View::Own, shown).is_none());
        }
        let next = LauncherShot { tick: 17., ..gun };
        assert!(next.pending(&f, 9, &mut feedback, &mut owners, View::Own, 18.).is_some());
    }

    #[test]
    fn an_own_answer_too_late_to_flash_does_not_hide_the_next_unpredicted_shot() {
        let mut feedback = MountedFeedback::default();
        let mut owners = Vec::with_capacity(3);
        let f = flash();
        let gun = LauncherShot { owner: OWN, mount: (0, 0, 0), ..shot() };
        assert!(gun.pending(&f, 9, &mut feedback, &mut owners, View::Predicted, 10.).is_some());
        assert!(gun.pending(&f, 9, &mut feedback, &mut owners, View::Own, 30.).is_none());
        let next = LauncherShot { tick: 18., ..gun };
        assert!(next.pending(&f, 9, &mut feedback, &mut owners, View::Own, 19.).is_some());
    }

    #[test]
    fn flash_shorter_than_a_frame_is_still_drawn_once_but_an_old_one_is_not() {
        let mut brief = flash();
        brief.muzzle.ticks = 1.5;
        let mut feedback = MountedFeedback::default();
        for (received, drawn, seen) in [(10., 14., true), (14., 14., true), (15., 15., true), (10., 16., false)] {
            let launch = shot().pending(&brief, 9, &mut feedback, &mut Vec::new(), View::Remote, received).unwrap().first_drawn(drawn);
            assert_eq!(launch.end > drawn, seen, "received {received}, drawn {drawn}");
            assert_eq!(launch.start == drawn, seen);
        }
        assert!(shot().pending(&brief, 9, &mut feedback, &mut Vec::new(), View::Remote, 16.).is_none());
    }

    #[test]
    fn joining_or_resuming_does_not_restart_old_launches_or_invent_an_unbound_flash() {
        let mut feedback = MountedFeedback::default();
        for age in [6., 30., 120.] {
            assert!(shot().pending(&flash(), 9, &mut feedback, &mut Vec::new(), View::Remote, 12. + age).is_none());
        }
        assert!(shot().pending(&Flash::default(), 9, &mut feedback, &mut Vec::new(), View::Remote, 12.).is_none());
        for base in ["bullet", "missile", "shell", "sticky", "grenade", "bolt", "beam"] {
            let gun = bfe_content::json::parse(&format!(r#"{{"ordnance":{{"base":"{base}"}}}}"#)).unwrap();
            assert_eq!(ordnance(&gun).is_some(), !matches!(base, "bolt" | "beam"));
        }
        let guided = bfe_content::json::parse(r#"{"droid":{"GuidedMissile":1}}"#).unwrap();
        assert!(ordnance(&guided).is_some());
    }
}
