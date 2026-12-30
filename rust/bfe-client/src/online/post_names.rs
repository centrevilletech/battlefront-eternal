//! The names a player reads for a battle's command posts: on the spawn
//! screen, the maps, and the capture messages. Never the post's system name
//! (`cp3`, `con_cp1a`).
//!
//! - Battlefront (2004): the post's own `displayName` from the map data
//!   ("PALACE", "REAR FLANK"), already in the language of the player's copy.
//! - Battlefront II (2005), a shipped map: the post's place name from
//!   `post_names_2005.tsv` ("Cantina", "Hangar 10"), in Classic and
//!   Enhanced alike. The original spawn map prints only numbers; players
//!   asked for names.
//! - Battlefront II, other posts: the display name or the world's localized
//!   place name, then the game's own number if neither is supplied. The
//!   number is the post's own HUD index property; a post without one takes
//!   the lowest number still free, in the mission's order. Messages and
//!   captions read "Command Post 3", the game's own word in the player's
//!   language, and the map prints the number where the post asks for it.
//! - A post the data leaves unnamed (a mod map, a 2004 post whose name is
//!   only its system name): the words of its key when it has any
//!   (`cp_cantina` -> "CANTINA"), else "COMMAND POST n", numbered in the
//!   mission's order.
//!
//! Everything here is read from the battle's content, the same on every
//! client, so every player of a battle reads the same names. Nothing here
//! feeds the simulation.

use bfe_family::GameFamily;

/// What the map data says about one post, in the mission's order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PostFacts {
    /// The post's object name (its system name).
    pub name: String,
    /// The player-facing name, when there is one.
    pub display: String,
    /// The editor label (often the system name again).
    pub label: String,
    /// The 2005 post's HUD index property, when it has one.
    pub index: Option<u32>,
    /// Whether the 2005 map prints the post's number (its HUDIndexDisplay).
    pub show_index: bool,
}

/// One post's names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostName {
    /// The full name: spawn screen caption, capture messages.
    pub title: String,
    /// The text the battle maps print beside the post's icon (may be empty).
    pub map: String,
    /// The number printed by the 2005 expanded map when requested.
    pub number: Option<u32>,
}

/// The 2005 HUD index property (its name's hash, as the prepared data keeps it).
pub const HUD_INDEX_KEY: &str = "66bcdaea";

/// The 2005 language tables' "Command Post" (the spawn map's legend word).
pub const COMMAND_POST_2005: &str = "7e64bc51";

/// The 2005 language tables' own line for a capture message the 2004 tables
/// key by name: "%s captured the %s", "%s lost the %s".
pub fn template_2005(key: &str) -> &'static str {
    match key {
        "game.infomsg.captured" => "dd279cfc",
        "game.infomsg.lost" => "ae1ec790",
        _ => "",
    }
}

/// The place names of every post of the shipped 2005 maps (`map`, post
/// object name, name), the same in every mode that uses the post.
const NAMES_2005: &str = include_str!("post_names_2005.tsv");

/// A shipped 2005 post's place name (English in every language).
pub fn name_2005(map: &str, post: &str) -> Option<&'static str> {
    NAMES_2005
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut cols = line.split('\t');
            Some((cols.next()?, cols.next()?, cols.next()?))
        })
        .find(|(m, p, _)| m.eq_ignore_ascii_case(map) && p.eq_ignore_ascii_case(post))
        .map(|(_, _, name)| name)
        .filter(|name| !name.trim().is_empty())
}

/// Each post's names on `map`. `word` is the game's own "Command Post" in
/// the player's language.
pub fn post_names(family: GameFamily, map: &str, posts: &[PostFacts], word: &str) -> Vec<PostName> {
    let word = word.trim();
    let word = if word.is_empty() { "Command Post" } else { word };
    match family {
        GameFamily::Swbf2 => {
            // A shipped map's captions are place names, so nothing competes with
            // the game's own numbers there: the index, else the mission order from zero.
            let shipped = posts.iter().all(|p| !p.show_index || name_2005(map, &p.name).is_some());
            numbered(posts)
            .into_iter()
            .zip(posts)
            .enumerate()
            .map(|(at, (number, post))| {
                let shown = post.show_index.then(|| if shipped { post.index.unwrap_or(at as u32) } else { number });
                if let Some(name) = name_2005(map, &post.name)
                    .or_else(|| has_words(&post.display).then(|| post.display.trim()))
                {
                    PostName { number: shown, title: name.to_string(), map: name.to_string() }
                } else {
                    PostName {
                        number: shown,
                        title: format!("{word} {number}"),
                        map: if post.show_index { number.to_string() } else { String::new() },
                    }
                }
            })
            .collect()
        }
        _ => posts
            .iter()
            .enumerate()
            .map(|(at, post)| {
                let title = if has_words(&post.display) {
                    post.display.trim().to_string()
                } else {
                    let words = key_words(&post.name);
                    if words.is_empty() { format!("{} {}", word.to_uppercase(), at + 1) } else { words }
                };
                PostName { number: None, map: title.clone(), title }
            })
            .collect(),
    }
}

/// The 2005 numbers: a post's own index, else the lowest number no post
/// holds yet, given out in the mission's order.
fn numbered(posts: &[PostFacts]) -> Vec<u32> {
    let mut taken: Vec<u32> = posts.iter().filter_map(|p| p.index).filter(|&n| n > 0).collect();
    let mut next = 1;
    posts
        .iter()
        .map(|post| match post.index.filter(|&n| n > 0) {
            Some(n) => n,
            None => {
                while taken.contains(&next) {
                    next += 1;
                }
                taken.push(next);
                next
            }
        })
        .collect()
}

/// Parts of a post key that only say what kind of object it is or which mode
/// it belongs to.
const SYSTEM_WORDS: &[&str] = &[
    "cp", "cps", "con", "conquest", "ctf", "tdm", "hunt", "cam", "camp", "campaign", "xl", "obj", "eli", "ass", "inviso",
    "death", "capture", "flg", "flag", "controlzone", "com", "bldg", "invisible", "untakeable", "post", "spawn", "team",
    "npc", "npccp", "holo", "the", "home", "off", "def", "att",
];

/// The words of a post key, in capitals, without the parts that only name
/// the object's kind or its mode, numbers, and fragments too short or
/// without a vowel to be a word: `cp_cantina` -> "CANTINA",
/// `warroom_cp` -> "WARROOM", `cp4con` -> "".
pub fn key_words(key: &str) -> String {
    tokens(key)
        .into_iter()
        .filter(|t| t.chars().all(|c| c.is_ascii_alphabetic()))
        .filter(|t| t.len() >= 3 && t.chars().any(|c| "aeiouy".contains(c)))
        .filter(|t| !SYSTEM_WORDS.contains(&t.as_str()))
        .map(|t| t.to_uppercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Key parts that never make a name on their own: object kinds and mode tags.
const KIND_WORDS: &[&str] = &["cp", "cps", "con", "ctf", "tdm", "cam", "xl", "obj", "eli", "ass", "inviso", "flg", "com", "bldg", "npc", "npccp", "team"];

/// Whether a data name holds at least one real word, in any language (not
/// only a system key such as `TS1`, `NPCCP1` or `CP1CON`). Ordinary words
/// count here ("CAMP", "TEMPLE"), even when they are the key's own.
fn has_words(text: &str) -> bool {
    tokens(text).iter().any(|t| {
        t.chars().all(char::is_alphabetic)
            && t.chars().count() >= 3
            && t.chars().any(|c| !c.is_ascii() || "aeiouy".contains(c))
            && !KIND_WORDS.contains(&t.as_str())
    })
}

/// A key cut where letters meet digits, at separators and at a lower-case
/// letter followed by a capital, in lower case.
fn tokens(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in key.chars() {
        let cut = match prev {
            _ if !c.is_alphanumeric() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                prev = None;
                continue;
            }
            Some(p) => (p.is_ascii_digit() != c.is_ascii_digit()) || (p.is_lowercase() && c.is_uppercase()),
            None => false,
        };
        if cut && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.extend(c.to_lowercase());
        prev = Some(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn localized<'a>(strings: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    let id = bfe_render::hud_model2::catalog::text_id(key);
    strings.get(format!("{id:08x}"))?.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// A port can shorten the world ID while keeping the original level keys.
/// Only expand an abbreviation when the map title supplies a planet, the
/// world number agrees and the table names the entire set of posts.
fn original_level(map: &str, world: &str, posts: &[PostFacts], strings: &serde_json::Value) -> Option<String> {
    let stem = world.trim_end_matches(|c: char| c.is_ascii_digit());
    let suffix = &world[stem.len()..];
    if stem.len() < 2 || suffix.is_empty() || posts.len() < 2 {
        return None;
    }
    let (planet, _) = localized(strings, &format!("mapname.name.{map}"))?.split_once(':')?;
    let planet = planet.trim().to_ascii_lowercase();
    let mut letters = planet.bytes();
    let mut short = stem.bytes().map(|b| b.to_ascii_lowercase());
    if letters.next() != short.next() || !short.all(|b| letters.any(|c| c == b)) {
        return None;
    }
    // The level can use the full planet name or its three-letter code.
    for prefix in [planet.as_str(), planet.get(..3)?] {
        let level = format!("{prefix}{suffix}");
        if posts.iter().all(|p| localized(strings, &format!("level.{level}.{}", p.name)).is_some_and(has_words)) {
            return Some(level);
        }
    }
    None
}

/// Prefer explicit names and the world's own language keys. Never use
/// an editor label here, as it can still name the post it was copied from.
pub fn localize_2005(posts: &mut [PostFacts], map: &str, world: &str, strings: &serde_json::Value) {
    if world.is_empty() {
        return;
    }
    let place = |level: &str, post: &PostFacts| {
        localized(strings, &format!("level.{level}.{}", post.name)).filter(|s| has_words(s))
    };
    let original = if posts.iter().any(|p| has_words(&p.display) || place(world, p).is_some()) {
        None
    } else {
        original_level(map, world, posts, strings)
    };
    for post in posts {
        if !post.name.is_empty() && !has_words(&post.display) {
            if let Some(name) = place(original.as_deref().unwrap_or(world), post) {
                post.display = name.to_owned();
            }
        }
    }
}

/// The facts of one post descriptor of the battle world (`commandPosts[i]`).
pub fn facts(desc: &bfe_content::Value) -> PostFacts {
    let text = |key: &str| desc.get(key).and_then(bfe_content::Value::as_str).unwrap_or("").to_string();
    let mut facts = PostFacts { name: text("name"), display: text("displayName"), label: text("label"), index: None, show_index: false };
    for pair in desc.get("properties").and_then(bfe_content::Value::as_array).unwrap_or(&[]) {
        let Some(pair) = pair.as_array() else { continue };
        let (Some(key), Some(value)) = (pair.first().and_then(bfe_content::Value::as_str), pair.get(1).and_then(bfe_content::Value::as_str)) else {
            continue;
        };
        let number = value.trim().parse::<i32>().ok();
        if key.eq_ignore_ascii_case(HUD_INDEX_KEY) {
            facts.index = number.and_then(|n| u32::try_from(n).ok());
        } else if key.eq_ignore_ascii_case("HUDIndexDisplay") {
            facts.show_index = number.is_some_and(|n| n != 0);
        }
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(name: &str, display: &str, index: Option<u32>, show: bool) -> PostFacts {
        PostFacts { name: name.into(), display: display.into(), label: name.to_uppercase(), index, show_index: show }
    }

    #[test]
    fn a_2004_post_reads_its_own_name() {
        let names = post_names(GameFamily::Swbf1, "nab2", &[post("cp2", "PALACE", None, false), post("cp4", "REAR FLANK", None, false), post("cp5", "BETA1", None, false)], "COMMAND POST");
        assert_eq!(names.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), ["PALACE", "REAR FLANK", "BETA1"]);
        assert_eq!(names[1].map, "REAR FLANK", "the 2004 maps print the same name");
    }

    #[test]
    fn a_system_name_is_never_shown() {
        let names = post_names(
            GameFamily::Swbf1,
            "nab2",
            &[post("ts5", "TS1", None, false), post("npccp1", "NPCCP1", None, false), post("", "", None, false), post("cp_cantina", "", None, false), post("warroom_cp", "CP2", None, false)],
            "COMMAND POST",
        );
        let titles: Vec<_> = names.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["COMMAND POST 1", "COMMAND POST 2", "COMMAND POST 3", "CANTINA", "WARROOM"]);
    }

    #[test]
    fn a_real_name_stays_even_when_it_is_an_ordinary_word_or_another_language() {
        // Endor's CAMP, Yavin's TEMPLE (also its key), a French copy's name, a
        // mod's label that is only its key.
        let names = post_names(
            GameFamily::Swbf1,
            "nab2",
            &[post("cp6", "CAMP", None, false), post("temple", "TEMPLE", None, false), post("cp3", "ENTRÉE", None, false), post("cp1con", "CP1CON", None, false)],
            "POSTE DE COMMANDEMENT",
        );
        let titles: Vec<_> = names.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["CAMP", "TEMPLE", "ENTRÉE", "POSTE DE COMMANDEMENT 4"]);
    }

    #[test]
    fn a_shipped_2005_post_reads_its_place_name_in_every_mode() {
        let names = post_names(
            GameFamily::Swbf2,
            "pol1",
            &[post("cp2con", "", Some(3), true), post("CP5Con", "", Some(1), true), post("cp9", "", None, true)],
            "Command Post",
        );
        assert_eq!(names[0], PostName { number: Some(3), title: "Medical Bay".into(), map: "Medical Bay".into() });
        assert_eq!(names[1].title, "Docking Control", "the table is read whatever the key's case");
        assert_eq!(names[2], PostName { number: Some(2), title: "Command Post 2".into(), map: "2".into() }, "a post the table lacks keeps its number");
        assert_eq!(name_2005("tat2", "cp3"), Some("Cantina"));
        assert_eq!(name_2005("uta1", "con_cp5"), Some("Hangar 10"));
        assert_eq!(name_2005("spa3", "cp1"), Some("Republic Hangar"));
    }

    #[test]
    fn a_post_change_reads_in_the_games_own_words() {
        use crate::online::hud::{post_change_line, PostChange};
        let change = |captured| PostChange { sequence: 0, tick: 0, team: 2, captured, post: "Medical Bay".into() };
        let tables_2005: std::collections::HashMap<String, String> =
            [("dd279cfc", "%s captured the %s"), ("ae1ec790", "%s lost the %s")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        assert_eq!(post_change_line(&tables_2005, &change(true), "CIS"), "CIS captured the Medical Bay");
        assert_eq!(post_change_line(&tables_2005, &change(false), "Republic"), "Republic lost the Medical Bay");
        let tables_2004: std::collections::HashMap<String, String> =
            [("game.infomsg.captured", "%s CAPTURED THE %s")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        assert_eq!(post_change_line(&tables_2004, &change(true), "CIS"), "CIS CAPTURED THE Medical Bay");
    }

    #[test]
    fn the_2005_table_holds_short_real_names() {
        let rows: Vec<Vec<&str>> = NAMES_2005.lines().filter(|l| !l.starts_with('#')).map(|l| l.split('\t').collect()).collect();
        assert!(rows.len() > 300, "every shipped map's posts are named");
        for row in &rows {
            assert_eq!(row.len(), 3, "map, post, name: {row:?}");
            assert!(has_words(row[2]), "a real name, never a key: {row:?}");
            assert!(row[2].len() <= 30, "short enough for a map label: {row:?}");
            assert_eq!(row[1], row[1].to_lowercase(), "post keys in lower case: {row:?}");
        }
        let mut maps: Vec<&str> = rows.iter().map(|r| r[0]).collect();
        maps.dedup();
        for map in ["cor1", "dag1", "dea1", "end1", "fel1", "geo1", "hot1", "kam1", "kas2", "mus1", "myg1", "nab2", "pol1", "tan1", "tat2", "tat3", "uta1", "yav1", "spa1", "spa3", "spa6", "spa7", "spa8", "spa9"] {
            assert!(maps.contains(&map), "{map} has names");
        }
    }

    #[test]
    fn the_2005_posts_take_the_numbers_the_stock_spawn_map_prints() {
        // Polis Massa Conquest, in the mission's order, and the numbers the
        // stock 2005 spawn screen prints beside them.
        let pol = [("cp2con", 3), ("cp6con", 6), ("cp5con", 1), ("cp4con", 5), ("cp1con", 4), ("cp3con", 2)];
        let posts: Vec<_> = pol.iter().map(|(n, i)| post(n, "", Some(*i), true)).collect();
        let names = post_names(GameFamily::Swbf2, "co2", &posts, "Command Post");
        for ((_, number), name) in pol.iter().zip(&names) {
            assert_eq!(name.map, number.to_string());
            assert_eq!(name.title, format!("Command Post {number}"));
        }
    }

    #[test]
    fn chart_numbers_match_captions_even_when_the_first_post_has_no_index() {
        let posts = [None, Some(2), Some(5), Some(1), Some(4), Some(3), Some(0)]
            .map(|n| post("zone", "", n, true));
        let names = post_names(GameFamily::Swbf2, "custom", &posts, "Poste");
        for (expected, name) in [6, 2, 5, 1, 4, 3, 7].into_iter().zip(names) {
            assert_eq!(name.number, Some(expected));
            assert_eq!(name.map, expected.to_string());
            assert_eq!(name.title, format!("Poste {expected}"));
        }
    }

    #[test]
    fn chart_keeps_the_games_own_numbers_on_a_shipped_map() {
        let numbers = |map, posts: &[PostFacts]| {
            post_names(GameFamily::Swbf2, map, posts, "Command Post").iter().map(|n| n.number).collect::<Vec<_>>()
        };
        // Kamino gives no index: the mission order from zero.
        let kamino = ["cp1", "cp6", "cp3", "cp2", "cp4", "cp5"].map(|n| post(n, "", None, true));
        assert_eq!(numbers("kam1", &kamino), [0, 1, 2, 3, 4, 5].map(Some));
        // On Hoth a hidden control zone comes first and must not use up a number.
        let mut hoth = vec![post("com_bldg_invisible_controlzone", "", None, false)];
        hoth.extend([("shield", 5), ("cp5", 4), ("cp6", 1), ("cp3", 2), ("cp4", 3)].map(|(n, i)| post(n, "", Some(i), true)));
        hoth.push(post("cp7", "", None, true));
        assert_eq!(numbers("hot1", &hoth), [None, Some(5), Some(4), Some(1), Some(2), Some(3), Some(6)]);
        // The same objects on an added map share the captions' numbers.
        assert_eq!(numbers("custom", &kamino), [1, 2, 3, 4, 5, 6].map(Some));
    }

    #[test]
    fn chart_looks_up_the_world_and_object_in_the_language_table() {
        let mut facts = post("cp9", "", Some(1), true);
        let id = bfe_render::hud_model2::catalog::text_id("level.sky.cp9");
        let strings = serde_json::json!({(format!("{id:08x}")): " Terrasse\r\n"});
        localize_2005(std::slice::from_mut(&mut facts), "custom", "other", &strings);
        assert!(facts.display.is_empty());
        localize_2005(std::slice::from_mut(&mut facts), "custom", "Sky", &strings);
        let names = post_names(GameFamily::Swbf2, "custom", &[facts], "Poste");
        assert_eq!(names[0].title, "Terrasse");
        assert_eq!(names[0].number, Some(1));
    }

    #[test]
    fn chart_expands_a_short_world_id_only_for_a_complete_set_of_names() {
        let mut posts = [post("cp9", "", None, true), post("cp2", "", None, true)];
        let key = |s| format!("{:08x}", bfe_render::hud_model2::catalog::text_id(s));
        let mut strings = serde_json::json!({
            (key("mapname.name.sk2")): "Sky: Market",
            (key("level.sky2.cp9")): "Terrasse",
        });
        localize_2005(&mut posts, "sk2", "sk2", &strings);
        assert!(posts[0].display.is_empty());
        strings[key("level.sky2.cp2")] = "Porte".into();
        localize_2005(&mut posts, "sk2", "sk1", &strings);
        assert!(posts[0].display.is_empty());
        localize_2005(&mut posts, "sk2", "sk2", &strings);
        assert_eq!(posts[0].display, "Terrasse");
        assert_eq!(posts[1].display, "Porte");
    }

    #[test]
    fn chart_preserves_a_posts_localized_display_name() {
        let posts = [post("zone", "  Pont supérieur  ", None, true)];
        let names = post_names(GameFamily::Swbf2, "custom", &posts, "Poste");
        assert_eq!(names[0].title, "Pont supérieur");
        assert_eq!(names[0].map, "Pont supérieur");
    }

    #[test]
    fn a_2005_post_without_an_index_takes_the_lowest_free_number() {
        // Kashyyyk Conquest: cp4con 3 and cp5con 4 carry their numbers;
        // the stock screen prints 1 by cp1con and 2 by cp3con.
        let posts = [post("cp4con", "", Some(3), true), post("cp1con", "", None, true), post("cp3con", "", None, true), post("cp5con", "", Some(4), true)];
        let names = post_names(GameFamily::Swbf2, "co2", &posts, "Poste commandement");
        let maps: Vec<_> = names.iter().map(|n| n.map.as_str()).collect();
        assert_eq!(maps, ["3", "1", "2", "4"]);
        assert_eq!(names[1].title, "Poste commandement 1", "the word comes from the player's own copy");
    }

    #[test]
    fn a_2005_post_the_map_leaves_unnumbered_has_no_map_label() {
        let names = post_names(GameFamily::Swbf2, "co2", &[post("cp1ctf", "", None, false)], "");
        assert_eq!(names[0], PostName { number: None, title: "Command Post 1".into(), map: String::new() });
    }

    #[test]
    fn key_words_keep_only_words() {
        assert_eq!(key_words("cp_cantina"), "CANTINA");
        assert_eq!(key_words("jawa_cp"), "JAWA");
        assert_eq!(key_words("con_CP1a"), "");
        assert_eq!(key_words("Team2FlagHome"), "");
        assert_eq!(key_words("imp_base"), "IMP BASE");
        assert_eq!(key_words("landingZone"), "LANDING ZONE");
        assert_eq!(key_words("cp9"), "");
    }

    #[test]
    fn facts_read_the_2005_properties() {
        let desc = bfe_content::json::parse(r#"{"name":"cp4con","label":"cp4con","properties":[["Label","CP4CON"],["66bcdaea","3"],["HUDIndexDisplay","1"]]}"#).unwrap();
        assert_eq!(facts(&desc), PostFacts { name: "cp4con".into(), display: String::new(), label: "cp4con".into(), index: Some(3), show_index: true });
    }
}
