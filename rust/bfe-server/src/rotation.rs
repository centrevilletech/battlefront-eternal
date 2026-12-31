//! rotate's playlist position, fresh match token and admission deadline.
//! Scheduling is cold: keep the finished world visible until its delay expires.
use bfe_online::scenario::{Labels, Scenario};
use bfe_server::{
    config::{check_families, entry_has_content_with, names_swbf2, played_entry, query_for_rotation_family, rotation_family, with_ai_settings, with_friendly_fire, ServerConfig},
    local_server::{random_match_hex, with_match_param},
    next_battle::READY_DELAY_MS,
};
use std::time::{Duration, Instant};

pub mod vote;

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
    /// The slot identifies a variant. A temporary map only borrows its resume position.
    fn scenario(&self, config: &ServerConfig) -> Option<Scenario> {
        if self.once.is_some() { return None; }
        let mut scenario = config.scenarios.get(self.index)?.for_display();
        if let Some(entry) = bfe_family::swbf2::Entry::parse_complete(self.entry(config)) {
            match entry.mode.as_str() {
                "con" | "conquest" => { scenario.heroes.get_or_insert(config.mode_rules.heroes == Some(1)); }
                "ctf" | "1flag" => scenario.ctf_score = scenario.ctf_score.or(config.mode_rules.ctf_score),
                _ => {}
            }
        }
        for rule in &config.gameplay_rules {
            scenario.gameplay_rules.entry(*rule).or_insert(true);
        }
        Some(scenario)
    }

    fn entry<'a>(&'a self, config: &'a ServerConfig) -> &'a str {
        self.once.as_deref().or_else(|| config.rotation.get(self.index).map(String::as_str)).unwrap_or_default()
    }
}

/// The battles kept to go back to.
const PLAYED: usize = 64;

#[derive(Clone)]
pub struct PendingMatch {
    pub config: ServerConfig,
    pub family: bfe_family::GameFamily,
    pub query: String,
    pub token: String,
    pub delay_ms: u64,
    at: Instant,
    step: Step,
    place: Place,
    /// It follows a vote: those three seconds are all that is left of the wait, with no NEXT.
    pub voted: bool,
}

impl PendingMatch {
    pub fn announce(&self, local: &bfe_server::local_server::LocalDedicatedServer) {
        let labels = (self.voted || !self.config.scenarios.is_empty()).then(|| Labels::from_scenario(self.config.active_scenario()));
        local.announce_rotation(&self.query, self.delay_ms as f64, labels);
        if self.after_a_battle() && !self.voted {
            local.await_next_battle(&self.token);
        }
    }

    /// Whether the battle before it was played to its end, so its results are up.
    pub fn after_a_battle(&self) -> bool {
        self.step == Step::End
    }
}

/// The default wait after a battle of either game. The next battle loads meanwhile.
pub const RESULTS_MS: u32 = 10_000;

#[derive(Default)]
pub struct Rotation {
    now: Place,
    next: Option<PendingMatch>,
    queued: Option<String>,
    played: Vec<Place>,
    /// Entries that would not load as the next battle, passed over until one starts.
    failed: Vec<usize>,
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
    pub scenario: Option<Scenario>,
    pub next_scenario: Option<Scenario>,
    pub previous_scenario: Option<Scenario>,
    pub resume_scenario: Option<Scenario>,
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
        config.scenarios.swap(last, pick);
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
        config.rotate_to(first);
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
        self.failed.clear();
    }

    pub fn outlook(&self, config: &ServerConfig) -> Outlook {
        let after = |place: &Place| Place {
            index: present_from(config, (place.index + 1) % config.rotation.len().max(1)),
            once: None,
        };
        let next = self.next.as_ref().map(|next| next.place.clone()).unwrap_or_else(|| {
            self.queued.as_ref().map_or_else(|| after(&self.now), |entry| Place { index: self.now.index, once: Some(entry.clone()) })
        });
        let resume = if self.next.is_some() { after(&next) } else { after(&self.now) };
        let entry = |place: &Place| played_entry(&config.data, place.entry(config));
        Outlook {
            entry: entry(&self.now),
            next: entry(&next),
            previous: self.played.last().map(entry),
            once: next.once.is_some(),
            resume: entry(&resume),
            scenario: self.now.scenario(config),
            next_scenario: next.scenario(config),
            previous_scenario: self.played.last().and_then(|place| place.scenario(config)),
            resume_scenario: resume.scenario(config),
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
            for _ in 0..self.failed.len() {
                if !self.failed.contains(&place.index) { break; }
                place.index = present_from(config, (place.index + 1) % config.rotation.len());
            }
        }
        self.schedule_at(config, place, step, now)
    }

    /// The battle the players voted for: slot `index`, or the one-off battle running once more
    /// (`index` past the last slot). They had their time on the results while they voted.
    pub fn selected(&mut self, config: &ServerConfig, index: usize, now: Instant) -> Result<&PendingMatch, String> {
        if self.next.is_some() {
            return Err("Battle rotation already scheduled".into());
        }
        let place = if index < config.rotation.len() {
            Place { index, once: None }
        } else if index == config.rotation.len() && self.now.once.is_some() {
            self.now.clone()
        } else {
            return Err("The chosen battle is not in the rotation".into());
        };
        self.schedule_at(config, place, Step::End, now)?;
        let next = self.next.as_mut().ok_or("No battle was scheduled")?;
        next.voted = true;
        next.delay_ms = READY_DELAY_MS.into();
        next.at = now + Duration::from_millis(next.delay_ms);
        Ok(next)
    }

    fn schedule_at(&mut self, config: &ServerConfig, place: Place, step: Step, now: Instant) -> Result<&PendingMatch, String> {
        let mut active = config.clone();
        if let Some(entry) = &place.once {
            // The saved slots stay intact. Only the copy sent to the running battle changes.
            let limit = config.rotation.len().max(PLAYED);
            active.rotate_to((place.index + 1) % config.rotation.len());
            active.rotation.insert(0, entry.clone());
            active.rotation.truncate(limit);
            active.scenarios.prepend_plain(limit);
        } else {
            active.rotate_to(place.index);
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
            config
                .rotation_delay_ms
                .unwrap_or(RESULTS_MS.into())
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
            voted: false,
        }))
    }

    pub fn announced(&self) -> Option<&PendingMatch> {
        self.next.as_ref()
    }

    /// The announced battle once its time has come.
    pub fn ready(&self, now: Instant) -> Option<&PendingMatch> {
        self.next.as_ref().filter(|next| now >= next.at)
    }

    /// Commit the plan to history only after the new world has started.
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
        self.failed.clear();
        Some(next)
    }

    /// The battle after an ended one comes at `at`, if that is sooner than announced. Whether it is.
    pub fn hasten(&mut self, at: Instant) -> bool {
        self.next.as_mut().filter(|next| next.after_a_battle() && at < next.at).map(|next| next.at = at).is_some()
    }

    /// The battle announced after an ended one would not load: plans the one after it in its
    /// place, at the same time but at least `READY_DELAY_MS` away. None, with the plan as it was,
    /// when there is no other or it only waits for a mod to be prepared.
    pub fn pass_over(&mut self, config: &ServerConfig, now: Instant) -> Option<&PendingMatch> {
        let failed = self.next.take_if(|next| next.after_a_battle() && next.config.unprepared_update().is_none())?;
        let queued = self.queued.clone();
        if failed.place.once.is_some() { self.queued = None; } else { self.failed.push(failed.place.index); }
        let other = self.plan(config, Step::End, now).is_ok()
            && self.next.as_ref().is_some_and(|next| next.place.once.is_some() || !self.failed.contains(&next.place.index));
        if !other {
            (self.next, self.queued) = (Some(failed), queued);
            return None;
        }
        let next = self.next.as_mut()?;
        next.at = failed.at.max(now + Duration::from_millis(READY_DELAY_MS.into()));
        next.voted = failed.voted;
        next.delay_ms = next.at.duration_since(now).as_millis().try_into().unwrap_or(next.delay_ms);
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
    fn scenario_overrides_survive_reorder_shuffle_restart_and_one_complete_lap() {
        let value = serde_json::json!({
            "rotation": ["swbf2/yard:cw:con", "swbf2/yard:cw:con", "swbf2/yard:cw:1flag", "swbf2/hill:cw:con"],
            "modeRules": {"heroes": 1, "heroAssign": 2, "ctfScore": 9},
            "rotationScenarios": {
                "swbf2/yard:cw:con": [
                    {"id": 11, "displayName": "Old yard", "label": "Daybreak", "heroes": true},
                    {"id": 12, "label": "Foot patrol", "heroes": false, "gameplayRules": {"padAimAssist": true}}
                ],
                "swbf2/yard:cw:1flag": [{"id": 13, "ctfScore": 5}]
            },
            "randomize": true,
            "futureSetting": ["kept"]
        });
        let mut config = ServerConfig::from_json_value(&value).unwrap();
        let saved = config.to_json_value();
        assert_eq!(saved["rotationScenarios"], value["rotationScenarios"]);
        assert_eq!(saved["futureSetting"], value["futureSetting"]);
        let mut order = config.rotation.clone();
        order.rotate_right(1);
        config.replace_rotation(order.clone()).unwrap();
        assert!(config.active_scenario().is_none());
        order.remove(1);
        assert!(config.replace_rotation(order).is_err());
        assert_eq!(config.rotation.len(), 4);
        randomize_order(&mut config, |_| 0);
        assert_eq!(config.to_json_value(), saved);
        let mut config = ServerConfig::from_json_value(&saved).unwrap();
        config.gate = bfe_test_gate::OPEN;
        let mut rotation = Rotation::default();
        let now = Instant::now();
        for (advance, id, heroes, limit) in [
            (false, Some(11), true, None), (true, Some(12), false, None),
            (false, Some(12), false, None), (true, Some(13), true, Some(5)),
            (true, None, true, None), (true, Some(11), true, None)
        ] {
            let next = rotation.schedule(&config, advance, now).unwrap();
            assert_eq!(next.config.active_scenario().map(|s| s.id), id);
            assert_eq!(next.query.contains("&heroAssign=2"), heroes);
            assert_eq!(next.query.contains("&heroes=0"), !heroes);
            assert_eq!(next.query.matches("&heroes=").count(), 1);
            assert_eq!(next.query.contains("&limit=5&"), limit.is_some());
            assert!(!next.query.contains("&limit=9"));
            assert!(!next.query.contains("Daybreak"));
            assert_eq!(next.query.contains("&padAimAssist=1"), id == Some(12), "one entry's own rule");
            let admitted = rotation.take_ready(now + Duration::from_secs(60)).unwrap();
            assert_eq!(admitted.config.active_scenario().map(|s| s.id), id);
            assert!(rotation.take_ready(now + Duration::from_secs(60)).is_none());
        }
        assert_eq!(config.to_json_value(), saved);
    }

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
        // A skipped battle cannot lend its name or rule to the one played in its place.
        let mut labelled = ServerConfig::from_json_value(&serde_json::json!({
            "data": dir.to_string_lossy(),
            "rotation": ["swbf2/kam9:gcw:con", "swbf1/nab2:rep:conquest", "swbf1/cor1:rep:conquest", "swbf1/hot1:imp:conquest"],
            "rotationScenarios": {
                "swbf2/kam9:gcw:con": [{"id": 1, "heroes": true}],
                "swbf1/nab2:rep:conquest": [{"id": 2, "label": "Opening"}],
                "swbf1/cor1:rep:conquest": [{"id": 3, "label": "Missing"}],
                "swbf1/hot1:imp:conquest": [{"id": 4, "label": "Winter"}]
            }
        })).unwrap();
        skip_missing_first(&mut labelled);
        assert_eq!(labelled.active_scenario().unwrap().id, 2);
        let mut next = Rotation::default();
        let scheduled = next.schedule(&labelled, true, now).unwrap();
        assert_eq!(scheduled.config.active_scenario().unwrap().label, "Winter");
        assert!(!scheduled.query.contains("heroes="));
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
    fn the_default_wait_is_ten_seconds_after_a_battle_of_either_game() {
        let config = ServerConfig {
            rotation: vec!["swbf2/tat2:gcw:conquest".into(), "swbf1/nab2:rep:conquest".into()],
            gate: bfe_test_gate::OPEN,
            ..ServerConfig::default()
        };
        let now = Instant::now();
        let mut rotation = Rotation::default();
        for _ in 0..2 {
            assert_eq!(rotation.schedule(&config, true, now).unwrap().delay_ms, 10_000);
            rotation.take_ready(now + Duration::from_secs(10)).unwrap();
        }
        // The host's own wait is kept.
        let set = ServerConfig { rotation_delay_ms: Some(38_600), ..config };
        assert_eq!(rotation.schedule(&set, true, now).unwrap().delay_ms, 38_600);
    }

    #[test]
    fn only_the_battle_after_an_ended_one_is_brought_forward_and_never_put_off() {
        let config = ServerConfig { rotation: vec!["swbf1/a:rep:conquest".into(), "swbf1/b:rep:conquest".into()], ..ServerConfig::default() };
        let now = Instant::now();
        let at = |seconds| now + Duration::from_secs(seconds);
        let mut rotation = Rotation::default();
        assert!(!rotation.hasten(at(3)), "nothing is announced");
        rotation.plan(&config, Step::End, now).unwrap();
        assert!(rotation.hasten(at(3)) && !rotation.hasten(at(3)) && !rotation.hasten(at(5)));
        assert!(rotation.ready(at(2)).is_none());
        rotation.take_ready(at(3)).unwrap();
        rotation.plan(&config, Step::Skip, now).unwrap();
        assert!(!rotation.hasten(at(1)), "the operator's own change keeps its wait");
    }

    #[test]
    fn a_next_battle_that_would_not_load_is_passed_over_until_one_does() {
        let mut config = ServerConfig { rotation: ["a", "b", "c"].map(|map| format!("swbf1/{map}:rep:conquest")).into(), ..ServerConfig::default() };
        let now = Instant::now();
        let mut rotation = Rotation::default();
        rotation.queue("swbf1/d:rep:conquest".into());
        assert!(rotation.pass_over(&config, now).is_none(), "nothing is announced");
        let first = rotation.plan(&config, Step::End, now).unwrap().token.clone();
        let mut names = Vec::new();
        for _ in 0..3 {
            let next = rotation.pass_over(&config, now + Duration::from_secs(1)).unwrap();
            assert!(next.token != first && next.delay_ms == 9_000, "{}", next.delay_ms);
            names.push(next.config.rotation[0].clone());
        }
        // The operator's choice, then the rest of the rotation, last the battle just played.
        assert_eq!(names, ["swbf1/b:rep:conquest", "swbf1/c:rep:conquest", "swbf1/a:rep:conquest"]);
        assert!(rotation.pass_over(&config, now).is_none() && rotation.pending(), "none is left: the last one is tried as before");
        rotation.take_ready(now + Duration::from_secs(10)).unwrap();
        // They are tried again the next time round, with never less than three seconds' notice.
        assert_eq!(rotation.plan(&config, Step::End, now).unwrap().config.rotation[0], "swbf1/b:rep:conquest");
        let late = now + Duration::from_secs(12);
        let next = rotation.pass_over(&config, late).unwrap();
        assert_eq!((next.delay_ms, next.at), (3_000, late + Duration::from_secs(3)));
        rotation.abandon();
        config.rotation.truncate(1);
        rotation.plan(&config, Step::End, now).unwrap();
        assert!(rotation.pass_over(&config, now).is_none() && rotation.pending(), "a rotation of one");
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
    fn host_navigation_keeps_variant_rules_and_one_offs_use_global_rules() {
        let mut config = ServerConfig::from_json_value(&serde_json::json!({
            "rotation": ["swbf2/yard:cw:con", "swbf2/yard:cw:con", "swbf2/yard:cw:ctf", "swbf2/yard:cw:ctf"],
            "modeRules": {"heroes": 0, "ctfScore": 9},
            "rotationScenarios": {
                "swbf2/yard:cw:con": [
                    {"id": 1, "displayName": "First", "heroes": true},
                    {"id": 2, "displayName": "Second", "heroes": false}
                ],
                "swbf2/yard:cw:ctf": [
                    {"id": 3, "displayName": "Short", "ctfScore": 3},
                    {"id": 4, "displayName": "Long", "ctfScore": 7}
                ]
            }
        })).unwrap();
        config.gate = bfe_test_gate::OPEN;
        let saved = config.to_json_value();
        let mut rotation = Rotation::default();
        let con = config.rotation[0].clone();
        let ctf = config.rotation[2].clone();
        let now = Instant::now();
        let run = |rotation: &mut Rotation, step, id, rule: &str| {
            let next = rotation.plan(&config, step, now).unwrap();
            assert_eq!(next.config.active_scenario().map(|s| s.id), id);
            assert!(next.query.contains(rule), "{}", next.query);
            assert_eq!(rotation.outlook(&config).next_scenario.map(|s| s.id), id);
            rotation.take_ready(now + Duration::from_secs(60)).unwrap();
            assert_eq!(rotation.outlook(&config).scenario.map(|s| s.id), id);
        };
        run(&mut rotation, Step::Skip, Some(2), "&heroes=0");
        run(&mut rotation, Step::Restart, Some(2), "&heroes=0");
        assert_eq!(rotation.outlook(&config).previous_scenario.unwrap().display_name, "First");
        run(&mut rotation, Step::Previous, Some(1), "&heroes=1");
        run(&mut rotation, Step::Play(con), None, "&heroes=0");
        run(&mut rotation, Step::Restart, None, "&heroes=0");
        run(&mut rotation, Step::Skip, Some(2), "&heroes=0");
        run(&mut rotation, Step::Skip, Some(3), "&limit=3");
        rotation.queue(ctf);
        let queued = rotation.outlook(&config);
        assert!(queued.next_scenario.is_none());
        assert_eq!(queued.resume_scenario.unwrap().display_name, "Long");
        run(&mut rotation, Step::End, None, "&limit=9");
        run(&mut rotation, Step::Restart, None, "&limit=9");
        run(&mut rotation, Step::Skip, Some(4), "&limit=7");
        run(&mut rotation, Step::Previous, None, "&limit=9");
        run(&mut rotation, Step::Previous, Some(3), "&limit=3");
        assert_eq!(config.to_json_value(), saved);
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
