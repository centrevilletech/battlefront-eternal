//! A client sitting a battle out, of either game: its map-free connection,
//! what the screen tells the player, and the move to the next battle the server runs,
//! which needs no action of the player's. The app draws it; this module
//! decides it, so a test can drive the same steps.
use super::{lobby::Reason, lobby_client::LobbyClient, rotation::Probe};
use bfe_content_native::fingerprint::compare::{Act, Difference};
use bfe_family::GameFamily;

/// How long after the next battle was due the client waits for it.
const NEXT_BATTLE_PATIENCE_MS: f64 = 60_000.;

/// Why this client sits the battle out, as it decided before joining.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Spectator,
    /// This build does not play the battle's game.
    Unavailable,
    /// The player has not prepared the battle's map.
    NoMap,
    /// The player's prepared 2005 game data for the battle is not the
    /// server's: the server's signed answer gave the join the sit-out role.
    OtherData,
}

/// A mod of the server's that the battle needs, and how the player holds it
/// (`info::needed_mods`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeededMod {
    /// The server's id for it, as the featured list names it.
    pub id: String,
    pub name: String,
    pub held: Held,
    /// What the game waits on before it can load the mod, when the featured list holds it for
    /// a later client (`mods_manager::entry_coming`); the app fills it in.
    pub coming: Option<String>,
}

/// How the player holds a mod the battle needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Not installed.
    No,
    /// Installed, in another version than the server's.
    OtherVersion,
    /// The server's version is installed but not prepared yet.
    NotPrepared,
    /// The server's version, prepared: the join composes it, switched on or not.
    Ready,
}

/// What the sit-out screen's panel says: why this battle is sat out, what the player can do
/// about it, and the keys that do it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Panel {
    pub title: String,
    pub text: String,
    pub keys: String,
}

/// Where a sitting-out client goes next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// The server runs the battle it announced: join it.
    Announced(String),
    /// The match ended while this client joined: join what the server runs now.
    Current,
}

pub struct SitOut {
    pub recording:Option<super::recording::Scores>,
    pub client: LobbyClient,
    /// The `HOST:PORT` (or `listed:<id>`) that answered; later probes ask it.
    pub target: String,
    /// The battle query this connection joined.
    pub query: String,
    pub why: Why,
    /// The server's mods the battle needs, each as the player holds it (docs/mods-internals.md
    /// "Online"): the screen names those the player lacks.
    pub needs: Vec<NeededMod>,
    /// How the player's copy differs from the server's, when both told (2005 battles).
    pub difference: Option<Difference>,
    probe: Option<Probe>,
    // When the join turned out to be for a match the server no longer runs.
    changed_at: Option<f64>,
}

impl SitOut {
    pub fn new(client: LobbyClient, target: String, query: String, why: Why) -> Self {
        Self { recording:None,client, target, query, why, needs: Vec::new(), difference: None, probe: None, changed_at: None }
    }

    /// Whether the battle needs a mod of the server's the player does not hold ready: the
    /// screen offers the server's mods (`Enter`).
    pub fn lacks_mods(&self) -> bool {
        lacking(&self.needs).next().is_some()
    }

    /// The panel the sit-out screen shows (either game, any loading screen behind it); none
    /// while spectating, which shows the scores.
    pub fn panel(&self) -> Option<Panel> {
        (self.why != Why::Spectator).then(|| {
            panel_for(
                self.client.game(),
                self.why,
                self.client.lobby.notice.as_ref().map(|n| n.reason),
                self.client.lobby.next.is_some(),
                &self.needs,
                self.difference.as_ref(),
            )
        })
    }

    /// Pumps the connection and follows the server. `Ok(Some(next))` once the
    /// next battle can be joined; an error ends the session with its reason.
    pub fn step(&mut self) -> Result<Option<Next>, String> {
        if let Some(probe) = &self.probe {
            // Another version on the server is final.
            if let Some(text) = probe.mismatch() {
                return Err(text);
            }
            if probe.ready() {
                return Ok(Some(match &self.client.lobby.next {
                    Some(next) => Next::Announced(next.query.clone()),
                    None => Next::Current,
                }));
            }
            // The server still runs the battle that refused this join.
            if probe.answer() == Some(false) {
                return Err(self.client.refusal().unwrap_or(super::match2005::CHANGED).to_string());
            }
        }
        let announced = self.client.lobby.next.is_some();
        // After announcing its next battle the server may close this
        // connection while it loads: the announcement stands.
        if let Err(error) = self.client.receive() {
            if !announced {
                return Err(error);
            }
        }
        if let (Some(record),Some(board))=(&mut self.recording,&self.client.lobby.board) {
            if let Err(error)=record.board(board){eprintln!("Score recording stopped: {error}");self.recording=None;}
        }
        let now = self.client.endpoint.now();
        // Once a changed server is being asked for its current battle, that answer is waited for.
        if self.changed_at.is_none() {
            if let Some(next) = &mut self.client.lobby.next {
                // Asked anew when the server announces another battle in this one's place.
                if next.ask(now) {
                    self.probe = Some(Probe::start(self.target.clone(), next.query.clone()));
                }
            } else if self.client.changed() {
                self.probe = Some(Probe::changed(self.target.clone(), self.query.clone()));
                self.changed_at = Some(now);
            }
        }
        if let (Some(probe), Some(since)) = (&self.probe, self.changed_at) {
            let refusal = self.client.refusal().unwrap_or("battle connection timed out: the server did not answer");
            if let Some(error) = probe.gave_up(now - since, refusal) { return Err(error); }
        }
        if let Some(next) = &self.client.lobby.next {
            if now > next.ready_at + NEXT_BATTLE_PATIENCE_MS {
                return Err("battle connection timed out: the server did not start the next battle".into());
            }
        }
        Ok(None)
    }

    /// What the screen says while the battle is sat out: short enough to fit on
    /// the loading screen's slanted line in every look.
    pub fn message(&self) -> String {
        if self.why == Why::Spectator {
            if let Some(board) = &self.client.lobby.board {
                if let [first, second, ..] = board.teams.as_slice() {
                    return format!("{} {}   {} {}   {}", say(&first.label), first.score, say(&second.label), second.score, say("[F6] Play"));
                }
            }
            return say("Spectating scores   [F6] Play");
        }
        let line = format_message(
            self.client.game(),
            self.why,
            self.client.lobby.notice.as_ref().map(|n| n.reason),
            self.client.lobby.next.is_some(),
        );
        match (lacking(&self.needs).next(), self.why) {
            (Some(needed), Why::NoMap | Why::OtherData) => mod_message(&needed.name, self.client.lobby.next.is_some()),
            _ if self.is_content_mismatch() && !self.offers_content() => say(elsewhere(self.difference.as_ref())),
            _ => line,
        }
    }

    /// Whether the screen offers YOUR GAME CONTENT (Enter, C, a click or the controller's confirm):
    /// on a mismatch, unless only the host or the mods can be at fault.
    pub fn offers_content(&self) -> bool {
        self.is_content_mismatch() && acts_here(self.difference.as_ref())
    }

    /// True when this sit-out is due to a stock game content fingerprint mismatch
    /// rather than a missing map, a missing mod, or intentional spectating.
    pub fn is_content_mismatch(&self) -> bool {
        !self.lacks_mods()
            && (matches!(self.why, Why::OtherData)
                || matches!(
                    self.client.lobby.notice.as_ref().map(|n| n.reason),
                    Some(Reason::ContentMismatch)
                ))
    }

    /// Plain-language explanation shown when jumping from a content-mismatch
    /// sit-out into YOUR GAME CONTENT (or leaving back to the server browser).
    pub fn mismatch_notice(&self) -> String {
        let game = match self.client.game() {
            GameFamily::Swbf1 => "Battlefront (2004)",
            GameFamily::Swbf2 => "Battlefront II (2005)",
        };
        if let Some(difference) = &self.difference {
            return difference_notice(difference);
        }
        bfe_render::say!("Your copy of {game} was prepared differently from this server's. Check or repair your content below, prepare again from your game copy, or import a matching content pack.", game = game)
    }
}

/// The sit-out line of a battle on a mod's map the player lacks: the mod's name, cut to fit
/// the loading screen's line.
fn mod_message(name: &str, announced: bool) -> String {
    const ROOM: usize = 20;
    // A full game title alone can fill the line. Keep the part that identifies
    // the mod visible here. The panel still shows the full name from the server.
    let short = ["STAR WARS Battlefront 2 ", "STAR WARS Battlefront II "].iter().find_map(|prefix| {
        let (title, suffix) = name.split_at_checked(prefix.len())?;
        let suffix = suffix.trim();
        (title.eq_ignore_ascii_case(prefix) && !suffix.is_empty()).then(|| format!("SWBF2 {suffix}"))
    });
    let name = short.as_deref().unwrap_or(name);
    let shown: String = if name.chars().count() > ROOM {
        format!("{}...", name.chars().take(ROOM - 3).collect::<String>().trim_end())
    } else {
        name.to_string()
    };
    let next = if announced { "Next soon." } else { "Joining next." };
    bfe_render::say!("SITTING OUT: needs mod {shown}. {next}", shown = shown, next = say(next))
}

/// The needed mods the player does not hold ready.
fn lacking(needs: &[NeededMod]) -> impl Iterator<Item = &NeededMod> {
    needs.iter().filter(|needed| needed.held != Held::Ready)
}

/// `text` in the menu's language.
fn say(text: &str) -> String {
    crate::captions::caption(text).to_owned()
}

fn acts_here(difference: Option<&Difference>) -> bool {
    !difference.is_some_and(|difference| matches!(difference.act, Act::Host | Act::Mods))
}

/// The sit-out line when nothing on this player's side is offered.
fn elsewhere(difference: Option<&Difference>) -> &'static str {
    match difference.map(|difference| difference.act) {
        Some(Act::Mods) => "SITTING OUT: mods or mod options differ from the host's.",
        _ => "SITTING OUT: the host's Battlefront II data is outdated.",
    }
}

const UPDATE_THEIRS: &str = "Ask the host to update theirs: GAME CONTENT in the main menu, or a dedicated server's preparation tool.";
const STILL: &str = "If the two still differ, compare your game files and mods.";

/// The panel's title, and what each side can do: this player's step on the content page, then the
/// rest. That page lists only what this copy can do, so no step here names one of its buttons.
fn advice(act: Act) -> (&'static str, Option<&'static str>, &'static [&'static str]) {
    match act {
        Act::Player => ("Your Battlefront II data is out of date", Some("Press Enter to see how to update it, then join again."), &[STILL]),
        Act::Host => ("The host's Battlefront II data is out of date", None, &[UPDATE_THEIRS, STILL]),
        Act::Both => ("Your Battlefront II data and the host's are out of date", Some("Press Enter to see how to update yours."), &[UPDATE_THEIRS, STILL]),
        Act::Mods => ("Your mods or their options differ from the host's", None, &["Compare with the host which mods are on, and their options."]),
        Act::Unclear => (
            "Your Battlefront II data differs from the host's",
            Some("Press Enter to check yours."),
            &["Ask the host to check theirs, and compare your game files and mods. Nothing tells whose copy changed."],
        ),
    }
}

fn differing(difference: &Difference) -> String {
    let parts: Vec<String> = difference.parts.iter().map(|part| say(part)).collect();
    say("What differs: {parts}.").replace("{parts}", &parts.join(", "))
}

/// The same advice once the screen is left, where no key opens the content page.
fn difference_notice(difference: &Difference) -> String {
    let (title, _, rest) = advice(difference.act);
    let rest: Vec<String> = rest.iter().map(|text| say(text)).collect();
    format!("{}. {} {}", say(title), differing(difference), rest.join(" "))
}

fn difference_panel(difference: &Difference) -> Panel {
    let (title, here, rest) = advice(difference.act);
    let steps: Vec<String> = here.iter().chain(rest).map(|text| say(text)).collect();
    let wait = say("Or wait here: you join the server's next battle you can play.");
    let leave = say(LEAVE);
    let keys = if acts_here(Some(difference)) { format!("{}      {leave}", say("ENTER  My content")) } else { leave };
    Panel { title: say(title), text: format!("{}\n{}\n{wait}", differing(difference), steps.join(" ")), keys }
}

const LEAVE: &str = "ESC  Back to servers";

/// The sit-out panel: the mods the battle needs and how the player holds each, with the
/// server's mods a key away; else the game data that differs, with the content check a key
/// away; else why the battle cannot be played here. Each says when the player joins again.
fn panel_for(game: GameFamily, why: Why, reason: Option<Reason>, announced: bool, needs: &[NeededMod], difference: Option<&Difference>) -> Panel {
    let data = match game { GameFamily::Swbf1 => game.title(), GameFamily::Swbf2 => "Battlefront II" };
    let lacking: Vec<&NeededMod> = lacking(needs).collect();
    if matches!(why, Why::NoMap | Why::OtherData) && !lacking.is_empty() {
        let title = match lacking.as_slice() {
            [one] => bfe_render::say!("This battle needs the mod {name}", name = one.name),
            _ => bfe_render::counted!("This battle needs {n} mods you do not have ready", "This battle needs {n} mod you do not have ready", lacking.len()),
        };
        let rows: Vec<String> = needs
            .iter()
            .map(|needed| {
                let held = match needed.held {
                    Held::No => "not installed",
                    Held::OtherVersion => "you have another version",
                    Held::NotPrepared => "installed, not prepared yet",
                    Held::Ready => "ready",
                };
                let held = say(held);
                match needed.coming.as_deref().filter(|_| needed.held != Held::Ready) {
                    Some(reason) => bfe_render::say!("{name}: {held}. Coming: needs {reason}", name = needed.name, held = held, reason = say(reason)),
                    None => format!("{}: {held}", needed.name),
                }
            })
            .collect();
        let singular = lacking.len() == 1;
        let wait = if announced {
            say(if singular { "The server's next battle starts soon: you join it if it does not need it." } else { "The server's next battle starts soon: you join it if it does not need them." })
        } else {
            say(if singular { "Or wait here: you join the server's next battle that does not need it." } else { "Or wait here: you join the server's next battle that does not need them." })
        };
        // Every lacking mod waits on a later client: nothing the player gets now plays it.
        let (action, key) = if lacking.iter().all(|needed| needed.coming.is_some()) {
            (say(if singular { "Battlefront Eternal cannot load it yet. Press Enter for this server's mods." } else { "Battlefront Eternal cannot load them yet. Press Enter for this server's mods." }), "ENTER  Server's mods")
        } else {
            (say(if singular { "Press Enter for this server's mods: how to get it, then join." } else { "Press Enter for this server's mods: how to get them, then join." }), "ENTER  Get mods")
        };
        return Panel { title, text: format!("{}\n\n{action}\n{wait}", rows.join("\n")), keys: format!("{}      {}", say(key), say(LEAVE)) };
    }
    let mismatch = matches!(why, Why::OtherData)
        || matches!((why, reason), (Why::NoMap, Some(Reason::ContentMismatch)));
    if let Some(difference) = difference.filter(|_| mismatch) {
        return difference_panel(difference);
    }
    if mismatch {
        return Panel {
            title: bfe_render::say!("Your {data} game data is not this server's", data = data),
            text: say("Your copy was prepared differently from this server's. Check or repair it, prepare it again from your game copy, or import a matching content pack."),
            keys: format!("{}      {}", say("ENTER  Fix content"), say(LEAVE)),
        };
    }
    let next = if announced { "The server's next battle starts soon." } else { "You join the server's next battle." };
    let (title, text) = match why {
        Why::Unavailable => (bfe_render::say!("This version does not play {data}", data = data), say("You join the server's next battle of a game this version plays.")),
        _ => (bfe_render::say!("You do not have this battle's {data} map", data = data), bfe_render::say!("Prepare it from your game copy to play it. {next}", next = say(next))),
    };
    Panel { title, text, keys: say(LEAVE) }
}

fn format_message(
    game: GameFamily,
    why: Why,
    notice_reason: Option<Reason>,
    announced: bool,
) -> String {
    let data = match game { GameFamily::Swbf1 => game.title(), GameFamily::Swbf2 => "Battlefront II" };
    let mismatch = matches!(why, Why::OtherData)
        || matches!((why, notice_reason), (Why::NoMap, Some(Reason::ContentMismatch)));
    let why = match (why, notice_reason) {
        (Why::Spectator, _) => return say("Spectating scores   [F6] Play"),
        (Why::Unavailable, _) => bfe_render::say!("{data} unavailable", data = data),
        (Why::OtherData, _) | (Why::NoMap, Some(Reason::ContentMismatch)) => bfe_render::say!("other {data} data", data = data),
        (Why::NoMap, _) => bfe_render::say!("no {data} map", data = data),
    };
    if mismatch {
        let hint = match game {
            GameFamily::Swbf1 => "[C] Content",
            GameFamily::Swbf2 => "[C] Fix content",
        };
        return bfe_render::say!("SITTING OUT: {why}. {hint}", why = why, hint = say(hint));
    }
    let next = if announced { "Next soon." } else { "Joining next." };
    bfe_render::say!("SITTING OUT: {why}. {next}", why = why, next = say(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every sit-out notice fits on the loading screen's slanted disk line (centered 252
    // interface units from the right edge, turned 0.866 and tilted 14 deg) in all three looks.
    #[test]
    fn every_sit_out_notice_fits_the_loading_line() {
        for game in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let name = match game { GameFamily::Swbf1 => "Battlefront (2004)", GameFamily::Swbf2 => "Battlefront II" };
            for why in [Why::Unavailable, Why::NoMap, Why::OtherData] {
                for reason in [None, Some(Reason::MissingContent), Some(Reason::ContentMismatch)] {
                    for announced in [false, true] {
                        let line = format_message(game, why, reason, announced);
                        assert!(line.starts_with("SITTING OUT: "), "{line}");
                        assert!(line.contains(name), "{line}");
                        assert!(line.chars().count() <= 58, "too long ({}): {line}", line.chars().count());
                    }
                }
            }
        }
    }

    // A battle on a mod's map the player lacks names the mod, cut to fit the same line.
    #[test]
    fn a_sit_out_for_a_missing_mod_names_it_within_the_line() {
        assert_eq!(mod_message("Coruscant: City", false), "SITTING OUT: needs mod Coruscant: City. Joining next.");
        assert_eq!(mod_message("STAR WARS Battlefront 2 Remaster", false), "SITTING OUT: needs mod SWBF2 Remaster. Joining next.");
        assert_eq!(mod_message("Star Wars Battlefront II Remaster", true), "SITTING OUT: needs mod SWBF2 Remaster. Next soon.");
        let other = mod_message("Star Wars Battlefront II Républiques lointaines", false);
        assert!(other.starts_with("SITTING OUT: needs mod SWBF2 Rép") && other.chars().count() <= 58);
        for announced in [false, true] {
            let line = mod_message("Ultimate Battlefront: The Clone Wars Edition", announced);
            assert!(line.starts_with("SITTING OUT: needs mod Ultimate Battlefr..."), "{line}");
            assert!(line.chars().count() <= 58, "too long ({}): {line}", line.chars().count());
        }
    }

    // A player who never installed the server's mod is told, on the sit-out screen, which mods
    // the battle needs, which of them they hold, and that Enter gets them (Escape leaves).
    #[test]
    fn a_sit_out_for_lacking_mods_names_each_with_how_it_is_held_and_offers_them() {
        let needed = |name: &str, held| NeededMod { id: name.to_lowercase(), name: name.into(), held, coming: None };
        let one = [needed("Invented Pack", Held::No)];
        let panel = panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &one, None);
        assert_eq!(panel.title, "This battle needs the mod Invented Pack");
        assert!(panel.text.starts_with("Invented Pack: not installed\n"), "{}", panel.text);
        assert!(panel.text.contains("how to get it, then join"), "{}", panel.text);
        assert!(panel.keys.contains("ENTER  Get mods") && panel.keys.contains("ESC  Back to servers"));

        let several = [needed("Pack A", Held::Ready), needed("Pack B", Held::OtherVersion), needed("Pack C", Held::NotPrepared)];
        let panel = panel_for(GameFamily::Swbf2, Why::NoMap, None, true, &several, None);
        assert_eq!(panel.title, "This battle needs 2 mods you do not have ready");
        let rows: Vec<&str> = panel.text.lines().take(3).collect();
        assert_eq!(rows, ["Pack A: ready", "Pack B: you have another version", "Pack C: installed, not prepared yet"]);
        assert!(panel.text.contains("next battle starts soon"), "{}", panel.text);

        // A mod the featured list holds for a later client says what it waits on; when every
        // lacking mod waits, Enter only shows the server's mods.
        let coming = NeededMod { coming: Some("the latest Battlefront Eternal update".into()), ..needed("Invented Pack", Held::No) };
        let panel = panel_for(GameFamily::Swbf2, Why::OtherData, None, false, std::slice::from_ref(&coming), None);
        assert!(panel.text.starts_with("Invented Pack: not installed. Coming: needs the latest Battlefront Eternal update\n"), "{}", panel.text);
        assert!(panel.text.contains("Battlefront Eternal cannot load it yet") && !panel.text.contains("how to get"), "{}", panel.text);
        assert!(panel.keys.starts_with("ENTER  Server's mods"), "{}", panel.keys);
        let panel = panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &[coming, needed("Pack B", Held::No)], None);
        assert!(panel.text.contains("how to get them, then join") && panel.keys.starts_with("ENTER  Get mods"), "{}", panel.text);

        // Every mod held ready: the data differs otherwise, and the panel says so.
        let held = [needed("Pack A", Held::Ready)];
        let panel = panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &held, None);
        assert_eq!(panel.title, "Your Battlefront II game data is not this server's");
        assert!(panel.keys.starts_with("ENTER  Fix content"), "{}", panel.keys);
    }

    // A plain content mismatch without mods, a missing map and a game this version does not
    // play each say why in words, with the way back.
    #[test]
    fn every_stock_sit_out_says_why_in_words() {
        for game in [GameFamily::Swbf1, GameFamily::Swbf2] {
            for (why, reason) in [(Why::OtherData, None), (Why::NoMap, Some(Reason::ContentMismatch)), (Why::NoMap, None), (Why::Unavailable, None)] {
                let panel = panel_for(game, why, reason, false, &[], None);
                assert!(!panel.title.is_empty() && !panel.text.is_empty(), "{why:?}");
                assert!(panel.keys.ends_with("ESC  Back to servers"), "{why:?}: {}", panel.keys);
                assert_eq!(panel.keys.starts_with("ENTER  Fix content"), why == Why::OtherData || reason.is_some(), "{why:?}");
            }
        }
    }

    // Each finding names what differs, says only what is known, and offers this copy's content page
    // only where this copy may need something. No finding promises a repair button or clears anyone.
    #[test]
    fn a_difference_offers_only_what_can_be_done_from_here() {
        let difference = |act| Difference { act, parts: vec!["maps", "vehicles"] };
        let panel = |act| panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &[], Some(&difference(act)));
        for act in [Act::Player, Act::Host, Act::Both, Act::Mods, Act::Unclear] {
            let (panel, notice) = (panel(act), difference_notice(&difference(act)));
            let offered = matches!(act, Act::Player | Act::Both | Act::Unclear);
            assert!(panel.text.starts_with("What differs: maps, vehicles.\n") && panel.text.contains("Or wait here"), "{}", panel.text);
            assert_eq!((panel.keys.starts_with("ENTER"), panel.text.contains("Press Enter"), acts_here(Some(&difference(act)))), (offered, offered, offered));
            assert!(panel.keys.ends_with(LEAVE));
            assert!(notice.starts_with(&panel.title) && !notice.contains("Enter"), "{notice}");
            for claim in ["REPAIR", "PREPARE", "nothing to do", "Neither copy"] {
                assert!(!panel.text.contains(claim) && !notice.contains(claim), "{act:?}: {claim}");
            }
            assert_eq!(panel.text.contains("Ask the host to update"), matches!(act, Act::Host | Act::Both));
        }
        assert!(acts_here(None), "a server that tells nothing keeps the general offer");
        assert!(panel(Act::Unclear).text.contains("Nothing tells whose copy changed"));
        // A missing mod is still the first thing to put right.
        let needed = NeededMod { id: "a".into(), name: "Invented Pack".into(), held: Held::No, coming: None };
        assert!(panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &[needed], Some(&difference(Act::Host))).title.contains("Invented Pack"));
    }

    #[test]
    fn a_difference_is_told_in_every_menu_language() {
        use bfe_content_native::fingerprint::compare;
        let mut texts = vec!["What differs: {parts}.", "Or wait here: you join the server's next battle you can play.", "ENTER  My content", LEAVE];
        texts.extend(compare::part_words());
        let mut lines = Vec::new();
        for act in [Act::Player, Act::Host, Act::Both, Act::Mods, Act::Unclear] {
            let (title, here, rest) = advice(act);
            texts.extend(std::iter::once(title).chain(here).chain(rest.iter().copied()));
            lines.push(elsewhere(Some(&Difference { act, parts: vec!["maps"] })));
        }
        for catalogue in [include_str!("../../../bfe-client/src/app/catalogue-fr.json"), include_str!("../../../bfe-client/src/app/catalogue-de.json")] {
            let words: std::collections::HashMap<String, String> = serde_json::from_str(catalogue).unwrap();
            for text in texts.iter().chain(&lines) {
                let told = words.get(*text).unwrap_or_else(|| panic!("no translation of {text}"));
                assert_eq!(told.contains("{parts}"), text.contains("{parts}"));
            }
            for line in &lines {
                assert!(line.chars().count() <= 58 && words[*line].chars().count() <= 58, "{}", words[*line]);
            }
        }
    }
}
