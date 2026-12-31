//! The settings pages of the 2005 game's launcher, as its Instant Action and
//! multiplayer CREATE screens show them: Global, Host (a hosted server only),
//! Hero, and one page per mode, each control in the game's own words with the
//! game's starting value. A control this build honours is wired through to
//! the battle; one it does not honour yet is shown greyed with "not yet".
use bfe_online::gameplay_rules::{Rule, Rules};
use std::collections::BTreeMap;

/// A settings page, in the game's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Global,
    Host,
    Hero,
    Conquest,
    Ctf,
    Assault,
    Hunt,
}

impl Page {
    pub const ALL: [Page; 7] = [Page::Global, Page::Host, Page::Hero, Page::Conquest, Page::Ctf, Page::Assault, Page::Hunt];

    pub fn label(self) -> &'static str {
        match self {
            Page::Global => "GLOBAL",
            Page::Host => "HOST",
            Page::Hero => "HERO",
            Page::Conquest => "CONQUEST",
            Page::Ctf => "CTF",
            Page::Assault => "ASSAULT",
            Page::Hunt => "HUNT",
        }
    }

    /// The pages a screen shows: Instant Action has no Host page.
    pub fn of(hosting: bool) -> Vec<Page> {
        Page::ALL.into_iter().filter(|p| hosting || *p != Page::Host).collect()
    }
}

/// How a control is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A number from `min` to `max`; `zero` names the lowest value when it means something
    /// of its own (no AI at all, no timer).
    Slider { min: i32, max: i32, step: i32, zero: Option<&'static str> },
    /// One of the named choices (by index).
    Choice(&'static [&'static str]),
}

/// One control of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Control {
    pub id: &'static str,
    pub page: Page,
    pub label: &'static str,
    pub kind: Kind,
    /// The game's starting value (a slider's number, a choice's index).
    pub start: i32,
    /// This build honours it.
    pub wired: bool,
    /// The game's help line, or ours for our own additions.
    pub help: &'static str,
}

/// An optional gameplay rule as the Host page's switch, off until the host turns it on.
const fn gameplay_rule(rule: Rule) -> Control {
    Control { id: rule.key(), page: Page::Host, label: rule.label(), kind: Kind::Choice(ON_OFF), start: 1, wired: true, help: rule.help() }
}

/// The optional gameplay rules the host turned on.
pub fn gameplay_rules(values: &Values) -> Rules {
    Rule::ALL.into_iter().filter(|rule| value(values, rule.key()) == 0).collect()
}

const ON_OFF: &[&str] = &["On", "Off"];

/// Every control, page by page, in the game's order. Starting values are the
/// stock game's (captured); ranges are provisional where the capture shows only
/// the value.
pub const CONTROLS: &[Control] = &[
    Control { id: "aiUnits", page: Page::Global, label: "AI Units Per Team", kind: Kind::Slider { min: 0, max: 32, step: 1, zero: Some("No AI") }, start: 16, wired: true, help: "How many AI units fight on the field at once per team (does not change total reinforcements); none leaves only players." },
    Control { id: "aiDifficulty", page: Page::Global, label: "AI Difficulty Level", kind: Kind::Choice(&["Normal", "Elite"]), start: 0, wired: true, help: "How well the AI units fight, in every mode." },
    Control { id: "mapOrder", page: Page::Global, label: "Map Playlist", kind: Kind::Choice(&["Play in order", "Random Order"]), start: 0, wired: true, help: "Play the playlist in its order, or in a random order." },
    Control { id: "aiType", page: Page::Global, label: "AI", kind: Kind::Choice(&["Enhanced", "Classic"]), start: 0, wired: true, help: "Battlefront Eternal's bots, or the original games' own behaviour." },
    Control { id: "maxPlayers", page: Page::Host, label: "Max Players", kind: Kind::Slider { min: 2, max: 64, step: 1, zero: None }, start: 64, wired: true, help: "The most players who can be in the game at once." },
    Control { id: "warmUp", page: Page::Host, label: "Warm-up", kind: Kind::Slider { min: 0, max: 120, step: 5, zero: Some("Off") }, start: 45, wired: false, help: "Seconds before the battle starts." },
    Control { id: "votingThreshold", page: Page::Host, label: "Voting Threshold", kind: Kind::Slider { min: 0, max: 100, step: 5, zero: None }, start: 50, wired: false, help: "Percent of players needed to pass a vote." },
    Control { id: "teamDamage", page: Page::Host, label: "Team Damage", kind: Kind::Choice(ON_OFF), start: 0, wired: true, help: "Whether a hit from your own team hurts." },
    // The 2004 host's own option (its options screen, 0 to 10 seconds, starting at 0); the
    // 2005 game has none, so here it starts Off for both games.
    Control { id: "spawnProtection", page: Page::Host, label: "Spawn Protection", kind: Kind::Slider { min: 0, max: 10, step: 1, zero: Some("Off") }, start: 0, wired: true, help: "Seconds a player's soldier takes no damage after it enters the battle." },
    // The 2005 game spawns a network battle's teams in waves 15 s apart; a host may shorten them (0: at once).
    Control { id: "spawnWave", page: Page::Host, label: "Spawn Wave", kind: Kind::Slider { min: 0, max: 30, step: 1, zero: Some("At once") }, start: 15, wired: true, help: "Seconds between spawn waves in Battlefront II battles: 15 as in the game, lower to spawn sooner." },
    Control { id: "nameTags", page: Page::Host, label: "Show Player Names", kind: Kind::Choice(ON_OFF), start: 0, wired: true, help: "Show the names of other players over their heads." },
    Control { id: "teams", page: Page::Host, label: "Teams", kind: Kind::Choice(&["Auto Assign", "Player Select"]), start: 0, wired: true, help: "Whether a joining player is given a team or picks one." },
    Control { id: "minPlayers", page: Page::Host, label: "Min Players to Start", kind: Kind::Slider { min: 0, max: 64, step: 1, zero: None }, start: 0, wired: true, help: "Players needed before the battle starts." },
    // Our own addition: hold both teams' bots (and the battle itself) until players are in.
    Control { id: "botHold", page: Page::Host, label: "Hold Bots at Start", kind: Kind::Choice(&["Off", "First Player", "Countdown"]), start: 0, wired: true, help: "No bot spawns and no clock runs until the first player spawns, or for the countdown below once a player is in." },
    Control { id: "botHoldSeconds", page: Page::Host, label: "Start Countdown", kind: Kind::Slider { min: 5, max: 60, step: 5, zero: None }, start: 10, wired: true, help: "Seconds to choose a class once the first player is in, with Hold Bots at Start on Countdown." },
    Control { id: "mapVote", page: Page::Host, label: "Next Map Vote", kind: Kind::Choice(&["Off", "Maps", "Maps + Play Again", "Maps + Random", "Maps + Both"]), start: 0, wired: true, help: "Vote on playlist battles at the end of a round. Add Play Again, Random or both." },
    gameplay_rule(Rule::ControllerAimAssist),
    Control { id: "awards", page: Page::Host, label: "Player Awards", kind: Kind::Choice(ON_OFF), start: 0, wired: false, help: "Award weapons for good play." },
    Control { id: "heroes", page: Page::Hero, label: "Heroes", kind: Kind::Choice(ON_OFF), start: 0, wired: true, help: "Whether heroes join the battle." },
    Control { id: "heroUnlockBy", page: Page::Hero, label: "Unlock Hero", kind: Kind::Choice(&["Points", "Timer"]), start: 0, wired: true, help: "When a player can become the hero: after earning points, or after a time." },
    Control { id: "heroAtPoints", page: Page::Hero, label: "Points", kind: Kind::Slider { min: 1, max: 100, step: 1, zero: None }, start: 10, wired: true, help: "Points a player needs to unlock the hero (with Unlock Hero on Points)." },
    Control { id: "heroAtTime", page: Page::Hero, label: "Timer", kind: Kind::Slider { min: 0, max: 120, step: 5, zero: None }, start: 60, wired: true, help: "Seconds of battle before the hero unlocks (with Unlock Hero on Timer)." },
    Control { id: "heroAssign", page: Page::Hero, label: "Assign To", kind: Kind::Choice(&["Best Player", "Worst Player", "Random Player"]), start: 0, wired: true, help: "Which player becomes the hero." },
    Control { id: "heroHumansOnly", page: Page::Hero, label: "Human players only", kind: Kind::Choice(ON_OFF), start: 1, wired: true, help: "Only humans can take the hero. If all decline or time out, Hero Respawn sets the retry delay. Never disables retries." },
    Control { id: "heroReturn", page: Page::Hero, label: "Hero Respawn", kind: Kind::Slider { min: 0, max: 300, step: 10, zero: Some("Never") }, start: 90, wired: true, help: "Seconds before the hero can return." },
    Control { id: "conAiUnits", page: Page::Conquest, label: "AI Units Per Team", kind: Kind::Slider { min: 0, max: 32, step: 1, zero: Some("No AI") }, start: 16, wired: true, help: "AI units on the field at once per team in Conquest (does not change total reinforcements); follows Global until changed here." },
    Control { id: "conReinforcements", page: Page::Conquest, label: "Reinforcements", kind: Kind::Slider { min: 10, max: 500, step: 10, zero: None }, start: 100, wired: true, help: "Total starting reinforcement tickets (respawns before defeat) for each team in Conquest, as a percentage of the map's count (100: its own count)." },
    Control { id: "conTimer", page: Page::Conquest, label: "Timer", kind: Kind::Slider { min: 0, max: 60, step: 1, zero: Some("Off") }, start: 0, wired: true, help: "Minutes before the battle ends." },
    Control { id: "ctfAiUnits", page: Page::Ctf, label: "AI Units Per Team", kind: Kind::Slider { min: 0, max: 32, step: 1, zero: Some("No AI") }, start: 16, wired: true, help: "AI units on each team in Capture the Flag." },
    Control { id: "ctfScore", page: Page::Ctf, label: "CTF Score", kind: Kind::Slider { min: 1, max: 20, step: 1, zero: None }, start: 5, wired: true, help: "Captures needed to win." },
    Control { id: "ctfTimer", page: Page::Ctf, label: "Timer", kind: Kind::Slider { min: 0, max: 60, step: 1, zero: Some("Off") }, start: 0, wired: true, help: "Minutes before the battle ends." },
    Control { id: "assAiUnits", page: Page::Assault, label: "AI Units Per Team", kind: Kind::Slider { min: 0, max: 32, step: 1, zero: Some("No AI") }, start: 16, wired: true, help: "AI units on each team in Space Assault; the Global count until you change it here." },
    Control { id: "assScore", page: Page::Assault, label: "Score Limit", kind: Kind::Slider { min: 10, max: 500, step: 10, zero: None }, start: 180, wired: true, help: "Points needed to win." },
    Control { id: "huntTimer", page: Page::Hunt, label: "Timer", kind: Kind::Slider { min: 0, max: 60, step: 1, zero: Some("Off") }, start: 5, wired: true, help: "Minutes before the hunt ends." },
    Control { id: "huntScore", page: Page::Hunt, label: "Score Limit", kind: Kind::Slider { min: 5, max: 500, step: 5, zero: None }, start: 50, wired: true, help: "Points needed to win." },
];

/// The controls of a page.
pub fn controls(page: Page) -> impl Iterator<Item = &'static Control> {
    CONTROLS.iter().filter(move |c| c.page == page)
}

/// The control with id `id`.
pub fn control(id: &str) -> Option<&'static Control> {
    CONTROLS.iter().find(|c| c.id == id)
}

/// The player's values, by control id; a control he has not changed keeps the
/// game's starting value.
pub type Values = BTreeMap<String, i32>;

/// The control whose value a mode page's AI units show until the player
/// changes them there: the Global page's count.
pub fn follows(id: &str) -> Option<&'static str> {
    matches!(id, "conAiUnits" | "ctfAiUnits" | "assAiUnits").then_some("aiUnits")
}

/// The Hero page as the hero award takes it (a Battlefront II battle's; a 2004
/// battle keeps its own heroes setting).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeroRule {
    pub on: bool,
    /// Unlock by points (else by the timer's seconds).
    pub by_points: bool,
    pub points: u32,
    pub seconds: u32,
    /// 0 the best player, 1 the worst, 2 a random one.
    pub assign: u8,
    pub humans_only: bool,
    /// Seconds before a fallen hero's team has one again; none: never.
    pub respawn: Option<u32>,
}

/// The Hero page's values as a rule; a page left alone is the game's own (on, by points at
/// 10, the best player, back after 90 seconds).
pub fn hero_rule(values: &Values) -> HeroRule {
    let respawn = value(values, "heroReturn");
    HeroRule {
        on: value(values, "heroes") == 0,
        by_points: value(values, "heroUnlockBy") == 0,
        points: value(values, "heroAtPoints").max(0) as u32,
        seconds: value(values, "heroAtTime").max(0) as u32,
        assign: value(values, "heroAssign").clamp(0, 2) as u8,
        humans_only: value(values, "heroHumansOnly") == 0,
        respawn: (respawn > 0).then_some(respawn as u32),
    }
}

/// A control's value in `values`, kept within its range.
pub fn value(values: &Values, id: &str) -> i32 {
    let Some(c) = control(id) else { return 0 };
    let v = values.get(id).copied().or_else(|| follows(id).map(|global| value(values, global))).unwrap_or(c.start);
    match c.kind {
        Kind::Slider { min, max, .. } => v.clamp(min, max),
        Kind::Choice(names) => v.clamp(0, names.len() as i32 - 1),
    }
}

/// Sets a control's value within its range.
pub fn set(values: &mut Values, id: &str, v: i32) {
    if let Some(c) = control(id) {
        let v = match c.kind {
            Kind::Slider { min, max, step, .. } => {
                let stepped = min + ((v - min) as f64 / step.max(1) as f64).round() as i32 * step.max(1);
                stepped.clamp(min, max)
            }
            Kind::Choice(names) => v.clamp(0, names.len() as i32 - 1),
        };
        if id == "aiUnits" && v != value(values, id) {
            // Changing Global sets the count for every mode. A later mode edit overrides it.
            values.retain(|key, _| follows(key) != Some(id));
        }
        values.insert(id.to_string(), v);
    }
}

/// What a control shows as its value: a slider's number (or the name of its
/// lowest value), a choice's name.
pub fn shown(values: &Values, id: &str) -> String {
    let Some(c) = control(id) else { return String::new() };
    let v = value(values, id);
    match c.kind {
        Kind::Slider { min, zero: Some(name), .. } if v == min => name.to_string(),
        Kind::Slider { .. } => v.to_string(),
        Kind::Choice(names) => names[v as usize].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The Hero page as the award takes it: left alone it is the game's own (on, by points at 10,
    // the best player, back after 90 s); its values change each part; respawn at its lowest is never.
    #[test]
    fn the_hero_page_is_the_awards_rule() {
        let mut values = Values::new();
        assert_eq!(hero_rule(&values), HeroRule { on: true, by_points: true, points: 10, seconds: 60, assign: 0, humans_only: false, respawn: Some(90) });
        assert_eq!(shown(&values, "heroHumansOnly"), "Off");
        for (id, v) in [("heroes", 1), ("heroUnlockBy", 1), ("heroAtTime", 45), ("heroAssign", 2), ("heroHumansOnly", 0), ("heroReturn", 0)] {
            set(&mut values, id, v);
        }
        assert_eq!(shown(&values, "heroHumansOnly"), "On");
        assert_eq!(hero_rule(&values), HeroRule { on: false, by_points: false, points: 10, seconds: 45, assign: 2, humans_only: true, respawn: None });
        assert!(controls(Page::Hero).all(|c| c.wired), "every Hero row is honoured now");
    }

    #[test]
    fn every_page_has_its_controls_in_the_games_order_and_instant_action_has_no_host_page() {
        assert_eq!(controls(Page::Global).map(|c| c.label).collect::<Vec<_>>(), ["AI Units Per Team", "AI Difficulty Level", "Map Playlist", "AI"]);
        assert_eq!(controls(Page::Host).count(), 14);
        assert_eq!(controls(Page::Hero).map(|c| c.label).collect::<Vec<_>>(),
            ["Heroes", "Unlock Hero", "Points", "Timer", "Assign To", "Human players only", "Hero Respawn"]);
        assert!(!Page::of(false).contains(&Page::Host) && Page::of(true).contains(&Page::Host));
        let ids: std::collections::BTreeSet<&str> = CONTROLS.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), CONTROLS.len(), "ids are unique");
    }

    // Every optional gameplay rule has its switch, off until the host turns it on.
    #[test]
    fn gameplay_rules_start_off_and_each_has_a_switch() {
        for rule in Rule::ALL {
            let mut values = Values::new();
            assert_eq!(shown(&values, rule.key()), "Off");
            assert!(gameplay_rules(&values).is_empty());
            set(&mut values, rule.key(), 0);
            assert_eq!((shown(&values, rule.key()).as_str(), gameplay_rules(&values)), ("On", Rules::from([rule])));
        }
    }

    #[test]
    fn a_new_global_ai_count_applies_to_the_mode_pages() {
        let mut values = Values::new();
        set(&mut values, "conAiUnits", 8);
        set(&mut values, "assAiUnits", 4);
        set(&mut values, "conTimer", 10);
        set(&mut values, "aiUnits", 32);
        for id in ["conAiUnits", "assAiUnits", "ctfAiUnits"] {
            assert_eq!(value(&values, id), 32);
        }
        assert_eq!(value(&values, "conTimer"), 10);
        set(&mut values, "conAiUnits", 16);
        assert_eq!(value(&values, "conAiUnits"), 16);
        assert_eq!(value(&values, "assAiUnits"), 32);
    }

    #[test]
    fn values_keep_to_their_range_and_no_ai_is_named() {
        let mut values = Values::new();
        assert_eq!(value(&values, "aiUnits"), 16);
        set(&mut values, "aiUnits", -4);
        assert_eq!((value(&values, "aiUnits"), shown(&values, "aiUnits")), (0, "No AI".to_string()));
        set(&mut values, "maxPlayers", 99);
        assert_eq!(shown(&values, "maxPlayers"), "64");
        set(&mut values, "conReinforcements", 154);
        assert_eq!(value(&values, "conReinforcements"), 150, "a slider moves in its steps");
        set(&mut values, "teams", 1);
        assert_eq!(shown(&values, "teams"), "Player Select");
        // A mode's AI units show the Global count until they are changed on the mode's page.
        assert_eq!(shown(&values, "conAiUnits"), "No AI", "Global was set to none above");
        set(&mut values, "aiUnits", 12);
        assert_eq!(value(&values, "assAiUnits"), 12);
        set(&mut values, "assAiUnits", 20);
        assert_eq!((value(&values, "assAiUnits"), value(&values, "conAiUnits")), (20, 12));
        assert_eq!(value(&Values::new(), "conReinforcements"), 100, "the game's own start: the battle's count");
    }
}
