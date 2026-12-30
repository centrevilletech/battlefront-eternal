//! Command line of `bfeserver`: what each flag does, and the help text that says so.

use bfe_online::gameplay_rules::{self, Rule};
use std::path::PathBuf;

pub const USAGE: &str = "\
Usage: bfeserver [--dir DIR] [COMMAND]

Commands:
  (none)           open the interactive setup and administration menu
  --serve          run the dedicated server
  --admin [JSON]   send one operator command to the running server
                   (default {\"action\":\"status\"})
  --version        print the version
  --check-content  check the configured playlist against its prepared game data
  --players [--since YYYY-MM-DD]
                   list who played (from operator.sqlite, read only)
  --contract       print the network contract (protocol, profile, simulation) as JSON
  mods COMMAND     add, prepare, list, enable, disable or remove the server's mods
                   (bfeserver mods --help)
  -h, --help       print this help

Options:
  --dir DIR        state directory: config.json, identity, operator database.
                   Default: $BFE_STATE_DIR, else $XDG_DATA_HOME/bfeserver,
                   else ~/.local/share/bfeserver

Battle rules for this run (over config.json, which keeps its own values):
  --team-damage on|off       a hit from one's own team hurts (\"friendlyFire\")
  --spawn-protection SECONDS a player's soldier takes no damage that long after it
                             enters, 0 to 10, 0 none (\"spawnProtection\")
  --spawn-wave SECONDS       seconds between Battlefront II spawn waves, 0 to 30,
                             0 at once, 15 the game's (\"spawnWave\")
  --randomize [on|off]       play the rotation in a random order, or (off) in its own
                             order (\"randomize\")
  --bot-hold off|firstPlayer|countdown
                             hold each battle's first bot spawn: until the first player
                             spawns, or (countdown) for --bot-hold-seconds from the
                             first player in; off starts as always (\"botHold\")
  --bot-hold-seconds SECONDS the countdown's length, 1 to 60 (\"botHoldSeconds\")
  --controller-aim-assist on|off
                             slow the right stick over a visible enemy, for controller
                             players who have Aim Assist on (\"padAimAssist\")
  Each takes its value after a space or an equals sign (--spawn-wave=5).

Environment:
  BFE_STATE_DIR        state directory when --dir is not given
  BFE_DATA_DIR         prepared game data directory (overrides \"data\")
  BFE_GAME_PORT        UDP game port and /info port (overrides \"gamePort\")
  BFE_BIND             bind address for the game port (overrides \"bind\")
  BFE_DISCOVERY_PORT   LAN discovery port (overrides \"discoveryPort\")
  BFE_MASTER_URL       online directory URL (overrides \"master\")
  BFE_ACCEPT_ONLINE=1  accept the online processing notice
  BFE_RELAY_POLICY     auto, never, always or external (overrides \"relayPolicy\")
  PORT                 loopback port of /admin and /healthz (default 18450)

External routing: set \"externalEndpoint\" to the tunnel provider's public IPv4:port,
\"bind\" to \"127.0.0.1\" and \"discovery\" to false. Forward UDP to the game port.
Leave BFE_SERVER_PASSWORD unset for a public game without a configured password.

Bots: config.json \"ai\" is enhanced (the default for a new config), classic or
off; the setup menu sets it. A config.json without \"ai\" keeps Classic bots.
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Menu,
    Serve,
    Admin(String),
    Version,
    Contract,
    CheckContent,
    /// `--players [--since DATE]`: who played, read from operator.sqlite.
    Players(Option<String>),
    MissionRecorder(Vec<String>),
    /// `mods ...`: the server's mods (`crate::mods_cli`).
    Mods(Vec<String>),
    Help,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cli {
    pub command: Command,
    pub dir: Option<PathBuf>,
    /// Battle rules given on the command line, over config.json for this run.
    pub rules: RuleFlags,
}

/// Battle rules from the command line; `None` (or false) leaves config.json's value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleFlags {
    pub team_damage: Option<bool>,
    pub spawn_protection: Option<u8>,
    pub spawn_wave: Option<u8>,
    pub randomize: Option<bool>,
    pub bot_hold: Option<String>,
    pub bot_hold_seconds: Option<u8>,
    /// Optional gameplay rules turned on or off.
    pub gameplay_rules: gameplay_rules::Overrides,
}

impl RuleFlags {
    /// Puts these rules over a loaded configuration.
    pub fn apply(&self, config: &mut crate::config::ServerConfig) {
        if let Some(on) = self.team_damage {
            config.friendly_fire = on;
        }
        if let Some(seconds) = self.spawn_protection {
            config.spawn_protection = seconds;
        }
        if let Some(seconds) = self.spawn_wave {
            config.spawn_wave = seconds;
        }
        if let Some(on) = self.randomize {
            config.randomize = on;
        }
        if let Some(mode) = &self.bot_hold {
            config.bot_hold = mode.clone();
        }
        if let Some(seconds) = self.bot_hold_seconds {
            config.bot_hold_seconds = u32::from(seconds);
        }
        config.gameplay_rules = gameplay_rules::effective(&config.gameplay_rules, Some(&self.gameplay_rules));
    }
}

// `on` or `off` for `flag`.
fn on_off(flag: &str, value: Option<String>) -> Result<bool, String> {
    match value.as_deref() {
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        Some(other) if !other.starts_with("--") => Err(format!("{flag} takes on or off, not \"{other}\"")),
        _ => Err(format!("missing value for {flag} (on or off)")),
    }
}

fn gameplay_rule(flag: &str) -> Option<Rule> {
    Rule::ALL.into_iter().find(|rule| rule.flag() == flag)
}

// A whole number of seconds from 0 to `max` for `flag`.
fn seconds(flag: &str, value: Option<String>, max: u8) -> Result<u8, String> {
    let value = value.filter(|v| !v.starts_with("--")).ok_or_else(|| format!("missing value for {flag}"))?;
    value.trim().parse::<u8>().ok().filter(|n| *n <= max)
        .ok_or_else(|| format!("{flag} takes whole seconds from 0 to {max}, not \"{value}\""))
}

/// Parses the arguments after the program name. Anything not listed in [`USAGE`] is an error,
/// so a mistyped flag never falls through to the menu (which writes a config file).
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Cli, String> {
    let mut command = None;
    let mut dir = None;
    let mut rules = RuleFlags::default();
    // `--flag=value` is the same as `--flag value` for the flags that take a value.
    let args = args.into_iter().flat_map(|arg| match arg.split_once('=') {
        Some((flag, value)) if matches!(flag, "--team-damage" | "--spawn-protection" | "--spawn-wave" | "--randomize" | "--bot-hold" | "--bot-hold-seconds" | "--since") || gameplay_rule(flag).is_some() => {
            vec![flag.to_string(), value.to_string()]
        }
        _ => vec![arg],
    });
    let mut it = args.peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Cli { command: Command::Help, dir, rules }),
            "--team-damage" => rules.team_damage = Some(on_off(&arg, it.next())?),
            "--spawn-protection" => rules.spawn_protection = Some(seconds(&arg, it.next(), 10)?),
            "--spawn-wave" => rules.spawn_wave = Some(seconds(&arg, it.next(), 30)?),
            // On by itself; `on` or `off` after it say which (off turns a config file's order back).
            "--randomize" => {
                rules.randomize = Some(it.next_if(|next| next == "on" || next == "off").as_deref() != Some("off"))
            }
            "--bot-hold" => {
                rules.bot_hold = Some(match it.next().as_deref() {
                    Some(mode @ ("off" | "firstPlayer" | "countdown")) => mode.to_string(),
                    Some(other) if !other.starts_with("--") => return Err(format!("--bot-hold takes off, firstPlayer or countdown, not \"{other}\"")),
                    _ => return Err("missing value for --bot-hold (off, firstPlayer or countdown)".to_string()),
                })
            }
            "--bot-hold-seconds" => {
                let value = it.next().filter(|v| !v.starts_with("--")).ok_or("missing value for --bot-hold-seconds")?;
                rules.bot_hold_seconds = Some(value.trim().parse::<u8>().ok().filter(|n| (1..=60).contains(n))
                    .ok_or_else(|| format!("--bot-hold-seconds takes whole seconds from 1 to 60, not \"{value}\""))?);
            }
            "--serve" => set(Command::Serve, &mut command)?,
            "--version" => set(Command::Version, &mut command)?,
            "--contract" => set(Command::Contract, &mut command)?,
            "--check-content" => set(Command::CheckContent, &mut command)?,
            "--players" => {
                let since = if it.next_if(|next| next == "--since").is_some() {
                    Some(it.next().filter(|v| !v.starts_with('-')).ok_or("missing date for --since")?)
                } else {
                    None
                };
                set(Command::Players(since), &mut command)?
            }
            "--mission-recorder" => {
                set(Command::MissionRecorder(it.collect()), &mut command)?;
                break;
            }
            // The rest is the mods command's own, but for a state folder given after it.
            "mods" => {
                let mut rest = Vec::new();
                while let Some(arg) = it.next() {
                    match arg.strip_prefix("--dir=") {
                        Some(value) => dir = Some(non_empty_dir(value)?),
                        None if arg == "--dir" => {
                            let value = it.next().filter(|v| !v.starts_with('-')).ok_or("missing value for --dir")?;
                            dir = Some(non_empty_dir(&value)?);
                        }
                        None => rest.push(arg),
                    }
                }
                set(Command::Mods(rest), &mut command)?;
                break;
            }
            "--admin" => {
                // An operator command is a JSON object; a following flag is not one.
                let json = it.next_if(|next| !next.starts_with('-'))
                    .unwrap_or_else(|| "{\"action\":\"status\"}".into());
                set(Command::Admin(json), &mut command)?
            }
            "--dir" => {
                let value = it.next().filter(|v| !v.starts_with('-')).ok_or("missing value for --dir")?;
                dir = Some(non_empty_dir(&value)?);
            }
            other => {
                if let Some(rule) = gameplay_rule(other) {
                    rules.gameplay_rules.insert(rule, on_off(other, it.next())?);
                } else if let Some(value) = other.strip_prefix("--dir=") {
                    dir = Some(non_empty_dir(value)?);
                } else {
                    return Err(format!("unknown argument: {other}"));
                }
            }
        }
    }
    let command = command.unwrap_or(Command::Menu);
    if rules != RuleFlags::default() && command != Command::Serve {
        return Err("the battle rule flags go with --serve".to_string());
    }
    Ok(Cli { command, dir, rules })
}

/// The loopback port of /admin and /healthz from `PORT`: 18450 when unset, an error when it is
/// not a port number from 1 to 65535.
pub fn operator_port(raw: Option<String>) -> Result<u16, String> {
    let Some(raw) = raw.filter(|v| !v.trim().is_empty()) else {
        return Ok(18450);
    };
    match raw.trim().parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err(format!("PORT={raw} is not a port number from 1 to 65535")),
    }
}

fn set(c: Command, command: &mut Option<Command>) -> Result<(), String> {
    if command.is_some() {
        return Err("only one command can be given".to_string());
    }
    *command = Some(c);
    Ok(())
}

fn non_empty_dir(value: &str) -> Result<PathBuf, String> {
    if value.trim().is_empty() {
        return Err("--dir needs a directory".to_string());
    }
    Ok(PathBuf::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Cli, String> {
        parse(args.iter().map(|s| s.to_string()))
    }

    // The battle rule flags go with --serve, within their ranges, and put themselves over the
    // configuration; nothing given changes nothing.
    #[test]
    fn battle_rule_flags_apply_over_the_configuration() {
        let cli = p(&["--serve", "--team-damage", "off", "--spawn-protection", "5", "--spawn-wave", "0", "--randomize"]).unwrap();
        let mut config = crate::config::ServerConfig::default();
        cli.rules.apply(&mut config);
        assert_eq!((config.friendly_fire, config.spawn_protection, config.spawn_wave, config.randomize), (false, 5, 0, true));
        let mut plain = crate::config::ServerConfig::default();
        p(&["--serve"]).unwrap().rules.apply(&mut plain);
        assert_eq!((plain.friendly_fire, plain.spawn_protection, plain.spawn_wave, plain.randomize), (true, 0, 15, false));
        for bad in [&["--serve", "--spawn-protection", "11"][..], &["--serve", "--spawn-wave", "31"], &["--serve", "--team-damage", "maybe"],
            &["--spawn-wave", "5"], &["--serve", "--spawn-wave"], &["--serve", "--spawn-protection", "-1"],
            &["--serve", "--spawn-protection", "1.5"], &["--serve", "--team-damage"], &["--serve", "--randomize", "maybe"],
            &["--serve", "--team-damage", "--serve"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        // `--flag=value`; `--randomize off` turns a config file's random order back; errors in words.
        let cli = p(&["--serve", "--team-damage=off", "--spawn-protection=5", "--spawn-wave=0", "--randomize=off"]).unwrap();
        let mut config = crate::config::ServerConfig { randomize: true, ..Default::default() };
        cli.rules.apply(&mut config);
        assert_eq!((config.friendly_fire, config.spawn_protection, config.spawn_wave, config.randomize), (false, 5, 0, false));
        assert_eq!(p(&["--serve", "--randomize", "on"]).unwrap().rules.randomize, Some(true));
        // The bot hold and its countdown, over the configuration; off from the command line
        // turns a config file's hold back off, and nothing given keeps the file's own hold.
        let cli = p(&["--serve", "--bot-hold=countdown", "--bot-hold-seconds", "25"]).unwrap();
        let mut config = crate::config::ServerConfig::default();
        cli.rules.apply(&mut config);
        assert_eq!((config.bot_hold.as_str(), config.bot_hold_seconds), ("countdown", 25));
        let mut held = crate::config::ServerConfig { bot_hold: "firstPlayer".into(), ..Default::default() };
        p(&["--serve"]).unwrap().rules.apply(&mut held);
        assert_eq!(held.bot_hold, "firstPlayer");
        p(&["--serve", "--bot-hold", "off"]).unwrap().rules.apply(&mut held);
        assert_eq!(held.bot_hold, "off");
        for bad in [&["--serve", "--bot-hold", "later"][..], &["--serve", "--bot-hold"], &["--serve", "--bot-hold-seconds", "0"],
            &["--serve", "--bot-hold-seconds", "61"], &["--serve", "--bot-hold-seconds"], &["--bot-hold", "countdown"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        assert_eq!(p(&["--serve", "--bot-hold", "maybe"]).unwrap_err(), "--bot-hold takes off, firstPlayer or countdown, not \"maybe\"");
        assert_eq!(p(&["--serve", "--team-damage", "maybe"]).unwrap_err(), "--team-damage takes on or off, not \"maybe\"");
        assert_eq!(p(&["--players", "--since=2026-11-01"]).unwrap().command, Command::Players(Some("2026-11-01".into())));
    }

    // Each optional gameplay rule has a flag of its own, listed in the help, that turns it on or
    // off over config.json for this run.
    #[test]
    fn every_gameplay_rule_has_a_flag_over_the_configuration() {
        for rule in Rule::ALL {
            assert!(USAGE.contains(&format!("{} on|off", rule.flag())) && USAGE.contains(&format!("(\"{}\")", rule.key())));
            let mut config = crate::config::ServerConfig::default();
            p(&["--serve", rule.flag(), "on"]).unwrap().rules.apply(&mut config);
            assert_eq!(config.gameplay_rules, gameplay_rules::Rules::from([rule]));
            p(&["--serve"]).unwrap().rules.apply(&mut config);
            assert!(config.gameplay_rules.contains(&rule), "nothing given keeps the file's choice");
            p(&["--serve", &format!("{}=off", rule.flag())]).unwrap().rules.apply(&mut config);
            assert!(config.gameplay_rules.is_empty());
            for bad in [&["--serve", rule.flag()][..], &["--serve", rule.flag(), "1"], &["--serve", rule.flag(), "--serve"], &[rule.flag(), "on"]] {
                assert!(p(bad).is_err(), "{bad:?}");
            }
        }
    }

    // Who played: the report, with or without a first day.
    #[test]
    fn the_players_report_takes_an_optional_first_day() {
        assert_eq!(p(&["--players"]).unwrap().command, Command::Players(None));
        assert_eq!(p(&["--players", "--since", "2026-11-01", "--dir", "/s"]).unwrap().command, Command::Players(Some("2026-11-01".into())));
        assert!(p(&["--players", "--since"]).is_err());
        assert!(p(&["--players", "--serve"]).is_err());
    }

    #[test]
    fn flags_and_errors() {
        assert_eq!(p(&[]).unwrap().command, Command::Menu);
        assert_eq!(p(&["--contract"]).unwrap().command, Command::Contract);
        assert_eq!(p(&["--dir", "state", "--check-content"]).unwrap().command, Command::CheckContent);
        assert_eq!(p(&["--mission-recorder", "list", "mission.lvl"]).unwrap().command,
            Command::MissionRecorder(vec!["list".into(), "mission.lvl".into()]));
        let mods = p(&["mods", "add", "a.zip", "--dir", "/srv/state", "--game", "/g"]).unwrap();
        assert_eq!(mods.command, Command::Mods(vec!["add".into(), "a.zip".into(), "--game".into(), "/g".into()]));
        assert_eq!(mods.dir, Some(PathBuf::from("/srv/state")));
        assert_eq!(p(&["--dir=/s", "mods", "list"]).unwrap().command, Command::Mods(vec!["list".into()]));
        assert!(p(&["--serve", "mods", "list"]).is_err(), "one command");
        let serve = p(&["--serve", "--dir", "/srv/state"]).unwrap();
        assert_eq!(serve.command, Command::Serve);
        assert_eq!(serve.dir, Some(PathBuf::from("/srv/state")));
        assert_eq!(p(&["--dir=/a", "--serve"]).unwrap().dir, Some(PathBuf::from("/a")));
        assert_eq!(p(&["--admin"]).unwrap().command, Command::Admin("{\"action\":\"status\"}".into()));
        let admin = p(&["--admin", "{\"action\":\"stop\"}", "--dir", "/b"]).unwrap();
        assert_eq!(admin.command, Command::Admin("{\"action\":\"stop\"}".into()));
        assert_eq!(admin.dir, Some(PathBuf::from("/b")));
        assert_eq!(p(&["--serve", "--help"]).unwrap().command, Command::Help);
        assert_eq!(p(&["-h"]).unwrap().command, Command::Help);
        assert!(p(&["--serv"]).is_err());
        assert!(p(&["serve"]).is_err());
        assert!(p(&["--dir"]).is_err());
        assert!(p(&["--dir", ""]).is_err());
        assert!(p(&["--serve", "--version"]).is_err());
    }

    #[test]
    fn a_flag_is_never_taken_as_a_value() {
        // Not a folder named "--help", and not "-h" read as an operator command.
        assert!(p(&["--dir", "--help"]).is_err());
        assert!(p(&["--dir", "-h"]).is_err());
        assert_eq!(p(&["--admin", "-h"]).unwrap().command, Command::Help);
        assert_eq!(p(&["--admin", "--help"]).unwrap().command, Command::Help);
    }

    #[test]
    fn operator_port_is_a_real_port_or_an_error() {
        assert_eq!(operator_port(None), Ok(18450));
        assert_eq!(operator_port(Some(" ".into())), Ok(18450));
        assert_eq!(operator_port(Some("19000".into())), Ok(19000));
        for bad in ["0", "70000", "invalid", "-1", "1.5"] {
            assert!(operator_port(Some(bad.into())).is_err(), "PORT={bad}");
        }
    }
}
