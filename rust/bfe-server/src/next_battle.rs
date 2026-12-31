//! The wait between two battles online: who has pressed NEXT on the results, and whether the
//! next battle may be loaded while they are still up.
//!
//! The announced deadline stays the longest wait. Everyone who played the battle to its end
//! pressing NEXT only brings it forward ([`READY_DELAY_MS`]); nobody can press it for others,
//! and nobody who comes in during the results is waited for, so no newcomer can hold the
//! server back. `docs/network-contract.md` describes the messages.
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The announced wait once everyone is ready: time to read what comes next.
pub const READY_DELAY_MS: u32 = 3_000;
/// The result a Battlefront II battle shows first when the next one comes soon, with its fade.
pub const SWBF2_RESULT_MS: u32 = 3_500;
/// The least time between two tellings of the tally, so a crowd pressing at once stays cheap.
const TELL_EVERY_MS: f64 = 200.;

/// The players an ended battle waits for, and which of them are ready for the announced one.
#[derive(Debug, Default)]
pub struct Tally {
    token: String,
    /// By player key: the session they played the battle in, and whether they pressed NEXT.
    voters: BTreeMap<String, (u32, bool)>,
    /// The next battle's wait is over and its world is not loaded yet.
    loading: bool,
    told_at: Option<f64>,
    changed: bool,
}

impl Tally {
    /// The wait for the battle announced as `token`, by the players in the ended one.
    pub fn new(token: &str, voters: impl Iterator<Item = (String, u32)>) -> Self {
        Self {
            token: token.to_owned(),
            voters: voters.map(|(id, session)| (id, (session, false))).collect(),
            changed: true,
            ..Self::default()
        }
    }

    /// Another battle, `token`, comes in the announced one's place: the same players are waited
    /// for, and who was ready still is.
    pub fn instead(&mut self, token: &str) {
        self.token = token.to_owned();
        self.loading = false;
        self.changed = true;
    }

    /// `id` is ready for the battle `token`. A press for another battle, by someone not waited
    /// for, or a second one changes nothing.
    pub fn press(&mut self, id: &str, session: u32, token: &str) -> bool {
        if token.is_empty() || token != self.token {
            return false;
        }
        match self.voters.get_mut(id) {
            Some((played, ready)) if *played == session && !*ready => {
                *ready = true;
                self.changed = true;
                true
            }
            _ => false,
        }
    }

    /// Stops waiting for players whose session `here` no longer knows.
    pub fn keep(&mut self, here: impl Fn(&str, u32) -> bool) {
        let before = self.voters.len();
        self.voters.retain(|id, (session, _)| here(id, *session));
        self.changed |= self.voters.len() != before;
    }

    /// The announced wait is over and the next world is still loading.
    pub fn set_loading(&mut self) {
        self.changed |= !self.loading;
        self.loading = true;
    }

    pub fn ready(&self) -> usize {
        self.voters.values().filter(|(_, ready)| *ready).count()
    }

    pub fn players(&self) -> usize {
        self.voters.len()
    }

    /// Whether everyone waited for is ready. With nobody left to wait for the announced wait runs on.
    pub fn everyone(&self) -> bool {
        !self.voters.is_empty() && self.voters.values().all(|(_, ready)| *ready)
    }

    /// Whether the tally should be told now; once true, it counts as told.
    pub fn tell(&mut self, now_ms: f64) -> bool {
        if !self.changed || self.told_at.is_some_and(|at| now_ms - at < TELL_EVERY_MS) {
            return false;
        }
        self.changed = false;
        self.told_at = Some(now_ms);
        true
    }

    /// What `id` is told, `left_ms` before the next battle.
    pub fn message(&self, id: &str, left_ms: f64) -> Value {
        let own = self.voters.get(id);
        json!({
            "type": "next-battle",
            "match": self.token,
            "ready": self.ready(),
            "players": self.players(),
            "counted": own.is_some(),
            "pressed": own.is_some_and(|(_, ready)| *ready),
            "delayMs": left_ms.max(0.).round(),
            "loading": self.loading,
        })
    }
}

/// Whether this computer has room to load the next battle beside the one whose results are up,
/// taking the next to need as much as the whole server holds now. True where the system does not say.
pub fn room_for_two() -> bool {
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let own = read("/proc/self/status").and_then(|text| line_kib(&text, "VmRSS:"));
    let free = read("/proc/meminfo").and_then(|text| line_kib(&text, "MemAvailable:"));
    // The limits of the service's own group and of each one around it; a container sees its own as the root.
    let bytes = |path: String| read(&path).and_then(|text| text.trim().parse::<f64>().ok()).map(|n| n / 1024.);
    let groups = groups(&read("/proc/self/cgroup").unwrap_or_default()).into_iter().filter_map(|group| {
        let most = bytes(format!("{group}/memory.max"))?;
        let used = bytes(format!("{group}/memory.current"))?;
        // Pages of files count as used there and are given back on demand.
        let files = read(&format!("{group}/memory.stat"))
            .and_then(|text| text.lines().find_map(|line| line.strip_prefix("inactive_file ")?.trim().parse::<f64>().ok()))
            .unwrap_or(0.) / 1024.;
        Some(most - used + files)
    });
    has_room(own, free.into_iter().chain(groups))
}

fn has_room(own: Option<f64>, mut free: impl Iterator<Item = f64>) -> bool {
    own.is_none_or(|own| free.all(|left| left > own))
}

/// The folders of the control group `/proc/self/cgroup` names, and of those around it.
fn groups(text: &str) -> Vec<String> {
    let own = text.lines().find_map(|line| line.strip_prefix("0::")).unwrap_or("/");
    std::path::Path::new(own).ancestors()
        .map(|group| format!("/sys/fs/cgroup{}", group.display()).trim_end_matches('/').to_owned())
        .collect()
}

/// The number of KiB on the line of a `/proc` file that starts with `name`.
fn line_kib(text: &str, name: &str) -> Option<f64> {
    text.lines().find_map(|line| line.strip_prefix(name)?.split_whitespace().next()?.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tally(names: &[&str]) -> Tally {
        Tally::new("next", names.iter().zip(1..).map(|(name, session)| (name.to_string(), session)))
    }

    #[test]
    fn everyone_who_played_must_press_and_only_for_the_announced_battle() {
        let mut t = tally(&["ann", "bo"]);
        assert!(!t.press("ann", 1, "older"), "a late press for another battle");
        assert!(!t.press("ann", 1, ""));
        assert!(!t.press("cy", 3, "next"), "someone who came in during the results");
        assert!(!t.press("ann", 9, "next"), "another session under the same key");
        assert_eq!((t.ready(), t.players(), t.everyone()), (0, 2, false));
        assert!(t.press("ann", 1, "next"));
        for _ in 0..1000 { assert!(!t.press("ann", 1, "next"), "a repeat counts once"); }
        assert_eq!((t.ready(), t.everyone()), (1, false));
        assert!(t.press("bo", 2, "next") && t.everyone());
        // The announced battle would not load: they need not press again for the one after it.
        let mut t = tally(&["ann", "bo"]);
        t.press("ann", 1, "next");
        t.instead("later");
        assert!((t.ready(), t.players()) == (1, 2) && !t.press("bo", 2, "next") && t.press("bo", 2, "later"));
    }

    #[test]
    fn players_who_leave_are_no_longer_waited_for_and_an_empty_server_keeps_its_wait() {
        let mut t = tally(&["ann", "bo"]);
        t.press("ann", 1, "next");
        t.keep(|id, _| id == "ann");
        assert!(t.everyone(), "the one who had not pressed has left");
        t.keep(|_, _| false);
        assert!(!t.everyone() && t.players() == 0);
        assert!(!tally(&[]).everyone());
    }

    #[test]
    fn the_tally_is_told_on_a_change_and_not_more_often_than_five_times_a_second() {
        let mut t = tally(&["ann", "bo"]);
        assert!(t.tell(1000.) && !t.tell(5000.), "told at once, then only when it changes");
        t.press("ann", 1, "next");
        assert!(t.tell(5001.));
        t.press("bo", 2, "next");
        assert!(!t.tell(5100.) && t.tell(5201.));
        t.set_loading();
        assert!(t.tell(6000.));
        t.set_loading();
        assert!(!t.tell(7000.));
        let told = t.message("ann", 2999.6);
        assert_eq!(told, json!({"type": "next-battle", "match": "next", "ready": 2, "players": 2,
            "counted": true, "pressed": true, "delayMs": 3000.0, "loading": true}));
        assert_eq!(t.message("cy", -5.)["counted"], false);
    }

    #[test]
    fn a_second_world_needs_as_much_room_as_the_server_holds() {
        assert_eq!(line_kib("VmPeak: 9 kB\nVmRSS:\t  700 kB\n", "VmRSS:"), Some(700.));
        assert!(has_room(None, [1.].into_iter()), "a system that does not say");
        assert!(has_room(Some(700.), [701.].into_iter()) && !has_room(Some(700.), [700.].into_iter()));
        assert!(!has_room(Some(700.), [9000., 100.].into_iter()), "the service's own limit");
        assert_eq!(groups("0::/system.slice/game.service\n"),
            ["/sys/fs/cgroup/system.slice/game.service", "/sys/fs/cgroup/system.slice", "/sys/fs/cgroup"]);
        assert_eq!((groups("0::/\n"), groups("")), (vec!["/sys/fs/cgroup".to_string()], vec!["/sys/fs/cgroup".to_string()]));
    }
}
