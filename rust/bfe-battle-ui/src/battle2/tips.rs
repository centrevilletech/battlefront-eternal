//! The 2005 game's control hints in the tooltip strip. Each hint has a definition: how long it
//! stays wanted after its situation last asked for it, how long it waits before it first shows,
//! how long it shows, the pause after it, how long it rests before it may show again, how soon it
//! retries when another hint holds the strip, and how many times it may show at all. One hint
//! holds the strip at a time; among the hints that may start, the first in the table wins, and a
//! hint of higher priority may cut another's pause short.

use super::playing::ease;

/// Replace PC fields in the translated order. Some translations repeat one
/// action, and some legacy tables omit the bracketed fields altogether.
pub fn bind(pattern: &str, keys: &[String]) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut rest = pattern;
    let mut used = 0;
    while let Some((before, field)) = rest.split_once('[') {
        let Some((label, tail)) = field.split_once(']') else { break };
        let Some(key) = keys.get(used).or_else(|| (keys.len() == 1).then(|| &keys[0])) else { break };
        out.push_str(before);
        out.push('[');
        out.push_str(if key.is_empty() { label } else { key });
        out.push(']');
        used += 1;
        rest = tail;
    }
    out.push_str(rest);
    for (i, key) in keys.iter().enumerate().skip(used) {
        if !key.is_empty() && !keys[..i].contains(key) {
            out.push_str(" [");
            out.push_str(key);
            out.push(']');
        }
    }
    out
}

/// One hint's definition, in seconds.
#[derive(Clone, Copy, Debug)]
pub struct TipDef {
    /// How long the hint stays wanted after its situation last asked for it.
    pub hold: f32,
    /// The wait, while wanted, before it shows.
    pub delay: f32,
    /// How long it shows.
    pub show: f32,
    /// How long it rests, once its situation has passed, before it may wait again.
    pub rest: f32,
    /// How long it waits to try again when another hint holds the strip.
    pub retry: f32,
    /// The pause after it shows, during which the strip stays its own.
    pub gap: f32,
    /// How many times it may show; zero for no limit.
    pub limit: u8,
    pub priority: u8,
    /// The game's string ID of its text.
    pub text: &'static str,
}

const fn def(delay: f32, show: f32, rest: f32, retry: f32, gap: f32, limit: u8, text: &'static str) -> TipDef {
    TipDef { hold: 0.5, delay, show, rest, retry, gap, limit, priority: 128, text }
}

/// The hints by their place in the game's table (the table's order decides which starts first).
pub mod slot {
    pub const JETPACK: usize = 0;
    pub const SPRINT: usize = 1;
    pub const FIRE_AND_SWITCH: usize = 2;
    pub const TARGET: usize = 3;
    pub const BOOST: usize = 4;
    pub const ENTER_VEHICLE: usize = 5;
    pub const ENTER_TURRET: usize = 6;
    pub const TAKE_OFF: usize = 7;
    pub const SWITCH_SEATS: usize = 8;
    pub const SABER_ATTACK: usize = 9;
    pub const SABER_BLOCK: usize = 10;
    pub const FORCE_JUMP: usize = 11;
    pub const FORCE_POWERS: usize = 12;
    pub const STEER: usize = 13;
    pub const PRIMARY_FIRE: usize = 14;
    pub const SECONDARY_FIRE: usize = 15;
    pub const EVASIVE: usize = 16;
    pub const THRUSTERS: usize = 17;
    pub const LOCK_ON: usize = 18;
    pub const CLEAR_TARGETS: usize = 19;
    pub const LAND: usize = 20;
}

/// The definitions, in the game's order.
pub const DEFS: [TipDef; 21] = [
    def(10., 8., 60., 15., 2., 4, "f25a2919"),
    def(28., 10., 60., 5., 2., 2, "85acefcb"),
    def(2., 10., 60., 5., 6., 1, "b1e55713"),
    def(40., 10., 120., 5., 6., 2, "595c091a"),
    def(10., 10., 60., 5., 2., 2, "7fbf4ca3"),
    def(1., 8., 10., 5., 2., 4, "7f5dc765"),
    def(1., 8., 40., 5., 2., 4, "053d95e9"),
    def(0., 8., 2., 1., 2., 4, "af053ed5"),
    def(0., 8., 40., 5., 2., 4, "47ea53d7"),
    def(5., 8., 40., 6., 2., 1, "05190ee9"),
    def(6., 8., 40., 6., 2., 2, "0cd0dcf2"),
    def(7., 8., 40., 6., 2., 4, "dea48e20"),
    def(8., 8., 40., 20., 2., 4, "6613607d"),
    def(0., 8., 40., 5., 2., 4, "59183222"),
    def(0., 8., 40., 5., 2., 4, "54182a43"),
    def(0., 8., 40., 5., 2., 4, "531828b0"),
    def(0., 8., 40., 5., 2., 4, "5818308f"),
    def(0., 8., 40., 5., 2., 4, "57182efc"),
    def(0., 8., 40., 5., 2., 4, "56182d69"),
    def(0., 8., 40., 5., 2., 4, "55182bd6"),
    TipDef { priority: 129, ..def(0., 8., 40., 5., 2., 4, "e1ceebce") },
];

/// What the battle asks of the hints this tick: the situations that want each hint (one bit per
/// slot) and the controls the player has just used (a used hint counts as shown).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Hints {
    pub wanted: u32,
    pub used: u32,
}

impl Hints {
    pub fn want(&mut self, slot: usize) {
        self.wanted |= 1 << slot;
    }

    pub fn use_(&mut self, slot: usize) {
        self.used |= 1 << slot;
    }
}

/// The hints the player's situation asks for this tick, as the 2005 game asks for them: on foot
/// sprinting, firing and targeting, a Jedi's four instead of a jetpack's, and boarding a vehicle
/// or turret in reach; driving, boost and changing seats; a craft's pilot taking off while
/// landed, and once flying the steering, fire, evasion, thruster and target hints, and landing
/// as he comes into a landing zone (`was_landable`: the previous tick's zone).
pub fn wanted(v: &super::BattleView<'_>, was_landable: bool) -> Hints {
    let mut hints = Hints::default();
    if v.phase != super::Phase::Playing {
        return hints;
    }
    match (v.vehicle, v.body) {
        (Some(seat), _) if seat.flight != super::Flight::None => {
            // Reaching either seat confirms that the player used the boarding control.
            if seat.ground.is_none() {
                hints.use_(slot::ENTER_VEHICLE);
            }
            // A craft's hints are its pilot's; lifting off or setting down asks for none.
            if seat.seat != super::Seat::Pilot {
                return hints;
            }
            match seat.flight {
                super::Flight::Landed => hints.want(slot::TAKE_OFF),
                super::Flight::Flying => {
                    for s in [slot::STEER, slot::PRIMARY_FIRE, slot::SECONDARY_FIRE, slot::EVASIVE, slot::THRUSTERS, slot::LOCK_ON, slot::CLEAR_TARGETS] {
                        hints.want(s);
                    }
                    if seat.landing.is_some() && !was_landable {
                        hints.want(slot::LAND);
                    }
                }
                _ => {}
            }
        }
        (Some(seat), _) => {
            let seats = seat.ground.as_ref().map_or(0, |g| g.seats.len());
            if seat.seat == super::Seat::Pilot && seat.boost.is_some() {
                hints.want(slot::BOOST);
            }
            if seats > 1 {
                hints.want(slot::SWITCH_SEATS);
            }
        }
        (None, Some(body)) => {
            for s in [slot::FIRE_AND_SWITCH, slot::SPRINT, slot::TARGET] {
                hints.want(s);
            }
            if body.slots[0].is_some_and(|s| s.kind == super::SlotKind::Saber) {
                for s in [slot::SABER_ATTACK, slot::SABER_BLOCK, slot::FORCE_JUMP, slot::FORCE_POWERS] {
                    hints.want(s);
                }
            }
            match v.enter_prompt {
                Some(super::Caption::Key(super::ENTER_VEHICLE)) => hints.want(slot::ENTER_VEHICLE),
                Some(super::Caption::Key(super::ENTER_TURRET)) => hints.want(slot::ENTER_TURRET),
                _ => {}
            }
        }
        (None, None) => {}
    }
    hints
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Done,
    Waiting,
    Shown,
    Gap,
    Spent,
    Resting,
}

#[derive(Clone, Copy, Debug)]
struct Tip {
    wanted: f32,
    state: State,
    timer: f32,
    count: u8,
}

/// The strip's fade times in the game's HUD definition.
const FADE_IN: f32 = 0.25;
const FADE_OUT: f32 = 0.5;

/// Every hint's state and the strip's text.
#[derive(Clone, Debug)]
pub struct Tips {
    tips: [Tip; DEFS.len()],
    clock: f32,
    /// The text on the strip and when it came, or went.
    showing: Option<(usize, f32)>,
    /// The outgoing hint, its dismissal time and opacity at dismissal.
    leaving: Option<(usize, f32, f32)>,
}

impl Default for Tips {
    fn default() -> Self {
        Self {
            tips: std::array::from_fn(|i| Tip { wanted: 0., state: State::Waiting, timer: DEFS[i].delay, count: 0 }),
            clock: 0.,
            showing: None,
            leaving: None,
        }
    }
}

impl Tips {
    /// `ticks` battle ticks with this tick's situations. While the player has the hints switched off
    /// none counts as shown, and they start over when he switches them on.
    pub fn advance(&mut self, on: bool, hints: Hints, ticks: u32) {
        if !on {
            *self = Self::default();
            return;
        }
        for _ in 0..ticks {
            self.step(hints, 1. / 60.);
        }
    }

    /// One step of `dt` seconds with this tick's situations.
    pub fn step(&mut self, hints: Hints, dt: f32) {
        for (i, tip) in self.tips.iter_mut().enumerate() {
            if hints.wanted & (1 << i) != 0 {
                tip.wanted = DEFS[i].hold;
            }
        }
        for i in 0..DEFS.len() {
            if hints.used & (1 << i) != 0 && self.tips[i].state != State::Done {
                // A craft reports the occupied seat every tick. Consume only a pending or
                // visible entry hint, so staying aboard cannot restart its pause.
                let tip = self.tips[i];
                if i == slot::ENTER_VEHICLE && tip.state != State::Shown
                    && !(tip.state == State::Waiting && tip.wanted > 0.)
                {
                    continue;
                }
                // A control the player has used counts that hint as shown, without showing it.
                self.tips[i].state = State::Shown;
                self.tips[i].timer = 0.;
                self.update(i, false, dt, true);
            }
        }
        self.clock += dt;
        let mut active = self.tips.iter().position(|t| matches!(t.state, State::Shown | State::Gap));
        let mut cutter = None;
        if let Some(a) = active.filter(|&a| self.tips[a].state == State::Gap) {
            for (i, t) in self.tips.iter().enumerate() {
                let ready = t.state == State::Waiting && t.wanted > 0. && t.timer - dt < 0.;
                if ready && cutter.is_none_or(|c: usize| DEFS[c].priority < DEFS[i].priority) {
                    cutter = Some(i);
                }
            }
            if let Some(c) = cutter.filter(|&c| DEFS[a].priority < DEFS[c].priority) {
                self.tips[a].timer = -1.;
                self.update(a, false, dt, false);
                self.update(c, true, dt, false);
                active = Some(c);
            } else {
                cutter = None;
            }
        }
        if let Some(a) = active.filter(|&a| Some(a) != cutter) {
            self.update(a, false, dt, false);
        }
        for i in 0..DEFS.len() {
            if Some(i) == active || Some(i) == cutter {
                continue;
            }
            self.update(i, active.is_none(), dt, false);
            if active.is_none() && matches!(self.tips[i].state, State::Shown | State::Gap) {
                active = Some(i);
            }
        }
    }

    fn update(&mut self, i: usize, allowed: bool, dt: f32, silent: bool) {
        let d = DEFS[i];
        let tip = &mut self.tips[i];
        tip.wanted -= dt;
        let was = tip.state;
        match tip.state {
            State::Done => {}
            State::Waiting => {
                if tip.wanted > 0. {
                    tip.timer -= dt;
                }
                if tip.timer < 0. {
                    if allowed {
                        (tip.state, tip.timer) = (State::Shown, d.show);
                    } else {
                        (tip.state, tip.timer) = (State::Resting, d.retry);
                    }
                }
            }
            State::Shown => {
                tip.timer -= dt;
                if tip.timer <= 0. {
                    (tip.state, tip.timer) = (State::Gap, d.gap);
                }
            }
            State::Gap => {
                tip.timer -= dt;
                if tip.timer <= 0. {
                    tip.state = State::Spent;
                    if d.limit != 0 {
                        tip.count = tip.count.saturating_add(1);
                        if tip.count >= d.limit {
                            tip.state = State::Done;
                        }
                    }
                }
            }
            State::Spent => {
                if tip.wanted <= 0. {
                    (tip.state, tip.timer) = (State::Resting, d.rest);
                }
            }
            State::Resting => {
                tip.timer -= dt;
                if tip.timer <= 0. {
                    (tip.state, tip.timer) = (State::Waiting, d.delay);
                }
            }
        }
        let now = tip.state;
        if was != State::Shown && now == State::Shown && !silent {
            self.showing = Some((i, self.clock));
        }
        if was == State::Shown && now != State::Shown {
            if let Some((_, since)) = self.showing.filter(|&(s, _)| s == i) {
                // Using a control during fade-in must not flash its hint at full brightness.
                self.leaving = Some((i, self.clock, ease((self.clock - since) / FADE_IN)));
                self.showing = None;
            }
        }
    }

    /// The hint on the strip (its slot) and its opacity: fading in as it shows, out after it ends.
    pub fn strip(&self) -> Option<(usize, f32)> {
        if let Some((i, since)) = self.showing {
            return Some((i, ease((self.clock - since) / FADE_IN)));
        }
        let (i, since, start) = self.leaving?;
        let opacity = start * ease(1. - (self.clock - since) / FADE_OUT);
        (opacity > 0.).then_some((i, opacity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: f32 = 1. / 60.;

    fn run(tips: &mut Tips, wanted: &[usize], seconds: f32, mut seen: impl FnMut(f32, Option<&'static str>)) {
        let mut hints = Hints::default();
        for &s in wanted {
            hints.want(s);
        }
        let ticks = (seconds * 60.).round() as u32;
        for _ in 0..ticks {
            tips.step(hints, TICK);
            seen(tips.clock, tips.strip().filter(|(_, a)| *a >= 0.5).map(|(s, _)| DEFS[s].text));
        }
    }

    // Four hints wanted together, each showing eight seconds then pausing two, take turns in
    // table order every ten seconds; each then waits until its situation passes.
    #[test]
    fn hints_wanted_together_take_turns_in_table_order() {
        let mut tips = Tips::default();
        let flying = [slot::STEER, slot::PRIMARY_FIRE, slot::SECONDARY_FIRE, slot::EVASIVE];
        let mut starts: Vec<(&'static str, f32)> = Vec::new();
        run(&mut tips, &flying, 45., |t, text| {
            if let Some(text) = text {
                if starts.last().is_none_or(|(s, _)| *s != text) {
                    starts.push((text, t));
                }
            }
        });
        let order: Vec<_> = starts.iter().map(|(s, _)| *s).collect();
        assert_eq!(order, [DEFS[slot::STEER].text, DEFS[slot::PRIMARY_FIRE].text, DEFS[slot::SECONDARY_FIRE].text, DEFS[slot::EVASIVE].text]);
        for pair in starts.windows(2) {
            assert!((pair[1].1 - pair[0].1 - 10.).abs() < 0.2, "{pair:?}");
        }
        // Nothing more while the same situation lasts.
        let mut more = false;
        run(&mut tips, &flying, 20., |_, text| more |= text.is_some());
        assert!(!more);
    }

    // A hint shows at most its limit of times, each time after its situation came back and its
    // rest ended; a used control counts its hint as shown without showing it.
    #[test]
    fn a_hint_shows_up_to_its_limit_and_a_used_control_counts_without_showing() {
        let mut tips = Tips::default();
        let mut shown = 0;
        for _ in 0..4 {
            let mut was = false;
            run(&mut tips, &[slot::FIRE_AND_SWITCH], 20., |_, text| {
                let now = text == Some(DEFS[slot::FIRE_AND_SWITCH].text);
                shown += usize::from(now && !was);
                was = now;
            });
            run(&mut tips, &[], 70., |_, _| {});
        }
        assert_eq!(shown, usize::from(DEFS[slot::FIRE_AND_SWITCH].limit));
        let mut tips = Tips::default();
        let mut hints = Hints::default();
        hints.want(slot::TARGET);
        hints.use_(slot::TARGET);
        tips.step(hints, TICK);
        let mut seen = false;
        run(&mut tips, &[slot::TARGET], 60., |_, text| seen |= text.is_some());
        assert!(!seen, "used before its delay ran out");
    }

    #[test]
    fn using_a_control_during_fade_in_dismisses_the_hint_without_a_flash() {
        let mut tips = Tips::default();
        let mut hints = Hints::default();
        hints.want(slot::TAKE_OFF);
        for _ in 0..6 {
            tips.step(hints, TICK);
        }
        let mut previous = tips.strip().expect("entering").1;
        assert!(previous > 0. && previous < 1. / 3.);
        hints.use_(slot::TAKE_OFF);
        tips.step(hints, TICK);
        for _ in 0..35 {
            let current = tips.strip().map_or(0., |(_, a)| a);
            assert!(current <= previous);
            previous = current;
            tips.step(Hints::default(), TICK);
        }
        assert!(tips.strip().is_none());
    }

    // Switched off mid-hint the strip clears at once and nothing is used up; switched on, the
    // hints begin again with their own wait and fade.
    #[test]
    fn switched_off_hints_clear_and_start_over_when_switched_on() {
        let mut hints = Hints::default();
        hints.want(slot::SPRINT);
        let first_shown = |tips: &mut Tips| (1..=60 * 60).find(|_| {
            tips.advance(true, hints, 1);
            tips.strip().is_some()
        });
        let mut tips = Tips::default();
        let wait = first_shown(&mut tips);
        assert!(wait.is_some());
        for _ in 0..10 * 60 * 60 {
            tips.advance(false, hints, 1);
            assert!(tips.strip().is_none());
        }
        assert_eq!(first_shown(&mut tips), wait);
        assert!(tips.strip().unwrap().1 < 0.2);
    }

    // The strip fades in over a quarter second and out over half a second.
    #[test]
    fn the_strip_fades_in_and_out() {
        let mut tips = Tips::default();
        let mut hints = Hints::default();
        hints.want(slot::TAKE_OFF);
        tips.step(hints, TICK);
        tips.step(hints, TICK);
        let (_, first) = tips.strip().expect("showing");
        assert!(first < 0.2);
        for _ in 0..30 {
            tips.step(hints, TICK);
        }
        assert_eq!(tips.strip().map(|(_, a)| a), Some(1.));
        for _ in 0..(8 * 60 - 31 + 8) {
            tips.step(hints, TICK);
        }
        let (_, out) = tips.strip().expect("fading out");
        assert!(out < 1. && out > 0.5, "{out}");
        for _ in 0..40 {
            tips.step(hints, TICK);
        }
        assert!(tips.strip().is_none());
    }
}
