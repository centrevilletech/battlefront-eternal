//! The Host Server screen's model: which battles of each game this computer
//! can host, the playlist built from them (both games in one list), the
//! ready-made lists, the server rotation the playlist becomes, and the
//! connection facts said in plain words.
use crate::launch::PlaylistEntry;
use bfe_family::GameFamily;
use bfe_online::gameplay_rules::{self, Rule, Rules};

/// Longest playlist the screen builds (the server rotates any length; this
/// keeps the list readable).
pub const MAX_HOST_PLAYLIST: usize = 64;

/// Era names as the menus write them.
pub fn era_name(era: &str) -> std::borrow::Cow<'static, str> {
    match era {
        "gcw" => std::borrow::Cow::Borrowed("GALACTIC CIVIL WAR"),
        "cw" => std::borrow::Cow::Borrowed("CLONE WARS"),
        other => std::borrow::Cow::Owned(other.to_ascii_uppercase()),
    }
}

/// The era in a list column.
pub fn era_short(era: &str) -> std::borrow::Cow<'static, str> {
    match era {
        "gcw" => std::borrow::Cow::Borrowed("GCW"),
        "cw" => std::borrow::Cow::Borrowed("CW"),
        other => std::borrow::Cow::Owned(other.to_ascii_uppercase()),
    }
}

/// A 2005 mode in the game's words, as its mode list names it: the hero mode
/// of Mos Eisley and the space battles are both "Assault" there (the map tells
/// them apart); the others as the prepared strings name them (`named`), else
/// the mode's id.
pub fn swbf2_mode_name(mode: &str, named: Option<&str>) -> String {
    match mode {
        "eli" | "ass" => "ASSAULT".to_string(),
        _ => named.map_or_else(|| mode.to_uppercase(), str::to_uppercase),
    }
}

/// The game's short name in a list row and the screen's game picker.
pub fn game_name(family: GameFamily) -> &'static str {
    match family {
        GameFamily::Swbf1 => "BATTLEFRONT (2004)",
        GameFamily::Swbf2 => "BATTLEFRONT II (2005)",
    }
}

/// Whether this build hosts battles of `family`.
pub fn hostable(family: GameFamily) -> bool {
    family.is_available()
}

/// What the screen says in place of a game's list when it has no battle to
/// offer: what the host needs to do.
pub fn catalog_note(family: GameFamily) -> &'static str {
    if !hostable(family) {
        return "Battlefront II battles are not open to players in this version yet.";
    }
    match family {
        GameFamily::Swbf1 => "Prepare Battlefront (2004) from the main menu to host its maps.",
        GameFamily::Swbf2 => "Prepare Battlefront II (2005) from the main menu to host its maps.",
    }
}

/// A ready-made playlist a host can take with one press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyMade {
    /// Every battle of the 2004 game.
    AllSwbf1,
    /// Every battle of the 2005 game.
    AllSwbf2,
    /// Both games, taking turns.
    Mixed,
}

impl ReadyMade {
    pub const ALL: [ReadyMade; 3] = [ReadyMade::AllSwbf1, ReadyMade::AllSwbf2, ReadyMade::Mixed];

    pub fn label(self) -> &'static str {
        match self {
            ReadyMade::AllSwbf1 => "EVERY BATTLEFRONT MAP",
            ReadyMade::AllSwbf2 => "EVERY BATTLEFRONT II MAP",
            ReadyMade::Mixed => "BOTH GAMES, ALTERNATING",
        }
    }

    /// The playlist from every playable battle of each game, capped at
    /// [`MAX_HOST_PLAYLIST`]. Empty when the host has none of the battles it names.
    pub fn build(self, swbf1: &[PlaylistEntry], swbf2: &[PlaylistEntry]) -> Vec<PlaylistEntry> {
        let list: Vec<&PlaylistEntry> = match self {
            ReadyMade::AllSwbf1 => swbf1.iter().collect(),
            ReadyMade::AllSwbf2 => swbf2.iter().collect(),
            ReadyMade::Mixed => {
                let mut out = Vec::new();
                let (mut a, mut b) = (swbf1.iter(), swbf2.iter());
                loop {
                    let (x, y) = (a.next(), b.next());
                    if x.is_none() && y.is_none() {
                        break;
                    }
                    out.extend(x);
                    out.extend(y);
                }
                out
            }
        };
        list.into_iter().take(MAX_HOST_PLAYLIST).cloned().collect()
    }
}

/// Every battle of `maps` this build plays, map by map.
pub fn playable_battles(maps: &[super::picker::PickMap]) -> Vec<PlaylistEntry> {
    maps.iter()
        .flat_map(|map| map.modes.iter().flat_map(move |mode| mode.playable.iter().map(move |era| map.entry(era, &mode.code))))
        .collect()
}

/// The server rotation entry of a playlist entry: `swbf1/<map>:<side>:conquest`
/// (the era's first side: Republic or Alliance) or `swbf2/<map>:<era>:<mode>`.
pub fn rotation_entry(entry: &PlaylistEntry) -> String {
    let era = entry.era.as_deref().unwrap_or("cw");
    match entry.family {
        GameFamily::Swbf1 => {
            let side = if era == "gcw" { "all" } else { "rep" };
            format!("swbf1/{}:{side}:{}", entry.map, bfe_family::DEFAULT_MODE)
        }
        GameFamily::Swbf2 => format!("swbf2/{}:{era}:{}", entry.map, entry.mode),
    }
}

/// The games a playlist uses, in order of first appearance.
pub fn games_of(playlist: &[PlaylistEntry]) -> Vec<GameFamily> {
    let mut out = Vec::new();
    for entry in playlist {
        if !out.contains(&entry.family) {
            out.push(entry.family);
        }
    }
    out
}

/// The playlist's heading line: how many battles and which games.
pub fn playlist_summary(playlist: &[PlaylistEntry]) -> String {
    let games = games_of(playlist);
    let which = match games.as_slice() {
        [] => return "EMPTY".to_string(),
        // As the rows mark their game.
        [GameFamily::Swbf1] => "BF ONLY",
        [GameFamily::Swbf2] => "BFII ONLY",
        _ => "BOTH GAMES",
    };
    let battles = if playlist.len() == 1 { "BATTLE" } else { "BATTLES" };
    format!("{} {battles}, {which}", playlist.len())
}

/// Moves the entry at `index` by `delta` places; returns its new index.
pub fn move_entry(playlist: &mut [PlaylistEntry], index: usize, delta: isize) -> usize {
    if index >= playlist.len() {
        return index;
    }
    let target = (index as isize + delta).clamp(0, playlist.len() as isize - 1) as usize;
    if target != index {
        playlist.swap(index, target);
    }
    target
}

/// A label or an override never changes which installed mission an entry needs.
pub fn same_mission(a: &PlaylistEntry, b: &PlaylistEntry) -> bool {
    a.family == b.family && a.map == b.map && a.era == b.era && a.mode == b.mode
}

/// Compare what players will see, including a rule inherited from the host page.
/// IDs identify entries but do not by themselves make another choice useful.
pub fn same_variant(a: &PlaylistEntry, b: &PlaylistEntry, settings: &super::match_pages::Values) -> bool {
    if !same_mission(a, b) {
        return false;
    }
    let plain = bfe_online::scenario::Scenario::default();
    let left = a.scenario.as_ref().unwrap_or(&plain);
    let right = b.scenario.as_ref().unwrap_or(&plain);
    if left.display_name != right.display_name || left.label != right.label {
        return false;
    }
    effective_rule(a, left, settings) == effective_rule(b, right, settings)
        && effective_gameplay_rules(left, settings) == effective_gameplay_rules(right, settings)
}

/// The optional gameplay rules a battle is played by: its own choices over the Host page's.
pub fn effective_gameplay_rules(draft: &bfe_online::scenario::Scenario, settings: &super::match_pages::Values) -> Rules {
    gameplay_rules::effective(&super::match_pages::gameplay_rules(settings), Some(&draft.gameplay_rules))
}

/// The next choice for a battle's optional gameplay rule: the host's, on, off.
pub fn step_gameplay_rule(draft: &mut bfe_online::scenario::Scenario, rule: Rule, delta: i32) {
    let values = [None, Some(true), Some(false)];
    let at = values.iter().position(|v| *v == draft.gameplay_rules.get(&rule).copied()).unwrap_or(0);
    match values[(at as i32 + delta.signum()).rem_euclid(3) as usize] {
        Some(on) => { draft.gameplay_rules.insert(rule, on); }
        None => { draft.gameplay_rules.remove(&rule); }
    }
}

/// Resolve just the rule the editor can change. Leave an unconfigured capture
/// count empty, since the mission's own limit can differ from the slider's start.
pub fn effective_rule(
    entry: &PlaylistEntry,
    draft: &bfe_online::scenario::Scenario,
    settings: &super::match_pages::Values,
) -> (Option<bool>, Option<u32>) {
    use super::match_pages::{hero_rule, value};
    match variant_rule(entry) {
        Some(VariantRule::Heroes) => (Some(draft.heroes.unwrap_or_else(|| hero_rule(settings).on)), None),
        Some(VariantRule::Captures) => (None, draft.ctf_score.or_else(|| {
            settings.get("ctfScore").map(|_| value(settings, "ctfScore") as u32)
        })),
        None => (None, None),
    }
}

/// Which per-entry setting this host can offer. A 2004 battle keeps its existing rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariantRule {
    Heroes,
    Captures,
}

pub fn variant_rule(entry: &PlaylistEntry) -> Option<VariantRule> {
    match (entry.family, entry.mode.as_str()) {
        (GameFamily::Swbf2, "con" | "conquest") => Some(VariantRule::Heroes),
        (GameFamily::Swbf2, "ctf" | "1flag") => Some(VariantRule::Captures),
        _ => None,
    }
}

impl VariantRule {
    pub fn step(self, draft: &mut bfe_online::scenario::Scenario, delta: i32) {
        match self {
            Self::Heroes => {
                let values = [None, Some(true), Some(false)];
                let at = values.iter().position(|v| v == &draft.heroes).unwrap_or(0);
                draft.heroes = values[(at as i32 + delta.signum()).rem_euclid(3) as usize];
            }
            Self::Captures => {
                let current = draft.ctf_score.unwrap_or(0).min(20) as i32;
                let next = (current + delta.signum()).rem_euclid(21);
                draft.ctf_score = (next != 0).then_some(next as u32);
            }
        }
    }
}

/// A public address of the hosted server as seen from outside.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeenAddress {
    pub address: String,
    pub port: u16,
    /// The address is this computer's own (no router in front of it).
    pub own: bool,
}

/// Where the check before START stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Check {
    /// Not run: it needs the online notice accepted first.
    #[default]
    NeedsNotice,
    /// Asking the relay service which addresses players see.
    Running,
    /// Done: the addresses are in [`ConnectionFacts`].
    Done,
}

/// What is known about how players reach the host, before and while hosting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectionFacts {
    /// On the local network only (not listed on the internet).
    pub lan_only: bool,
    /// `"auto"`, `"always"` or `"never"`.
    pub relay_policy: String,
    /// The game port players use.
    pub port: u16,
    /// The server is running.
    pub running: bool,
    /// Before START: the check of how players will reach the host.
    pub check: Check,
    /// While running online: whether the internet server list has it.
    pub listed: Option<bool>,
    /// The public addresses seen from outside (by the check, or by the running server).
    pub ipv4: Option<SeenAddress>,
    pub ipv6: Option<SeenAddress>,
    /// Each connected player: name, came through the relay, over IPv6.
    pub players: Vec<(String, bool, bool)>,
}

/// One line of the connection panel: a short label and plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionLine {
    pub label: &'static str,
    pub text: String,
    /// The line reports something the host may want to fix.
    pub warn: bool,
}

fn line(label: &'static str, text: impl Into<String>, warn: bool) -> ConnectionLine {
    ConnectionLine { label, text: text.into(), warn }
}

/// The connection panel in plain words: who can join, then (online) the
/// outcome in one line, each address, the relay and, while hosting, how each
/// player came in.
pub fn connection_lines(facts: &ConnectionFacts) -> Vec<ConnectionLine> {
    let port = facts.port;
    let mut out = Vec::new();
    if facts.lan_only {
        out.push(line(
            "JOINING",
            format!("Players on your local network join directly, on port {port}. The server is not listed on the internet."),
            false,
        ));
    } else {
        out.push(line("JOINING", "Listed in the internet server list for anyone to join.", false));
        let known = facts.running || facts.check == Check::Done;
        if !known {
            let text = match facts.check {
                Check::Running => "Checking how players can reach this computer...",
                _ => "Press START SERVER: after the online notice, the server checks how players can reach you.",
            };
            out.push(line("CHECK", text, false));
        } else {
            out.extend(reach_lines(facts));
        }
        if facts.running && facts.listed == Some(false) {
            out.push(line("SERVER LIST", "Not listed yet: the internet server list did not answer. Retrying.", true));
        }
    }
    if facts.running {
        // Who has joined comes right under the outcome, before the addresses.
        let at = out.iter().position(|l| l.label == "IN SHORT").map_or(out.len().min(1), |i| i + 1);
        let players = if facts.players.is_empty() {
            line("PLAYERS", "Nobody has joined yet.", false)
        } else {
            let list: Vec<String> = facts
                .players
                .iter()
                .map(|(name, relayed, ipv6)| {
                    let how = match (relayed, ipv6) {
                        (true, _) => "through the relay",
                        (false, true) => "directly over IPv6",
                        (false, false) => "directly over IPv4",
                    };
                    format!("{name}: {how}")
                })
                .collect();
            line("PLAYERS", list.join("\n"), false)
        };
        out.insert(at, players);
    }
    out
}

// The outcome, the two addresses and the relay, once the addresses are known.
fn reach_lines(facts: &ConnectionFacts) -> Vec<ConnectionLine> {
    let port = facts.port;
    let policy = facts.relay_policy.as_str();
    let relay_on = policy != "never";
    // A player who joined directly over a family proves that family reaches the host.
    let joined_direct = |v6: bool| facts.players.iter().any(|(_, relayed, ipv6)| !relayed && *ipv6 == v6);
    let direct = |seen: &Option<SeenAddress>, v6: bool| seen.as_ref().is_some_and(|a| a.own) || joined_direct(v6);
    let any_direct = policy != "always" && (direct(&facts.ipv4, false) || direct(&facts.ipv6, true));
    let mut out = Vec::new();
    // Nothing answered at all (no address seen, nobody joined): the check could not reach the
    // relay service, so this computer is offline or a firewall stops the game. Say so plainly.
    if facts.ipv4.is_none() && facts.ipv6.is_none() && facts.players.is_empty() {
        out.push(line(
            "IN SHORT",
            "The relay service did not answer: this computer may be offline, or a firewall may be blocking the game. Players on the internet cannot join until it answers.",
            true,
        ));
        out.push(line("IPV4", "No answer over IPv4.", true));
        out.push(line("IPV6", "No answer over IPv6.", false));
        let relay = if relay_on { "Not reached: check this computer's internet connection." } else { "Off." };
        out.push(line("RELAY", relay, true));
        return out;
    }
    let (summary, warn) = match (any_direct, relay_on) {
        (true, true) if policy == "auto" => ("Players can join directly. Anyone who cannot reach you directly joins through the relay.".to_string(), false),
        (true, _) => ("Players can join directly.".to_string(), false),
        (false, true) => ("Players will join through the relay, with a little more delay.".to_string(), false),
        (false, false) => (
            format!("Some players outside your network cannot join. Choose RELAY WHEN NEEDED above, or forward port {port} (UDP and TCP) on your router to this computer."),
            true,
        ),
    };
    out.push(line("IN SHORT", summary, warn));
    if policy == "always" {
        out.push(line("ADDRESS", "Kept private: every player comes through the relay.", false));
    } else {
        out.push(address_line("IPV4", &facts.ipv4, joined_direct(false), port, relay_on));
        out.push(address_line("IPV6", &facts.ipv6, joined_direct(true), port, relay_on));
    }
    let relay = match policy {
        "always" => "Used for every player: your address stays private, with a little more delay.",
        "never" => "Off: players your router does not let in cannot join.",
        _ => "Carries the players who cannot reach you directly (a little more delay).",
    };
    out.push(line("RELAY", relay, policy == "never" && !any_direct));
    out
}

// The conclusion first, in the player's words; the address and port under it.
fn address_line(label: &'static str, seen: &Option<SeenAddress>, joined: bool, port: u16, relay_on: bool) -> ConnectionLine {
    let family = if label == "IPV4" { "IPv4" } else { "IPv6" };
    match seen {
        None if label == "IPV6" => line(label, "No IPv6 address on the internet. Players come over IPv4 or through the relay.", false),
        None if relay_on => line(label, "Players cannot reach you over IPv4. They can still join through the relay.", false),
        None => line(label, "Players cannot reach you over IPv4.", true),
        Some(a) if a.own => line(
            label,
            format!(
                "Players can join directly{}.\n{}, port {port}: this computer's own address (a firewall blocking UDP port {port} would stop them).",
                if joined { ", and one has" } else { "" },
                a.address
            ),
            false,
        ),
        Some(a) if joined => line(
            label,
            format!("Players join directly: your router forwards the port.\n{}, port {port}: your router's address.", a.address),
            false,
        ),
        Some(a) => line(
            label,
            format!(
                "Your router stands in the way of direct joins over {family}. {}\n{}: your router's address. Forward port {port} (UDP and TCP) on it to this computer to let every player join directly.",
                if relay_on { "Players can still join through the relay." } else { "The relay is off, so some players cannot join this way." },
                a.address
            ),
            true,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(family: GameFamily, map: &str, era: &str, mode: &str) -> PlaylistEntry {
        PlaylistEntry::with_family_and_mode(family, map, Some(era), mode)
    }

    #[test]
    fn a_playlist_of_both_games_becomes_one_rotation_with_each_game() {
        let swbf1 = [entry(GameFamily::Swbf1, "moss", "cw", "conquest"), entry(GameFamily::Swbf1, "moss", "gcw", "conquest")];
        let swbf2 = [entry(GameFamily::Swbf2, "dune7", "gcw", "eli"), entry(GameFamily::Swbf2, "void3", "cw", "ass")];
        let mixed = ReadyMade::Mixed.build(&swbf1, &swbf2);
        let rotation: Vec<String> = mixed.iter().map(rotation_entry).collect();
        assert_eq!(rotation, ["swbf1/moss:rep:conquest", "swbf2/dune7:gcw:eli", "swbf1/moss:all:conquest", "swbf2/void3:cw:ass"]);
        assert_eq!(games_of(&mixed), [GameFamily::Swbf1, GameFamily::Swbf2]);
        assert_eq!(playlist_summary(&mixed), "4 BATTLES, BOTH GAMES");
        assert_eq!(ReadyMade::AllSwbf2.build(&swbf1, &swbf2).len(), 2);
        assert!(ReadyMade::AllSwbf2.build(&swbf1, &[]).is_empty(), "no 2005 battles prepared: nothing to take");
        assert_eq!(playlist_summary(&[]), "EMPTY");
    }

    #[test]
    fn a_2005_mode_is_named_in_the_games_words() {
        assert_eq!(swbf2_mode_name("eli", Some("Hero Assault")), "ASSAULT");
        assert_eq!(swbf2_mode_name("ass", Some("Assault")), "ASSAULT");
        assert_eq!(swbf2_mode_name("1flag", Some("1-flag CTF")), "1-FLAG CTF");
        assert_eq!(swbf2_mode_name("odd", None), "ODD");
    }

    #[test]
    fn entries_move_within_the_list() {
        let mut list: Vec<PlaylistEntry> = ["a", "b", "c"].iter().map(|m| PlaylistEntry::new(*m, Some("cw"))).collect();
        assert_eq!(move_entry(&mut list, 2, -1), 1);
        assert_eq!(list.iter().map(|e| e.map.as_str()).collect::<Vec<_>>(), ["a", "c", "b"]);
        assert_eq!(move_entry(&mut list, 0, -1), 0, "the top entry stays on top");
        assert_eq!(move_entry(&mut list, 2, 5), 2);
    }

    #[test]
    fn the_connection_panel_says_how_players_reach_the_host() {
        let mut facts = ConnectionFacts { relay_policy: "auto".into(), port: 18461, ..ConnectionFacts::default() };
        let label = |lines: &[ConnectionLine], l: &str| lines.iter().find(|x| x.label == l).cloned();
        let waiting = connection_lines(&facts);
        assert_eq!(waiting.len(), 2);
        assert!(label(&waiting, "CHECK").unwrap().text.starts_with("Press START SERVER"));
        facts.check = Check::Running;
        assert_eq!(label(&connection_lines(&facts), "CHECK").unwrap().text, "Checking how players can reach this computer...");

        // All good: both addresses are this computer's own.
        facts.check = Check::Done;
        facts.ipv4 = Some(SeenAddress { address: "198.51.100.4".into(), port: 18461, own: true });
        facts.ipv6 = Some(SeenAddress { address: "2001:db8::7".into(), port: 18461, own: true });
        let good = connection_lines(&facts);
        assert!(label(&good, "IN SHORT").unwrap().text.starts_with("Players can join directly."));
        assert!(good.iter().all(|l| !l.warn));

        // IPv4 behind a router, no IPv6: the relay carries the players.
        facts.ipv4 = Some(SeenAddress { address: "198.51.100.4".into(), port: 40211, own: false });
        facts.ipv6 = None;
        let routed = connection_lines(&facts);
        assert_eq!(label(&routed, "IN SHORT").unwrap().text, "Players will join through the relay, with a little more delay.");
        let v4 = label(&routed, "IPV4").unwrap();
        assert!(v4.warn && v4.text.starts_with("Your router stands in the way of direct joins over IPv4. Players can still join through the relay.\n198.51.100.4"));
        assert!(v4.text.contains("Forward port 18461 (UDP and TCP)"));
        assert!(!label(&routed, "IPV6").unwrap().warn);

        // The same with the relay off: nobody outside can join, and what to do.
        facts.relay_policy = "never".into();
        let shut = connection_lines(&facts);
        let short = label(&shut, "IN SHORT").unwrap();
        assert!(short.warn && short.text.starts_with("Some players outside your network cannot join.") && short.text.contains("Choose RELAY WHEN NEEDED above"));
        assert!(label(&shut, "IPV4").unwrap().text.starts_with("Your router stands in the way of direct joins over IPv4. The relay is off, so some players cannot join this way."));
        assert!(label(&shut, "RELAY").unwrap().warn);

        // While hosting: a player who came in directly over IPv4 proves the router forwards the port.
        facts.relay_policy = "auto".into();
        facts.running = true;
        facts.listed = Some(true);
        facts.players = vec![("AMBER".into(), true, false), ("BRYN".into(), false, false)];
        let hosting = connection_lines(&facts);
        assert_eq!(label(&hosting, "PLAYERS").unwrap().text, "AMBER: through the relay\nBRYN: directly over IPv4");
        let order: Vec<&str> = hosting.iter().map(|l| l.label).collect();
        assert_eq!(&order[..3], ["JOINING", "IN SHORT", "PLAYERS"], "who joined comes before the addresses");
        assert!(!label(&hosting, "IPV4").unwrap().warn && label(&hosting, "IPV4").unwrap().text.starts_with("Players join directly: your router forwards the port."));
        assert!(label(&hosting, "IN SHORT").unwrap().text.starts_with("Players can join directly."));
        facts.listed = Some(false);
        assert!(label(&connection_lines(&facts), "SERVER LIST").unwrap().warn);

        // Nothing answered the check (offline, a firewall): a plain warning, with either relay choice.
        let offline = ConnectionFacts { relay_policy: "auto".into(), port: 18461, check: Check::Done, ..ConnectionFacts::default() };
        for policy in ["auto", "always", "never"] {
            let lines = connection_lines(&ConnectionFacts { relay_policy: policy.into(), ..offline.clone() });
            let short = label(&lines, "IN SHORT").unwrap();
            assert!(short.warn && short.text.starts_with("The relay service did not answer: this computer may be offline"), "{policy}");
            assert_eq!(label(&lines, "IPV4").unwrap().text, "No answer over IPv4.");
        }

        let lan = connection_lines(&ConnectionFacts { lan_only: true, running: true, port: 18461, ..ConnectionFacts::default() });
        assert_eq!(lan[0].text, "Players on your local network join directly, on port 18461. The server is not listed on the internet.");
        assert!(lan.iter().all(|l| l.label != "IPV4" && l.label != "RELAY" && l.label != "CHECK"));
    }
}
