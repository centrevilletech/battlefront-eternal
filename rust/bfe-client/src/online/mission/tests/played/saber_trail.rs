//! The slash of a hero's saber in an online battle (`characters::trail_probe`), as the hero's own client and another
//! player's draw it from what the server sends.
use super::*;
use crate::characters::{assets, trail_probe::{the_slash_shows, Stage}, BladeShown, Characters};
use bfe_sim::world::owner::World;

struct Online {
    battle: SteppedBattle,
    drawn: Vec<Characters>,
}

impl Online {
    fn tick(&mut self, held: u32, actions: u32) {
        for c in &mut self.battle.clients { c.receiver.publications.clear(); }
        self.battle.step(|i, _| (if i == 0 { ClientCommand { held, actions, ..Default::default() } } else { Default::default() }, Default::default()));
        for (c, drawn) in self.battle.clients.iter_mut().zip(&mut self.drawn) {
            c.sender.preview(&c.receiver);
            c.replay.frame(&c.receiver, &c.sender);
            drawn.present_records(&c.receiver, Some(&c.replay), None, false);
        }
    }
}

impl Stage for Online {
    fn step(&mut self, held: u32, actions: u32) -> Vec<Option<BladeShown>> {
        self.tick(held, actions);
        let own = &self.battle.clients[0].receiver.own;
        let hero = (own.id as u32, own.generation as u32);
        self.drawn.iter_mut().map(|c| c.blade_shown(hero, false)).collect()
    }
    fn world<T>(&mut self, read: impl FnOnce(&mut World) -> T) -> T { self.battle.host.context.owned(read).unwrap() }
    fn hero(&self) -> u32 { self.battle.clients[0].receiver.own.id as u32 }
    fn deploy(&mut self, class: &str) {
        let registry = self.battle.host.registry_message();
        let row = registry["registry"]["classes"].as_array().unwrap().iter().find(|row| row[1].as_str() == Some(class)).unwrap();
        let hero = &mut self.battle.clients[0];
        hero.sender.request_spawn(&hero.receiver, hero.receiver.own.team, row[0].as_u64().unwrap() as usize, 0);
    }
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn slash_shows_online() {
    let entry = "swbf2/hot1:gcw:con";
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    // The hero goes to a player after a second of battle.
    let query = bfe_server::config::query_for_rotation(entry, "off").unwrap() + "&heroes=1&heroUnlock=1&heroSeconds=1&heroReturn=0";
    let host = bfe_server::world_worker::NativeWorldHost::load_battle(&root, GameFamily::Swbf2, &query, 1, bfe_test_gate::OPEN).unwrap();
    let mut battle = SteppedBattle { host, now: 1000., clients: Vec::new(), taping: Default::default() };
    let mut drawn = Vec::new();
    for id in ["hero", "watcher"] {
        // The hero's player waits on his spawn page for him.
        let deployed = id == "watcher";
        let i = battle.join(&root, entry, "off", id, deployed, true, 30., false);
        battle.clients[i].up_ms = 30.;
        battle.clients[i].sender.auto_spawn = deployed;
        let content_query = bfe_family::swbf2::content_query(&query, "hot1").unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut content = crate::scene::Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(&root), "hot1", &content_query, textures, None).unwrap();
        drawn.push(Characters::headless(assets::prepare(&mut content).unwrap().unwrap()).unwrap());
    }
    let mut online = Online { battle, drawn };
    the_slash_shows("online", "hero", &mut online);
}
