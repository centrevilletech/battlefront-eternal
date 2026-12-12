//! Optional server-declared policy. A listing is descriptive. Actual
//! membership decisions use the signed proof at the game port.
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModerationInfo {
    pub network: String,
    pub verified_only: bool,
    pub minimum_account_days: u32,
    pub minimum_standing_days: u32,
    pub share_reports: bool,
}

impl ModerationInfo {
    fn valid(&self) -> bool {
        let id = &self.network;
        (2..=32).contains(&id.len())
            && id.as_bytes()[0].is_ascii_lowercase()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !matches!(id.as_str(), "global" | "local")
            && self.minimum_account_days <= 3650
            && self.minimum_standing_days <= 3650
            && (self.verified_only
                || (self.minimum_account_days == 0 && self.minimum_standing_days == 0))
    }

    pub fn notice(&self) -> String {
        let mut notice = format!("Network {}.", self.network);
        if self.verified_only {
            notice.push_str(" Verified BFE account required.");
            for (name, days) in [
                ("Account age", self.minimum_account_days),
                ("Good standing", self.minimum_standing_days),
            ] {
                if days > 0 {
                    notice.push_str(&format!(
                        " {name} of at least {days} day{}.",
                        if days == 1 { "" } else { "s" }
                    ));
                }
            }
        }
        if self.share_reports {
            notice.push_str(" Shared reports include a movement clip.");
        }
        notice
    }
}

pub(super) fn read<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<ModerationInfo>, D::Error> {
    let raw = serde_json::Value::deserialize(input)?;
    Ok(serde_json::from_value(raw)
        .ok()
        .filter(ModerationInfo::valid))
}

#[cfg(test)]
mod tests {
    use super::super::ServerEntry;
    use serde_json::json;

    #[test]
    fn the_policy_is_descriptive_and_invalid_extensions_leave_the_server_visible() {
        let mut entry = json!({"name":"Test","moderation":{"network":"blue", "verifiedOnly":true,"minimumAccountDays":7,
            "minimumStandingDays":1,"shareReports":true}});
        let parsed = serde_json::from_value::<ServerEntry>(entry.clone()).unwrap();
        let policy = parsed.moderation.unwrap();
        let notice = policy.notice();
        for required in ["blue", "Verified BFE", "7 days", "1 day.", "movement clip"] {
            assert!(notice.contains(required));
        }
        for (key, bad) in [
            ("network", json!("<blue>")),
            ("minimumStandingDays", json!(-1)),
            ("verifiedOnly", json!("true")),
            ("shareReports", json!(1)),
        ] {
            let saved = entry["moderation"][key].take();
            entry["moderation"][key] = bad;
            let parsed = serde_json::from_value::<ServerEntry>(entry.clone()).unwrap();
            assert_eq!(parsed.name, "Test");
            assert!(parsed.moderation.is_none());
            entry["moderation"][key] = saved;
        }
    }
}
