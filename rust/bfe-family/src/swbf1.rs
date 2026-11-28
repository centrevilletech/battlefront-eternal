//! The 2004 game's own map titles, for a player who has not prepared that
//! game (the browser names a server's 2004 battles by them) and for presence.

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

#[cfg(test)]
mod tests {
    #[test]
    fn the_stock_2004_maps_are_named() {
        assert_eq!((super::map_title("kas2"), super::map_title("kas9")), (Some("Kashyyyk: Docks"), None));
    }
}
