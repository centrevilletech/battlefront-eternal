//! Operator choices that affect only this match. All roles come from the
//! handshake. Commands never carry a key, password or administrator token.
mod admission;
mod chat;
mod vote;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use crate::udp_server::ConnectedPeer;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Rules {
    pub admin_keys: Vec<String>,
    pub reserved_admin_slots: usize,
    /// None preserves the existing worldSpectators switch. An explicit
    /// list, even an empty one, can only narrow access to a live world.
    pub world_spectator_keys: Option<Vec<String>>,
    pub vote_to_kick: bool,
    pub idle_kick_seconds: u32,
    pub ping_limit_ms: u32,
    pub blocked_networks: Vec<Block>,
    pub filter_words: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Block {
    pub address: IpAddr,
    pub prefix: u8,
    pub expires: u32,
}

impl Rules {
    pub(crate) fn read(
        value: &serde_json::Value,
        max_players: usize,
        record: bool,
    ) -> Result<Self, String> {
        let rules: Self = serde_json::from_value(value.clone())
            .map_err(|e| format!("Invalid localModeration settings. {e}"))?;
        for keys in [Some(&rules.admin_keys), rules.world_spectator_keys.as_ref()]
            .into_iter()
            .flatten()
        {
            if keys.len() > 64
                || keys.iter().any(|key| !crate::bans::valid_id(key))
                || keys.iter().collect::<HashSet<_>>().len() != keys.len()
            {
                return Err("Use at most 64 distinct lowercase 64-hex public player IDs per localModeration role.".into());
            }
        }
        if rules.reserved_admin_slots > rules.admin_keys.len()
            || rules.reserved_admin_slots >= max_players
        {
            return Err("reservedAdminSlots must leave a public slot and cannot exceed the number of adminKeys.".into());
        }
        if !record && (rules.vote_to_kick || !rules.admin_keys.is_empty()) {
            return Err(
                "Local administrators and voting need recordPlayers for the operator audit log."
                    .into(),
            );
        }
        if !matches!(rules.idle_kick_seconds, 0 | 60..=86_400)
            || !matches!(rules.ping_limit_ms, 0 | 50..=5000)
        {
            return Err("Use 60 to 86400 for idleKickSeconds or 50 to 5000 for pingLimitMs, or 0 to disable each.".into());
        }
        if rules.blocked_networks.len() > 128
            || rules.blocked_networks.iter().any(|block| !block.valid())
        {
            return Err("Each of at most 128 blockedNetworks needs a canonical network address, a nonzero prefix and a positive expiry in Unix seconds.".into());
        }
        if rules.filter_words.len() > 256
            || rules.filter_words.iter().any(|word| {
                word.is_empty()
                    || word.chars().count() > 48
                    || !word.chars().all(char::is_alphanumeric)
            })
        {
            return Err(
                "filterWords accepts up to 256 individual words of 1 to 48 letters or digits."
                    .into(),
            );
        }
        Ok(rules)
    }

    pub(crate) fn admin(&self, key: &str) -> bool {
        self.admin_keys.iter().any(|id| id == key)
    }

    pub(crate) fn viewer(&self, key: &str) -> bool {
        self.world_spectator_keys
            .as_ref()
            .is_none_or(|keys| keys.iter().any(|id| id == key))
    }
}

#[derive(Default)]
pub(crate) struct Room {
    pub(crate) rules: Rules,
    attempts: HashMap<String, admission::Attempts>,
    sweep_at: f64,
    words: HashSet<String>,
    ballot: Option<vote::Ballot>,
    next_vote: f64,
}

impl Room {
    pub(crate) fn configure(&mut self, rules: &Rules) {
        self.rules = rules.clone();
        self.words = rules
            .filter_words
            .iter()
            .map(|word| chat::fold(word))
            .collect();
        // The port and password cooldowns survive map rotation. Votes belong to the old room.
        self.ballot = None;
    }
}

#[derive(Default)]
pub(crate) struct Participant {
    muted: HashSet<u32>,
    silenced: bool,
    list_at: f64,
    last_active: f64,
    look: [f64; 2],
    high_since: Option<f64>,
}

impl Participant {
    pub(crate) fn new(now: f64) -> Self {
        Self {
            last_active: now,
            ..Self::default()
        }
    }

    pub(crate) fn waiting(&mut self, now: f64) {
        self.last_active = now;
        self.high_since = None;
    }

    /// Count accepted controls. Snapshot receipts, empty input and chat
    /// keep the connection alive but do not keep a player's slot busy.
    pub(crate) fn input(&mut self, now: f64, look: [f64; 2], action: bool) {
        if action || self.look != look {
            self.last_active = now;
            self.look = look;
        }
    }

    /// The ping limit goes by the round trip this server measured last. A player for whom no new measure comes in keeps
    /// it, and the time he has been above the limit: only a lower measure ends that.
    pub(crate) fn removal(
        &mut self,
        rules: &Rules,
        now: f64,
        link: &bfe_transport::connection::Connection,
    ) -> Option<&'static str> {
        if rules.idle_kick_seconds != 0
            && now - self.last_active >= 1000. * f64::from(rules.idle_kick_seconds)
        {
            return Some("Removed for inactivity.");
        }
        if rules.ping_limit_ms != 0
            && link.rtt.is_finite() && link.rtt > f64::from(rules.ping_limit_ms)
        {
            if now - *self.high_since.get_or_insert(now) >= 30_000. {
                return Some("Latency above this server's limit for 30 seconds.");
            }
        } else {
            self.high_since = None;
        }
        None
    }
}

fn active(peer: &ConnectedPeer) -> bool {
    peer.session.started && !peer.watching && peer.sitting_out.is_none()
}

fn code(peer: &ConnectedPeer) -> u32 {
    peer.session.review.code
}

pub(crate) use chat::route;
pub(crate) use vote::expire;

fn target(server: &crate::udp_server::UdpGameServer, actor: &str, number: &str) -> Option<String> {
    let id = number.parse::<u32>().ok()?;
    server
        .peers
        .iter()
        .find(|(key, p)| key.as_str() != actor && code(p) == id && !server.room.rules.admin(key))
        .map(|(key, _)| key.clone())
}

fn audit(action: &str, target: &str, reason: String) -> bool {
    crate::players::try_note(crate::players::Event::Moderation {
        action: format!("local-{action}"),
        target: target.to_owned(),
        reason,
    })
}
