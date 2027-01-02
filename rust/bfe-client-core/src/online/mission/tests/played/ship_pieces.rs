//! The pieces of a 2005 Space battle's frigates on a player's screen, from the ship's death on the server through the
//! join to the pieces his client draws.
use super::*;
use crate::scene::{MapCamera, Scene, TextureOptions};
use bfe_render::instances as draw;
use bfe_sim::battle::debris::Piece;
use std::collections::BTreeSet;

fn prepared_root() -> std::path::PathBuf {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf()
}

/// What a joined player's client draws, without a window.
struct Screen {
    client: usize,
    scene: Scene,
    camera: MapCamera,
}

impl Screen {
    fn open(root: &std::path::Path, entry: &str, client: usize, gl: &crate::headless::Headless) -> Self {
        let query = bfe_server::config::query_for_rotation(entry, "off").unwrap();
        let map = bfe_family::swbf2::Entry::parse_complete(entry).unwrap().map;
        let query = bfe_family::swbf2::content_query(&query, &map).unwrap();
        let options = TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(root), &map, &query, options, None).unwrap();
        let prepared = Scene::prepare_online_content(content, &map, "").unwrap();
        let (scene, camera) = crate::loading_work::finish(Scene::open_prepared(prepared, [64, 64], || gl.gl())).unwrap();
        Self { client, scene, camera }
    }
    fn draw(&mut self, battle: &SteppedBattle) {
        let c = &battle.clients[self.client];
        self.scene.present_network(&c.receiver, &c.replay, &c.sender.history, &mut self.camera, 1. / 60.);
    }
    fn pieces(&self) -> &[Piece] {
        self.scene.online.as_ref().unwrap().combat.debris.pieces()
    }
    /// The fade of every part the ships' pieces draw. Each is among the ship parts of the near scene, which the far
    /// scene draws too, and of the far scene's own list: a piece is seen from as far off as the ship was.
    fn drawn(&mut self) -> Vec<f64> {
        let (online, bridge) = (self.scene.online.as_mut().unwrap(), &mut *self.scene.bridge);
        let rows = |bridge: &crate::render_bridge::Bridge, range: std::ops::Range<usize>| -> Vec<Vec<f64>> {
            bridge.r.core.input[draw::IN_RECORDS..].as_chunks::<{ draw::REC_STRIDE }>().0.iter().take(range.end).skip(range.start)
                .map(|row| [&row[draw::REC_GEOMETRY..=draw::REC_GEOMETRY], &row[draw::REC_WORLD..draw::REC_WORLD + 16], &row[draw::REC_FADE..=draw::REC_FADE]].concat()).collect()
        };
        let parts = online.combat.debris.append_drifting(bridge, 0, 0).0;
        assert_eq!(parts, online.combat.debris.drifting_budget());
        let pieces = rows(bridge, 0..parts);
        bridge.actors.ship_projection = Some([0.; 2]);
        online.append_visible(bridge, 0, 0, None);
        let near = rows(bridge, bridge.actors.ship_parts.clone());
        let all = online.append_ship_parts(bridge, 0, 0).0;
        let far = rows(bridge, 0..all);
        assert!(pieces.iter().all(|piece| near.contains(piece) && far.contains(piece)));
        pieces.iter().map(|row| *row.last().unwrap()).collect()
    }
}

/// The buildings that stand, and how many pieces each comes apart in.
fn standing(battle: &SteppedBattle, defs: &std::collections::BTreeMap<String, usize>) -> std::collections::BTreeMap<String, usize> {
    battle.host.context.owned(|world| {
        world.space().unwrap().buildings.iter()
            .filter(|b| world.space_building_snapshot(b.building_index).is_some_and(|now| now.alive))
            .filter_map(|b| Some((b.name.to_lowercase(), *defs.get(&b.name.to_lowercase())?))).collect()
    }).unwrap()
}

fn check(entry: &str) {
    let root = prepared_root();
    let gl = crate::headless::headless().unwrap();
    let mut battle = SteppedBattle::start(&root, entry, "off");
    for (id, delay) in [("host", 1.), ("guest", 60.)] {
        battle.join(&root, entry, "off", id, true, true, delay, false);
    }
    let defs = battle.host.defs.props.iter().filter_map(|p| {
        let chunks = p.record.get("fx")?.get("chunks")?.as_array()?.len();
        Some((p.record.get("name")?.as_str()?.to_lowercase(), chunks))
    }).collect();
    let mut screens = [0, 1].map(|client| Screen::open(&root, entry, client, &gl));
    let step = |battle: &mut SteppedBattle, screens: &mut [Screen]| {
        for c in &mut battle.clients { c.receiver.publications.clear(); }
        battle.step(|_, _| Default::default());
        for c in &mut battle.clients {
            c.sender.preview(&c.receiver);
            c.replay.frame(&c.receiver, &c.sender);
        }
        for screen in screens { screen.draw(battle); }
    };
    for _ in 0..120 { step(&mut battle, &mut screens); }
    let before = standing(&battle, &defs);
    for screen in &screens { assert!(screen.pieces().is_empty(), "{entry}: pieces at the start"); }
    let frigates: Vec<(usize, String)> = battle.host.context.owned(|world| {
        world.space().unwrap().buildings.iter().filter(|b| b.base == "destructablebuilding" && defs.contains_key(&b.name.to_lowercase()))
            .map(|b| (b.building_index, b.name.to_lowercase())).collect()
    }).unwrap();
    let own: usize = frigates.iter().map(|(_, name)| defs[name]).sum();
    assert!(own > 0, "{entry}: no frigate comes apart here");
    battle.host.context.owned(|world| for (frigate, _) in &frigates { world.space_kill_building(*frigate, None); }).unwrap();
    let mut seen = [BTreeSet::new(), BTreeSet::new()];
    for _ in 0..60 {
        step(&mut battle, &mut screens);
        for (seen, screen) in seen.iter_mut().zip(&screens) { seen.extend(screen.pieces().iter().map(|p| p.id)); }
    }
    let after = standing(&battle, &defs);
    // The guns a frigate carries go with it and throw theirs.
    let gone: usize = before.iter().filter(|(name, _)| !after.contains_key(*name)).map(|(_, chunks)| chunks).sum();
    for (seen, screen) in seen.iter().zip(&mut screens) {
        let (parts, pieces) = (screen.drawn(), screen.pieces());
        println!("SHIPPIECES {entry} client {} frigates {} their pieces {own} with their guns' {gone} seen {} drawn parts {}",
            screen.client, frigates.len(), seen.len(), parts.len());
        assert_eq!(seen.len(), gone, "{entry} client {}", screen.client);
        assert!(parts.len() >= gone && parts.iter().all(|fade| *fade == 0.), "{entry}: {parts:?}");
        // Without gravity a piece keeps the speed its class gives it.
        for piece in pieces.iter().filter(|p| !p.chunk.still && p.chunk.drift.is_some_and(|d| d.gravity.length_sq() == 0. && d.auto.is_none())) {
            assert!((piece.velocity.length() - piece.chunk.speed).abs() < 1e-6, "{entry}: {piece:?}");
        }
    }
    // Seven seconds after the death they are half gone, and after nine quite.
    let long = |p: &Piece| p.chunk.drift.is_none_or(|d| d.life > 9.);
    for _ in 60..430 { step(&mut battle, &mut screens); }
    for screen in &mut screens {
        assert!(screen.drawn().iter().any(|fade| (0.2..0.8).contains(fade)), "{entry}: {:?}", screen.drawn());
    }
    for _ in 430..540 { step(&mut battle, &mut screens); }
    for screen in &screens {
        assert!(screen.pieces().iter().all(long), "{entry}: {:?}", screen.pieces().iter().filter(|p| !long(p)).collect::<Vec<_>>());
    }
}

/// Every Space map with frigates in it. `BFE_SHIPGUNS_MAP` runs one map alone.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and a graphics driver"]
fn a_destroyed_frigate_comes_apart_on_every_players_screen() {
    let only = std::env::var("BFE_SHIPGUNS_MAP").ok();
    for (map, era) in [("spa1", "gcw"), ("spa6", "cw"), ("spa7", "cw"), ("spa8", "gcw"), ("spa9", "gcw")] {
        if only.as_deref().is_none_or(|m| m == map) { check(&format!("swbf2/{map}:{era}:ass")); }
    }
}
