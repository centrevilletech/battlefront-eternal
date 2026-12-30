//! A Battlefront II map's battle brings the fish its mission sets up, and only that mission's.
use bfe_content_native::loader::Loader;
use bfe_content_native::placed::{fish::Shoal, Placements};
use bfe_family::GameFamily;
use std::path::PathBuf;

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED with a map that has fish, named by BFE_FISH_MAP"]
fn every_mission_with_fish_brings_them() {
    let data = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let map = std::env::var("BFE_FISH_MAP").unwrap_or_else(|_| "kas2".into());
    let root = data.parent().and_then(|p| p.parent()).unwrap();
    let recorded: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join(format!("maps/{map}/fish/fish.json"))).unwrap()).unwrap();
    let missions = recorded["missions"].as_object().unwrap();
    assert!(!missions.is_empty(), "{map}: no mission has fish");
    for (mission, kinds) in missions {
        let query = format!("?map={map}&mission={mission}");
        let battle = Loader::new(root, GameFamily::Swbf2).load_for_family(GameFamily::Swbf2, &map, &query);
        let mut battle = battle.unwrap_or_else(|e| panic!("{mission}: {e}"));
        let fish = battle.fish.clone();
        println!("{mission}: {fish:?}");
        assert_eq!(fish.len(), kinds.as_array().unwrap().len().min(3), "{mission}");
        // Each kind's body and tail have the surface the 2005 renderers draw placed models with.
        let mut placed = Placements { parts: Vec::new(), deferred: 0 };
        assert!(Shoal::admit(&mut battle, &mut placed).unwrap().is_some(), "{mission}");
        let drawn: Vec<_> = battle.models.iter().filter(|m| m.name.starts_with("@water/fish/")).collect();
        assert_eq!(drawn.len(), fish.len() * 2, "{mission}");
        assert!(drawn.iter().all(|m| m.material.extended.as_ref().is_some_and(|s| s.cutout && s.double_sided)), "{mission}");
    }
}
