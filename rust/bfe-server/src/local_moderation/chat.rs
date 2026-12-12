use super::{active, code, Room};
use crate::{players, review::private, udp_server::UdpGameServer, world_worker::NativeWorldHost};
use serde_json::json;
use std::collections::HashSet;

pub(super) fn fold(text: &str) -> String {
    let mut out = String::new();
    let mut last = None;
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            '0' | 'о' => 'o',
            '1' | 'і' => 'i',
            '3' | 'е' => 'e',
            '4' | '@' | 'а' => 'a',
            '5' | '$' => 's',
            '7' => 't',
            'с' => 'c',
            'р' => 'p',
            'х' => 'x',
            'у' => 'y',
            _ => c,
        };
        if last != Some(c) {
            out.push(c);
            last = Some(c);
        }
    }
    out
}

fn invisible(c: char) -> bool {
    bfe_online::text::is_hidden_control(c)
        || matches!(c, '\u{ad}' | '\u{180e}' | '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

impl Room {
    pub(super) fn mask(&self, text: &str) -> String {
        let clean: String = text.chars().filter(|c| !invisible(*c)).collect();
        if self.words.is_empty() {
            return clean;
        }
        let mut out = String::with_capacity(clean.len());
        let mut start = 0;
        for (at, ch) in clean
            .char_indices()
            .chain(std::iter::once((clean.len(), ' ')))
        {
            if ch.is_alphanumeric() || matches!(ch, '@' | '$') {
                continue;
            }
            let word = &clean[start..at];
            if !word.is_empty() && self.words.contains(&fold(word)) {
                out.extend(word.chars().map(|_| '*'));
            } else {
                out.push_str(word);
            }
            if at < clean.len() {
                out.push(ch);
            }
            start = at + ch.len_utf8();
        }
        out
    }

    pub(crate) fn name<'a>(&self, text: &str, taken: impl Iterator<Item = &'a str>) -> String {
        let base = players::clean(&self.mask(text), 24);
        let mut used: HashSet<_> = taken.map(str::to_lowercase).collect();
        used.extend(["server".into(), "admin".into(), "system".into()]);
        let mut name = base.trim().to_owned();
        for n in 2.. {
            if !used.contains(&name.to_lowercase()) {
                break;
            }
            let suffix = format!(" #{n}");
            name = base.chars().take(24 - suffix.len()).collect();
            name.push_str(&suffix);
        }
        name
    }
}

fn list(u: &mut UdpGameServer, sender: &str, now: f64, page: Option<&str>) {
    let participant = &mut u.peers.get_mut(sender).unwrap().controls;
    if now < participant.list_at {
        return;
    }
    participant.list_at = now + 2_000.;
    let mut rows: Vec<_> = u
        .peers
        .iter()
        .filter(|(key, _)| key.as_str() != sender)
        .map(|(_, peer)| (code(peer), peer.peer.name.clone()))
        .collect();
    rows.sort_unstable();
    let pages = rows.len().div_ceil(5).max(1);
    let page = page
        .and_then(|p| p.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, pages);
    private(
        u,
        sender,
        &format!("Players {page}/{pages}. /players PAGE, /mute NUMBER, /unmute NUMBER or /report"),
    );
    for (id, name) in rows.iter().skip((page - 1) * 5).take(5) {
        private(u, sender, &format!("{id}  {name}"));
    }
}

fn personal(u: &mut UdpGameServer, id: &str, args: &[&str], mute: bool) {
    let target = match args {
        [n] => n.parse::<u32>().ok(),
        _ => None,
    };
    let Some(number) = target.filter(|n| u.peers.iter().any(|(key, p)| key != id && code(p) == *n))
    else {
        private(u, id, "Choose a current player number from /players.");
        return;
    };
    // Never retain unbounded codes as new players arrive.
    let active: HashSet<_> = u.peers.values().map(code).collect();
    let muted = &mut u.peers.get_mut(id).unwrap().controls.muted;
    muted.retain(|n| active.contains(n));
    if mute {
        muted.insert(number);
    } else {
        muted.remove(&number);
    }
    private(
        u,
        id,
        if mute {
            "Muted for you on this connection."
        } else {
            "Personal mute removed."
        },
    );
}

fn admin(u: &mut UdpGameServer, id: &str, args: &[&str]) {
    if !u.room.rules.admin(id) {
        private(u, id, "Local moderator access required.");
        return;
    }
    let [verb @ ("kick" | "silence" | "restore"), number] = args else {
        private(
            u,
            id,
            "Use /admin kick|silence|restore NUMBER with a current number from /players.",
        );
        return;
    };
    let Some(target) = super::target(u, id, number) else {
        private(u, id, "Choose a current non-admin player from /players.");
        return;
    };
    if !super::audit(verb, &target, format!("moderator {id} connection {number}")) {
        private(u, id, "Audit log unavailable. Action cancelled.");
        return;
    }
    if *verb == "kick" {
        u.kick(&target, "Removed by a local moderator.");
    } else {
        let mute = *verb == "silence";
        u.peers.get_mut(&target).unwrap().controls.silenced = mute;
        private(
            u,
            &target,
            if mute {
                "A moderator silenced your chat. You can still report."
            } else {
                "A moderator restored your chat."
            },
        );
    }
    private(u, id, "Applied to this connection.");
}

/// Both game loops use the same command and recipient rules. The caller has
/// already handled private reports. Commands never reach a chat broadcast.
pub(crate) fn route(
    u: &mut UdpGameServer,
    world: &NativeWorldHost,
    now: f64,
    id: &str,
    text: &str,
    team: bool,
) {
    let Some(sender) = u.peers.get(id) else {
        return;
    };
    if !sender.session.started && sender.sitting_out.is_none() {
        return;
    }
    if let Some(command) = bfe_online::text::player_command(text) {
        let args: Vec<_> = text.split_whitespace().skip(1).collect();
        match command {
            "/players" => list(u, id, now, args.first().copied()),
            "/mute" | "/unmute" => personal(u, id, &args, command == "/mute"),
            "/admin" => admin(u, id, &args),
            "/vote" => super::vote::command(u, id, now, &args),
            _ => {}
        }
        return;
    }
    if sender.controls.silenced {
        private(
            u,
            id,
            "Message withheld. A moderator silenced this connection.",
        );
        return;
    }
    let live_view = sender.watching && sender.sitting_out.is_none();
    let playing = active(sender);
    if team && !playing {
        return;
    }
    let side = world.player_team(id);
    if playing && side.is_none() {
        return;
    }
    let text = u.room.mask(text);
    if text.trim().is_empty() {
        return;
    }
    let message = json!({"type":"chat", "sender":sender.peer.name, "text":text, "team":team});
    let number = code(sender);
    let recipients: Vec<_> = u
        .peers
        .iter()
        .filter(|(peer, state)| {
            if state.controls.muted.contains(&number) {
                return false;
            }
            // A live observer sees both teams. Keep their commentary out of the match.
            if live_view && !(state.watching && state.sitting_out.is_none()) {
                return false;
            }
            if team {
                active(state) && world.player_team(peer) == side
            } else {
                state.session.started || state.sitting_out.is_some()
            }
        })
        .map(|(peer, _)| peer.clone())
        .collect();
    for peer in recipients {
        u.send_events(&peer, &message);
    }
}
