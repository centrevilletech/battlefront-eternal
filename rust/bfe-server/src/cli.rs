//! Command line of `bfeserver`: what each flag does, and the help text that says so.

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
  --contract       print the network contract (protocol, profile, simulation) as JSON
  -h, --help       print this help

Options:
  --dir DIR        state directory: config.json, identity, operator database.
                   Default: $BFE_STATE_DIR, else $XDG_DATA_HOME/bfeserver,
                   else ~/.local/share/bfeserver

Environment:
  BFE_STATE_DIR        state directory when --dir is not given
  BFE_DATA_DIR         prepared game data directory (overrides \"data\")
  BFE_GAME_PORT        UDP game port and /info port (overrides \"gamePort\")
  BFE_BIND             bind address for the game port (overrides \"bind\")
  BFE_DISCOVERY_PORT   LAN discovery port (overrides \"discoveryPort\")
  BFE_MASTER_URL       online directory URL (overrides \"master\")
  BFE_ACCEPT_ONLINE=1  accept the online processing notice
  BFE_RELAY_POLICY     auto, never or always (overrides \"relayPolicy\")
  PORT                 loopback port of /admin and /healthz (default 18450)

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
    MissionRecorder(Vec<String>),
    Help,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cli {
    pub command: Command,
    pub dir: Option<PathBuf>,
}

/// Parses the arguments after the program name. Anything not listed in [`USAGE`] is an error,
/// so a mistyped flag never falls through to the menu (which writes a config file).
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Cli, String> {
    let mut command = None;
    let mut dir = None;
    let mut it = args.into_iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Cli { command: Command::Help, dir }),
            "--serve" => set(Command::Serve, &mut command)?,
            "--version" => set(Command::Version, &mut command)?,
            "--contract" => set(Command::Contract, &mut command)?,
            "--check-content" => set(Command::CheckContent, &mut command)?,
            "--mission-recorder" => {
                set(Command::MissionRecorder(it.collect()), &mut command)?;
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
                if let Some(value) = other.strip_prefix("--dir=") {
                    dir = Some(non_empty_dir(value)?);
                } else {
                    return Err(format!("unknown argument: {other}"));
                }
            }
        }
    }
    Ok(Cli { command: command.unwrap_or(Command::Menu), dir })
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

    #[test]
    fn flags_and_errors() {
        assert_eq!(p(&[]).unwrap().command, Command::Menu);
        assert_eq!(p(&["--contract"]).unwrap().command, Command::Contract);
        assert_eq!(p(&["--dir", "state", "--check-content"]).unwrap().command, Command::CheckContent);
        assert_eq!(p(&["--mission-recorder", "list", "mission.lvl"]).unwrap().command,
            Command::MissionRecorder(vec!["list".into(), "mission.lvl".into()]));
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
