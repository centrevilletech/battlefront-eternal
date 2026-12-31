//! A soldier's roll and his raised weapon in an online battle, as his own client and another player's draw them.
use super::*;
use crate::characters::{assets, Characters};
use bfe_content_native::animation2::state::Direction;

struct Stage {
    battle: SteppedBattle,
    drawn: Vec<Characters>,
}

impl Stage {
    fn open(map: &str) -> Self {
        let entry = format!("swbf2/{map}:cw:con");
        let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
        let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
        let query = bfe_server::config::query_for_rotation(&entry, "off").unwrap();
        let mut stage = Self { battle: SteppedBattle::start(&root, &entry, "off"), drawn: Vec::new() };
        for id in ["mover", "watcher"] {
            let i = stage.battle.join(&root, &entry, "off", id, true, true, 30., false);
            stage.battle.clients[i].up_ms = 30.;
            let content_query = bfe_family::swbf2::content_query(&query, map).unwrap();
            let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
            let mut content = crate::scene::Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(&root), map, &content_query, textures, None).unwrap();
            stage.drawn.push(Characters::headless(assets::prepare(&mut content).unwrap().unwrap()).unwrap());
        }
        for _ in 0..900 {
            stage.tick(0, 0, false);
            if stage.battle.clients.iter().all(|c| c.receiver.own.alive && c.replay.body.is_some()) {
                for _ in 0..200 { stage.tick(0, 0, false); }
                return stage;
            }
        }
        panic!("both players must deploy and predict");
    }
    /// One tick with the mover's keys; the mover as each of the two clients then draws him.
    fn tick(&mut self, held: u32, actions: u32, roll: bool) -> [Option<(bfe_content_native::animation2::state::State, f64)>; 2] {
        for c in &mut self.battle.clients { c.receiver.publications.clear(); }
        self.battle.clients[0].sender.soldier = crate::input_family::SoldierInput { roll, ..Default::default() };
        self.battle.step(|i, _| (if i == 0 { ClientCommand { held, actions, ..Default::default() } } else { Default::default() }, Default::default()));
        for (c, drawn) in self.battle.clients.iter_mut().zip(&mut self.drawn) {
            c.sender.preview(&c.receiver);
            c.replay.frame(&c.receiver, &c.sender);
            drawn.present_records(&c.receiver, Some(&c.replay), None, false);
        }
        let own = &self.battle.clients[0].receiver.own;
        let mover = (own.id as u32, own.generation as u32);
        std::array::from_fn(|i| self.drawn[i].pose_shown(mover))
    }
}

/// For each way he can roll, the largest angle between the way he moves and the way his body
/// lies once the turn has eased in, on his own screen and on the other player's.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_roll_lies_along_the_way_he_moves_on_both_screens() {
    let key = |k: ClientHeld| 1u32 << k as u8;
    let (f, b, l, r) = (key(ClientHeld::Forward), key(ClientHeld::Backward), key(ClientHeld::Left), key(ClientHeld::Right));
    let mut stage = Stage::open("geo1");
    let own = stage.battle.clients[0].receiver.own;
    let mut worst = 0_f64;
    for (name, held) in [("forward", f), ("forward left", f | l), ("forward right", f | r), ("left", l), ("right", r), ("back left", b | l), ("back right", b | r)] {
        assert!(stage.battle.host.context.owned(|w| w.probe_stand(own.id as u32, own.position, own.yaw, 0, None)).unwrap());
        for _ in 0..240 { stage.tick(0, 0, false); }
        let mut seen = [(0u32, 0_f64, 0_f64, 0_f64); 2];
        for tick in 0..90 {
            let keys = if tick < 25 { held } else { 0 };
            let shown = stage.tick(keys, if tick == 12 { 1 << ClientAction::Roll as u8 } else { 0 }, tick == 12);
            for (seen, shown) in seen.iter_mut().zip(shown) {
                let Some((state, turn)) = shown.filter(|(s, _)| s.roll.is_some()) else { continue };
                let (along, across) = Direction::body_parts(state.velocity, state.yaw);
                let way = (-across).atan2(along);
                seen.0 += 1;
                // Between the turn easing in and, on the other screen, the next pose blending out.
                if (25..=44).contains(&seen.0) {
                    let off = (turn - way).sin().atan2((turn - way).cos()).abs().to_degrees();
                    if off >= seen.1 { (seen.1, seen.2, seen.3) = (off, way.to_degrees(), turn.to_degrees()); }
                }
            }
        }
        for (who, (ticks, off, way, turn)) in ["own", "other"].into_iter().zip(seen) {
            println!("ROLL {name:13} {who:5} ticks {ticks:2} moves {way:7.1} body {turn:7.1} off {off:5.1}");
            assert!(ticks > 44, "{name} {who}: he rolled");
            worst = worst.max(off);
        }
    }
    assert!(worst < 8., "{worst}");
}

/// His own weapon stays up while he looks through its zoom, and 2.5 s after. Another player
/// isn't told of the zoom, so on that screen it rests.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_zoomed_weapon_stays_raised_on_his_own_screen() {
    let mut stage = Stage::open("geo1");
    let zoom = 1 << ClientAction::Zoom as u8;
    let mut raised = [[0u32; 2]; 3];
    let mut zoomed = 0u32;
    for tick in 0..900u32 {
        let shown = stage.tick(0, if matches!(tick, 60 | 460) { zoom } else { 0 }, false);
        let c = &stage.battle.clients[0];
        zoomed += u32::from(c.replay.display_zoom(&c.receiver.own) > 1.);
        let part = match tick { 0..60 => 0, 60..460 => 1, _ => 2 };
        for (n, shown) in raised[part].iter_mut().zip(shown) { *n += u32::from(shown.is_some_and(|(s, _)| s.alert)); }
    }
    println!("ZOOM zoomed ticks {zoomed}; raised [own, other] before {:?} of 60, zoomed {:?} of 400, after {:?} of 440", raised[0], raised[1], raised[2]);
    assert!((390..=410).contains(&zoomed), "one press zooms, the next ends it: {zoomed}");
    assert_eq!(raised[0], [0, 0]);
    assert!(raised[1][0] >= 397 && (147..=153).contains(&raised[2][0]), "{raised:?}");
    assert_eq!([raised[1][1], raised[2][1]], [0, 0]);
}
