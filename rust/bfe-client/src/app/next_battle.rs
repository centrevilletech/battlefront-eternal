//! What an online battle's results say of the next one: NEXT, who is ready, the time left, then
//! the battle that is loading. The line never stands still while the player waits.
use super::text_language::caption;
use crate::online::rotation::{countdown_seconds, NextMatch, Tally};
use bfe_battle_ui::scoreboard::NextFoot;

/// The foot last built, kept until one of the things it says changes.
#[derive(Default)]
pub(super) struct Foot {
    said: Option<(Tally, u16, String)>,
    language: usize,
    pub foot: Option<NextFoot>,
}

impl Foot {
    /// The foot for the announced battle at `now`; none before a battle is announced.
    pub fn update(&mut self, next: Option<&NextMatch>, now: f64) {
        let Some(next) = next else {
            *self = Self::default();
            return;
        };
        let left = countdown_seconds(next.ready_at, now).min(999) as u16;
        let language = bfe_render::hud_model2::language::active().index();
        if language == self.language && self.said.as_ref().is_some_and(|(tally, at, query)| *tally == next.tally && *at == left && *query == next.query) {
            return;
        }
        self.language = language;
        self.said = Some((next.tally, left, next.query.clone()));
        self.foot = Some(foot(next, left));
    }
}

/// The words, `left` seconds before the battle is due.
fn foot(next: &NextMatch, left: u16) -> NextFoot {
    let Tally { ready, players, counted, pressed, loading } = next.tally;
    let waited = players > 0 && ready < players;
    let press = counted && !pressed && !loading && left > 0;
    let text = if loading || left == 0 {
        say!("LOADING {name}", name = next.heading())
    } else if waited && !press {
        say!("WAITING FOR OTHERS {ready}/{total} ({n} s)", ready, total = players, n = left)
    } else if waited && players > 1 {
        say!("PLAYERS READY {ready}/{total} ({n} s)", ready, total = players, n = left)
    } else {
        say!("NEXT BATTLE IN {n}", n = left)
    };
    NextFoot { label: caption("NEXT").into(), text, press }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_results_say_who_is_ready_then_what_is_loading() {
        let query = "?map=swbf2/kam1&side=rep&match=0123456789abcdef0123456789abcdef";
        let mut next = NextMatch::new(query.into(), Some(10_000.), 0.).unwrap();
        let mut line = Foot::default();
        let mut say = |next: &NextMatch, now: f64| {
            line.update(Some(next), now);
            let foot = line.foot.as_ref().unwrap();
            (foot.text.clone(), foot.press)
        };
        // A server that does not take NEXT: the time left, no button.
        assert_eq!(say(&next, 0.), ("NEXT BATTLE IN 10".into(), false));
        assert_eq!(say(&next, 1_500.), ("NEXT BATTLE IN 9".into(), false));
        next.tally = Tally { ready: 0, players: 2, counted: true, ..Default::default() };
        assert_eq!(say(&next, 1_500.), ("PLAYERS READY 0/2 (9 s)".into(), true));
        next.tally = Tally { ready: 1, pressed: true, ..next.tally };
        assert_eq!(say(&next, 2_000.), ("WAITING FOR OTHERS 1/2 (8 s)".into(), false));
        next.tally.ready = 2;
        next.ready_at = 5_000.;
        assert_eq!(say(&next, 2_000.), ("NEXT BATTLE IN 3".into(), false));
        assert_eq!(say(&next, 5_000.), ("LOADING KAMINO".into(), false));
        // Alone there is nobody to wait for; a spectator is told but has no button.
        next.ready_at = 9_000.;
        next.tally = Tally { ready: 0, players: 1, counted: true, ..Default::default() };
        assert_eq!(say(&next, 5_000.), ("NEXT BATTLE IN 4".into(), true));
        next.tally.counted = false;
        assert_eq!(say(&next, 5_000.), ("WAITING FOR OTHERS 0/1 (4 s)".into(), false));
        line.update(None, 5_000.);
        assert!(line.foot.is_none());
    }
}
