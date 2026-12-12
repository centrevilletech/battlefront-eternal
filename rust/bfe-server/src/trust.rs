//! Online admission policy. Nothing on the simulation or transport thread needs HTTP or disk.
use crate::{bans::Snapshot, config::ServerConfig};
use bfe_online::rendezvous::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outage {
    #[default]
    Continue,
    RequireFresh,
}

/// Flat keys in config.json. Omitted fields keep existing servers unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Moderation {
    pub moderation_network: String,
    pub share_reports: bool,
    pub verified_only: bool,
    pub minimum_account_days: u32,
    pub minimum_standing_days: u32,
    pub ban_outage_policy: Outage,
}

pub(crate) const SETTINGS: [&str; 6] = [
    "moderationNetwork",
    "shareReports",
    "verifiedOnly",
    "minimumAccountDays",
    "minimumStandingDays",
    "banOutagePolicy",
];

impl Moderation {
    pub(crate) fn read(
        obj: &serde_json::Map<String, Value>,
        record: bool,
        global: bool,
    ) -> Result<Self, String> {
        let values = SETTINGS
            .into_iter()
            .filter_map(|k| {
                obj.get(k)
                    .filter(|v| !v.is_null())
                    .map(|v| (k.to_string(), v.clone()))
            })
            .collect();
        let cfg: Self = serde_json::from_value(Value::Object(values))
            .map_err(|e| format!("Invalid moderation settings {e}. Expected moderationNetwork (text), shareReports and verifiedOnly (boolean), minimumAccountDays and minimumStandingDays (whole days), banOutagePolicy (continue or requireFresh)."))?;
        let network = cfg.moderation_network.as_str();
        if !network.is_empty()
            && (!(2..=32).contains(&network.len())
                || !network.as_bytes()[0].is_ascii_lowercase()
                || !network
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                || matches!(network, "local" | "global"))
        {
            return Err("Invalid moderationNetwork. Use a 2 to 32 character network ID starting with a lowercase letter.".into());
        }
        if (cfg.share_reports || cfg.verified_only) && network.is_empty() {
            return Err("shareReports and verifiedOnly require a moderationNetwork.".into());
        }
        if cfg.share_reports && !record {
            return Err("shareReports requires recordPlayers.".into());
        }
        let days = cfg.minimum_account_days.max(cfg.minimum_standing_days);
        if days > 3650 || (days > 0 && !cfg.verified_only) {
            return Err("minimumAccountDays and minimumStandingDays require verifiedOnly and allow 0 to 3650 days.".into());
        }
        if cfg.ban_outage_policy == Outage::RequireFresh && !global && network.is_empty() {
            return Err("requireFresh needs honorGlobalBans or a moderationNetwork.".into());
        }
        Ok(cfg)
    }

    pub(crate) fn request(&self, global: bool) -> Value {
        json!({"network":self.moderation_network,"rules":{
            "verifiedOnly":self.verified_only, "minimumAccountDays":self.minimum_account_days,
            "minimumStandingDays":self.minimum_standing_days, "honorGlobalBans":global
        }})
    }

    pub fn check_online(&self, accepted: bool) -> Result<(), String> {
        if !accepted
            && (!self.moderation_network.is_empty()
                || self.ban_outage_policy == Outage::RequireFresh)
        {
            return Err("Network moderation and requireFresh need onlineNoticeAccepted or BFE_ACCEPT_ONLINE=1.".into());
        }
        Ok(())
    }
}

pub(crate) fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

#[derive(Clone, Default)]
pub(crate) struct Access {
    pub(crate) rules: Moderation,
    server: String,
    destination: Option<crate::delivery::Destination>,
    global_required: bool,
    waiting: bool,
    pub(crate) global: Option<Arc<Snapshot>>,
    pub(crate) network: Option<Arc<Snapshot>>,
}

impl Access {
    pub(crate) fn starting(config: &ServerConfig) -> Self {
        Self {
            rules: config.moderation.clone(),
            global_required: config.online_notice_accepted && config.honor_global_bans,
            waiting: config.online_notice_accepted
                && (config.honor_global_bans || !config.moderation.moderation_network.is_empty()),
            ..Default::default()
        }
    }

    pub(crate) fn ready(
        config: &ServerConfig,
        server: &str,
        global: Option<Arc<Snapshot>>,
        network: Option<Arc<Snapshot>>,
    ) -> Self {
        Self {
            waiting: false,
            server: server.into(),
            destination: config.moderation.share_reports.then(|| {
                crate::delivery::Destination::new(
                    &config.moderation.moderation_network,
                    server,
                    &config.master,
                )
            }),
            global,
            network,
            ..Self::starting(config)
        }
    }

    pub(crate) fn sharing(&self, now: Duration) -> Option<&crate::delivery::Destination> {
        self.destination.as_ref().filter(|_| self.member(now))
    }

    pub(crate) fn member(&self, now: Duration) -> bool {
        self.network
            .as_ref()
            .is_some_and(|f| f.valid(now) && f.member)
    }

    /// An outage can pause admission. It never counts as a finding against
    /// an already connected player. A signed, current decision can evict.
    pub(crate) fn refusal(&self, player: &str, connected: bool, now: Duration) -> Option<Refusal> {
        let global = self.global.as_ref().filter(|s| s.valid(now));
        let network = self.network.as_ref().filter(|s| s.valid(now) && s.member);
        if self.global_required && global.is_some_and(|s| s.banned(player, now)) {
            return Some(Refusal::Official);
        }
        if network.is_some_and(|s| s.banned(player, now)) {
            return Some(Refusal::Network);
        }
        let stale = (self.global_required && global.is_none())
            || (!self.rules.moderation_network.is_empty() && network.is_none());
        if !connected
            && (self.waiting
                || (stale && self.rules.ban_outage_policy == Outage::RequireFresh)
                || (self.rules.verified_only && network.is_none()))
        {
            return Some(Refusal::Unavailable);
        }
        if self.rules.verified_only {
            if let Some(feed) = network {
                let hash = digest(&format!("BFE/eligible/1\n{}\n{}", self.server, player));
                if !feed.eligible.contains(&hash) {
                    return Some(Refusal::Membership);
                }
            }
        }
        None
    }
}
