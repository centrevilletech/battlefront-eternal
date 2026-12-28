//! A client sitting a battle out, of either game: its map-free connection,
//! what the screen tells the player, and the move to the next battle the server runs,
//! which needs no action of the player's. The app draws it; this module
//! decides it, so a test can drive the same steps.
use super::{lobby::Reason, lobby_client::LobbyClient, rotation::Probe};
use bfe_content_native::fingerprint::compare::{Act, Difference};
use bfe_family::GameFamily;

/// How long after the next battle was due the client waits for it, and how
/// long it looks for the server's current battle after a refused join.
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
    pub(crate) recording:Option<super::recording::Scores>,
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
        if self.probe.is_none() {
            if let Some(next) = &self.client.lobby.next {
                if now >= next.ready_at {
                    self.probe = Some(Probe::start(self.target.clone(), next.query.clone()));
                }
            } else if self.client.changed() {
                self.probe = Some(Probe::changed(self.target.clone(), self.query.clone()));
                self.changed_at = Some(now);
            }
        }
        if self.changed_at.is_some_and(|since| now - since > NEXT_BATTLE_PATIENCE_MS) {
            return Err(self.client.refusal().unwrap_or("battle connection timed out: the server did not answer").to_string());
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
                    return format!("{} {}   {} {}   [F6] Play", first.label, first.score, second.label, second.score);
                }
            }
            return "Spectating scores   [F6] Play".into();
        }
        let line = format_message(
            self.client.game(),
            self.why,
            self.client.lobby.notice.as_ref().map(|n| n.reason),
            self.client.lobby.next.is_some(),
        );
        match (lacking(&self.needs).next(), self.why) {
            (Some(needed), Why::NoMap | Why::OtherData) => mod_message(&needed.name, self.client.lobby.next.is_some()),
            _ if self.is_content_mismatch() && self.host_acts() => HOST_LINE.into(),
            _ => line,
        }
    }

    fn host_acts(&self) -> bool {
        self.difference.as_ref().is_some_and(|difference| difference.act == Act::Host)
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
            return format!("{}. {}", difference_title(difference), difference_text(difference));
        }
        format!(
            "Your copy of {game} was prepared differently from this server's. Check or repair your content below, prepare again from your game copy, or import a matching content pack."
        )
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
    format!("SITTING OUT: needs mod {shown}. {next}")
}

/// The needed mods the player does not hold ready.
fn lacking(needs: &[NeededMod]) -> impl Iterator<Item = &NeededMod> {
    needs.iter().filter(|needed| needed.held != Held::Ready)
}

/// The sit-out line when only the host can put the difference right.
const HOST_LINE: &str = "SITTING OUT: the host's Battlefront II data is older.";

/// What differs and whose copy it is, as the panel's title.
fn difference_title(difference: &Difference) -> String {
    match difference.act {
        Act::Player => "Your Battlefront II data needs an update".into(),
        Act::Host => "The host's Battlefront II data needs an update".into(),
        Act::Either => "You and the host have different Battlefront II files".into(),
    }
}

/// Who must do what, and the parts of the game that differ.
fn difference_text(difference: &Difference) -> String {
    let named = match difference.parts.as_slice() {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        parts => parts.join(""),
    };
    match difference.act {
        Act::Player => format!(
            "An earlier version prepared yours, so its {named} differ. Choose REPAIR CONTENT in YOUR GAME CONTENT, then join again. The host has nothing to do."
        ),
        Act::Host => format!(
            "An earlier version prepared the host's, so its {named} differ. Ask the host to choose REPAIR CONTENT in YOUR GAME CONTENT and start the battle again. You have nothing to do."
        ),
        Act::Either => format!(
            "Neither copy is out of date, but their {named} differ. One game folder has changed files, such as a patch or a mod copied into it. Both of you: verify the game's files in Steam or GOG, then choose PREPARE 2005 AGAIN."
        ),
    }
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
            [one] => format!("This battle needs the mod {}", one.name),
            _ => format!("This battle needs {} mods you do not have ready", lacking.len()),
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
                match needed.coming.as_deref().filter(|_| needed.held != Held::Ready) {
                    Some(reason) => format!("{}: {held}. Coming: needs {reason}", needed.name),
                    None => format!("{}: {held}", needed.name),
                }
            })
            .collect();
        let it = if lacking.len() == 1 { "it" } else { "them" };
        let wait = if announced {
            format!("The server's next battle starts soon: you join it if it does not need {it}.")
        } else {
            format!("Or wait here: you join the server's next battle that does not need {it}.")
        };
        // Every lacking mod waits on a later client: nothing the player gets now plays it.
        let (action, key) = if lacking.iter().all(|needed| needed.coming.is_some()) {
            (format!("Battlefront Eternal cannot load {it} yet. Press Enter for this server's mods."), "ENTER  Server's mods")
        } else {
            (format!("Press Enter for this server's mods: how to get {it}, then join."), "ENTER  Get mods")
        };
        return Panel { title, text: format!("{}\n\n{action}\n{wait}", rows.join("\n")), keys: format!("{key}      {LEAVE}") };
    }
    let mismatch = matches!(why, Why::OtherData)
        || matches!((why, reason), (Why::NoMap, Some(Reason::ContentMismatch)));
    if let Some(difference) = difference.filter(|_| mismatch) {
        let keys = match difference.act {
            Act::Host => LEAVE.into(),
            Act::Player | Act::Either => format!("ENTER  Fix content      {LEAVE}"),
        };
        return Panel { title: difference_title(difference), text: difference_text(difference), keys };
    }
    if mismatch {
        return Panel {
            title: format!("Your {data} game data is not this server's"),
            text: "Your copy was prepared differently from this server's. Check or repair it, prepare it again from your game copy, or import a matching content pack.".into(),
            keys: format!("ENTER  Fix content      {LEAVE}"),
        };
    }
    let next = if announced { "The server's next battle starts soon." } else { "You join the server's next battle." };
    let (title, text) = match why {
        Why::Unavailable => (format!("This version does not play {data}"), "You join the server's next battle of a game this version plays.".into()),
        _ => (format!("You do not have this battle's {data} map"), format!("Prepare it from your game copy to play it. {next}")),
    };
    Panel { title, text, keys: LEAVE.into() }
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
        (Why::Spectator, _) => return "Spectating scores   [F6] Play".into(),
        (Why::Unavailable, _) => format!("{data} unavailable"),
        (Why::OtherData, _) | (Why::NoMap, Some(Reason::ContentMismatch)) => format!("other {data} data"),
        (Why::NoMap, _) => format!("no {data} map"),
    };
    if mismatch {
        let hint = match game {
            GameFamily::Swbf1 => "[C] Content",
            GameFamily::Swbf2 => "[C] Fix content",
        };
        return format!("SITTING OUT: {why}. {hint}");
    }
    let next = if announced { "Next soon." } else { "Joining next." };
    format!("SITTING OUT: {why}. {next}")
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

    // Two copies that both tell of themselves: the panel names the player who must act, the
    // action and what differs. When only the host can act it offers no repair of this copy.
    #[test]
    fn a_difference_says_who_must_act_and_what_to_do() {
        let panel = |act| {
            let difference = Difference { act, parts: vec!["maps", "vehicles"] };
            panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &[], Some(&difference))
        };
        let player = panel(Act::Player);
        assert!(player.title.starts_with("Your Battlefront II") && player.text.contains("maps and vehicles") && player.text.contains("REPAIR CONTENT"));
        assert!(player.keys.starts_with("ENTER  Fix content"));
        let host = panel(Act::Host);
        assert!(host.title.starts_with("The host's") && host.text.contains("Ask the host") && host.keys == LEAVE);
        let either = panel(Act::Either);
        assert!(either.title.contains("You and the host") && either.text.contains("verify") && either.keys.starts_with("ENTER"));
        assert!(HOST_LINE.chars().count() <= 58);
        // A missing mod is still the first thing to put right.
        let needed = NeededMod { id: "a".into(), name: "Invented Pack".into(), held: Held::No, coming: None };
        let difference = Difference { act: Act::Host, parts: vec!["maps"] };
        assert!(panel_for(GameFamily::Swbf2, Why::OtherData, None, false, &[needed], Some(&difference)).title.contains("Invented Pack"));
    }
}
