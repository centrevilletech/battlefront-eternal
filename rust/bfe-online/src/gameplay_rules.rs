//! The optional gameplay rules a host may turn on. Every one is off until the host turns it on
//! and is part of the battle query, which each player reads before loading the battle.
//! The server page, `config.json`, playlist entries and the server browser all go
//! through [`Rule::ALL`].
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Rule {
    /// Controller players may have the right stick slowed over a visible enemy. Each player's
    /// own option still turns it off, and hits are decided as always.
    #[serde(rename = "padAimAssist")]
    ControllerAimAssist,
}

/// The rules a host turned on for every battle.
pub type Rules = BTreeSet<Rule>;
/// One playlist entry's own choice of some rules, on or off.
pub type Overrides = BTreeMap<Rule, bool>;

impl Rule {
    pub const ALL: [Rule; 1] = [Rule::ControllerAimAssist];

    /// Its name in `config.json`, in a playlist entry, in the host settings and in the battle query.
    pub const fn key(self) -> &'static str {
        match self {
            Rule::ControllerAimAssist => "padAimAssist",
        }
    }

    /// The dedicated server's command line flag, followed by on or off.
    pub const fn flag(self) -> &'static str {
        match self {
            Rule::ControllerAimAssist => "--controller-aim-assist",
        }
    }

    /// Its name in the menus.
    pub const fn label(self) -> &'static str {
        match self {
            Rule::ControllerAimAssist => "Controller Aim Assist",
        }
    }

    /// What it does, for the host.
    pub const fn help(self) -> &'static str {
        match self {
            Rule::ControllerAimAssist => "Slows the right stick over a visible enemy, for controller players who have Aim Assist on. Both games. Hits are decided as always.",
        }
    }
}

/// The rules in force in the battle a query describes: `<key>=1`, and only that.
/// As the battle does, the first value of a repeated key counts.
pub fn in_query(query: &str) -> Rules {
    let fields = bfe_content::mission::Query::parse(query);
    Rule::ALL.into_iter().filter(|rule| fields.get(rule.key()) == "1").collect()
}

/// The host's rules with a playlist entry's own choices over them.
pub fn effective(host: &Rules, entry: Option<&Overrides>) -> Rules {
    Rule::ALL.into_iter().filter(|rule| entry.and_then(|own| own.get(rule)).copied().unwrap_or(host.contains(rule))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_is_on_only_when_the_battle_says_so() {
        for rule in Rule::ALL {
            assert_eq!(serde_json::to_value(rule).unwrap(), rule.key(), "one name everywhere");
            let key = rule.key();
            assert!(in_query(&format!("?map=yard&{key}=1&match=0")).contains(&rule));
            assert!(in_query(&format!("?{key}=%31")).contains(&rule));
            assert!(in_query(&format!("?{key}&{key}=1")).is_empty());
            for off in ["?map=yard".to_string(), format!("?{key}=0&{key}=1"), format!("?{key}=true"), format!("?x{key}=1"), format!("?{key}"), String::new()] {
                assert!(in_query(&off).is_empty(), "{off}");
            }
        }
    }

    #[test]
    fn an_entrys_own_choice_wins_over_the_hosts() {
        let rule = Rule::ControllerAimAssist;
        let (off, on) = (Rules::new(), Rules::from([rule]));
        for host in [&off, &on] {
            assert_eq!(&effective(host, None), host);
            assert_eq!(&effective(host, Some(&Overrides::new())), host);
            assert_eq!(effective(host, Some(&Overrides::from([(rule, true)]))), on);
            assert_eq!(effective(host, Some(&Overrides::from([(rule, false)]))), off);
        }
    }
}
