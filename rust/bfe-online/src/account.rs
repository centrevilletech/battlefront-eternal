//! Player-facing requests use the same signed profile as multiplayer.
//! The command never reads a key supplied in the arguments or uploads a seed.
use crate::{
    identity::{
        default_consent_path, default_identity_path, is_lower_hex_64, read_online_consent,
        PlayerIdentity,
    },
    master::MasterClient,
    text::{display_text, is_hidden_control},
};
use serde_json::{json, Value};
use std::io::{BufRead, Read};

const AGR: &str = "profile-1";
const HELP: &str = "bfe-client --account COMMAND

  id                     Show the public multiplayer ID locally
  status                 Show account status, decisions and appeals
  apply --agree          Request verification of this multiplayer profile
  offer NEW_PLAYER_ID    Allow that profile to link for ten minutes
  link OWNER_ID --agree  Accept an invitation from your verified profile
  appeal DECISION_ID     Enter one private line on standard input

Optional account notice (profile-1)
The directory records linked public keys, enrollment dates and moderation
decisions. Approved servers can check eligibility. Linked profiles share
suspensions. Only link keys you control. Private review text and appeals
are kept for 30 days. You can appeal without an account.";

fn request(args: &[&str], input: &mut impl BufRead) -> Result<Value, String> {
    Ok(match args {
        ["status"] => json!({"action":"status"}),
        ["apply", "--agree"] => json!({"action":"apply","agreement":AGR}),
        ["offer", player] if is_lower_hex_64(player) => json!({"action":"offer","player":player}),
        ["link", owner, "--agree"] if is_lower_hex_64(owner) => {
            json!({"action":"link","owner":owner,"agreement":AGR})
        }
        ["appeal", id]
            if id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
        {
            let mut line = String::new();
            input
                .take(4097)
                .read_line(&mut line)
                .map_err(|_| "Cannot read appeal.")?;
            let message = line.trim_end_matches(['\r', '\n']).trim();
            if message.is_empty()
                || message.encode_utf16().count() > 1000
                || message.chars().any(is_hidden_control)
            {
                return Err("Write one line of up to 1000 characters. Leave out contact information and secrets.".into());
            }
            json!({"action":"appeal","sanction":id,"message":message})
        }
        _ => return Err(HELP.into()),
    })
}

/// The route is fixed and the master never receives a private key.
pub fn query(master: &MasterClient, action: &Value) -> Result<Value, String> {
    let base = master.base_url();
    if !base.starts_with("https://") && !crate::http::loopback_http(base) {
        return Err("Account requests require HTTPS.".into());
    }
    let response: Value = master
        .request_master("POST", "/v1/moderation/account", Some(&action.to_string()))
        .map_err(|e| display_text(&e, 300))?;
    if response["player"].as_str() != Some(master.identity().id_hex())
        || !response["bans"].is_array()
        || !response["appeals"].is_array()
        || response.get("account").is_none()
    {
        return Err("The directory returned an invalid account response.".into());
    }
    Ok(response)
}

/// Local ID and help never require a directory connection. An existing online
/// profile is required so inspecting a new install cannot create a second key.
pub fn command(args: &[String]) -> Result<(), String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if matches!(args.as_slice(), [] | ["help" | "--help"]) {
        println!("{HELP}");
        return Ok(());
    }
    let path = default_identity_path()
        .filter(|p| p.is_file())
        .ok_or("Open multiplayer in the game to set up your profile first.")?;
    let identity = PlayerIdentity::load_or_create(&path)?;
    if args == ["id"] {
        println!("{}", identity.id_hex());
        return Ok(());
    }
    if !default_consent_path().is_some_and(|p| read_online_consent(&p)) {
        return Err(
            "Review the online notice in Multiplayer before using account services.".into(),
        );
    }
    let master = MasterClient::from_env(identity);
    eprintln!("Directory {}", display_text(master.base_url(), 256));
    if args.first() == Some(&"appeal") {
        eprintln!(
            "Enter one line for the reviewing moderators. Omit personal details and secrets."
        );
    }
    let data = request(&args, &mut std::io::stdin().lock())?;
    let response = query(&master, &data)?;
    if data["action"] == "offer" {
        eprintln!("Invitation issued. Accept within ten minutes on your second profile.");
    }
    let formatted = serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?;
    println!(
        "{}",
        formatted
            .chars()
            .filter(|&c| c == '\n' || !is_hidden_control(c))
            .collect::<String>()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_actions_require_consent_and_never_take_appeal_text_in_argv() {
        let owner = "ab".repeat(32);
        let parse = |a: &[&str]| request(a, &mut &b"Please review my case\nextra"[..]);
        assert!(parse(&["apply"]).is_err());
        assert!(parse(&["link", &owner]).is_err());
        assert!(parse(&["link", &owner.to_uppercase(), "--agree"]).is_err());
        assert_eq!(parse(&["link", &owner, "--agree"]).unwrap()["owner"], owner);
        assert_eq!(
            parse(&["apply", "--agree"]).unwrap()["agreement"],
            "profile-1"
        );
        let id = "ab".repeat(16);
        assert!(parse(&["appeal", &id, "personal"]).is_err());
        assert_eq!(
            parse(&["appeal", &id]).unwrap()["message"],
            "Please review my case"
        );
        for invalid in ["\x1b[2J", "  ", &"x".repeat(1001)] {
            assert!(request(&["appeal", &id], &mut invalid.as_bytes()).is_err());
        }
    }
}
