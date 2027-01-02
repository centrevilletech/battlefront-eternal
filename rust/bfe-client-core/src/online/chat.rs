//! NetworkSession.chat and onChat use the reliable events lane, independently
//! of simulation input. Message arrival is cold; the retained HUD log is bounded.
use bfe_battle_ui::ChatLog;
use serde::Deserialize;

pub fn encode(text: &str, team: bool) -> Vec<u8> {
    // JavaScript slices at 240 UTF-16 units. Keep complete Unicode scalars
    // while respecting that wire bound, including non-BMP input.
    let mut units = 0;
    let visible = bfe_battle_ui::chat::visible_chat(text);
    let text = visible.trim();
    let end = text
        .char_indices()
        .find_map(|(at, c)| {
            units += c.len_utf16();
            (units > 240).then_some(at)
        })
        .unwrap_or(text.len());
    if text.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case("/report")) {
        // Never hand a private command to a server's public chat handler.
        return serde_json::to_vec(&serde_json::json!({"type":"player-report","text":&text[..end]}))
            .expect("bounded report command");
    }
    if bfe_online::text::player_command(text).is_some() {
        return serde_json::to_vec(&serde_json::json!({"type":"player-command","text":&text[..end]}))
            .expect("bounded player command");
    }
    serde_json::to_vec(&serde_json::json!({"type":"chat","text":&text[..end],"team":team}))
        .expect("bounded chat message")
}

pub fn receive(bytes: &[u8], log: &mut ChatLog, now: f64) -> Result<(), &'static str> {
    #[derive(Deserialize)]
    struct Message {
        sender: String,
        text: String,
        team: bool,
        #[serde(default)]
        admin: bool,
        system: Option<bool>,
        waiting: Option<bool>,
    }
    let message: Message = serde_json::from_slice(bytes).map_err(|_| "invalid chat message")?;
    if message.text.encode_utf16().count() > 240 || message.sender.encode_utf16().count() > 80 {
        return Err("invalid chat message");
    }
    let channel = if message.admin {
        "server"
    } else if message.team {
        "team"
    } else {
        "global"
    };
    // Older servers used the same envelope for operator text and automatic messages.
    // Only recognise their specific wording. A current operator always sends false.
    let automatic = message.system.unwrap_or_else(|| message.sender == "Server" && legacy_notice(&message.text));
    if message.admin && (automatic || message.waiting.is_some()) {
        notice(log, &message.text, now);
    } else {
        log.receive(channel, if message.admin { "" } else { &message.sender }, &message.text, now);
    }
    Ok(())
}

fn legacy_notice(text: &str) -> bool {
    matches!(text,
        "The host is restarting this battle." | "This server is shutting down."
        | "Vote received." | "There is no open vote." | "Vote to kick is off."
        | "Kick vote closed without removing a player." | "Vote passed. The player has left the match."
        | "A vote is underway or the five-minute cooldown is active."
        | "Choose an active non-admin. Three other networks need a player connected for a minute."
        | "You need a minute in this match on a separate network."
        | "Audit log unavailable. Vote cancelled." | "One vote per eligible network from the original roster."
        | "Choose an active player with /players, then /vote kick NUMBER."
        | "Choose a current player number from /players." | "Muted for you on this connection."
        | "Personal mute removed." | "Local moderator access required."
        | "Use /admin kick|silence|restore NUMBER with a current number from /players."
        | "Choose a current non-admin player from /players." | "Audit log unavailable. Action cancelled."
        | "A moderator silenced your chat. You can still report." | "A moderator restored your chat."
        | "Applied to this connection." | "Message withheld. A moderator silenced this connection."
        | "Use /report to list players. Then /report NUMBER aim|vision|abuse|other"
        | "Network reports are unavailable. Omit share for a private report to this server."
        | "Please wait before sending another report." | "No matching player. Refresh the list with /report."
        | "Network report queued. Only the first report for this player in this battle is saved."
        | "Report queued privately for this server's operator." | "Reports are unavailable on this server right now."
    ) || text.starts_with("The host is changing the battle. Next: ")
        || text.starts_with("Players ") && (text.ends_with(". /players PAGE, /mute NUMBER, /unmute NUMBER or /report")
            || text.ends_with(". /report list PAGE or /report NUMBER aim|vision|abuse|other"))
        || text.starts_with("Remove ") && text.contains("from this match? /vote yes or /vote no within 30 seconds.") && text.ends_with(" yes votes needed.")
        || text.starts_with("Kick player ") && text.ends_with(" required. /vote yes or /vote no")
        || text.starts_with("Optional: add share to send the target key, category and game clip to ")
            && text.ends_with(" moderators for 30 days. They can refer it to BFE.")
}

pub fn notice(log: &mut ChatLog, text: &str, now: f64) {
    if log.receive("server", "", text, now).is_none() { return; }
    let Some(last) = log.messages.last_mut() else { return };
    // Numbered roster rows contain a player's own name.
    if last.text.starts_with(|ch: char| ch.is_ascii_digit()) { return; }
    last.system = Some(std::mem::take(&mut last.text));
    relabel(last);
}

pub fn relabel(line: &mut bfe_battle_ui::ChatMessage) {
    let Some(text) = line.system.as_deref() else { return };
    if text == "Battle starts in 1 second ..." {
        line.text = counted!("Battle starts in {n} seconds ...", "Battle starts in {n} second ...", 1);
        return;
    }
    // The slash-command alternatives use literal pipes, also used for plural suffixes.
    if let Some((page, _)) = text.strip_prefix("Players ").and_then(|s| s.split_once(". /report list ")) {
        if let Some((page, pages)) = page.split_once('/') {
            line.text = bfe_render::say!("Players {page}/{pages}. /report list PAGE or /report NUMBER aim|vision|abuse|other", page = page, pages = pages);
            return;
        }
    }
    line.text = bfe_render::hud_model2::message::told(text);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_built_in_chat_notices_follow_the_receivers_language() {
        // Keep language changes local to this test, away from concurrent clients.
        use bfe_render::hud_model2::language;
        if std::env::var_os("BFE_TEST_CHAT_LANGUAGE").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("only_built_in_chat_notices_follow_the_receivers_language")
                .env("BFE_TEST_CHAT_LANGUAGE", "1").output().unwrap();
            let said = String::from_utf8_lossy(&status.stdout);
            // The child's output is captured (it would land inside this program's own lines) and must
            // show exactly its one test passing: a filter that matched nothing would pass as well.
            assert!(status.status.success() && said.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
                    "{said}{}", String::from_utf8_lossy(&status.stderr));
            return;
        }
        let mut log = ChatLog::new();
        receive(br#"{"sender":"VICTORY","text":"Vote received.","team":true}"#, &mut log, 1.).unwrap();
        receive(br#"{"sender":"Host","text":"Vote received.","team":false,"admin":true}"#, &mut log, 2.).unwrap();
        receive(br#"{"sender":"Server","text":"Vote received.","team":false,"admin":true,"system":true}"#, &mut log, 3.).unwrap();
        let restart = "The host is restarting this battle.";
        for (admin, system, text) in [
            (true, None, restart),
            (true, Some(false), restart),
            (false, None, restart),
            (true, Some(true), "The host is changing the battle. Next: VICTORY {name}"),
            (true, None, "This server is shutting down."),
        ] {
            let mut msg = serde_json::json!({"sender":"Server","admin":admin,"team":false,"text":text});
            if let Some(flag) = system { msg["system"] = flag.into(); }
            receive(&serde_json::to_vec(&msg).unwrap(), &mut log, 4.).unwrap();
        }
        let mut received = log;
        let mut log = ChatLog::new();
        log.append_received(&mut received, 17.);
        assert_eq!(log.messages[2].time, 17.);
        assert!(received.messages.is_empty());
        for code in ["fr", "de", "en"] {
            let lang = language::available().find(|lang| lang.code() == code).unwrap();
            language::preview(lang);
            for line in &mut log.messages { relabel(line); }
            assert_eq!(log.messages[0].name, "VICTORY");
            assert_eq!(log.messages[0].text, "Vote received.");
            assert_eq!(log.messages[1].text, "Vote received.");
            assert_eq!(log.messages[2].text, lang.lookup("Vote received.").unwrap_or("Vote received."));
            assert_eq!(log.messages[3].text, lang.lookup(restart).unwrap_or(restart));
            assert_eq!(log.messages[4].text, restart);
            assert_eq!(log.messages[5].text, restart);
            let change = "The host is changing the battle. Next: {title}";
            assert_eq!(log.messages[6].text, lang.lookup(change).unwrap_or(change).replace("{title}", "VICTORY {name}"));
            let stop = "This server is shutting down.";
            assert_eq!(log.messages[7].text, lang.lookup(stop).unwrap_or(stop));
        }
    }

    #[test]
    fn invisible_characters_cannot_make_a_private_command_public() {
        for (input, kind) in [
            ("/rep\u{200b}ort 12 aim", "player-report"),
            ("/report\u{2028}12 aim", "player-report"),
            ("\u{2066}/mute 5", "player-command"),
        ] {
            let body: serde_json::Value = serde_json::from_slice(&encode(input, false)).unwrap();
            assert_eq!(body["type"], kind);
        }
    }

    #[test]
    fn reports_never_use_the_public_or_team_chat_envelope() {
        for team in [true,false] {
            let body: serde_json::Value = serde_json::from_slice(&encode("  /REPORT 12 aim ",team)).unwrap();
            assert_eq!(body["type"], "player-report");
            assert!(body.get("team").is_none());
        }
    }

    #[test]
    fn room_commands_never_use_the_public_or_team_chat_envelope() {
        for line in ["/players", "/mute 5", " /UNMUTE 5", "/admin kick 17", "/vote yes"] {
            let msg: serde_json::Value = serde_json::from_slice(&encode(line, true)).unwrap();
            assert_eq!(msg["type"], "player-command");
            assert!(msg.get("team").is_none());
        }
    }

    #[test]
    fn browser_chat_envelope_preserves_channels_and_unicode_bounds() {
        let bytes = encode(&"😀".repeat(121), true);
        let message: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(message["type"], "chat");
        assert_eq!(message["team"], true);
        assert_eq!(
            message["text"].as_str().unwrap().encode_utf16().count(),
            240
        );
        let mut log = ChatLog::new();
        receive(
            br#"{"type":"chat","sender":"Peer","text":"hello","team":true}"#,
            &mut log,
            100.,
        )
        .unwrap();
        receive(
            br#"{"type":"chat","sender":"Server","text":"notice","team":false,"admin":true}"#,
            &mut log,
            200.,
        )
        .unwrap();
        assert_eq!(log.messages[0].formatted_line(), "[TEAM] Peer: hello");
        assert_eq!(log.messages[1].formatted_line(), "[SERVER] notice");
        assert!(receive(
            br#"{"type":"chat","sender":"Peer","text":"hello"}"#,
            &mut log,
            300.
        )
        .is_err());
    }
}
