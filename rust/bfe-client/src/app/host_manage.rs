//! MANAGE SERVER in the battle's pause menu, for the player whose own computer runs the server:
//! what the server says of itself, and what the player asks of it, over the operator endpoint
//! that only this computer reaches with the server's own token. The server decides everything;
//! this side words the questions and shows the answers. One request at a time, off the frame.
use super::{battle::BattleController, text_language::caption};
use bfe_battle_ui::pause::manage::{ManageMap, ManagePage, ManagePerson, ManageRequest, ManageState};
use bfe_desktop::host::{HostController, HostStatus, HostedPlayer, CANNOT_MANAGE};
use bfe_family::GameFamily;
use bfe_online::{scenario::Scenario, text::display_text};
use bfe_shell::{data::ShellData, screens::{host, picker}};
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const ON_PAGE: Duration = Duration::from_secs(1);
const IN_BATTLE: Duration = Duration::from_secs(10);
/// Told to the player who is kicked.
const KICK_REASON: &str = "The host removed you from this server.";

/// What the pages show besides [`ManageState`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ManageView {
    /// Label and value, in reading order.
    pub(super) facts: Vec<(String, String)>,
    pub(super) note: String,
    pub(super) failed: bool,
    /// The question's buttons.
    pub(super) accept: String,
    pub(super) cancel: String,
}

#[derive(Default)]
pub(super) struct HostManage {
    asked: Option<Instant>,
    busy: Arc<AtomicBool>,
    /// A request of this page is running on its own thread: while the server
    /// answers it (reading a chosen map can take seconds), a status check
    /// that fails says nothing about whether the server is there.
    requesting: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<HostStatus>>>,
    job: Option<(ManageRequest, mpsc::Receiver<Result<(), String>>)>,
    /// The playable maps, read once a visit.
    maps: Vec<picker::PickMap>,
    /// The server was told to shut down by this player.
    stopping: bool,
}

/// `entry`'s map, era and mode in the menus' words.
fn words(entry: &str, maps: &[picker::PickMap]) -> (String, String, String) {
    let (family, rest) = entry.split_once('/').unwrap_or(("swbf1", entry));
    let family = GameFamily::parse(family).unwrap_or(GameFamily::Swbf1);
    let mut parts = rest.split(':');
    let (map, side, mode) = (parts.next().unwrap_or(rest), parts.next().unwrap_or_default(), parts.next().unwrap_or(bfe_family::DEFAULT_MODE));
    let era = match side {
        "rep" | "cis" => "cw",
        "all" | "imp" => "gcw",
        era => era,
    };
    let known = maps.iter().find(|m| m.family == family && m.id == map);
    let title = known.map(|m| m.name.clone()).or_else(|| match family {
        GameFamily::Swbf1 => bfe_family::swbf1::map_title(map),
        GameFamily::Swbf2 => bfe_family::swbf2::map_title(map),
    }.map(str::to_uppercase)).unwrap_or_else(|| map.to_uppercase());
    let label = known.and_then(|m| m.modes.iter().find(|m| m.code == mode)).map(|m| m.label.clone())
        .or_else(|| bfe_family::swbf2::mode_name(mode).map(str::to_uppercase)).unwrap_or_else(|| mode.to_uppercase());
    let title = if known.is_some_and(|map| map.mod_name.is_some()) { title } else { caption(&title).to_string() };
    (title, caption(&host::era_name(era)).to_string(), caption(&label).to_string())
}

fn variant(map: String, scenario: Option<&Scenario>) -> String {
    let Some(scenario) = scenario.map(Scenario::for_display) else { return map };
    let rule = super::text_language::scenario_rule(scenario.heroes, scenario.ctf_score);
    let rules = super::text_language::gameplay_rules(scenario.gameplay_rules);
    [scenario.display_name, rule, rules, scenario.label, map].into_iter()
        .filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn battle_words(entry: &str, maps: &[picker::PickMap], scenario: Option<&Scenario>) -> String {
    let (map, era, mode) = words(entry, maps);
    format!("{}, {era}, {mode}", variant(map, scenario))
}

/// The server's playable list, as the Host page offers it.
fn playable(maps: &[picker::PickMap]) -> Vec<ManageMap> {
    let both = [GameFamily::Swbf1, GameFamily::Swbf2].iter().all(|family| maps.iter().any(|map| map.family == *family));
    maps.iter().filter_map(|map| {
        let battles: Vec<(String, String)> = host::playable_battles(std::slice::from_ref(map)).iter().map(|battle| {
            let entry = host::rotation_entry(battle);
            let (_, era, mode) = words(&entry, maps);
            (format!("{mode}, {era}"), entry)
        }).collect();
        let game = match map.family { _ if !both => "", GameFamily::Swbf1 => "2004", GameFamily::Swbf2 => "2005" };
        (!battles.is_empty()).then(|| ManageMap { name: if map.mod_name.is_some() { map.name.clone() } else { caption(&map.name).to_string() }, game: game.into(), battles })
    }).collect()
}

/// A 2005 battle calls its teams by their side codes.
fn team_name(team: &str) -> String {
    match super::battle::faction(&team.to_ascii_lowercase()).0 {
        "" => caption(&team.to_uppercase()).to_string(),
        name => caption(name).to_string(),
    }
}

fn person(player: &HostedPlayer, own: &str) -> Option<ManagePerson> {
    let connection = player.connection()?;
    Some(ManagePerson {
        id: player.id.clone(),
        connection,
        name: display_text(&player.name, 32),
        tag: format!("#{connection} {}", player.key_prefix().chars().take(8).collect::<String>()),
        team: team_name(player.team()),
        score: player.score().map_or(String::new(), |(_, _, points)| points.to_string()),
        ping: player.rtt.map_or(String::new(), |ms| say!("{n} MS", n = format_args!("{:.0}", ms))),
        own: player.id == own,
    })
}

/// The question for `request`, naming what it does and to whom, and its two buttons.
fn question(request: &ManageRequest, status: &HostStatus, maps: &[picker::PickMap], own: &str) -> Option<(String, &'static str)> {
    let battle = status.battle.as_ref();
    let named = |text: &str, entry: &str, scenario: Option<&Scenario>| {
        caption(text).replace("{battle}", &battle_words(entry, maps, scenario))
    };
    let one_off = |text: &str, entry: &str| {
        let mut message = named(text, entry, None);
        if let Some(now) = battle {
            if let Some(resume) = &now.resume {
                let destination = battle_words(resume, maps, now.resume_scenario.as_ref());
                message.push_str(&format!(" {}: {destination}", caption("PLAYLIST")));
            }
        }
        message
    };
    Some(match request {
        ManageRequest::Change { step, entry, .. } => match (*step, entry) {
            ("skip", _) => (named("END THIS BATTLE AND PLAY {battle} NOW?", &battle?.next, battle?.next_scenario.as_ref()), "PLAY NOW"),
            ("restart", _) => (named("RESTART {battle} FROM THE BEGINNING?", &battle?.entry, battle?.scenario.as_ref()), "RESTART"),
            ("previous", _) => (named("END THIS BATTLE AND GO BACK TO {battle}?", battle?.previous.as_deref()?, battle?.previous_scenario.as_ref()), "PLAY NOW"),
            ("play", Some(entry)) => (one_off("END THIS BATTLE AND PLAY {battle} NOW? THE PLAYLIST GOES ON AFTER IT.", entry), "PLAY NOW"),
            ("queue", Some(entry)) => (one_off("PLAY {battle} AFTER THIS BATTLE? THE PLAYLIST GOES ON AFTER IT.", entry), "PLAY NEXT"),
            _ => return None,
        },
        ManageRequest::Kick { connection, .. } => {
            let player = status.players.iter().find(|player| player.connection() == Some(*connection))?;
            let person = person(player, own)?;
            (caption("KICK {name} ({tag}) FROM THE SERVER?").replace("{tag}", &person.tag).replace("{name}", &person.name), "KICK")
        }
        ManageRequest::ShutDown => {
            let others = status.players.iter().filter(|player| player.id != own).count();
            let text = match others {
                0 => "SHUT DOWN {server}? NO OTHER PLAYER IS CONNECTED.",
                1 => "SHUT DOWN {server}? 1 OTHER PLAYER WILL BE DISCONNECTED.",
                _ => "SHUT DOWN {server}? {count} OTHER PLAYERS WILL BE DISCONNECTED.",
            };
            let server = display_text(status.name.as_deref().unwrap_or_default(), 80);
            (caption(text).replace("{count}", &others.to_string()).replace("{server}", &server), "SHUT DOWN")
        }
    })
}

/// The server's refusal in the menu's language, where it has the words.
fn refusal(error: &str) -> String {
    match error.strip_prefix("This server cannot play that battle: ") {
        Some(why) => format!("{} {why}", caption("This server cannot play that battle:")),
        None => caption(error).to_string(),
    }
}

/// What a finished status check leaves behind: its answer, except that a
/// failure (no server answering) while a request of this page is running is
/// ignored and the last status stays. The request's own answer then says how
/// it went, and the first check after it tells of a server really gone.
fn keep_status(previous: Option<HostStatus>, checked: HostStatus, requesting: bool) -> Option<HostStatus> {
    if requesting && !checked.active {
        previous
    } else {
        Some(checked)
    }
}

fn send(controller: &HostController, request: &ManageRequest, seen: &str) -> Result<(), String> {
    match request {
        ManageRequest::Change { step, entry, seen } => controller.change_battle(step, entry.as_deref(), seen).map(drop),
        ManageRequest::Kick { id, connection } => controller.kick_connection(id, *connection, KICK_REASON, seen).map(drop),
        ManageRequest::ShutDown => controller.shut_down(seen),
    }
}

/// Brings the pages up to date with the server.
fn show(battle: &mut BattleController, status: &HostStatus, maps: &[picker::PickMap], own: &str) {
    let ManageState { seen, previous, pending, people, .. } = &mut battle.pause_menu.manage;
    let mut facts = vec![("SERVER", display_text(status.name.as_deref().unwrap_or_default(), 80))];
    if let Some(now) = &status.battle {
        *seen = now.seen.clone();
        *previous = now.previous.is_some();
        *pending = now.pending;
        let (map, era, mode) = words(&now.entry, maps);
        facts.extend([("MAP", variant(map, now.scenario.as_ref())), ("ERA", era), ("MODE", mode)]);
    } else {
        seen.clear();
    }
    facts.push(("PLAYERS", format!("{} / {}", status.players.len(), status.max_players.unwrap_or_default())));
    if let Some(now) = &status.battle {
        facts.push(("NEXT MAP", battle_words(&now.next, maps, now.next_scenario.as_ref())));
    }
    *people = status.players.iter().filter_map(|player| person(player, own)).collect();
    battle.manage.facts = facts.into_iter().map(|(label, value)| (caption(label).to_string(), value)).collect();
    battle.pause_menu.settle_manage();
}

impl HostManage {
    /// Once a frame of a battle.
    pub(super) fn step(&mut self, battle: &mut BattleController, data: Option<&ShellData>, controller: &Arc<Mutex<HostController>>) {
        let Some((server, loaded, identity)) = battle.online_identities() else {
            battle.pause_menu.show_manage = false;
            return;
        };
        let page = battle.pause_menu.manage_page().cloned();
        self.poll(controller, if page.is_some() { ON_PAGE } else { IN_BATTLE });
        let (available, status) = {
            let Ok(latest) = self.latest.try_lock() else { return };
            let current = latest.as_ref().filter(|status| {
                status.active && status.id.as_deref() == Some(server) && !loaded.is_empty()
                    && status.battle.as_ref().is_some_and(|battle| battle.seen == loaded)
            });
            (current.is_some(), current.filter(|_| page.is_some()).cloned())
        };
        let own = page.as_ref().map(|_| bfe_transport::crypto::hex_lower(identity));
        // The row neither comes nor goes under the player's hand.
        if !battle.pause_menu.is_open {
            battle.pause_menu.show_manage = available;
        }
        self.finish(battle);
        let Some(own) = own else {
            self.maps.clear();
            if self.job.is_none() {
                (battle.manage.note, battle.manage.failed) = (String::new(), false);
            }
            return;
        };
        let Some(status) = &status else {
            // Our own request is with the server: it may be reading the map we
            // asked for, so keep what the page shows until it answers.
            if self.job.is_some() {
                return;
            }
            // Do not leave a live question over a stale player list after the server exits.
            let menu = &mut battle.pause_menu;
            menu.manage.seen.clear();
            menu.manage.people.clear();
            menu.manage.asking = None;
            menu.manage.requests.clear();
            menu.settle_manage();
            battle.manage.facts.clear();
            if !menu.manage.busy {
                battle.manage.note = caption(CANNOT_MANAGE).to_string();
                battle.manage.failed = true;
            }
            return;
        };
        if battle.pause_menu.manage.seen.is_empty() && battle.manage.failed {
            battle.manage = ManageView::default();
        }
        let Some(data) = data else { return };
        if self.maps.is_empty() {
            self.maps = [GameFamily::Swbf1, GameFamily::Swbf2].into_iter().filter(|family| host::hostable(*family))
                .flat_map(|family| picker::host_maps_of(data, family)).collect();
            battle.pause_menu.manage.maps = playable(&self.maps);
        }
        show(battle, status, &self.maps, &own);
        if let Some(request) = battle.pause_menu.manage.asking.take() {
            if let Some((message, accept)) = question(&request, status, &self.maps, &own) {
                battle.manage.accept = caption(accept).to_string();
                battle.manage.cancel = caption("CANCEL").to_string();
                battle.pause_menu.confirm_manage(request, message);
            }
        }
        // Who is connected may change while the question stands.
        if let Some(asked) = battle.pause_menu.manage.asked.clone() {
            if let Some((message, _)) = question(&asked, status, &self.maps, &own) {
                battle.pause_menu.reword_manage(message);
            }
        }
        for request in std::mem::take(&mut battle.pause_menu.manage.requests) {
            self.start(battle, controller, request);
        }
    }

    /// Whether the battle ended because this player shut his server down; said once.
    pub(super) fn take_shut_down(&mut self) -> bool {
        // The connection can close before the worker sees the operator port close.
        // Its eventual reply belongs to this battle, never to the next join.
        std::mem::take(self).stopping
    }

    fn poll(&mut self, controller: &Arc<Mutex<HostController>>, every: Duration) {
        // No status check competes with this page's own running request: the
        // server reads the chosen map before it answers either of them.
        if self.job.is_some() || self.asked.is_some_and(|at| at.elapsed() < every) || self.busy.load(Ordering::Acquire) {
            return;
        }
        self.asked = Some(Instant::now());
        // Most players host nothing: no token, no thread.
        let Some(controller) = controller.try_lock().ok().filter(|host| host.token_path().is_file()).map(|host| host.clone()) else { return };
        self.busy.store(true, Ordering::Release);
        let (busy, latest, requesting) = (self.busy.clone(), self.latest.clone(), self.requesting.clone());
        let spawned = std::thread::Builder::new().name("bfe-host-manage".into()).spawn(move || {
            let status = controller.status();
            if let Ok(mut slot) = latest.lock() {
                *slot = keep_status(slot.take(), status, requesting.load(Ordering::Acquire));
            }
            busy.store(false, Ordering::Release);
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }

    fn start(&mut self, battle: &mut BattleController, controller: &Arc<Mutex<HostController>>, request: ManageRequest) {
        if self.job.is_some() {
            return;
        }
        // A copy: the wait for the server must not hold what closing the window needs.
        let Some(controller) = controller.lock().ok().map(|host| host.clone()) else { return };
        let (tx, rx) = mpsc::channel();
        let sent = request.clone();
        let seen = battle.pause_menu.manage.seen.clone();
        self.requesting.store(true, Ordering::Release);
        let spawned = std::thread::Builder::new().name("bfe-host-request".into()).spawn(move || {
            let _ = tx.send(send(&controller, &sent, &seen));
        });
        if spawned.is_err() {
            self.requesting.store(false, Ordering::Release);
            return;
        }
        let stopping = request == ManageRequest::ShutDown;
        self.stopping |= stopping;
        battle.manage.note = caption(if stopping { "SHUTTING DOWN..." } else { "ASKING THE SERVER..." }).to_string();
        battle.manage.failed = false;
        battle.pause_menu.manage.busy = true;
        self.job = Some((request, rx));
    }

    fn finish(&mut self, battle: &mut BattleController) {
        let Some((request, answer)) = &self.job else {
            battle.pause_menu.manage.busy = false;
            return;
        };
        let result = match answer.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(CANNOT_MANAGE.to_string()),
            Ok(result) => result,
        };
        let done = match request {
            ManageRequest::Change { step: "queue", .. } => "IT PLAYS AFTER THIS BATTLE.",
            ManageRequest::Change { .. } => "THE NEXT BATTLE IS ON ITS WAY.",
            ManageRequest::Kick { .. } => "THE PLAYER WAS REMOVED.",
            ManageRequest::ShutDown => {
                if result.is_ok() {
                    battle.leave_requested = true;
                } else {
                    self.stopping = false;
                }
                ""
            }
        };
        battle.manage.failed = result.is_err();
        battle.manage.note = result.map_or_else(|error| refusal(&error), |()| caption(done).to_string());
        battle.pause_menu.manage.busy = false;
        self.requesting.store(false, Ordering::Release);
        self.job = None;
        // The server as it is now, before anything else is chosen.
        self.asked = None;
    }
}

/// Why a row of the first page cannot be pressed, for the line under it.
pub(super) fn hint(battle: &BattleController) -> &'static str {
    let menu = &battle.pause_menu;
    let Some(ManagePage::Overview { row }) = menu.manage_page() else { return "" };
    let Some(row) = bfe_battle_ui::pause::manage::MANAGE_ROWS.get(*row) else { return "" };
    if menu.manage.busy || menu.manage.enabled(*row) {
        ""
    } else if menu.manage.pending {
        "The next battle is already on its way."
    } else if menu.manage.seen.is_empty() {
        "WAITING FOR THE SERVER..."
    } else {
        "NO BATTLE WAS PLAYED BEFORE THIS ONE."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> HostStatus {
        let players = serde_json::from_value(serde_json::json!([
            {"id": "a", "name": "Same", "connectionNumber": 3, "keyPrefix": "aaaabbbbcccc", "teamName": "Republic", "kills": 1, "deaths": 0, "points": 9, "rtt": 20.4},
            {"id": "b", "name": "Same", "connectionNumber": 5, "keyPrefix": "ddddeeeeffff"}
        ])).unwrap();
        HostStatus {
            name: Some("My {count} Server".into()), players,
            battle: Some(bfe_desktop::host::HostBattle { seen: "m".into(), entry: "swbf1/nab2:rep:conquest".into(), next: "swbf2/hot1:gcw:con".into(), ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn every_question_names_what_it_does_and_to_whom() {
        let status = status();
        let ask = |request| question(&request, &status, &[], "a").map(|(text, _)| text);
        let change = |step, entry: Option<&str>| ManageRequest::Change { step, entry: entry.map(str::to_string), seen: "m".into() };
        assert_eq!(ask(change("skip", None)).unwrap(), "END THIS BATTLE AND PLAY HOTH, GALACTIC CIVIL WAR, CONQUEST NOW?");
        assert!(ask(change("restart", None)).unwrap().contains("NABOO: THEED, CLONE WARS, CONQUEST"));
        assert_eq!(ask(change("previous", None)), None, "nothing was played before");
        assert!(ask(change("queue", Some("swbf1/end1:imp:conquest"))).unwrap().contains("ENDOR: BUNKER, GALACTIC CIVIL WAR"));
        assert_eq!(ask(ManageRequest::ShutDown).unwrap(), "SHUT DOWN My {count} Server? 1 OTHER PLAYER WILL BE DISCONNECTED.");
        // Two of the same name: the one chosen is told by his connection and key.
        assert_eq!(ask(ManageRequest::Kick { id: "b".into(), connection: 5 }).unwrap(), "KICK Same (#5 ddddeeee) FROM THE SERVER?");
        assert_eq!(ask(ManageRequest::Kick { id: "b".into(), connection: 4 }), None, "he has left");
        let own = person(&status.players[0], "a").unwrap();
        assert_eq!((own.own, own.team.as_str(), own.score.as_str(), own.ping.as_str()), (true, "REPUBLIC", "9", "20 MS"));
        assert_eq!((team_name("IMP"), team_name("Republic"), team_name("")), ("GALACTIC EMPIRE".into(), "REPUBLIC".into(), String::new()));
    }

    #[test]
    fn duplicate_missions_name_the_selected_variant_and_its_rules() {
        let mut status = status();
        let now = status.battle.as_mut().unwrap();
        now.entry = now.next.clone();
        now.previous = Some(now.entry.clone());
        now.resume = Some(now.entry.clone());
        let scenario = |id, name: &str, heroes| Some(Scenario {
            id, display_name: name.into(), heroes: Some(heroes), ..Default::default()
        });
        now.scenario = scenario(1, "Morning", true);
        now.next_scenario = scenario(2, "Evening", false);
        now.previous_scenario = scenario(3, "Night", true);
        now.resume_scenario = now.next_scenario.clone();
        let ask = |step, entry| {
            let request = ManageRequest::Change { step, entry, seen: "m".into() };
            question(&request, &status, &[], "a").unwrap().0
        };
        assert!(ask("restart", None).contains("Morning · Heroes on"));
        assert!(ask("skip", None).contains("Evening · Heroes off"));
        assert!(ask("previous", None).contains("Night · Heroes on"));
        let once = ask("play", Some("swbf2/hot1:gcw:con".into()));
        assert!(once.starts_with("END THIS BATTLE AND PLAY HOTH,"));
        assert!(once.contains("PLAYLIST: Evening · Heroes off"));
        assert_eq!(variant("Yard".into(), Some(&Scenario { id: 4, ctf_score: Some(5), ..Default::default() })), "First to 5 · Yard");
    }

    // Play Next makes the server read the map: a status check failing then is
    // ignored while the request runs, a fresh answer still lands, and a server
    // really gone is recorded (and so shows its error) once nothing runs.
    #[test]
    fn a_failed_status_check_is_ignored_only_while_a_request_runs() {
        let live = |id: &str| HostStatus { active: true, id: Some(id.into()), ..Default::default() };
        let gone = HostStatus::default();
        let kept = keep_status(Some(live("s")), gone.clone(), true).expect("the last status stays");
        assert_eq!((kept.active, kept.id.as_deref()), (true, Some("s")));
        assert!(keep_status(None, gone.clone(), true).is_none(), "nothing shown yet, nothing invented");
        let fresh = keep_status(Some(live("s")), live("t"), true).expect("an answer lands");
        assert_eq!(fresh.id.as_deref(), Some("t"), "a server that answers replaces the last status even then");
        let recorded = keep_status(Some(live("s")), gone, false).expect("the failure is recorded");
        assert!(!recorded.active, "with nothing running a silent server is really gone");
    }

    #[test]
    fn leaving_drops_the_old_servers_reply_before_another_join() {
        let (sender, reply) = mpsc::channel();
        let mut host = HostManage {
            stopping: true,
            job: Some((ManageRequest::ShutDown, reply)),
            latest: Arc::new(Mutex::new(Some(status()))),
            ..Default::default()
        };
        assert!(host.take_shut_down());
        assert!(sender.send(Ok(())).is_err());
        assert!(host.latest.lock().unwrap().is_none());
        assert!(!host.take_shut_down());
    }

    #[test]
    fn the_list_and_questions_keep_names_on_one_line() {
        let mut status = status();
        status.players[1].name = "One\nTwo\u{202e}Three".into();
        status.name = Some("My\r\nServer".into());
        assert_eq!(person(&status.players[1], "a").unwrap().name, "One Two Three");
        let kick = ManageRequest::Kick { id: "b".into(), connection: 5 };
        assert_eq!(question(&kick, &status, &[], "a").unwrap().0, "KICK One Two Three (#5 ddddeeee) FROM THE SERVER?");
        assert!(question(&ManageRequest::ShutDown, &status, &[], "a").unwrap().0.starts_with("SHUT DOWN My Server?"));
    }

    #[test]
    fn every_caption_is_in_both_catalogues() {
        for raw in [include_str!("catalogue-de.json"), include_str!("catalogue-fr.json")] {
            let table: std::collections::HashMap<String, String> = serde_json::from_str(raw).unwrap();
            for text in [
                "MANAGE SERVER", "LEAVE SERVER", bfe_battle_ui::pause::menu::LEAVE_HOSTED, "SKIP TO NEXT MAP", "RESTART BATTLE", "PREVIOUS MAP",
                "CHANGE MAP", "PLAYERS", "SHUT DOWN SERVER", "SERVER", "MAP", "ERA", "MODE", "NEXT MAP", "PLAY NOW", "PLAY NEXT", "KICK",
                "RESTART", "SHUT DOWN", "CANCEL", "PLAYER", "TEAM", "SCORE", "PING", "YOU", "CONNECTION", "MODE AND ERA",
                "END THIS BATTLE AND PLAY {battle} NOW?", "RESTART {battle} FROM THE BEGINNING?", "END THIS BATTLE AND GO BACK TO {battle}?",
                "END THIS BATTLE AND PLAY {battle} NOW? THE PLAYLIST GOES ON AFTER IT.",
                "PLAY {battle} AFTER THIS BATTLE? THE PLAYLIST GOES ON AFTER IT.", "KICK {name} ({tag}) FROM THE SERVER?",
                "SHUT DOWN {server}? NO OTHER PLAYER IS CONNECTED.", "SHUT DOWN {server}? 1 OTHER PLAYER WILL BE DISCONNECTED.",
                "SHUT DOWN {server}? {count} OTHER PLAYERS WILL BE DISCONNECTED.", "SHUTTING DOWN...", "ASKING THE SERVER...",
                "WAITING FOR THE SERVER...", "IT PLAYS AFTER THIS BATTLE.", "THE NEXT BATTLE IS ON ITS WAY.", "THE PLAYER WAS REMOVED.",
                "NO BATTLE WAS PLAYED BEFORE THIS ONE.", "YOUR SERVER IS SHUT DOWN. YOU CAN HOST AGAIN AT ANY TIME.",
                "The next battle is already on its way.", "That battle is over. Look at the server again before changing it.",
                "That player has already left.", "This server cannot play that battle:", CANNOT_MANAGE,
                "The previous server is still stopping. Try again in a moment.",
            ] {
                assert!(table.get(text).is_some_and(|words| !words.is_empty()), "{text}");
                for part in ["{battle}", "{name}", "{tag}", "{server}", "{count}"] {
                    assert_eq!(text.contains(part), table[text].contains(part), "{text}");
                }
            }
        }
    }

    #[test]
    fn managed_mod_maps_keep_their_own_titles() {
        crate::app::text_language::in_german(|| {
            let map = picker::PickMap {
                family: GameFamily::Swbf1, id: "qq1".into(), name: "SPACE".into(), label_color: None,
                title: String::new(), line: String::new(), eras: Vec::new(), modes: Vec::new(),
                mod_name: Some("Example".into()), picture: None,
            };
            assert_eq!(words("qq1:rep", &[map]).0, "SPACE");
        });
    }
}
