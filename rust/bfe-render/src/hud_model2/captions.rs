//! Display-only battle text. Never interpret a substituted value as another field.
use super::language::active;

pub fn caption(english: &str) -> &str {
    active().lookup(english.trim()).unwrap_or(english)
}

pub fn message(english: &str, fields: &[(&str, &str)]) -> String {
    let mut rest = caption(english);
    let mut line = String::with_capacity(rest.len());
    while let Some((before, field)) = rest.split_once('{') {
        let Some((key, tail)) = field.split_once('}') else { break };
        let Some((_, value)) = fields.iter().find(|(name, _)| *name == key) else { break };
        line.push_str(before);
        line.push_str(value);
        rest = tail;
    }
    line.push_str(rest);
    line
}

pub const KILL: [&str; 5] = [
    "{victim} DIED", "{victim} KILLED HIMSELF", "{killer} KILLED TEAMMATE {victim}",
    "{killer} KILLED {victim}", "{killer} defeated {victim}",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_names_are_not_messages_or_format_strings() {
        assert_eq!(message(KILL[3], &[("killer", "{victim}"), ("victim", "DEFEAT")]), "{victim} KILLED DEFEAT");
    }
}
