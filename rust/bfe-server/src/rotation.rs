//! rotate's playlist position, fresh match token and admission deadline.
//! Scheduling is cold: keep the finished world visible until its delay expires.
use bfe_server::{
    config::{check_families, entry_has_content_with, names_swbf2, played_entry, query_for_rotation_family, rotation_family, with_ai_settings, with_friendly_fire, ServerConfig},
    local_server::{random_match_hex, with_match_param},
};
use std::time::{Duration, Instant};

/// Which battle comes after the one running. The saved rotation never changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The battle ended: the operator's queued battle if there is one, else the next of the rotation.
    End,
    /// The same, before the battle ended.
    Skip,
    /// The battle running, again.
    Restart,
    /// The last battle played before this one, whatever the order of the rotation.
    Previous,
    /// A battle of the operator's choice, once: the rotation goes on after it.
    Play(String),
}

/// What plays: an entry of the rotation, or one battle put in between, after which the
/// rotation goes on from `index`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Place {
    index: usize,
    once: Option<String>,
}

impl Place {
    fn entry<'a>(&'a self, config: &'a ServerConfig) -> &'a str {
        self.once.as_deref().or_else(|| config.rotation.get(self.index).map(String::as_str)).unwrap_or_default()
    }
}

/// The battles kept to go back to.
const PLAYED: usize = 64;

pub struct PendingMatch {
    pub config: ServerConfig,
    pub family: bfe_family::GameFamily,
    pub query: String,
    pub token: String,
    pub delay_ms: u64,
    at: Instant,
    step: Step,
    place: Place,
}

/// The default wait after a 2005 battle: its result shown and faded (7.6 s and 1 s), then its
/// statistics for the 30 s the 2005 game's statistics screens stay up without input.
pub const SWBF2_END_MS: u32 = 7_600 + 1_000 + 30_000;

#[derive(Default)]
pub struct Rotation {
    now: Place,
    next: Option<PendingMatch>,
    queued: Option<String>,
    played: Vec<Place>,
}

/// The rotation as the operator sees it: entries as the rotation writes them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outlook {
    pub entry: String,
    /// The battle SKIP goes to, or the one announced already.
    pub next: String,
    pub previous: Option<String>,
    /// `next` is a one-off choice; `resume` is where the rotation goes on after it.
    pub once: bool,
    pub resume: String,
    pub pending: bool,
}

/// The entry from `first` on, in rotation order, that this server has prepared
/// content for, logging each one passed over. Only a rotation that names a
/// 2005 battle is searched: a 2004-only one starts at `first` as released, and
/// so does one with no entry that can start; the load reports what is missing.
fn present_from(config: &ServerConfig, first: usize) -> usize {
    let rotation = &config.rotation;
    if !names_swbf2(rotation) {
        return first;
    }
    let order = (0..rotation.len()).map(|step| (first + step) % rotation.len());
    let mods = config.mods_path();
    let Some(index) = order.clone().find(|index| entry_has_content_with(&config.data, &mods, &rotation[*index], &config.ai)) else {
        return first;
    };
    for passed in order.take_while(|at| *at != index) {
        eprintln!("battle rotation: skipping {}: no prepared content for it", rotation[passed]);
    }
    index
}

/// The operator's random order (`randomize`): the rotation shuffled for this run of the
/// service, `draw(n)` giving a number below `n`; nothing happens with it off.
pub fn randomize_order(config: &mut ServerConfig, mut draw: impl FnMut(usize) -> usize) {
    if !config.randomize {
        return;
    }
    for last in (1..config.rotation.len()).rev() {
        let pick = draw(last + 1).min(last);
        config.rotation.swap(last, pick);
    }
}

/// A uniform number below `n` from the system's random source; if the source fails,
/// returns `n - 1` so Fisher-Yates leaves the entry in place instead of shifting every entry.
pub fn random_below(n: usize) -> usize {
    let bound = u32::try_from(n).unwrap_or(u32::MAX);
    if bound <= 1 {
        return 0;
    }
    let reject = u32::MAX - (u32::MAX % bound);
    for _ in 0..32 {
        let Ok(bytes) = bfe_transport::crypto::random::<4>() else {
            return n - 1;
        };
        let draw = u32::from_le_bytes(bytes);
        if draw < reject {
            return (draw % bound) as usize;
        }
    }
    n - 1
}

/// Turns the rotation the service starts with to its first entry with content.
/// The saved configuration keeps its order.
pub fn skip_missing_first(config: &mut ServerConfig) {
    if !config.rotation.is_empty() {
        let first = present_from(config, 0);
        config.rotation.rotate_left(first);
    }
}

impl Rotation {
    pub fn pending(&self) -> bool {
        self.next.is_some()
    }

    /// Plays `entry` once after the battle running, in place of an earlier such choice.
    pub fn queue(&mut self, entry: String) {
        self.queued = Some(entry);
    }

    /// Drops an announced battle that will not start: the battle running stays the current one.
    pub fn abandon(&mut self) {
        self.next = None;
    }

    pub fn outlook(&self, config: &ServerConfig) -> Outlook {
        let after = |place: &Place| {
            let at = present_from(config, (place.index + 1) % config.rotation.len().max(1));
            config.rotation.get(at).cloned().unwrap_or_default()
        };
        let next = self.next.as_ref().map(|next| next.place.clone());
        let once = next.as_ref().map_or(self.queued.is_some(), |place| place.once.is_some());
        Outlook {
            entry: played_entry(&config.data, self.now.entry(config)),
            next: next.as_ref().map(|place| place.entry(config).to_string())
                .or_else(|| self.queued.clone()).unwrap_or_else(|| after(&self.now)),
            previous: self.played.last().map(|place| place.entry(config).to_string()),
            once,
            resume: after(next.as_ref().unwrap_or(&self.now)),
            pending: self.next.is_some(),
        }
    }

    fn place(&self, config: &ServerConfig, step: &Step) -> Result<Place, String> {
        Ok(match step {
            Step::Restart => self.now.clone(),
            Step::Previous => self.played.last().cloned().ok_or("No battle was played before this one")?,
            Step::Play(entry) => Place { index: self.now.index, once: Some(entry.clone()) },
            Step::End | Step::Skip => match &self.queued {
                Some(entry) => Place { index: self.now.index, once: Some(entry.clone()) },
                None => Place { index: present_from(config, (self.now.index + 1) % config.rotation.len()), once: None },
            },
        })
    }

    /// A completed round advances; operator restart reloads the current entry.
    /// Match main.js ROTATION_DELAY_MS bounds and RESTART_DELAY_MS exactly.
    pub fn schedule(
        &mut self,
        config: &ServerConfig,
        advance: bool,
        now: Instant,
    ) -> Result<&PendingMatch, String> {
        self.plan(config, if advance { Step::End } else { Step::Restart }, now)
    }

    pub fn plan(&mut self, config: &ServerConfig, step: Step, now: Instant) -> Result<&PendingMatch, String> {
        if self.next.is_some() {
            return Err("Battle rotation already scheduled".into());
        }
        if config.rotation.is_empty() {
            return Err("No battle in the rotation".into());
        }
        let mut place = self.place(config, &step)?;
        if place.once.is_none() {
            place.index = present_from(config, place.index);
        }
        let mut active = config.clone();
        if let Some(entry) = &place.once {
            // The rotation shown with it goes on from the battle after this one.
            active.rotation.rotate_left((place.index + 1) % config.rotation.len());
            active.rotation.insert(0, entry.clone());
            active.rotation.truncate(config.rotation.len().max(PLAYED));
        } else {
            active.rotation.rotate_left(place.index);
        }
        // The battle and its announcement name the era a 2005 entry that left it empty plays.
        active.rotation[0] = played_entry(&active.data, &active.rotation[0]);
        let family = rotation_family(&active.rotation[0]);
        check_families(&active.rotation[..1], active.gate)?;
        let token = random_match_hex();
        let query = with_match_param(
            &with_ai_settings(&with_friendly_fire(&query_for_rotation_family(family, &active.rotation[0], &active.ai)?, active.friendly_fire), &active),
            &token,
        );
        let delay_ms = if step == Step::End {
            // A 2005 battle's end shows its result and fades (8.6 s), then its statistics, which
            // the 2005 game leaves after 30 s without input: by default the next battle waits
            // for both. A 2004 battle keeps its 10 s.
            let default = if rotation_family(self.now.entry(config)) == bfe_family::GameFamily::Swbf2 {
                SWBF2_END_MS
            } else {
                10_000
            }
            .into();
            config
                .rotation_delay_ms
                .unwrap_or(default)
                .clamp(300, 60_000)
        } else {
            3_000
        };
        Ok(self.next.insert(PendingMatch {
            config: active,
            family,
            query,
            token,
            delay_ms,
            at: now + Duration::from_millis(delay_ms),
            step,
            place,
        }))
    }

    /// The announced battle once its time has come.
    pub fn ready(&self, now: Instant) -> Option<&PendingMatch> {
        self.next.as_ref().filter(|next| now >= next.at)
    }

    /// Take a plan once. Listener teardown and admission run on the service
    /// thread, leaving the operator HTTP listener available during loading.
    pub fn take_ready(&mut self, now: Instant) -> Option<PendingMatch> {
        self.ready(now)?;
        let next = self.next.take()?;
        let left = std::mem::replace(&mut self.now, next.place.clone());
        match next.step {
            Step::Restart => {}
            Step::Previous => { self.played.pop(); }
            Step::End | Step::Skip | Step::Play(_) => {
                if self.played.len() == PLAYED {
                    self.played.remove(0);
                }
                self.played.push(left);
            }
        }
        if matches!(next.step, Step::End | Step::Skip) {
            self.queued = None;
        }
        Some(next)
    }

    /// Holds the announced battle back until `at` (it cannot start yet).
    pub fn postpone(&mut self, at: Instant) {
        if let Some(next) = &mut self.next {
            next.at = at;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_only_heroes_survive_a_saved_mixed_rotation_and_apply_only_to_2005_battles() {
        let config = ServerConfig::from_json_value(&serde_json::json!({
            "data": "unused-hero-rotation-data",
            "rotation": ["swbf2/yard:cw:con", "swbf1/hill:rep:conquest", "swbf2/ridge:gcw:ctf"],
            "modeRules": {"heroes": 1, "heroAssign": 2, "heroHumansOnly": 1}
        })).unwrap();
        let mut config = ServerConfig::from_json_value(&config.to_json_value()).unwrap();
        config.gate = bfe_test_gate::OPEN;
        let now = Instant::now();
        let mut rotation = Rotation::default();
        for (advance, index) in [(false, 0), (true, 1), (true, 2), (true, 0)] {
            rotation.schedule(&config, advance, now).unwrap();
            let next = rotation.take_ready(now + Duration::from_secs(60)).unwrap();
            assert_eq!(next.config.rotation[0], config.rotation[index]);
            assert_eq!(next.query.contains("&heroHumansOnly=1"), index != 1);
            assert_eq!(next.query.contains("&heroAssign=2"), index != 1);
        }
    }

    #[test]
    fn completed_round_announces_the_exact_next_match_before_admission() {
        let config = ServerConfig {
            rotation: vec![
                "swbf1/nab2:rep:conquest".into(),
                "swbf1/hot1:imp:conquest".into(),
            ],
            ..ServerConfig::default()
        };
        let now = Instant::now();
        let mut rotation = Rotation::default();
        let next = rotation.schedule(&config, true, now).unwrap();
        assert_eq!(next.delay_ms, 10_000);
        assert!(next
            .query
            .starts_with("?map=hot1&side=imp&ai=enhanced&seed=1&match="));
        assert_eq!(next.token.len(), 32);
        let announced = next.query.clone();
        assert!(rotation.schedule(&config, true, now).is_err());
        assert!(rotation
            .take_ready(now + Duration::from_millis(9_999))
            .is_none());
        let admitted = rotation.take_ready(now + Duration::from_secs(10)).unwrap();
        assert_eq!(admitted.query, announced);
        assert_eq!(admitted.family, bfe_family::GameFamily::Swbf1);
        assert_eq!(admitted.config.rotation[0], config.rotation[1]);
        assert!(rotation.take_ready(now + Duration::from_secs(11)).is_none());
        let next = rotation.schedule(&config, true, now).unwrap();
        assert!(next.query.starts_with("?map=nab2&side=rep"));
        assert_ne!(next.token, admitted.token);
    }

    // Random order: off keeps the operator's order; on deals the same entries in the order
    // the draws give (here always slot 0: each trailing entry swaps with index 0).
    #[test]
    fn randomize_deals_the_rotation_in_a_drawn_order_only_when_on() {
        let entries: Vec<String> = ["a", "b", "c", "d"].iter().map(|e| format!("swbf1/{e}:rep:conquest")).collect();
        let mut off = ServerConfig { rotation: entries.clone(), ..ServerConfig::default() };
        randomize_order(&mut off, |_| 0);
        assert_eq!(off.rotation, entries);
        let mut on = ServerConfig { rotation: entries.clone(), randomize: true, ..ServerConfig::default() };
        randomize_order(&mut on, |_| 0);
        let shown: Vec<&str> = on.rotation.iter().map(|e| &e[6..7]).collect();
        assert_eq!(shown, ["b", "c", "d", "a"]);
        assert!((0..50).all(|_| random_below(4) < 4));
        assert_eq!(random_below(0), 0);
        assert_eq!(random_below(1), 0);
        // Empty and single-entry rotations are untouched and never panic.
        for len in [0usize, 1] {
            let start = entries[..len].to_vec();
            let mut small = ServerConfig { rotation: start.clone(), randomize: true, ..ServerConfig::default() };
            randomize_order(&mut small, |_| 0);
            assert_eq!(small.rotation, start);
        }
        // Randomized mixed 2004/2005 rotation followed by skip_missing_first lands on a present battle.
        let dir = std::env::temp_dir().join(format!("bfe-rotation-rand-mixed-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("maps/nab2")).unwrap();
        std::fs::write(dir.join("maps.json"), br#"[{"id":"nab2"}]"#).unwrap();
        let mut mixed = ServerConfig {
            data: dir.to_string_lossy().into_owned(),
            rotation: vec!["swbf1/nab2:rep:conquest".into(), "swbf2/kam9:gcw:hunt".into()],
            randomize: true,
            ..ServerConfig::default()
        };
        randomize_order(&mut mixed, |_| 0);
        assert_eq!(mixed.rotation[0], "swbf2/kam9:gcw:hunt", "shuffled missing 2005 battle to slot 0");
        skip_missing_first(&mut mixed);
        assert_eq!(mixed.rotation[0], "swbf1/nab2:rep:conquest", "skip_missing_first turns to present entry");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A rotation that names a 2005 battle passes over what this server has no
    // content for; a 2004-only one keeps the released order and load errors.
    #[test]
    fn only_a_rotation_that_names_a_2005_battle_passes_over_missing_content() {
        let dir = std::env::temp_dir().join(format!("bfe-rotation-skip-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("maps/nab2")).unwrap();
        std::fs::create_dir_all(dir.join("maps/hot1")).unwrap();
        std::fs::write(dir.join("maps.json"), br#"[{"id":"nab2"},{"id":"hot1"}]"#).unwrap();
        let config = |rotation: &[&str]| ServerConfig {
            data: dir.to_string_lossy().into_owned(),
            rotation: rotation.iter().map(|entry| entry.to_string()).collect(),
            ..ServerConfig::default()
        };
        let now = Instant::now();
        let ends = |rotation: &mut Rotation, config: &ServerConfig| {
            let next = rotation.schedule(config, true, now).unwrap().query.clone();
            rotation.take_ready(now + Duration::from_secs(60)).unwrap();
            next
        };

        let mut mixed = config(&["swbf2/kam9:gcw:hunt", "swbf1/nab2:rep:conquest", "swbf1/cor1:rep:conquest", "swbf1/hot1:imp:conquest"]);
        skip_missing_first(&mut mixed);
        assert_eq!(mixed.rotation[0], "swbf1/nab2:rep:conquest");
        // Past cor1 to hot1, then past kam9 to nab2 again.
        let mut rotation = Rotation::default();
        assert!(ends(&mut rotation, &mixed).starts_with("?map=hot1&side=imp"));
        assert!(ends(&mut rotation, &mixed).starts_with("?map=nab2&side=rep"));
        // Nothing that can start: the order stays and the load reports it.
        let mut none = config(&["swbf1/cor1:rep:conquest", "swbf2/kam9:gcw:hunt"]);
        skip_missing_first(&mut none);
        assert_eq!(none.rotation[0], "swbf1/cor1:rep:conquest");
        let mut rotation = Rotation { now: Place { index: 1, once: None }, ..Rotation::default() };
        assert!(ends(&mut rotation, &none).starts_with("?map=cor1&side=rep"));

        let mut released = config(&["swbf1/kam9:rep:conquest", "swbf1/nab2:rep:conquest"]);
        skip_missing_first(&mut released);
        assert_eq!(released.rotation[0], "swbf1/kam9:rep:conquest");
        let mut rotation = Rotation { now: Place { index: 1, once: None }, ..Rotation::default() };
        assert!(ends(&mut rotation, &released).starts_with("?map=kam9&side=rep"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_stays_on_the_current_entry_and_rotation_delay_is_bounded() {
        let mut config = ServerConfig::default();
        let now = Instant::now();
        let mut rotation = Rotation::default();
        let restart = rotation.schedule(&config, false, now).unwrap();
        assert_eq!(restart.delay_ms, 3_000);
        assert!(restart.query.starts_with("?map=nab2&side=rep"));
        rotation.take_ready(now + Duration::from_secs(3)).unwrap();
        config.rotation_delay_ms = Some(0);
        assert_eq!(rotation.schedule(&config, true, now).unwrap().delay_ms, 300);
        rotation
            .take_ready(now + Duration::from_millis(300))
            .unwrap();
        config.rotation_delay_ms = Some(u64::MAX);
        assert_eq!(
            rotation.schedule(&config, true, now).unwrap().delay_ms,
            60_000
        );
    }

    #[test]
    fn after_a_2005_battle_the_default_wait_covers_its_result_and_thirty_seconds_of_statistics() {
        let config = ServerConfig {
            rotation: vec!["swbf2/tat2:gcw:conquest".into(), "swbf1/nab2:rep:conquest".into()],
            ..ServerConfig::default()
        };
        let now = Instant::now();
        let mut rotation = Rotation::default();
        assert_eq!(rotation.schedule(&config, true, now).unwrap().delay_ms, 38_600);
        // A set delay is kept (after a 2004 battle the default stays 10 s, tested above).
        let mut set = config.clone();
        set.rotation_delay_ms = Some(12_000);
        let mut rotation = Rotation::default();
        assert_eq!(rotation.schedule(&set, true, now).unwrap().delay_ms, 12_000);
    }

    fn play(rotation: &mut Rotation, config: &ServerConfig, step: Step) -> String {
        let now = Instant::now();
        rotation.plan(config, step, now).unwrap();
        rotation.take_ready(now + Duration::from_secs(60)).unwrap().config.rotation[0].clone()
    }

    #[test]
    fn previous_returns_to_the_battle_last_played_in_a_shuffled_rotation() {
        let mut config = ServerConfig {
            rotation: ["a", "b", "c", "d"].iter().map(|map| format!("swbf1/{map}:rep:conquest")).collect(),
            randomize: true,
            ..ServerConfig::default()
        };
        // Dealt b, c, d, a.
        randomize_order(&mut config, |_| 0);
        let entry = |map: &str| format!("swbf1/{map}:rep:conquest");
        let mut rotation = Rotation::default();
        assert_eq!(rotation.outlook(&config).previous, None);
        assert!(rotation.plan(&config, Step::Previous, Instant::now()).is_err());
        assert_eq!(play(&mut rotation, &config, Step::Skip), entry("c"));
        assert_eq!(play(&mut rotation, &config, Step::Restart), entry("c"));
        assert_eq!(rotation.outlook(&config).previous, Some(entry("b")), "a restart is no other battle");
        assert_eq!(play(&mut rotation, &config, Step::End), entry("d"));
        assert_eq!(play(&mut rotation, &config, Step::Previous), entry("c"));
        assert_eq!(play(&mut rotation, &config, Step::Previous), entry("b"));
        assert!(rotation.plan(&config, Step::Previous, Instant::now()).is_err());
        assert_eq!(play(&mut rotation, &config, Step::Skip), entry("c"), "the order goes on from there");
    }

    #[test]
    fn a_one_off_battle_leaves_the_rotation_where_it_was() {
        let config = ServerConfig {
            rotation: ["a", "b", "c"].iter().map(|map| format!("swbf1/{map}:rep:conquest")).collect(),
            ..ServerConfig::default()
        };
        let entry = |map: &str| format!("swbf1/{map}:rep:conquest");
        let mut rotation = Rotation::default();
        rotation.queue(entry("x"));
        let seen = rotation.outlook(&config);
        assert_eq!((seen.next, seen.once, seen.resume), (entry("x"), true, entry("b")));
        // Played now: the queued one still follows, then the rotation.
        assert_eq!(play(&mut rotation, &config, Step::Play(entry("y"))), entry("y"));
        assert_eq!(rotation.outlook(&config).entry, entry("y"));
        assert_eq!(play(&mut rotation, &config, Step::Restart), entry("y"));
        assert_eq!(play(&mut rotation, &config, Step::End), entry("x"));
        assert!(!rotation.outlook(&config).once);
        assert_eq!(play(&mut rotation, &config, Step::End), entry("b"));
        assert_eq!(play(&mut rotation, &config, Step::Previous), entry("x"));
        assert_eq!(play(&mut rotation, &config, Step::End), entry("b"));
        assert_eq!(config.rotation.len(), 3);
    }

    #[test]
    fn an_abandoned_or_postponed_battle_does_not_move_the_rotation() {
        let config = ServerConfig {
            rotation: ["a", "b", "c"].iter().map(|map| format!("swbf1/{map}:rep:conquest")).collect(),
            ..ServerConfig::default()
        };
        let now = Instant::now();
        let mut rotation = Rotation::default();
        rotation.plan(&config, Step::Skip, now).unwrap();
        assert!(rotation.plan(&config, Step::Skip, now).is_err(), "one change at a time");
        rotation.postpone(now + Duration::from_secs(100));
        assert!(rotation.take_ready(now + Duration::from_secs(60)).is_none());
        assert_eq!(rotation.outlook(&config).entry, config.rotation[0]);
        rotation.abandon();
        assert_eq!(play(&mut rotation, &config, Step::End), config.rotation[1]);
    }
}
