//! 2005 auto turrets through the server, against hostile sequences: a
//! thrower who dies, changes sides and throws again, one who leaves with his
//! turret standing, and many throwing at once. Each test hands the open gate
//! of the test-only crate to the world it starts.
use bfe_family::GameFamily;
use bfe_server::udp_peer::INPUT_MAGIC;
use bfe_server::world_worker::NativeWorldHost;
use bfe_test_gate::OPEN;
use bfe_transport::layout::SWBF2_INPUT_CODES;
use std::fs;
use std::path::PathBuf;

use crate::common;

fn temp_dir(prefix: &str) -> PathBuf {
    let bytes = bfe_transport::crypto::random::<8>().unwrap_or([0x11; 8]);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("bfe-server-test-{prefix}-{hex}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// One 2005 input packet for `tick` of a life: the codes held, and `edges` as
/// (id, kind, payload).
fn input_packet(generation: u32, tick: u32, held: &[usize], edges: &[(u32, u8, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = INPUT_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&generation.to_le_bytes());
    bytes.extend_from_slice(&[1, 1, edges.len() as u8, 0]);
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1.0f64.to_le_bytes());
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.push(0);
    let mut mask = [0u8; 16];
    for &held in held {
        mask[held / 8] |= 1 << (held % 8);
    }
    bytes.extend_from_slice(&mask);
    bytes.extend_from_slice(&0f64.to_le_bytes());
    bytes.extend_from_slice(&0f64.to_le_bytes());
    for (id, kind, payload) in edges {
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.push(*kind);
        bytes.extend_from_slice(payload);
    }
    bytes
}

fn units(context: &bfe_sim::abi::context::Context) -> Vec<(u32, bfe_sim::gen::Unit)> {
    use bfe_sim::gen::BlockHeader as B;
    let block = context.export(u32::from(bfe_sim::gen::KIND_UNIT), 1).unwrap();
    let (stride, rows, heap_at) = (block[B::STRIDE] as usize, block[B::ROWS] as usize, block[B::HEAP] as usize);
    let heap = &block[heap_at..heap_at + block[B::HEAP_WORDS] as usize];
    (0..rows)
        .map(|i| {
            let row = &block[B::WORDS + i * stride..B::WORDS + (i + 1) * stride];
            let mut unit = bfe_sim::gen::Unit::default();
            unit.take_full(row, heap);
            (row[0] as u32, unit)
        })
        .collect()
}

/// The players of one battle, each driven by edges and held keys a tick at a time.
struct Yard {
    host: NativeWorldHost,
    now: f64,
    players: Vec<Seat>,
    classes: Vec<serde_json::Value>,
}
struct Seat {
    peer: String,
    unit: u32,
    // His place, once he has played a body: a side change gives him another body.
    character: Option<(u32, u32)>,
    life: u32,
    edge: u32,
    team: u8,
    pending: Vec<(u8, Vec<u8>)>,
    held: Vec<usize>,
}

impl Yard {
    fn new(prefix: &str, players: usize) -> (Yard, PathBuf) {
        let root = temp_dir(prefix);
        common::invented_turret_mission(&GameFamily::Swbf2.content_dir(&root), "cw");
        let host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli", 1, OPEN).unwrap();
        let classes = host.registry_descriptor["classes"].as_array().unwrap().clone();
        let mut yard = Yard { host, now: 1000., players: Vec::new(), classes };
        for n in 0..players {
            let peer = format!("{n:064x}");
            let welcome = yard.host.add_player(&peer, "Thrower", false, false, true).unwrap();
            yard.host.handle_start(&peer, yard.now);
            yard.players.push(Seat { peer, unit: welcome.unit_id, character: None, life: welcome.generation, edge: 0, team: welcome.team as u8,
                pending: Vec::new(), held: Vec::new() });
            yard.tick();
        }
        (yard, root)
    }
    fn class_of(&self, team: u8) -> Vec<u8> {
        let name = if team == 1 { "rep_winder" } else { "cis_winder" };
        let id = self.classes.iter().find(|e| e[1].as_str() == Some(name)).unwrap()[0].as_u64().unwrap() as u16;
        [id.to_le_bytes(), 0u16.to_le_bytes()].concat()
    }
    /// One tick: every player's pending edges and held keys, then the step.
    fn tick(&mut self) {
        for seat in &mut self.players {
            let edges: Vec<_> = seat.pending.drain(..).map(|(kind, payload)| { seat.edge += 1; (seat.edge, kind, payload) }).collect();
            let packet = input_packet(seat.life, self.host.tick + 1, &seat.held, &edges);
            self.host.handle_input(&seat.peer, &packet, self.now);
        }
        self.now += 1000. / 60.;
        let publication = self.host.step(self.now, (1_700_000_000_000.0 + self.now) as _).unwrap().unwrap();
        assert!(publication.faults.is_empty(), "{:?}", publication.faults);
        let rows = units(&self.host.context);
        for seat in &mut self.players {
            if let Some((id, unit)) = rows.iter().find(|(id, u)| Self::his(seat, *id, u) && u.alive) {
                seat.unit = *id;
                seat.character = unit.character.map(|c| (c.slot, c.gen));
                // A new life counts its edges from one again, as a client does.
                if seat.life != unit.generation as u32 {
                    (seat.life, seat.edge) = (unit.generation as u32, 0);
                }
            }
        }
    }
    /// Whether a body is his: by his place once he has one, else by his welcome's unit.
    fn his(seat: &Seat, id: u32, unit: &bfe_sim::gen::Unit) -> bool {
        match seat.character {
            Some(c) => unit.character.is_some_and(|u| (u.slot, u.gen) == c),
            None => id == seat.unit,
        }
    }
    fn alive(&self, n: usize) -> bool {
        units(&self.host.context).iter().any(|(id, u)| Self::his(&self.players[n], *id, u) && u.alive)
    }
    fn character(&self, n: usize) -> (u32, u32) {
        self.players[n].character.expect("a played body")
    }
    /// Until each of `who` stands (choosing his side's class meanwhile).
    fn deploy(&mut self, who: &[usize]) {
        for _ in 0..1800 {
            if who.iter().all(|&n| self.alive(n)) {
                // A fresh soldier's weapons take a moment before they fire.
                for _ in 0..180 {
                    self.tick();
                }
                return;
            }
            for &n in who {
                if !self.alive(n) && self.host.tick.is_multiple_of(30) {
                    let choice = self.class_of(self.players[n].team);
                    self.players[n].pending.push((3, choice));
                }
            }
            self.tick();
        }
        panic!("not deployed");
    }
    /// A fire edge (kind 1) of the secondary button, pressed or let go, aimed
    /// level ahead from this tick's view.
    fn fire_edge(&self, pressed: bool) -> (u8, Vec<u8>) {
        let flags = 1u8 | if pressed { 2 } else { 0 };
        let mut payload = vec![flags];
        payload.extend_from_slice(&f64::from(self.host.tick).to_le_bytes());
        payload.extend_from_slice(&0f64.to_le_bytes());
        payload.extend_from_slice(&0f64.to_le_bytes());
        (1, payload)
    }
    /// Each of `who` throws his turret: the secondary fire pressed (the key
    /// held as well), then let go.
    fn throw(&mut self, who: &[usize]) {
        let fire = SWBF2_INPUT_CODES.iter().position(|c| *c == "Mouse2").unwrap();
        for &n in who {
            let edge = self.fire_edge(true);
            self.players[n].pending.push(edge);
            self.players[n].held = vec![fire];
        }
        for _ in 0..20 {
            self.tick();
        }
        for &n in who {
            let edge = self.fire_edge(false);
            self.players[n].pending.push(edge);
            self.players[n].held.clear();
        }
        for _ in 0..120 {
            self.tick();
        }
    }
    fn die(&mut self, n: usize) {
        self.players[n].pending.push((4, Vec::new()));
        for _ in 0..300 {
            self.tick();
            if !self.alive(n) {
                return;
            }
        }
        panic!("he did not fall");
    }
    fn switch(&mut self, n: usize) {
        let team = 3 - self.players[n].team;
        self.players[n].pending.push((2, vec![team]));
        self.players[n].team = team;
        self.tick();
    }
    /// He chooses the side he is already on (the team screen confirmed as it was).
    fn reconfirm(&mut self, n: usize) {
        let team = self.players[n].team;
        self.players[n].pending.push((2, vec![team]));
        self.tick();
    }
    fn turrets(&self) -> Vec<(f64, Option<(u32, u32)>)> {
        self.host.context.deployed_facts().unwrap().turrets
    }
}

/// A player throws a turret for the
/// Republic and falls: his turret stands on (the 2005 game keeps a thrower's
/// items across his deaths). He changes sides: it goes, without a blast, and
/// the turret he throws for the CIS is his one. He leaves the battle: that one
/// goes too, and no frozen owner still names his place, which a bot or the
/// next joiner takes.
#[test]
fn a_thrower_holds_one_turret_across_a_death_a_side_change_and_a_departure() {
    let (mut yard, root) = Yard::new("turret-thrower", 2);
    yard.deploy(&[0, 1]);
    let first_team = yard.players[0].team;
    let him = yard.character(0);
    yard.throw(&[0]);
    assert_eq!(yard.turrets(), [(f64::from(first_team), Some(him))], "his throw stands");
    yard.die(0);
    for _ in 0..30 {
        yard.tick();
    }
    assert_eq!(yard.turrets().len(), 1, "a death keeps it");
    yard.switch(0);
    for _ in 0..5 {
        yard.tick();
    }
    assert!(yard.turrets().is_empty(), "a side change takes it: {:?}", yard.turrets());
    yard.deploy(&[0]);
    yard.throw(&[0]);
    let now = yard.turrets();
    assert_eq!(now.len(), 1, "one turret for one player: {now:?}");
    assert_eq!(now[0].0, f64::from(3 - first_team));
    // He leaves.
    let peer = yard.players[0].peer.clone();
    yard.host.remove_player(&peer);
    yard.players.remove(0);
    for _ in 0..5 {
        yard.tick();
    }
    let facts = yard.host.context.deployed_facts().unwrap();
    assert!(facts.turrets.is_empty(), "he took it with him: {:?}", facts.turrets);
    assert!(!facts.credited.contains(&him), "no credit is left naming his place: {:?}", facts.credited);
    let _ = fs::remove_dir_all(&root);
}

/// A dead player who confirms the side he is already on changes nothing: his
/// turret stands on.
#[test]
fn a_same_side_choice_keeps_the_turret() {
    let (mut yard, root) = Yard::new("turret-same-side", 2);
    yard.deploy(&[0, 1]);
    yard.throw(&[0]);
    assert_eq!(yard.turrets().len(), 1);
    yard.die(0);
    yard.reconfirm(0);
    for _ in 0..5 {
        yard.tick();
    }
    assert_eq!(yard.turrets().len(), 1, "a choice of his own side takes nothing");
    let _ = fs::remove_dir_all(&root);
}

/// A player who changes sides gives up the credit of what he fired that is
/// still on its way: no frozen owner names him once he has switched (his old
/// side's rounds would otherwise score kills on his new teammates as his).
#[test]
fn rounds_in_flight_after_a_side_change_credit_nobody() {
    let (mut yard, root) = Yard::new("turret-switch-credit", 2);
    yard.deploy(&[0, 1]);
    let him = yard.character(0);
    yard.throw(&[0]);
    let credited = |yard: &Yard| yard.host.context.deployed_facts().unwrap().credited;
    assert!(credited(&yard).contains(&him), "his turret's owner names him");
    yard.die(0);
    yard.switch(0);
    for _ in 0..5 {
        yard.tick();
    }
    assert!(!credited(&yard).contains(&him), "after the switch nothing names him: {:?}", credited(&yard));
    let _ = fs::remove_dir_all(&root);
}

/// Many players throw in the same tick, then all change
/// sides and throw again. Every one holds one turret, the capture publishes
/// every tick (no fault), and nothing outruns its pool.
#[test]
fn many_throwers_at_once_never_fault_the_capture() {
    const PLAYERS: usize = 12;
    let (mut yard, root) = Yard::new("turret-crowd", PLAYERS);
    let all: Vec<usize> = (0..PLAYERS).collect();
    yard.deploy(&all);
    yard.throw(&all);
    assert_eq!(yard.turrets().len(), PLAYERS);
    for &n in &all {
        yard.die(n);
    }
    for &n in &all {
        yard.switch(n);
    }
    yard.deploy(&all);
    yard.throw(&all);
    let turrets = yard.turrets();
    assert_eq!(turrets.len(), PLAYERS, "{turrets:?}");
    let mut owners: Vec<_> = turrets.iter().map(|(_, c)| c.expect("a thrower")).collect();
    owners.sort_unstable();
    owners.dedup();
    assert_eq!(owners.len(), PLAYERS, "one each");
    for _ in 0..600 {
        yard.tick();
    }
    let _ = fs::remove_dir_all(&root);
}
