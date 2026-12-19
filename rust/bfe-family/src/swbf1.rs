//! Map titles and side archive names for the 2004 game.

/// The title of a stock 2004 map by its id (`kas2` -> `Kashyyyk: Docks`).
pub fn map_title(map: &str) -> Option<&'static str> {
    Some(match map {
        "bes1" => "Bespin: Platforms",
        "bes2" => "Bespin: Cloud City",
        "end1" => "Endor: Bunker",
        "geo1" => "Geonosis: Spire",
        "hot1" => "Hoth: Echo Base",
        "kam1" => "Kamino: Tipoca City",
        "kas1" => "Kashyyyk: Islands",
        "kas2" => "Kashyyyk: Docks",
        "nab1" => "Naboo: Plains",
        "nab2" => "Naboo: Theed",
        "rhn1" => "Rhen Var: Harbor",
        "rhn2" => "Rhen Var: Citadel",
        "tat1" => "Tatooine: Dune Sea",
        "tat2" => "Tatooine: Mos Eisley",
        "tat3" => "Tatooine: Jabba's Palace",
        "yav1" => "Yavin 4: Temple",
        "yav2" => "Yavin 4: Arena",
        _ => return None,
    })
}

/// Some add-ons name a variant army archive `rep2` or `cis_s7`, but the
/// classes inside it still start with `rep_` or `cis_`. Always try the full
/// archive name first and only fall back for a variant the mission loads.
pub fn variant_faction(side: &str) -> Option<&'static str> {
    ["rep", "cis", "imp", "all"].into_iter().find(|&name| {
        side.strip_prefix(name).is_some_and(|suffix| {
            !suffix.is_empty() && (suffix.bytes().all(|b| b.is_ascii_digit())
                || (suffix.starts_with('_') && suffix.len() > 1))
        })
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_stock_2004_maps_are_named() {
        assert_eq!((super::map_title("kas2"), super::map_title("kas9")), (Some("Kashyyyk: Docks"), None));
    }
}
