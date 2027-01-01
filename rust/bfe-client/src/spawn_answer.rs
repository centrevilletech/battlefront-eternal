//! A SPAWN the battle has not answered, or has answered without a body. The player chose and pressed SPAWN; the
//! battle answers by taking the pick (his own record then names him chosen, as that class) and giving him a body at
//! once or when his wave's count ends, or by not taking it. The page never sits there as if nothing were wrong:
//!
//! - A pick the battle did not take, for a reason the page can see (the hero is no longer his, the class is full, the
//!   command post he picked was lost), is said a moment after SPAWN (`REPLY_WAIT`, a round trip and the battle's next
//!   record). A hero pick then goes back to his last ordinary class and is sent as that; a lost post is sent again
//!   with the nearest post of his team; a full class leaves him the pick the battle kept, or the page to pick again.
//! - A pick the battle took and then changed (the hero offer ended before his wave, so it gave him his earlier class)
//!   is shown picked on the page, with the reason.
//! - A pick nothing answered (no record of it, no count, no body) is said a few seconds past the moment he should
//!   have stood (`ANSWER_WAIT`), or as soon as his wave's count starts again without him, and sent again; a hero
//!   pick goes back to his last ordinary class instead.
//!
//! A server that holds a player while his team's tickets are down to its living count (the battle never says so) is
//! told apart from one that has simply not answered: the page says there are no reinforcements left for his team.
//! Every answer is read from records the battle already sends (the player's deployment row and class, the hero
//! offers, the classes' room, the posts' owners, the tickets), so it holds against every server.

/// Pending spawn selection queued from `LiveSpawnPort::request`.
#[derive(Clone, Debug, PartialEq)]
///
/// Created by `LiveSpawnPort::request` when the player clicks `SPAWN` or presses
/// `Enter`/`Space` on the spawn screen, and consumed on the next frame by
/// `BattleController::flush_spawn_requests`.
pub struct PendingSpawnChoice {
    /// Selected faction team index (`1` or `2`).
    pub team: u8,
    /// Zero-based class index within the team's spawn roster.
    pub class_idx: usize,
    /// The picked position for finding the nearest alternative if this post disappears.
    pub post_position: [f64; 3],
    /// Network registry ID of the selected unit class (`OnlineClient` spawn request).
    pub class_reg_id: u16,
    /// Network registry ID of the selected command post (`OnlineClient` spawn request).
    pub post_reg_id: u16,
    /// Engine class name (e.g. `"rep_inf_trooper"`, `"cis_inf_battledroid"`).
    pub class_name: String,
    /// Engine command post identifier (e.g. `"cp1"`, `"cp2"`).
    pub post_name: String,
}

/// Seconds past the moment the player should have stood before the page says so and asks again.
pub(crate) const ANSWER_WAIT: f64 = 4.0;
/// Seconds after SPAWN before a pick the battle has not taken is said refused, for a reason the page can see.
pub(crate) const REPLY_WAIT: f64 = 1.0;

/// The page's line when the player's team has no tickets beyond the soldiers it has on the field.
pub(crate) const NO_REINFORCEMENTS: &str = "No reinforcements left for your team";
/// The page's line when nothing answered the pick.
pub(crate) const NO_ANSWER: &str = "No answer yet, asking again";
/// The page's line when his team holds no command post to deploy at.
pub(crate) const NO_POST: &str = "Your team holds no command post";
/// The page's line when the class he picked needs more points than he has.
pub(crate) const NO_POINTS: &str = "Not enough points for this unit";
/// The page's line when the battle did not move him to the team he picked.
pub(crate) const NO_TEAM: &str = "That team is full";

/// A rise of the wave count by more than this many seconds is a wave gone by, not a late frame.
const WAVE_RESTART: f64 = 0.5;
/// An offer seen with no more than this many seconds left that then goes ran out, rather than being ended otherwise.
const RAN_OUT: f64 = 1.5;
/// Seconds the hero of a hero pick must have been gone before the page goes back to his ordinary class: the battle's
/// record of his changed class and of the ended offer may come a frame or two apart, and its own change is followed.
const HERO_GRACE: f64 = 0.25;

/// Where the hero of a hero pick stands, as the page sees the battle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HeroNow {
    /// Still his: offered to him, or taken by him and not yet on the field.
    #[default]
    Mine,
    /// Offered to a teammate.
    Teammate,
    /// A teammate took it, or is on the field as it.
    Fielded,
    /// Offered to nobody on his team.
    Gone,
}

/// Why the hero of a pick is no longer his.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeroEnd {
    RanOut,
    Teammate,
    Fielded,
    Ended,
    /// Nothing answered the pick.
    NoAnswer,
}

/// Why a SPAWN did not stand the player on the field as he picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    NoReinforcements,
    NoAnswer,
    Hero(HeroEnd),
    /// The class has no room for him (the game's own line, "Too many units already!").
    Full,
    /// The class needs more points than he has.
    Points,
    /// The command post he picked is no longer his team's.
    PostLost,
    /// His team holds no command post.
    NoPost,
    /// The battle did not move him to the team he picked (that team is full).
    Team,
}

/// What the page sees of the player this frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts {
    /// He has a body.
    pub alive: bool,
    /// The spawn page is open (shown, or put away while the wave's count shows).
    pub open: bool,
    /// He took his pick back to choose again: nothing is asked of the battle.
    pub browsing: bool,
    /// Seconds to the wave his pick waits for, while the battle shows one.
    pub due: Option<f64>,
    /// His team's tickets are at or under the number of its soldiers alive.
    pub no_reinforcements: bool,
    /// The battle's record of him: chosen (he waits for his wave) and his class's registry id.
    pub chosen: bool,
    pub class: Option<u16>,
    /// For a hero pick: where that hero stands, and the seconds left on the offer while it is open to him.
    pub hero: HeroNow,
    pub hero_seconds: Option<f64>,
    /// The picked class may be taken now (its room and points), as the page lists it, and whether he has its points.
    pub class_open: bool,
    pub class_points: bool,
    /// The picked command post is his team's, and whether his team holds any post.
    pub post_ours: bool,
    pub any_post: bool,
    /// The battle has him on the team he picked (or on none yet).
    pub team_ours: bool,
    /// The battle is decided, or its host still holds its start: nothing answers a pick then.
    pub over: bool,
}

impl Default for Facts {
    fn default() -> Self {
        Self {
            alive: false,
            open: true,
            browsing: false,
            due: None,
            no_reinforcements: false,
            chosen: false,
            class: None,
            hero: HeroNow::Mine,
            hero_seconds: None,
            class_open: true,
            class_points: true,
            post_ours: true,
            any_post: true,
            team_ours: true,
            over: false,
        }
    }
}

/// What the page does this frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Act {
    Nothing,
    /// Send this pick again.
    Resend(PendingSpawnChoice),
    /// The hero pick (this one) is over: pick his last ordinary class on the page and send it, at the same post.
    FallBack(PendingSpawnChoice),
    /// The battle holds him as this class (registry id) now: the page shows it picked.
    Follow(u16),
    /// The picked post was lost: send the pick again with the nearest post of his team.
    Repost(PendingSpawnChoice),
}

/// The SPAWN that waits for an answer, and what the page says about it.
#[derive(Debug, Default)]
pub(crate) struct SpawnAnswer {
    pick: Option<PendingSpawnChoice>,
    /// The hero's name, for a pick of the hero offered to him.
    hero: Option<String>,
    /// Seconds since the pick was sent.
    asked_for: f64,
    /// The battle's record named him chosen as the pick.
    answered: bool,
    /// Seconds the hero of an answered hero pick has not been his.
    hero_lost_for: f64,
    /// Seconds left on his own offer when the page last saw it open.
    hero_seconds: Option<f64>,
    /// Seconds without a body and without a count to wait on, since the pick was sent.
    waited: f64,
    /// Seconds the wave's count has been seen counting down for this pick, and its last value.
    counted: f64,
    last_due: Option<f64>,
    /// The last ordinary (not hero) pick he sent: what a hero pick goes back to.
    last_ordinary: Option<PendingSpawnChoice>,
    /// The hero last offered to him (its class and name, and the seconds the open offer last had), kept after the
    /// offer ends.
    offered: Option<(String, String, Option<f64>)>,
    /// Times the pick was sent again.
    pub(crate) resent: u32,
    why: Option<Why>,
    /// The class he deploys as instead, or the post, as the page names it.
    instead: Option<String>,
    note: Option<String>,
}

impl SpawnAnswer {
    /// The pick was sent (SPAWN, or sent again): its wait starts. `hero` names the hero for a pick of the hero
    /// offered to him. The same pick asked again while it waits keeps its wait, so pressing SPAWN over and over
    /// never hides a SPAWN that nothing answers.
    pub(crate) fn asked(&mut self, pick: PendingSpawnChoice, hero: Option<String>) {
        if hero.is_none() {
            self.last_ordinary = Some(pick.clone());
        }
        if self.pick.as_ref() == Some(&pick) {
            return;
        }
        // A hero pick starts from the seconds its offer last showed: one picked in its last moment ran out.
        self.hero_seconds = hero.as_ref().and(self.offered.as_ref())
            .filter(|(class, ..)| *class == pick.class_name).and_then(|(.., seconds)| *seconds);
        self.pick = Some(pick);
        self.hero = hero;
        self.asked_for = 0.0;
        self.answered = false;
        self.hero_lost_for = 0.0;
        self.waited = 0.0;
        self.counted = 0.0;
        self.last_due = None;
    }

    /// The battle holds him as `pick` now (it changed his pick): the page waits on that one, answered.
    pub(crate) fn adopt(&mut self, pick: PendingSpawnChoice) {
        if self.hero.is_none() || self.pick.as_ref().is_some_and(|p| p.class_reg_id != pick.class_reg_id) {
            self.hero = None;
            self.last_ordinary = Some(pick.clone());
        }
        self.pick = Some(pick);
        self.answered = true;
        self.asked_for = 0.0;
        self.hero_lost_for = 0.0;
    }

    /// The pick that waits for an answer.
    pub(crate) fn pick(&self) -> Option<&PendingSpawnChoice> {
        self.pick.as_ref()
    }

    /// Whether the pick that waits is the hero offered to him.
    pub(crate) fn hero_pick(&self) -> bool {
        self.pick.is_some() && self.hero.is_some()
    }

    /// His last ordinary pick, on `team`.
    pub(crate) fn last_ordinary(&self, team: u8) -> Option<&PendingSpawnChoice> {
        self.last_ordinary.as_ref().filter(|p| p.team == team)
    }

    /// What the page sees of the hero offered to him this frame: its class, its name and the seconds left on the
    /// open offer (none once he has taken it); none when no offer to him shows (its name is kept, its seconds not).
    pub(crate) fn offered(&mut self, sight: Option<(&str, &str, Option<f64>)>) {
        match (&mut self.offered, sight) {
            (Some((c, h, s)), Some((class, hero, seconds))) if c == class && h == hero => *s = seconds,
            (_, Some((class, hero, seconds))) => self.offered = Some((class.to_owned(), hero.to_owned(), seconds)),
            (Some((.., s)), None) => *s = None,
            (None, None) => {}
        }
    }

    /// The hero's name when `class` is the hero last offered to him.
    pub(crate) fn hero_named(&self, class: &str) -> Option<String> {
        self.offered.as_ref().filter(|(c, ..)| c == class).map(|(_, hero, _)| hero.clone())
    }

    /// The page's line about the pick, while it waits.
    pub(crate) fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Why the pick was not taken as he made it, while the page says so.
    #[cfg(test)]
    pub(crate) fn why(&self) -> Option<Why> {
        self.why
    }

    /// The class (or post) he deploys as instead, as the page names it: completes the page's line.
    pub(crate) fn instead(&mut self, name: Option<String>) {
        self.instead = name;
        self.render();
    }

    fn say(&mut self, why: Why) {
        self.why = Some(why);
        self.instead = None;
        self.render();
    }

    pub(super) fn render(&mut self) {
        use bfe_render::hud_model2::captions::{caption, message};
        let hero = caption(self.hero.as_deref().unwrap_or("The hero"));
        let Some(why) = self.why else {
            self.note = None;
            return;
        };
        let line = match why {
            Why::NoReinforcements => caption(NO_REINFORCEMENTS).to_owned(),
            Why::NoAnswer => caption(NO_ANSWER).to_owned(),
            Why::Hero(HeroEnd::RanOut) => message("The offer of {hero} ran out", &[("hero", &hero)]),
            Why::Hero(HeroEnd::Teammate) => message("{hero} was offered to a teammate", &[("hero", &hero)]),
            Why::Hero(HeroEnd::Fielded) => message("A teammate is {hero} now", &[("hero", &hero)]),
            Why::Hero(HeroEnd::Ended) => message("{hero} is no longer offered to you", &[("hero", &hero)]),
            Why::Hero(HeroEnd::NoAnswer) => message("No answer about {hero}", &[("hero", &hero)]),
            Why::Full => caption(FULL).to_owned(),
            Why::Points => caption(NO_POINTS).to_owned(),
            Why::PostLost => caption("Your command post was lost").to_owned(),
            Why::NoPost => caption(NO_POST).to_owned(),
            Why::Team => caption(NO_TEAM).to_owned(),
        };
        self.note = Some(match (&self.instead, why) {
            (Some(post), Why::PostLost) => message("{line}: you deploy at {post}", &[("line", &line), ("post", &bfe_render::hud_model2::captions::post_name(post))]),
            (Some(class), _) => message("{line}: you deploy as {class}", &[("line", &line), ("class", &caption(class))]),
            (None, _) => line,
        });
    }

    /// One frame of `dt` seconds.
    pub(crate) fn frame(&mut self, facts: Facts, dt: f64) -> Act {
        // Answered (he stands), or nothing is asked any more.
        if facts.alive || !facts.open || facts.browsing {
            *self = Self { resent: self.resent, last_ordinary: self.last_ordinary.take(), offered: self.offered.take(), ..Self::default() };
            return Act::Nothing;
        }
        let Some(pick) = self.pick.clone() else {
            return Act::Nothing;
        };
        if facts.over {
            return Act::Nothing;
        }
        self.asked_for += dt;
        if facts.hero == HeroNow::Mine && facts.hero_seconds.is_some() {
            self.hero_seconds = facts.hero_seconds;
        }
        let taken = facts.chosen && facts.class == Some(pick.class_reg_id);
        self.answered |= taken;
        // An offer of his that ran out passes on at once (to a teammate, else a bot): it ran out, wherever it went.
        let hero_end = |seen: Option<f64>| match facts.hero {
            HeroNow::Mine => None,
            _ if seen.is_some_and(|s| s <= RAN_OUT) => Some(HeroEnd::RanOut),
            HeroNow::Teammate => Some(HeroEnd::Teammate),
            HeroNow::Fielded => Some(HeroEnd::Fielded),
            HeroNow::Gone => Some(HeroEnd::Ended),
        };

        // The battle took the pick and then holds him as another class: the hero it gave him ended (it gave him his
        // earlier class back), or the class lost its room before his wave (it gave him his earlier one).
        if self.answered && facts.chosen && facts.class.is_some_and(|class| class != pick.class_reg_id) {
            let why = match (self.hero.is_some(), hero_end(self.hero_seconds)) {
                (true, Some(end)) => Why::Hero(end),
                (true, None) => Why::Hero(HeroEnd::Ended),
                (false, _) => Why::Full,
            };
            self.say(why);
            return facts.class.map_or(Act::Nothing, Act::Follow);
        }

        // A hero pick whose hero is no longer his: back to his last ordinary class, a moment after SPAWN (the battle's
        // record of the pick and of the offer may come a frame apart).
        if self.hero.is_some() {
            if let Some(end) = hero_end(self.hero_seconds) {
                self.hero_lost_for += dt;
                if self.asked_for >= REPLY_WAIT && self.hero_lost_for >= HERO_GRACE {
                    self.say(Why::Hero(end));
                    self.pick = None;
                    return Act::FallBack(pick);
                }
            } else {
                self.hero_lost_for = 0.0;
            }
        }

        // Not taken a moment after SPAWN, for a reason the page can see.
        if !self.answered && self.asked_for >= REPLY_WAIT && self.why.is_none() {
            if !facts.team_ours {
                // He stays on his team: the page lists its classes again and he picks there.
                self.say(Why::Team);
                self.pick = None;
                return Act::Nothing;
            }
            if !facts.class_open && self.hero.is_none() {
                // The battle kept his earlier pick, if he had one: the page shows it; else he picks again.
                self.say(if facts.class_points { Why::Full } else { Why::Points });
                if facts.chosen {
                    if let Some(class) = facts.class {
                        return Act::Follow(class);
                    }
                }
                self.pick = None;
                return Act::Nothing;
            }
            if !facts.any_post {
                self.say(Why::NoPost);
            } else if !facts.post_ours {
                self.say(Why::PostLost);
                return Act::Repost(pick);
            }
        }

        let late = match facts.due {
            // His wave's count: he stands when it ends. A count that starts again after counting down for a
            // while is a wave gone by without him.
            Some(due) => {
                let restarted = self.last_due.is_some_and(|last| due > last + WAVE_RESTART);
                let late = restarted && self.counted >= ANSWER_WAIT;
                self.counted = if restarted { 0.0 } else { self.counted + dt };
                self.last_due = Some(due);
                self.waited = 0.0;
                late
            }
            None => {
                self.last_due = None;
                self.counted = 0.0;
                self.waited += dt;
                self.waited >= ANSWER_WAIT
            }
        };
        if !late {
            return Act::Nothing;
        }
        self.waited = 0.0;
        self.counted = 0.0;
        if self.hero.is_some() && !self.answered {
            // A hero pick nothing answered goes back to his last ordinary class.
            self.say(Why::Hero(HeroEnd::NoAnswer));
            self.pick = None;
            return Act::FallBack(pick);
        }
        self.resent += 1;
        if facts.no_reinforcements {
            self.say(Why::NoReinforcements);
        } else if !facts.any_post {
            self.say(Why::NoPost);
        } else if !matches!(self.why, Some(Why::PostLost)) {
            self.say(Why::NoAnswer);
        }
        Act::Resend(pick)
    }
}

/// The 2005 game's own line for a class that has reached its limit, as the page shows it without its text table.
pub(crate) const FULL: &str = "Too many units already!";

/// Where the hero `class` (registry id `id`) stands for the player at roster `place`, from the battle's offers and
/// its roster's classes: still his (and the seconds left on his open offer), offered to a teammate, taken by a
/// teammate or on the field as one, or offered to nobody of his team.
pub(crate) fn hero_now(
    offers: &[bfe_sim::battle::rules::hero_award::HeroOfferSight],
    roster: &[Option<crate::local::mission_view::Participant>],
    place: usize,
    class: &str,
    id: u16,
) -> (HeroNow, Option<f64>) {
    let mut of_hero = offers.iter().filter(|offer| offer.class == class);
    if let Some(own) = of_hero.clone().find(|offer| offer.place == place) {
        return (HeroNow::Mine, (!own.taken).then_some(own.seconds));
    }
    if of_hero.clone().any(|offer| !offer.taken) {
        return (HeroNow::Teammate, None);
    }
    if of_hero.any(|offer| offer.taken) || roster.iter().flatten().any(|p| p.slot != place && p.class == Some(id)) {
        return (HeroNow::Fielded, None);
    }
    (HeroNow::Gone, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick() -> PendingSpawnChoice {
        PendingSpawnChoice {
            team: 2,
            class_idx: 2,
            post_position: [0.; 3],
            class_reg_id: 31,
            post_reg_id: 7,
            class_name: "scout".into(),
            post_name: "engine".into(),
        }
    }

    fn hero() -> PendingSpawnChoice {
        PendingSpawnChoice { class_idx: 6, class_reg_id: 40, class_name: "vader".into(), ..pick() }
    }

    fn waiting(due: Option<f64>, no_reinforcements: bool) -> Facts {
        Facts { due, no_reinforcements, ..Facts::default() }
    }

    /// Frames of 1/60 s for `seconds`; the acts that were not Nothing.
    fn run(answer: &mut SpawnAnswer, seconds: f64, mut facts: impl FnMut(f64) -> Facts) -> Vec<(f64, Act)> {
        let mut acts = Vec::new();
        let mut t = 0.0;
        while t < seconds {
            let act = answer.frame(facts(t), 1.0 / 60.0);
            if act != Act::Nothing {
                acts.push((t, act));
            }
            t += 1.0 / 60.0;
        }
        acts
    }

    // A SPAWN that nothing answers: a few seconds later the page says so and sends the pick again, and again
    // every few seconds after that; never silence.
    #[test]
    fn an_unanswered_spawn_is_said_and_sent_again() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick(), None);
        let acts = run(&mut answer, 10.0, |_| waiting(None, false));
        assert_eq!(acts.len(), 2, "{acts:?}");
        assert!((acts[0].0 - ANSWER_WAIT).abs() < 0.05 && (acts[1].0 - 2.0 * ANSWER_WAIT).abs() < 0.05);
        assert!(acts.iter().all(|(_, act)| *act == Act::Resend(pick())));
        assert_eq!(answer.note(), Some(NO_ANSWER));
        // Pressing SPAWN again every two seconds with the same pick does not hide it.
        let mut pressed = SpawnAnswer::default();
        let mut acts = 0;
        for frame in 0..600 {
            if frame % 120 == 0 {
                pressed.asked(pick(), None);
            }
            if pressed.frame(waiting(None, true), 1.0 / 60.0) != Act::Nothing {
                acts += 1;
            }
        }
        assert_eq!((acts, pressed.note()), (2, Some(NO_REINFORCEMENTS)));
        // Another pick starts its own wait.
        let other = PendingSpawnChoice { class_name: "guard".into(), class_reg_id: 32, ..pick() };
        pressed.asked(other.clone(), None);
        let acts = run(&mut pressed, 3.9, |_| waiting(None, true));
        assert!(acts.is_empty(), "{acts:?}");
    }

    // A team with no tickets beyond its living soldiers: the page names it, not a silent wait.
    #[test]
    fn a_team_without_reinforcements_is_named() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick(), None);
        run(&mut answer, 5.0, |_| waiting(None, true));
        assert_eq!(answer.note(), Some(NO_REINFORCEMENTS));
    }

    // A wave's count is an answer until it ends; a count that starts again without him is a wave gone by.
    #[test]
    fn a_wave_gone_by_without_him_is_said_at_once() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick(), None);
        // 12 s to his wave, then the next wave's 15 s: the second count is a wave he was not taken by.
        let acts = run(&mut answer, 14.0, |t| waiting(Some(if t < 12.0 { 12.0 - t } else { 15.0 - (t - 12.0) }), true));
        assert_eq!(acts.len(), 1, "{acts:?}");
        assert!((acts[0].0 - 12.0).abs() < 0.05);
        assert_eq!(answer.note(), Some(NO_REINFORCEMENTS));
        // A pick made in the wave's last moment that the battle moves to the next wave: no complaint.
        let mut late = SpawnAnswer::default();
        late.asked(pick(), None);
        let acts = run(&mut late, 10.0, |t| waiting(Some(if t < 0.3 { 0.3 - t } else { 15.0 - (t - 0.3) }), false));
        assert!(acts.is_empty(), "{acts:?}");
        assert_eq!(late.note(), None);
    }

    // Answered or no longer asked: nothing is sent and the line goes.
    #[test]
    fn a_body_or_a_pick_taken_back_ends_the_wait() {
        for end in [
            Facts { alive: true, ..waiting(None, false) },
            Facts { open: false, ..waiting(None, false) },
            Facts { browsing: true, ..waiting(None, false) },
        ] {
            let mut answer = SpawnAnswer::default();
            answer.asked(pick(), None);
            run(&mut answer, 5.0, |_| waiting(None, true));
            assert!(answer.note().is_some());
            let acts = run(&mut answer, 10.0, |_| end);
            assert!(acts.is_empty() && answer.note().is_none(), "{end:?}");
        }
        // Without a pick nothing is ever sent.
        let mut idle = SpawnAnswer::default();
        assert!(run(&mut idle, 10.0, |_| waiting(None, true)).is_empty());
    }

    // A hero pick the battle refuses (the offer ran out, passed to a teammate, a teammate took the hero or is on the
    // field as it) goes back to his last ordinary class a moment after SPAWN, and the page says what happened; never
    // a SPAWN that does nothing.
    #[test]
    fn a_refused_hero_pick_falls_back_to_his_last_ordinary_class_and_says_why() {
        for (now, seen, end) in [
            (HeroNow::Gone, 0.4, HeroEnd::RanOut),
            (HeroNow::Teammate, 0.4, HeroEnd::RanOut),
            (HeroNow::Gone, 12.0, HeroEnd::Ended),
            (HeroNow::Teammate, 12.0, HeroEnd::Teammate),
            (HeroNow::Fielded, 12.0, HeroEnd::Fielded),
        ] {
            let mut answer = SpawnAnswer::default();
            answer.asked(pick(), None);
            answer.asked(hero(), Some("Darth Vader".into()));
            assert!(answer.hero_pick());
            // Seen open with `seen` seconds left, then (a moment later) no longer his; the battle's record never
            // names him chosen as the hero.
            let acts = run(&mut answer, 3.0, |t| {
                if t < 0.2 { Facts { hero_seconds: Some(seen), ..Facts::default() } } else { Facts { hero: now, ..Facts::default() } }
            });
            assert_eq!(acts.len(), 1, "{now:?}: {acts:?}");
            assert!((acts[0].0 - REPLY_WAIT).abs() < 0.05 && acts[0].1 == Act::FallBack(hero()), "{now:?}: {acts:?}");
            assert_eq!(answer.why(), Some(Why::Hero(end)));
            assert_eq!(answer.last_ordinary(2), Some(&pick()), "what it goes back to");
            answer.instead(Some("Stormtrooper".into()));
            assert!(answer.note().is_some_and(|note| note.contains("Darth Vader") && note.ends_with("you deploy as Stormtrooper")),
                "{:?}", answer.note());
            // The page sends the ordinary class; the line stays with it.
            answer.asked(pick(), None);
            assert!(!answer.hero_pick() && answer.note().is_some());
        }
    }

    // A hero pick nothing answers at all (no record of it, the offer still showing) goes back to his last ordinary
    // class once the answer's wait runs out, instead of asking for the hero again.
    #[test]
    fn an_unanswered_hero_pick_falls_back_once_the_wait_runs_out() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick(), None);
        answer.asked(hero(), Some("Darth Vader".into()));
        let acts = run(&mut answer, 6.0, |_| Facts { hero_seconds: Some(20.0), ..Facts::default() });
        assert_eq!(acts.len(), 1, "{acts:?}");
        assert!((acts[0].0 - ANSWER_WAIT).abs() < 0.05 && acts[0].1 == Act::FallBack(hero()));
        assert_eq!(answer.why(), Some(Why::Hero(HeroEnd::NoAnswer)));
    }

    // The battle took the hero pick and the offer ended before his wave: it holds him as his earlier class, and the
    // page shows that class picked with the reason. A hero pick the battle holds while the offer stands is no refusal.
    #[test]
    fn a_taken_hero_pick_the_battle_changes_is_followed() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick(), None);
        answer.asked(hero(), Some("Darth Vader".into()));
        let taken = |t: f64| Facts { chosen: true, class: Some(40), hero_seconds: Some(25.0 - t), due: Some(12.0 - t), ..Facts::default() };
        assert!(run(&mut answer, 5.0, taken).is_empty(), "taken and waiting for the wave");
        let acts = run(&mut answer, 2.0, |t| {
            if t < 0.1 { Facts { hero: HeroNow::Gone, ..taken(5.0 + t) } } else { Facts { hero: HeroNow::Gone, class: Some(31), ..taken(5.0 + t) } }
        });
        assert_eq!(acts.first().map(|(_, act)| act), Some(&Act::Follow(31)), "{acts:?}");
        assert_eq!(answer.why(), Some(Why::Hero(HeroEnd::Ended)));
        answer.adopt(pick());
        assert!(!answer.hero_pick());
        let acts = run(&mut answer, 3.0, |t| Facts { chosen: true, class: Some(31), due: Some(5.0 - t), hero: HeroNow::Gone, ..Facts::default() });
        assert!(acts.is_empty(), "the battle's pick waits for its wave: {acts:?}");
    }

    // A class the battle has no room for: the page says so with the game's line and shows the pick it kept, or leaves
    // him to pick again (no SPAWN sent over and over for a class that is full).
    #[test]
    fn a_full_class_is_said_and_the_kept_pick_shown() {
        let guard = PendingSpawnChoice { class_name: "guard".into(), class_reg_id: 32, ..pick() };
        let mut kept = SpawnAnswer::default();
        kept.asked(guard.clone(), None);
        let acts = run(&mut kept, 1.5, |_| Facts { chosen: true, class: Some(31), class_open: false, ..Facts::default() });
        assert_eq!(acts.len(), 1, "{acts:?}");
        assert!((acts[0].0 - REPLY_WAIT).abs() < 0.05 && acts[0].1 == Act::Follow(31), "{acts:?}");
        assert_eq!(kept.why(), Some(Why::Full));
        let mut none = SpawnAnswer::default();
        none.asked(guard.clone(), None);
        let acts = run(&mut none, 10.0, |_| Facts { class_open: false, ..Facts::default() });
        assert!(acts.is_empty(), "{acts:?}");
        assert_eq!(none.note(), Some(FULL));
        assert!(none.pick().is_none(), "nothing left to send: he picks again");
        // A class short of its points says so.
        let mut points = SpawnAnswer::default();
        points.asked(guard.clone(), None);
        assert!(run(&mut points, 2.0, |_| Facts { class_open: false, class_points: false, ..Facts::default() }).is_empty());
        assert_eq!((points.why(), points.note()), (Some(Why::Points), Some(NO_POINTS)));
        // A team the battle did not move him to: said, nothing sent again.
        let mut team = SpawnAnswer::default();
        team.asked(guard, None);
        assert!(run(&mut team, 10.0, |_| Facts { team_ours: false, ..Facts::default() }).is_empty());
        assert_eq!((team.why(), team.note(), team.pick()), (Some(Why::Team), Some(NO_TEAM), None));
    }

    // The command post he picked was lost: the page says so and sends the pick again with his team's nearest post.
    #[test]
    fn a_lost_post_is_said_and_the_pick_sent_with_another() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick(), None);
        let acts = run(&mut answer, 2.0, |_| Facts { post_ours: false, ..Facts::default() });
        assert_eq!(acts.len(), 1, "{acts:?}");
        assert_eq!(acts[0].1, Act::Repost(pick()));
        answer.instead(Some("the Hangar".into()));
        assert_eq!(answer.note(), Some("Your command post was lost: you deploy at the Hangar"));
        // No post of his team at all: said, and the pick waits (the battle deploys him when his team has one).
        let mut none = SpawnAnswer::default();
        none.asked(pick(), None);
        let acts = run(&mut none, 3.0, |_| Facts { post_ours: false, any_post: false, ..Facts::default() });
        assert!(acts.is_empty(), "{acts:?}");
        assert_eq!(none.note(), Some(NO_POST));
    }

    // Where the hero stands, read from the battle's offers and roster as the page reads them.
    #[test]
    fn the_hero_is_placed_from_the_offers_and_the_roster() {
        use crate::local::mission_view::Participant;
        use bfe_sim::battle::rules::hero_award::HeroOfferSight;
        let offer = |place: usize, class: &str, taken: bool| HeroOfferSight {
            place, hero: "Darth Vader".into(), class: class.into(), seconds: if taken { 0.0 } else { 12.5 }, taken,
        };
        let roster = |hero_at: Option<usize>| -> Vec<Option<Participant>> {
            (0..4).map(|slot| Some(Participant { slot, human: slot < 2, class: Some(if Some(slot) == hero_at { 40 } else { 31 }) })).collect()
        };
        assert_eq!(hero_now(&[offer(1, "vader", false)], &roster(None), 1, "vader", 40), (HeroNow::Mine, Some(12.5)));
        assert_eq!(hero_now(&[offer(1, "vader", true)], &roster(None), 1, "vader", 40), (HeroNow::Mine, None));
        assert_eq!(hero_now(&[offer(0, "vader", false)], &roster(None), 1, "vader", 40).0, HeroNow::Teammate);
        assert_eq!(hero_now(&[offer(0, "vader", true)], &roster(None), 1, "vader", 40).0, HeroNow::Fielded);
        assert_eq!(hero_now(&[], &roster(Some(3)), 1, "vader", 40).0, HeroNow::Fielded, "a bot of his team is the hero");
        assert_eq!(hero_now(&[offer(0, "obiwan", false)], &roster(Some(1)), 1, "vader", 40).0, HeroNow::Gone,
            "the other team's offer, and his own row's class, say nothing of his hero");
    }

    // A decided battle answers nothing more: no line, nothing sent.
    #[test]
    fn a_decided_battle_asks_nothing() {
        let mut answer = SpawnAnswer::default();
        answer.asked(hero(), Some("Darth Vader".into()));
        let acts = run(&mut answer, 10.0, |_| Facts { over: true, hero: HeroNow::Gone, ..Facts::default() });
        assert!(acts.is_empty() && answer.note().is_none(), "{acts:?}");
    }
}
