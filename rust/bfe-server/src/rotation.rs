//! rotate's playlist position, fresh match token and admission deadline.
//! Scheduling is cold: keep the finished world visible until its delay expires.
use bfe_server::{
    config::{check_families, entry_has_content_with, names_swbf2, played_entry, query_for_rotation_family, rotation_family, with_ai_settings, with_friendly_fire, ServerConfig},
    local_server::{random_match_hex, with_match_param, AdmittedMatch, LocalDedicatedServer},
};
use std::time::{Duration, Instant};

pub mod vote;

pub struct PendingMatch {
    pub config: ServerConfig,
    pub family: bfe_family::GameFamily,
    pub query: String,
    pub token: String,
    pub delay_ms: u64,
    pub admitted: Option<AdmittedMatch>,
    at: Instant,
}

/// The default wait after a 2005 battle: its result shown and faded (7.6 s and 1 s), then its
/// statistics for the 30 s the 2005 game's statistics screens stay up without input.
pub const SWBF2_END_MS: u32 = 7_600 + 1_000 + 30_000;

#[derive(Default)]
pub struct Rotation {
    index: usize,
    next: Option<PendingMatch>,
    failed: bool,
}

/// The entry from `first` on, in rotation order, that this server has prepared
/// content for, logging each one passed over. Only a rotation that names a
/// 2005 battle is searched: a 2004-only one starts at `first` as released, and
/// so does one with no entry that can start; the load reports what is missing.
fn present_from(config: &ServerConfig, first: usize) -> usize {
    let rotation = &config.rotation;
    if config.map_vote == bfe_online::vote::MapVote::Off && !names_swbf2(rotation) {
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

/// The running copy may have dropped temporarily unavailable slots. Recover
/// that world from its running copy, but resume voting with the full schedule.
pub fn recover_playlist(config: &mut ServerConfig, active: &ServerConfig, slot: usize) {
    if config.map_vote == bfe_online::vote::MapVote::Off {
        *config = active.clone();
    } else {
        config.rotate_to(slot);
    }
}

impl Rotation {
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn pending(&self) -> bool {
        self.next.is_some()
    }

    pub fn can_schedule(&self, restart: bool, finished: bool) -> bool {
        !self.pending() && (restart || (finished && !self.failed))
    }

    /// A completed round advances; operator restart reloads the current entry.
    /// Match main.js ROTATION_DELAY_MS bounds and RESTART_DELAY_MS exactly.
    pub fn schedule(
        &mut self,
        config: &ServerConfig,
        advance: bool,
        now: Instant,
    ) -> Result<&PendingMatch, String> {
        if self.next.is_some() {
            return Err("Battle rotation already scheduled".into());
        }
        if config.rotation.is_empty() {
            return Err("No battle in the rotation".into());
        }
        let index = present_from(config, (self.index + usize::from(advance)) % config.rotation.len());
        self.schedule_at(config, index, advance, now).map(|next| &*next)
    }

    /// A voted entry already had its results interval. Reserve the exact
    /// slot, including the bound scenario, for the normal port handover.
    pub fn selected(&mut self, config: &ServerConfig, index: usize, now: Instant) -> Result<&PendingMatch, String> {
        if self.pending() || index >= config.rotation.len() {
            return Err("Invalid battle vote transition".into());
        }
        let next = self.schedule_at(config, index, false, now)?;
        next.delay_ms = 1_000;
        next.at = now + Duration::from_secs(1);
        Ok(next)
    }

    fn schedule_at(&mut self, config: &ServerConfig, index: usize, advance: bool, now: Instant) -> Result<&mut PendingMatch, String> {
        let mut active = config.clone();
        active.rotate_to(index);
        if config.map_vote != bfe_online::vote::MapVote::Off {
            vote::keep_available(&mut active)?;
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
        let delay_ms = if advance {
            // A 2005 battle's end shows its result and fades (8.6 s), then its statistics, which
            // the 2005 game leaves after 30 s without input: by default the next battle waits
            // for both. A 2004 battle keeps its 10 s.
            let finished = config.rotation.get(self.index).map(|entry| rotation_family(entry));
            let default = if finished == Some(bfe_family::GameFamily::Swbf2) {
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
        self.index = index;
        Ok(self.next.insert(PendingMatch {
            config: active,
            family,
            query,
            token,
            delay_ms,
            admitted: None,
            at: now + Duration::from_millis(delay_ms),
        }))
    }

    /// Readiness probes follow the exact token in the first match notice. Give
    /// them only an admitted world, keeping the running slot on any failure.
    /// Try the winner first, then one lap from the scheduled slot, including
    /// the current battle last. An operator restart never picks a substitute.
    pub fn prepare(
        &mut self,
        config: &ServerConfig,
        decision: vote::Decision,
        restart: bool,
        now: Instant,
    ) -> Result<&PendingMatch, String> {
        if config.map_vote == bfe_online::vote::MapVote::Off {
            return self.schedule(config, !restart, now);
        }
        let len = config.rotation.len();
        if self.pending() || len == 0 {
            return Err("No battle available to schedule".into());
        }
        let current = self.index;
        let first = match decision {
            vote::Decision::Selected(index) => index,
            vote::Decision::Scheduled if restart => current,
            vote::Decision::Scheduled => present_from(config, (current + 1) % len),
        };
        let mods = config.mods_path();
        let alternatives = (1..=len)
            .map(|step| (current + step) % len)
            .filter(|&i| !restart && i != first && entry_has_content_with(&config.data, &mods, &config.rotation[i], &config.ai));
        let mut last_error = String::new();
        for index in std::iter::once(first).chain(alternatives) {
            let plan = match decision {
                vote::Decision::Selected(_) => self.selected(config, index, now),
                vote::Decision::Scheduled => self.schedule_at(config, index, !restart, now).map(|next| &*next),
            };
            let admitted = plan.and_then(|next| {
                LocalDedicatedServer::admit_rotation(&next.config, next.family, &next.token, &next.query)
            });
            match admitted {
                Ok(admitted) => {
                    self.failed = false;
                    let next = self.next.as_mut().expect("admitted a scheduled battle");
                    next.admitted = Some(admitted);
                    // Loading can take longer than the notice. Let the old
                    // world deliver it for the full advertised interval.
                    next.at = Instant::now() + Duration::from_millis(next.delay_ms);
                    return Ok(next);
                }
                Err(error) => {
                    self.next = None;
                    self.index = current;
                    eprintln!("battle rotation: slot {index} could not start: {error}");
                    last_error = error;
                }
            }
        }
        if restart {
            // A restart only tried the running slot. It says nothing about
            // whether the next ordinary rotation can find another battle.
            return Err(format!("battle restart failed: {last_error}"));
        }
        self.failed = true;
        Err(format!("no playable replacement: {last_error}. Correct the content and restart the battle"))
    }

    /// Take a plan once. Listener teardown and admission run on the service
    /// thread, leaving the operator HTTP listener available during loading.
    pub fn take_ready(&mut self, now: Instant) -> Option<PendingMatch> {
        if self.next.as_ref().is_some_and(|next| now >= next.at) {
            self.next.take()
        } else {
            None
        }
    }

    /// Puts a plan taken back, ready again `at` (a battle held back until it can start).
    pub fn hold(&mut self, next: PendingMatch, at: Instant) {
        self.next = Some(PendingMatch { at, ..next });
    }
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod handover;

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
                    {"id": 12, "label": "Foot patrol", "heroes": false}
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
        let next = rotation.prepare(&config, vote::Decision::Scheduled, false, now).unwrap();
        assert!(next.admitted.is_none(), "voting off keeps the original admission deadline");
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
        let mut rotation = Rotation { index: 1, ..Default::default() };
        assert!(ends(&mut rotation, &none).starts_with("?map=cor1&side=rep"));

        let mut released = config(&["swbf1/kam9:rep:conquest", "swbf1/nab2:rep:conquest"]);
        skip_missing_first(&mut released);
        assert_eq!(released.rotation[0], "swbf1/kam9:rep:conquest");
        let mut rotation = Rotation { index: 1, ..Default::default() };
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
}
