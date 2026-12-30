//! The HUD choice belongs to one life. Using supplies makes only this battle
//! ineligible for career medals. Both end with this controller, even on restart.
use super::{BattleAuthority, BattleController, Receiver};
use crate::app::settings::CareerRecord;
use crate::local::thread::WorldMessage;
use bfe_battle_ui::pause::FakeConsole;

#[derive(Default)]
pub(in crate::app) struct Session {
    hidden: Option<[u32; 2]>,
}

fn life(receiver: &Receiver) -> [u32; 2] {
    [receiver.own.id as u32, receiver.own.generation as u32]
}

impl Session {
    pub(in crate::app) fn hud_hidden(&self) -> bool {
        self.hidden.is_some()
    }

    pub(super) fn hide_hud(&mut self, receiver: &Receiver) -> bool {
        if self.hidden.is_some() && (!receiver.own.alive || self.hidden != Some(life(receiver))) {
            self.hidden = None;
        }
        self.hud_hidden()
            && !receiver.spectator
            && receiver.own.mount.is_none()
            && receiver.own.remote.is_none()
            && receiver.own.vehicle == 0.
            && !receiver.space_mounted()
            && !receiver
                .mission_score
                .is_some_and(|s| s.outcome.is_some() || s.over || s.game_over)
    }

    fn apply(&mut self, page: FakeConsole, career: &mut CareerRecord) -> Option<WorldMessage> {
        if page.selected[4] {
            self.hidden = (!self.hud_hidden()).then_some(page.life);
        }
        let supplies = WorldMessage::console_supplies(page)?;
        *career = CareerRecord::Assisted;
        Some(supplies)
    }
}

impl BattleController {
    pub(super) fn console_life(&self) -> Option<[u32; 2]> {
        let receiver = self.authority.receiver();
        if !self.can_free_camera()
            || receiver
                .mission_score
                .is_none_or(|s| s.finished || s.faulted)
        {
            return None;
        }
        Some(life(receiver))
    }

    pub(super) fn step_fake_console(&mut self, focused: bool) {
        let Some(page) = self.pause_menu.take_console_request() else {
            return;
        };
        if !focused || self.options_open || self.console_life() != Some(page.life) {
            return;
        }
        let BattleAuthority::InstantAction { world, .. } = &self.authority else {
            return;
        };
        // The normal frame sends Pause(false) after this request. The world
        // checks the body again in case its last pre-pause tick killed it.
        if let Some(message) = self.console.apply(page, &mut self.career) {
            world.send(message);
        }
        self.input.clear();
        self.spawn_ctrl.input.held.clear();
        self.scoreboard_ctrl.input.held.clear();
        self.pause_menu.close(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_sim::units::infantry::fake_console::Request;
    use bfe_battle_ui::pause::{PauseMenu, PauseRowId};

    fn request(rows: &[usize]) -> FakeConsole {
        let mut menu = PauseMenu::new();
        let surface = bfe_battle_ui::OwnedUiSurface::new(1024, 768);
        menu.offer_console(Some([7, 1]));
        menu.open("key", 768.);
        let index = menu
            .visible_rows(&surface)
            .iter()
            .position(|r| r.0 == PauseRowId::FakeConsole)
            .unwrap();
        menu.activate_main_row(
            index,
            &surface,
            &std::collections::BTreeMap::<String, String>::new(),
        );
        for &row in rows {
            menu.console_row(row, true);
        }
        menu.console_row(5, true);
        menu.take_console_request().unwrap()
    }

    #[test]
    fn fake_console_commands_do_not_follow_a_new_life_or_match() {
        let mut session = Session::default();
        let mut record = CareerRecord::default();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.id = 7.;
        receiver.own.generation = 1.;
        receiver.own.alive = true;
        let toggle = request(&[4]);
        assert!(session.apply(toggle, &mut record).is_none());
        assert_eq!(record, CareerRecord::Pending);
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            for _ in 0..128 {
                assert!(session.hide_hud(&receiver));
            }
        });
        assert_eq!(allocations, 0);
        assert!(session.apply(toggle, &mut record).is_none());
        assert!(!session.hide_hud(&receiver));
        let Some(WorldMessage::FakeConsole(grant)) =
            session.apply(request(&[1, 3, 4]), &mut record)
        else {
            panic!()
        };
        assert_eq!(
            grant,
            Request {
                life: [7, 1],
                ammo: true,
                cool: true,
                ..Default::default()
            }
        );
        assert!(session.hide_hud(&receiver));
        receiver.own.generation += 1.;
        assert!(!session.hide_hud(&receiver));
        assert_eq!(record, CareerRecord::Assisted);
        let mut career = Some(crate::app::settings::Swbf2Career { medals: [3; 9] });
        record.step(Some([1; 9]), &mut career, |_| -> Result<(), &str> {
            panic!("saved assisted medals")
        });
        assert_eq!(career.unwrap().medals, [3; 9]);

        let mut fresh = Session::default();
        assert!(!fresh.hud_hidden());
        let mut record = CareerRecord::default();
        fresh.apply(toggle, &mut record);
        record.step(Some([1; 9]), &mut career, |_| Ok::<_, &str>(()));
        assert_eq!(record, CareerRecord::Saved);
        assert_eq!(career.unwrap().medals, [4; 9]);
    }
}
