//! A client sitting a battle out, of either game: its map-free connection,
//! what the screen tells the player, and the move to the next battle the server runs,
//! which needs no action of the player's. The app draws it; this module
//! decides it, so a test can drive the same steps.
use super::{lobby::Reason, lobby_client::LobbyClient, rotation::Probe};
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
    /// The server's mod that adds the battle's map, when that is what the player lacks
    /// (docs/mods-internals.md "Online"): the screen names it.
    pub needs_mod: Option<String>,
    probe: Option<Probe>,
    // When the join turned out to be for a match the server no longer runs.
    changed_at: Option<f64>,
}

impl SitOut {
    pub fn new(client: LobbyClient, target: String, query: String, why: Why) -> Self {
        Self { recording:None,client, target, query, why, needs_mod: None, probe: None, changed_at: None }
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
        match (&self.needs_mod, self.why) {
            (Some(name), Why::NoMap | Why::OtherData) => mod_message(name, self.client.lobby.next.is_some()),
            _ => line,
        }
    }

    /// True when this sit-out is due to a stock game content fingerprint mismatch
    /// rather than a missing map, a missing mod, or intentional spectating.
    pub fn is_content_mismatch(&self) -> bool {
        self.needs_mod.is_none()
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
        format!(
            "Your copy of {game} was prepared differently from this server's. Check or repair your content below, prepare again from your game copy, or import a matching content pack."
        )
    }
}

/// The sit-out line of a battle on a mod's map the player lacks: the mod's name, cut to fit
/// the loading screen's line.
fn mod_message(name: &str, announced: bool) -> String {
    const ROOM: usize = 20;
    let shown: String = if name.chars().count() > ROOM {
        format!("{}...", name.chars().take(ROOM - 3).collect::<String>().trim_end())
    } else {
        name.to_string()
    };
    let next = if announced { "Next soon." } else { "Joining next." };
    format!("SITTING OUT: needs mod {shown}. {next}")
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
        for announced in [false, true] {
            let line = mod_message("Ultimate Battlefront: The Clone Wars Edition", announced);
            assert!(line.starts_with("SITTING OUT: needs mod Ultimate Battlefr..."), "{line}");
            assert!(line.chars().count() <= 58, "too long ({}): {line}", line.chars().count());
        }
    }
}
