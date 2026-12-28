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
    value.as_u64().and_then(|generation| u32::try_from(generation).ok())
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

/// Who must act before two copies play together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// This player's copy was prepared by an earlier version than the server's.
    Player,
    /// The server's was.
    Host,
    /// Both are of one generation, so one of the game copies itself differs.
    Either,
}

/// How a player's copy differs from the server's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub act: Act,
    /// The words for the parts that differ.
    pub parts: Vec<&'static str>,
}

/// Compares what two copies tell of themselves ([`describe`]). None when a side tells nothing
/// (a server of an earlier version) or no part differs.
pub fn difference(ours: &Value, server: &Value) -> Option<Difference> {
    let parts: Vec<_> = PARTS
        .iter()
        .filter(|(key, _)| {
            let of = |data: &Value| data["parts"][*key].as_str().map(str::to_owned);
            matches!((of(ours), of(server)), (Some(a), Some(b)) if a != b)
        })
        .map(|(_, words)| *words)
        .collect();
    if parts.is_empty() {
        return None;
    }
    let act = match (generation(&ours["prepared"]), generation(&server["prepared"])) {
        (Some(mine), Some(theirs)) if mine < theirs => Act::Player,
        (Some(mine), Some(theirs)) if mine > theirs => Act::Host,
        _ => Act::Either,
    };
    Some(Difference { act, parts })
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
        assert_eq!(difference(&mine, &of(25, 300).1), None);
        let act = |server| difference(&mine, &server).unwrap();
        assert_eq!(act(of(27, 310).1), Difference { act: Act::Player, parts: vec!["units and weapons"] });
        assert_eq!(act(of(25, 310).1).act, Act::Host);
        assert_eq!(act(of(26, 310).1).act, Act::Either);
        assert_eq!(difference(&mine, &Value::Null), None);
    }
}
