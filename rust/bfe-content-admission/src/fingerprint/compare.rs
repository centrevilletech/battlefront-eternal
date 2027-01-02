//! What tells two players apart whose Battlefront II content digests differ: the preparation
//! generation each copy was made with, and a short digest of each part of the battle. The
//! digest alone decides who plays. These only say who must act, and on what.
use super::{digest, manifest_for_family, manifest_hash};
use bfe_content::{files::Files, GameFamily};
use serde_json::Value;

/// The parts a player is told by name: (key, the words).
const PARTS: [(&str, &str); 6] = [
    ("maps", "maps"),
    ("armies", "units and weapons"),
    ("vehicles", "vehicles"),
    ("bots", "bots"),
    ("shared", "animations"),
    ("rules", "mod rules"),
];

/// The words a [`Difference`] may name.
pub fn part_words() -> impl Iterator<Item = &'static str> {
    PARTS.iter().map(|(_, words)| *words)
}

fn part(row: &str) -> &'static str {
    if row.starts_with("/common/") {
        "shared"
    } else if row.starts_with("/sides/") {
        if row.ends_with("/ai.json") { "bots" } else { "armies" }
    } else if row.starts_with("/maps/") {
        if row.contains("/vehicles/") { "vehicles" } else { "maps" }
    } else if row.starts_with("/scripts/") || matches!(row, "family" | "mission" | "practiceUnit" | "practiceTarget") {
        "maps"
    } else {
        "rules"
    }
}

fn generation(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|generation| u32::try_from(generation).ok()).filter(|&n| n > 0)
}

/// A battle's digest ([`super::hash_for_family`]'s) and what its copy tells of itself beside it:
/// `{"prepared": <generation>, "parts": {<key>: <12 hexadecimal digits>}}`, without `prepared`
/// where no preparation record is held.
pub fn describe(files: &dyn Files, query: &str) -> Result<(String, Value), String> {
    super::FAMILY_DIGESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let rows = manifest_for_family(files, GameFamily::Swbf2, query)?;
    let mut parts = serde_json::Map::new();
    for (key, _) in PARTS {
        let mine: Vec<_> = rows.iter().filter(|(row, _)| part(row) == key).collect();
        let bytes = serde_json::to_vec(&mine).map_err(|e| e.to_string())?;
        parts.insert(key.into(), digest(&bytes)[..12].into());
    }
    let mut data = serde_json::json!({ "parts": parts });
    let record = files.read(bfe_content::layout::SWBF2_PREPARE_STATE_FILE);
    if let Some(generation) = record
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|record| generation(&record["swbf2Version"]))
    {
        data["prepared"] = generation.into();
    }
    Ok((manifest_hash(&rows)?, data))
}

/// What the two copies tell of who must act. Only a copy known to be of an earlier generation than
/// this version's tools is certain to need an update, whatever else differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// This player's copy is out of date.
    Player,
    /// The server's is.
    Host,
    /// Both are.
    Both,
    /// Neither is known to be, and the mods' rules differ.
    Mods,
    /// Nothing tells whose copy changed.
    Unclear,
}

/// How a player's copy differs from the server's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub act: Act,
    /// The words for the parts that differ.
    pub parts: Vec<&'static str>,
}

/// Compares what two copies tell of themselves ([`describe`]), `tools` the generation this version
/// prepares. None when a side tells nothing or no part differs. A part or a generation that is not
/// one [`describe`] writes counts as untold.
pub fn difference(ours: &Value, server: &Value, tools: Option<u32>) -> Option<Difference> {
    let of = |data: &Value, key: &str| {
        let part = data["parts"][key].as_str()?;
        (part.len() == 12 && part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then(|| part.to_owned())
    };
    let differs = |key: &str| matches!((of(ours, key), of(server, key)), (Some(a), Some(b)) if a != b);
    let differing: Vec<_> = PARTS.iter().filter(|(key, _)| differs(key)).collect();
    if differing.is_empty() {
        return None;
    }
    let mods = differs("rules");
    let old = |data: &Value| matches!((generation(&data["prepared"]), tools), (Some(made), Some(tools)) if made < tools);
    let act = match (old(ours), old(server)) {
        // Preparing either game again does not change a mod's rules.
        _ if mods && differing.len() == 1 => Act::Mods,
        (true, true) => Act::Both,
        (true, false) => Act::Player,
        (false, true) => Act::Host,
        (false, false) if mods => Act::Mods,
        (false, false) => Act::Unclear,
    };
    Some(Difference { act, parts: differing.into_iter().map(|(_, words)| *words).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::files::MemFiles;

    fn copy(generation: u32, health: u32) -> MemFiles {
        let mut files = MemFiles::default();
        files.insert("maps/arena/map.json", br#"{"family":"swbf2","missions":{"arena_c":{"sides":{"blue":["pilot"]}}}}"#.to_vec());
        files.insert("sides/blue/units.json", format!(r#"{{"units":{{"pilot":{{"health":{health}}}}}}}"#).into_bytes());
        files.insert(".prepare-swbf2.json", format!(r#"{{"swbf2Version":{generation}}}"#).into_bytes());
        files
    }

    #[test]
    fn a_difference_names_its_part_and_whose_copy_is_older() {
        let of = |generation, health| describe(&copy(generation, health), "?map=arena&mission=arena_c").unwrap();
        let (digest, mine) = of(26, 300);
        assert_eq!(digest, super::super::hash_for_family(&copy(26, 300), GameFamily::Swbf2, "?map=arena&mission=arena_c").unwrap());
        // The generation alone never keeps two copies apart.
        assert_eq!(digest, of(25, 300).0);
        assert_eq!(difference(&mine, &of(25, 300).1, Some(26)), None);
        let act = |mine, server| difference(&of(mine, 300).1, &of(server, 310).1, Some(26)).unwrap();
        assert_eq!(act(25, 26), Difference { act: Act::Player, parts: vec!["units and weapons"] });
        assert_eq!(act(26, 25).act, Act::Host);
        // Two copies of one earlier generation are both out of date.
        assert_eq!((act(22, 22).act, act(22, 25).act), (Act::Both, Act::Both));
        assert_eq!(act(26, 26).act, Act::Unclear);
    }

    // Only what `describe` writes is evidence: anything else in a server's answer names nobody.
    #[test]
    fn an_untold_age_or_a_malformed_answer_blames_nobody() {
        let told = |prepared: Value, armies: &str| serde_json::json!({"prepared": prepared, "parts": {"armies": armies}});
        let ours = told(26.into(), "00112233aabb");
        let act = |server: &Value| difference(&ours, server, Some(26)).map(|difference| difference.act);
        for prepared in [Value::Null, 0.into(), "25".into(), 4_000_000_000_u32.into(), (-1).into()] {
            assert_eq!(act(&told(prepared, "ffeeddccbbaa")), Some(Act::Unclear));
        }
        assert_eq!(difference(&told(Value::Null, "00112233aabb"), &told(26.into(), "ffeeddccbbaa"), Some(26)).unwrap().act, Act::Unclear);
        assert_eq!(difference(&told(22.into(), "00112233aabb"), &told(26.into(), "ffeeddccbbaa"), None).unwrap().act, Act::Unclear);
        let (_, unnumbered) = describe(&copy(0, 300), "?map=arena&mission=arena_c").unwrap();
        assert!(unnumbered.get("prepared").is_none());
        assert_eq!(difference(&unnumbered, &told(26.into(), "ffeeddccbbaa"), Some(26)).unwrap().act, Act::Unclear);
        for part in ["", "ffeeddccbba", "FFEEDDCCBBAA", "a part of text"] {
            assert_eq!(act(&told(22.into(), part)), None);
        }
        assert_eq!(act(&Value::Null), None);
    }

    #[test]
    fn different_mod_rules_ask_about_mods_unless_a_copy_is_old() {
        let told = |prepared: u32, armies: &str, rules: &str| serde_json::json!({"prepared": prepared, "parts": {"armies": armies, "rules": rules}});
        let (a, b) = ("00112233aabb", "ffeeddccbbaa");
        let act = |server: Value| difference(&told(26, a, a), &server, Some(26)).unwrap().act;
        assert_eq!(act(told(26, a, b)), Act::Mods);
        assert_eq!(act(told(26, b, b)), Act::Mods);
        assert_eq!(act(told(22, a, b)), Act::Mods, "an update does not change a mod's rules");
        assert_eq!(act(told(22, b, b)), Act::Host);
    }
}
