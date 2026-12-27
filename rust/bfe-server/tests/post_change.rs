//! The change of unit at a command post and the hero offer's answers through the server, on prepared 2005
//! content (Mos Eisley conquest), with a client that sends what it likes: the change is one step of the world's
//! that the client cannot steer, costs a hostile client nothing, carries health and ammunition exactly (Enhanced:
//! in place; Classic: at the post's spawn point with a full load), and the hero taken comes back to the team on
//! every way out.
use bfe_family::GameFamily;
use bfe_server::udp_peer::{ACK_MAGIC, INPUT_MAGIC};
use bfe_server::world_worker::NativeWorldHost;
use bfe_sim::battle::rules::post_change_probe::{BodyProbe, SoldierProbe};
use bfe_sim::wire::revisions::{Plan, Use, HERO_ACCEPT, HERO_DECLINE, NOTICE, POST_CHANGE};
use bfe_test_gate::OPEN;
use serde_json::json;

const QUERY: &str = "?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=classic&heroes=1&heroUnlock=1&heroSeconds=1&heroReturn=0";

fn input_packet(generation: u32, tick: u32, edges: &[(u32, u8, Vec<u8>)]) -> Vec<u8> {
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
    bytes.extend_from_slice(&[0u8; 16]);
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

/// A battle with two humans (one each side, the server balances them) on prepared 2005 content.
struct Battle {
    host: NativeWorldHost,
    now: f64,
    peers: Vec<Peer>,
}

struct Peer {
    id: String,
    life: u32,
    edge: u32,
}

impl Battle {
    fn new(humans: usize) -> Self {
        Self::on(QUERY, humans)
    }

    /// A battle of `query` (a 2005 mission) with `humans` players.
    fn on(query: &str, humans: usize) -> Self {
        Self::try_on(query, humans).unwrap_or_else(|why| panic!("{query}: {why}"))
    }

    /// The same, or why the battle or a player was refused. The change plays Enhanced's rule (in place, with
    /// his shares) whatever the AI setting: the tests below are of that rule; `classic` makes a Classic battle.
    fn try_on(query: &str, humans: usize) -> Result<Self, String> {
        let b = Self::try_on_as(query, humans)?;
        b.host.context.owned(|w| w.probe_enhanced(true)).unwrap();
        Ok(b)
    }

    /// A Classic battle of `query` (its `ai` classic or off): the change as the stock game makes it.
    fn classic(query: &str, humans: usize) -> Self {
        Self::try_on_as(query, humans).unwrap_or_else(|why| panic!("{query}: {why}"))
    }

    fn try_on_as(query: &str, humans: usize) -> Result<Self, String> {
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED"));
        let mut host = NativeWorldHost::load_for(&root, query, 1, GameFamily::Swbf2, OPEN)?;
        let now = 1000.;
        let plan = Plan { kinds: vec![(NOTICE, Use::Revision(1)), (HERO_DECLINE, Use::Revision(1)), (POST_CHANGE, Use::Revision(1)), (HERO_ACCEPT, Use::Revision(1))] };
        let mut peers = Vec::new();
        for n in 0..humans {
            let id = format!("{n:064x}");
            // Team choice on, as a server that lets players pick their side: team switches are real.
            // Avoid "Player 1", which the released local character keeps in a scripted admission.
            let welcome = host.add_player(&id, &format!("Human {n}"), false, false, true)?;
            host.handle_start(&id, now);
            host.set_plan(&id, Some(plan.clone()));
            peers.push(Peer { id, life: welcome.generation, edge: 0 });
        }
        Ok(Self { host, now, peers })
    }

    fn class_id(&self, name: &str) -> u16 {
        self.host.registry_descriptor["classes"].as_array().unwrap().iter()
            .find(|entry| entry[1].as_str() == Some(name)).unwrap_or_else(|| panic!("class {name} in the registry"))[0]
            .as_u64().unwrap() as u16
    }

    fn post_id(&self, name: &str) -> Option<u16> {
        self.host.registry_descriptor["posts"].as_array()?.iter()
            .find(|entry| entry[1].as_str() == Some(name))
            .and_then(|entry| entry[0].as_u64())
            .map(|id| id as u16)
    }

    /// One tick; `edges` from peer `who`.
    fn tick(&mut self, who: usize, edges: Vec<(u8, Vec<u8>)>) {
        let tick = self.host.tick + 1;
        let peer = &mut self.peers[who];
        let edges: Vec<_> = edges.into_iter().map(|(kind, payload)| { peer.edge += 1; (peer.edge, kind, payload) }).collect();
        if !edges.is_empty() {
            let packet = input_packet(peer.life, tick, &edges);
            self.host.handle_input(&peer.id.clone(), &packet, self.now);
        }
        self.now += 1000. / 60.;
        self.host.step(self.now, (1_700_000_000_000.0 + self.now) as _).unwrap();
        // A new life counts its edges from one again, as a client does.
        for (i, place) in self.places().into_iter().enumerate() {
            if let Some(soldier) = self.soldier(place) {
                let peer = &mut self.peers[i];
                if peer.life != soldier.generation as u32 { (peer.life, peer.edge) = (soldier.generation as u32, 0); }
            }
        }
    }

    fn idle(&mut self, ticks: u32) {
        for _ in 0..ticks { self.tick(0, vec![]); }
    }

    fn places(&self) -> Vec<usize> {
        (0..self.peers.len()).map(|n| {
            let name = format!("Human {n}");
            self.host.context.owned(|w| w.probe_place_named(&name)).unwrap().unwrap_or(usize::MAX)
        }).collect()
    }

    fn soldier(&self, place: usize) -> Option<SoldierProbe> {
        self.host.context.owned(|w| w.probe_soldier(place)).unwrap()
    }

    /// Peer `who` spawns as his welcome class, waiting for his wave.
    fn deploy(&mut self, who: usize) -> usize {
        let place = self.places()[who];
        // A non-hero class of his own team (the server may have balanced him to the other side).
        let name = self.host.context.owned(|w| w.probe_roster(place)).unwrap().into_iter().find(|(_, hero)| !hero).map(|(n, _)| n).expect("a roster");
        let class = self.class_id(&name);
        let team = self.host.context.owned(|w| w.probe_team(place)).unwrap().expect("a team");
        let post = self.host.context.owned(|w| w.probe_posts()).unwrap().into_iter()
            .find(|p| p.active && p.team == team && p.spawn_table == Some(true))
            .and_then(|p| self.post_id(&p.name))
            .unwrap_or(0);
        let spawn = [class.to_le_bytes(), post.to_le_bytes()].concat();
        self.tick(who, vec![(3, spawn)]);
        for _ in 0..1800 {
            if self.soldier(place).is_some() { return place; }
            self.tick(who, vec![]);
        }
        panic!("peer {who} never deployed");
    }

    fn record(&mut self, who: usize, kind: u8, body: serde_json::Value) -> bool {
        let id = self.peers[who].id.clone();
        self.host.handle_record(&id, kind, 1, &body, self.now)
    }

    /// A class of `place`'s roster other than `not`, not the hero, that any soldier may take.
    fn other_class(&self, place: usize, not: &str) -> String {
        let roster = self.host.context.owned(|w| w.probe_roster(place)).unwrap();
        roster.into_iter().find(|(name, hero)| !hero && name != not).map(|(name, _)| name).expect("another class")
    }

    fn pose(&mut self, place: usize) -> String {
        self.host.context.owned(|w| w.probe_pose_at_post(place)).unwrap().expect("a post of his team with a capture region")
    }

    fn body(&self, place: usize) -> BodyProbe {
        self.host.context.owned(|w| w.probe_body(place)).unwrap().expect("a living body")
    }

    fn inside(&self, place: usize) -> bool {
        self.host.context.owned(|w| w.probe_inside(place)).unwrap().expect("a living body")
    }

    /// A non-hero class of `place`'s roster that `wanted` accepts.
    fn class_where(&self, place: usize, wanted: impl Fn(&str) -> bool) -> Option<String> {
        self.host.context.owned(|w| w.probe_roster(place)).unwrap().into_iter().find(|(name, hero)| !hero && wanted(name)).map(|(name, _)| name)
    }

    /// The place of a peer whose team has a class matching `wanted`, deployed as a class that is not it.
    fn deploy_beside(&mut self, wanted: impl Fn(&str) -> bool) -> Option<(usize, String)> {
        for who in 0..self.peers.len() {
            let place = self.places()[who];
            if let Some(target) = self.class_where(place, &wanted) {
                let place = self.deploy(who);
                assert!(self.host.context.owned(|w| w.probe_points(place, 1000)).unwrap(), "his points");
                return Some((place, target));
            }
        }
        None
    }
}

fn close(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Each weapon channel's share of ammunition, as the game measures it (the mean over its weapons that run out).
fn shares(s: &SoldierProbe) -> [Option<f64>; 2] {
    std::array::from_fn(|channel| {
        let rows: Vec<f64> = s.ammo.iter().filter(|w| w.3 == channel as f64).map(|(reserve, clip, most, _)| (reserve + clip) / most).collect();
        (!rows.is_empty()).then(|| rows.iter().sum::<f64>() / rows.len() as f64)
    })
}

/// In one step: POST_CHANGE alone, with no spawn from the client, replaces the soldier where he stands
/// within a tick or two: new class and life, same place, no death, no reinforcement, health share carried.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_change_at_a_post_is_one_step_of_the_world() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    b.pose(place);
    let before = b.soldier(place).unwrap();
    assert!(b.host.context.owned(|w| w.probe_load(place, Some(before.max_health * 0.5), |_, r, c, _| (r, c))).unwrap());
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    assert!(b.record(0, POST_CHANGE, json!({ "class": class })), "the rule allows it");
    let mut after = None;
    for _ in 0..3 {
        b.tick(0, vec![]);
        after = b.soldier(place).filter(|s| s.generation != before.generation);
        if after.is_some() { break; }
    }
    let after = after.expect("the new soldier stands within three ticks, with no spawn from the client");
    assert_eq!(after.class, class);
    assert!(close(after.position, before.position) < 0.5, "where he stood: {:?} {:?}", after.position, before.position);
    assert_eq!((after.deaths, after.tickets, after.team), (before.deaths, before.tickets, before.team), "no death, no reinforcement");
    assert!((after.health / after.max_health - 0.5).abs() < 0.01, "half health carried: {}/{}", after.health, after.max_health);
}

/// Classic, as the stock game does it (filmed twice, Utapau and Jabba's Palace): the new soldier stands at the
/// post's spawn point, facing as he faced, with the new class's full load, his health share carried; no death,
/// no reinforcement; his spawn protection runs on from his spawn, never a new window.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_classic_change_comes_at_the_posts_spawn_point_with_a_full_load() {
    let mut b = Battle::classic("?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=classic&sp=10", 1);
    let place = b.deploy(0);
    let post = b.pose(place);
    assert!(b.host.context.owned(|w| w.probe_load(place, None, |_, _, _, _| (0.0, 0.0))).unwrap());
    let before = b.soldier(place).unwrap();
    assert!(b.host.context.owned(|w| w.probe_load(place, Some(before.max_health * 0.5), |_, r, c, _| (r, c))).unwrap());
    let before = b.soldier(place).unwrap();
    let protection = b.host.context.owned(|w| w.probe_protection(place)).unwrap();
    let class = b.other_class(place, &before.class);
    assert!(b.record(0, POST_CHANGE, json!({ "class": class })), "the rule allows it");
    let mut after = None;
    for _ in 0..3 {
        b.tick(0, vec![]);
        after = b.soldier(place).filter(|s| s.generation != before.generation);
        if after.is_some() { break; }
    }
    let after = after.expect("the new soldier stands within three ticks");
    assert_eq!(after.class, class);
    let points = b.host.context.owned(|w| w.probe_spawn_points(&post)).unwrap();
    assert!(!points.is_empty(), "{post} has spawn points");
    let nearest = points.iter().map(|p| close(*p, after.position)).fold(f64::INFINITY, f64::min);
    assert!(nearest < 0.5, "at a spawn point of {post}: {:?}, nearest {nearest:.2} m; he stood at {:?}", after.position, before.position);
    let wanted = points.iter().copied().min_by(|a, c| close(*a, before.position).total_cmp(&close(*c, before.position))).unwrap();
    assert!(close(wanted, after.position) < 0.5, "the spawn point nearest where he stood: {wanted:?}, he stands at {:?}", after.position);
    let turn = (after.yaw - before.yaw).rem_euclid(std::f64::consts::TAU);
    assert!(turn.min(std::f64::consts::TAU - turn) < 0.01, "facing as he faced: {} -> {}", before.yaw, after.yaw);
    assert!(!after.ammo.is_empty());
    for (reserve, clip, most, _) in &after.ammo {
        assert!(((reserve + clip) / most - 1.).abs() < 1e-9, "the new class's full load: {:?}", after.ammo);
    }
    assert!((after.health / after.max_health - 0.5).abs() < 0.01, "half health carried: {}/{}", after.health, after.max_health);
    assert_eq!((after.deaths, after.tickets, after.team), (before.deaths, before.tickets, before.team), "no death, no reinforcement");
    assert_eq!(b.host.context.owned(|w| w.probe_protection(place)).unwrap(), protection, "his spawn protection, never a new one");
}

/// No steering: after POST_CHANGE the client's own team switch and spawn at another post change
/// nothing: same team, at the old place.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn the_client_cannot_steer_a_change() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    b.pose(place);
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    // A third class for the client's own spawn edge (the earliest one of the roster that is neither).
    let roster = b.host.context.owned(|w| w.probe_roster(place)).unwrap();
    let third = roster.iter().find(|(n, hero)| !hero && *n != class && *n != before.class).map(|(n, _)| n.clone()).unwrap_or_else(|| class.clone());
    let third_id = b.class_id(&third);
    assert!(b.record(0, POST_CHANGE, json!({ "class": class })));
    // The same tick, with team choice on: another team, and a spawn of the third class at the post of registry id 1.
    b.tick(0, vec![(2, vec![3 - before.team as u8]), (3, [third_id.to_le_bytes(), 1u16.to_le_bytes()].concat())]);
    for _ in 0..240 { b.tick(0, vec![]); }
    let after = b.soldier(place).expect("he stands");
    assert_eq!(after.team, before.team, "no team switch");
    assert_eq!(after.class, class, "the class the change asked for, not the client's spawn");
    assert!(close(after.position, before.position) < 1.5, "at the old place: {:?} {:?}", after.position, before.position);
}

/// The change is done when the world has taken the record: the new soldier stands, where
/// the old one stood, before any tick runs (no spawn waits for a later tick or wave).
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_change_is_done_when_the_record_returns() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    b.pose(place);
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    assert!(b.record(0, POST_CHANGE, json!({ "class": class })));
    let after = b.soldier(place).expect("the new soldier stands at once");
    assert_ne!(after.generation, before.generation);
    assert_eq!(after.class, class);
    assert!(close(after.position, before.position) < 0.5);
    assert_eq!(b.host.context.owned(|w| w.probe_change_entries(place)).unwrap(), 2, "kept: the least interval's mark and the shares carried");
}

/// Nothing of a change outlives its player: none after a refusal, and none once he has left
/// (his place handed to a bot, or to a later player).
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn nothing_of_a_change_outlives_its_player() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    let entries = |b: &Battle| b.host.context.owned(|w| w.probe_change_entries(place)).unwrap();
    assert_eq!(entries(&b), 0);
    b.now += 1000.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": "no_such_class" })));
    assert_eq!(entries(&b), 0, "a refusal leaves nothing");
    b.pose(place);
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    b.now += 1000.;
    assert!(b.record(0, POST_CHANGE, json!({ "class": class })));
    b.host.remove_player(&b.peers[0].id.clone());
    b.tick(0, vec![]);
    assert_eq!(entries(&b), 0, "his leaving clears what his change kept");
}

/// Findings 2 and 6 (refusals): a hero class, an unknown name, a battle decided, a spawn asked alive in a
/// 2005 battle, and a second change at once: refused, and the soldier is untouched.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_change_the_rules_refuse_leaves_the_soldier_untouched() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    b.pose(place);
    let before = b.soldier(place).unwrap();
    let hero = b.host.context.owned(|w| w.probe_roster(place)).unwrap().into_iter().find(|(_, hero)| *hero).map(|(n, _)| n);
    let other = b.other_class(place, &before.class);
    let mut refused = vec![json!({ "class": "no_such_class" }), json!({ "class": other, "extra": 1 })];
    refused.extend(hero.map(|h| json!({ "class": h })));
    for body in refused {
        b.now += 1000.;
        assert!(!b.record(0, POST_CHANGE, body.clone()), "{body}");
        b.tick(0, vec![]);
        assert_eq!(b.soldier(place).map(|s| s.generation), Some(before.generation), "{body}");
    }
    // A spawn asked alive (the 2004 carrier) is no change in a 2005 battle.
    let other_id = b.class_id(&other);
    b.tick(0, vec![(3, [other_id.to_le_bytes(), 0u16.to_le_bytes()].concat())]);
    b.idle(2);
    assert_eq!(b.soldier(place).map(|s| (s.generation, s.class)), Some((before.generation, before.class.clone())));
    // One change; another at once is refused (the least interval), then the battle decided refuses one.
    b.now += 1000.;
    assert!(b.record(0, POST_CHANGE, json!({ "class": other })));
    b.idle(3);
    let changed = b.soldier(place).unwrap();
    b.pose(place);
    b.now += 300.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": before.class })), "a second change at once");
    b.idle(90);
    b.pose(place);
    b.host.context.owned(|w| w.probe_decide_battle()).unwrap();
    b.now += 1000.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": before.class })), "the battle is decided");
    assert_eq!(b.soldier(place).map(|s| s.generation), Some(changed.generation));
}

/// Hostile POST_CHANGE records with new names cost the world no memory, and records closer than the
/// server's gap are dropped before the world reads them.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn hostile_change_records_cost_nothing() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    let strings = b.host.context.owned(|w| w.probe_strings()).unwrap();
    for n in 0..400 {
        b.now += 300.;
        b.record(0, POST_CHANGE, json!({ "class": format!("hostile_{n:05}") }));
    }
    // Standing at a post too: the names are still not stored.
    b.pose(place);
    for n in 400..800 {
        b.now += 300.;
        b.record(0, POST_CHANGE, json!({ "class": format!("hostile_{n:05}") }));
    }
    assert_eq!(b.host.context.owned(|w| w.probe_strings()).unwrap(), strings, "no name was stored");
    // A record with anything beside the class is no change either.
    let own = b.soldier(place).unwrap().class;
    let other = b.other_class(place, &own);
    b.now += 1000.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": other, "post": "cp1" })), "a key beside the class");
    // Two records 10 ms apart: the second is dropped unread (a valid change would have been taken).
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    b.now += 1000.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": "no_such_class" })));
    b.now += 10.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": class })), "inside the gap");
    b.tick(0, vec![]);
    assert_eq!(b.soldier(place).map(|s| s.generation), Some(before.generation));
}

/// The ammunition carried is the game's share of spare magazines and the loaded one's part: an empty
/// soldier stays empty, a nearly empty magazine is not a full one, and changing A to B to A never adds rounds.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_change_carries_ammunition_exactly_and_never_adds_any() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    let first = b.soldier(place).unwrap();
    let other = b.other_class(place, &first.class);
    // Empty: every weapon out of rounds.
    b.pose(place);
    assert!(b.host.context.owned(|w| w.probe_load(place, None, |_, _, _, _| (0.0, 0.0))).unwrap());
    b.now += 1000.;
    assert!(b.record(0, POST_CHANGE, json!({ "class": other })));
    b.idle(3);
    let emptied = b.soldier(place).unwrap();
    assert_eq!(emptied.class, other);
    for (reserve, clip, _, _) in &emptied.ammo {
        assert_eq!((*reserve, *clip), (0.0, 0.0), "an empty soldier stays empty: {:?}", emptied.ammo);
    }
    // One round left in a magazine and spare magazines: not a full share.
    b.idle(90);
    b.pose(place);
    assert!(b.host.context.owned(|w| w.probe_load(place, None, |_, _, _, most| ((most - 1.0).max(0.0) * 0.5, 0.02))).unwrap());
    let partial = shares(&b.soldier(place).unwrap());
    assert!(partial.iter().flatten().all(|&s| s < 0.9), "{partial:?}");
    let mut last = partial;
    for (n, class) in [first.class.clone(), other.clone(), first.class.clone()].into_iter().enumerate() {
        b.now += 1000.;
        assert!(b.record(0, POST_CHANGE, json!({ "class": class })), "change {n}");
        b.idle(3);
        let now = shares(&b.soldier(place).unwrap());
        for channel in 0..2 {
            if let (Some(was), Some(is)) = (last[channel], now[channel]) {
                assert!(is <= was + 1e-9, "change {n} added rounds on channel {channel}: {was} -> {is}");
            }
        }
        if n == 1 {
            // Back in the class he started the round in: no channel above where it started.
            for channel in 0..2 {
                if let (Some(was), Some(is)) = (partial[channel], now[channel]) {
                    assert!(is <= was + 1e-9, "the round trip added rounds on channel {channel}: {was} -> {is}");
                }
            }
        }
        last = now;
        b.idle(90);
        b.pose(place);
    }
}

/// A hero taken (HERO_ACCEPT) comes back to the team when the player leaves, changes team, or does
/// not come back as it within the offer's time.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_hero_taken_returns_to_the_team_on_every_way_out() {
    for way in ["leaves", "changes team", "picks the hero, then changes team", "waits"] {
        let mut b = Battle::new(1);
        let place = b.places()[0];
        let who = 0;
        // A team switch is a choice of a player with a soldier (living or not): he deploys first for that way.
        if way.contains("changes team") {
            b.deploy(0);
        }
        let teams = |b: &Battle| b.host.context.owned(|w| w.probe_hero_teams()).unwrap();
        // The hero is offered to the human (an offer needs no living soldier), on his own team's side.
        let mut offered = None;
        for _ in 0..1200 {
            b.tick(0, vec![]);
            offered = teams(&b).iter().position(|(offer, _, _)| *offer == Some(place));
            if offered.is_some() { break; }
        }
        let team = offered.expect("a hero offered to the human") as f64;
        b.now += 1000.;
        assert!(b.record(who, HERO_ACCEPT, json!({})), "{way}");
        b.tick(0, vec![]);
        let side = team as usize;
        assert_eq!(teams(&b)[side].1, Some(place), "{way}: taken by him");
        match way {
            "leaves" => b.host.remove_player(&b.peers[who].id.clone()),
            "changes team" => b.tick(who, vec![(2, vec![3 - team as u8])]),
            "picks the hero, then changes team" => {
                // His spawn screen's hero row (the spawn waits for the wave), then the other side.
                let hero = b.host.context.owned(|w| w.probe_roster(place)).unwrap().into_iter().find(|(_, hero)| *hero).map(|(n, _)| n).expect("a hero");
                let id = b.class_id(&hero);
                b.tick(who, vec![(3, [id.to_le_bytes(), 0u16.to_le_bytes()].concat())]);
                b.tick(who, vec![(2, vec![3 - team as u8])]);
            }
            _ => {}
        }
        // Locked: held by that place and never on the field. Free: anything else (another holder, an offer, the
        // hero fielded, or nobody holding it).
        let mut released = None;
        for t in 0..(31 * 60) {
            b.tick(0, vec![]);
            let (_, holder, fielded) = teams(&b)[side];
            if holder != Some(place) || fielded {
                released = Some(t);
                break;
            }
        }
        let released = released.expect("the hero is the team's again");
        if way == "waits" {
            assert!(released >= 29 * 60, "{way}: the offer's time, not before ({released})");
        } else {
            assert!(released < 10, "{way}: at once, not by the time out ({released})");
        }
        if way.contains("changes team") {
            assert_eq!(b.host.context.owned(|w| w.probe_team(place)).unwrap(), Some(3.0 - team), "{way}: he is on the other side");
        }
        println!("{way}: released after {released:?} ticks");
    }
}

/// Every prepared 2005 mission's command posts a change of unit could be asked at (a capture region or a
/// SwitchClassRadius) that have no spawn table, so the world refuses a change there: one line each, and the count.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED); a survey, minutes"]
fn survey_posts_without_a_spawn_table() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED"));
    let list: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("missions.json")).unwrap()).unwrap();
    let (mut missions, mut posts, mut without) = (0, 0, Vec::new());
    for m in list["missions"].as_array().unwrap() {
        if m["plays"].as_bool() != Some(true) {
            continue;
        }
        let (map, era, mode) = (m["map"].as_str().unwrap(), m["era"].as_str().unwrap(), m["mode"].as_str().unwrap());
        let side = if era == "gcw" { "all" } else { "rep" };
        let query = format!("?map={map}&era={era}&mode={mode}&side={side}&seed=1&ai=off");
        let host = match NativeWorldHost::load_for(&root, &query, 1, GameFamily::Swbf2, OPEN) {
            Ok(host) => host,
            Err(error) => {
                println!("SURVEY {map}:{era}:{mode} not admitted: {error}");
                continue;
            }
        };
        missions += 1;
        for post in host.context.owned(|w| w.probe_posts()).unwrap() {
            if !post.capture && post.switch_radius <= 0.0 {
                continue;
            }
            posts += 1;
            if post.spawn_table != Some(true) {
                println!("SURVEY {map}:{era}:{mode} {} team {} active {} capture {} radius {} table {:?}", post.name, post.team,
                    post.active, post.capture, post.switch_radius, post.spawn_table);
                without.push(format!("{map}:{era}:{mode} {}", post.name));
            }
        }
    }
    println!("SURVEY {missions} missions, {posts} posts a change could be asked at, {} without a spawn table", without.len());
    // Round 5's survey: Endor's bunker panel alone (the client does not offer the change there).
    assert_eq!(without, vec!["end1:gcw:con panel".to_string()]);
}

/// No change in a jump or on jets (a soldier changes on the ground); the soldier is untouched.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn no_change_in_a_jump_or_on_jets() {
    for jets in [false, true] {
        let mut b = Battle::new(1);
        let place = b.deploy(0);
        b.pose(place);
        let before = b.soldier(place).unwrap();
        let class = b.other_class(place, &before.class);
        assert!(b.host.context.owned(|w| w.probe_airborne(place, jets)).unwrap());
        b.now += 1000.;
        assert!(!b.record(0, POST_CHANGE, json!({ "class": class })), "jets {jets}: refused in the air");
        let after = b.soldier(place).unwrap();
        assert_eq!((after.generation, after.class), (before.generation, before.class), "jets {jets}");
    }
}

/// A change spends no reinforcement and is allowed when the team's count is at or below its
/// living soldiers.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_change_spends_no_reinforcement_even_at_the_last_ones() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    b.pose(place);
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    // The team's count at its living soldiers less one (the old gate refused any change from there on).
    // Bots on the field first, so the team has more living soldiers than one.
    for _ in 0..1200 {
        b.tick(0, vec![]);
        if b.host.context.owned(|w| w.probe_living(place)).unwrap() >= 3.0 { break; }
    }
    b.pose(place);
    let (count, living) = b.host.context.owned(|w| w.probe_tickets_below_living(place)).unwrap().expect("his team counts its living soldiers");
    assert!(living >= 2.0 && count <= living - 1.0, "{count} reinforcements, {living} living");
    let changed = b.host.context.owned(|w| w.probe_change(place, &class)).unwrap();
    assert!(changed.is_ok(), "{changed:?}");
    let after = b.soldier(place).unwrap();
    assert_eq!(after.class, class);
    assert_eq!(after.tickets, count, "no reinforcement spent");
}

/// A flag carrier cannot change unit (in one- and two-flag battles), and the flag stays his.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_flag_carrier_cannot_change_unit() {
    for query in ["?map=tat2&era=gcw&mode=ctf&side=all&seed=3&ai=classic", "?map=tat3&era=gcw&mode=1flag&side=all&seed=3&ai=classic"] {
        let mut b = Battle::on(query, 1);
        let place = b.deploy(0);
        b.pose(place);
        let before = b.soldier(place).unwrap();
        let class = b.other_class(place, &before.class);
        assert!(b.host.context.owned(|w| w.probe_give_flag(place)).unwrap(), "{query}: a flag");
        let flags = b.host.context.owned(|w| w.probe_flags()).unwrap();
        let refused = b.host.context.owned(|w| w.probe_change(place, &class)).unwrap();
        assert_eq!(refused, Err("carrying a flag"), "{query}");
        assert_eq!(b.host.context.owned(|w| w.probe_flags()).unwrap(), flags, "{query}: the flag untouched");
        assert_eq!(b.soldier(place).map(|s| s.generation), Some(before.generation), "{query}");
    }
}

/// An open hero offer stays open across a change of unit, whatever class is picked.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_change_keeps_an_open_hero_offer_whatever_the_class() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    let teams = |b: &Battle| b.host.context.owned(|w| w.probe_hero_teams()).unwrap();
    let mut offered = None;
    for _ in 0..1200 {
        b.tick(0, vec![]);
        offered = teams(&b).iter().position(|(offer, _, _)| *offer == Some(place));
        if offered.is_some() { break; }
    }
    let side = offered.expect("a hero offered to the human");
    b.pose(place);
    b.idle(5);
    let before = b.soldier(place).unwrap();
    let class = b.other_class(place, &before.class);
    b.now += 1000.;
    assert!(b.record(0, POST_CHANGE, json!({ "class": class })));
    b.idle(10);
    assert_eq!(b.soldier(place).map(|s| s.class), Some(class));
    assert_eq!(teams(&b)[side].0, Some(place), "the hero offer stays open across a class change");
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A spot of `kind` around `place`'s team's posts, from which he faces the post: his feet, his yaw, his posture.
fn spot(b: &Battle, place: usize, kind: &str) -> Option<([f64; 3], f64, u8)> {
    let find = |name: &'static str| b.host.context.owned(|w| w.probe_find_spot(place, name)).unwrap();
    let (feet, yaw) = match kind {
        "open ground" => find("open").or_else(|| {
            b.host.context.owned(|w| w.probe_pose_at_post(place)).unwrap()?;
            let s = b.soldier(place)?;
            Some((s.position, s.yaw))
        })?,
        "a low overhang" => b.host.context.owned(|w| w.probe_awkward_spot(place, false)).unwrap()?,
        "a parked vehicle" => b.host.context.owned(|w| w.probe_awkward_spot(place, true)).unwrap()?,
        "a low ceiling, crouched" => find("ceiling")?,
        "a ledge's edge" => find("ledge")?,
        "a wall" => find("wall")?,
        "a waist-high parapet" => find("parapet")?,
        "a 40 degree slope" => find("slope")?,
        "stairs" => find("stairs")?,
        _ => return None,
    };
    Some((feet, yaw, u8::from(kind.contains("crouched"))))
}

/// Poses `place` at the spot, lets him settle for 30 ticks, asks for `class`, and steps 30 ticks more.
/// A change made puts the new body exactly at the old feet (position, previous and settled); made or refused,
/// nobody has moved 30 ticks later or is inside anything. Whether the change was made, and why not.
fn holds(b: &mut Battle, place: usize, (feet, yaw, posture): ([f64; 3], f64, u8), class: &str, label: &str) -> Result<String, &'static str> {
    assert!(b.host.context.owned(|w| w.probe_pose_body(place, feet, yaw, posture)).unwrap(), "{label}: posed");
    b.idle(30);
    let before = b.body(place);
    let changed = b.host.context.owned(|w| w.probe_change(place, class)).unwrap();
    let made = b.body(place);
    if changed.is_ok() {
        assert!(made.droideka == class.contains("droideka"), "{label}: the body of {class}");
        for (what, at) in [("position", made.position), ("previous", made.previous), ("settled", made.settled)] {
            assert!(distance(at, before.position) < 1e-9, "{label}: the new body's {what} {at:?}, the old feet {:?}", before.position);
        }
    } else {
        assert_eq!(made, before, "{label}: a refusal ({changed:?}) leaves the body as it was");
    }
    b.idle(30);
    let after = b.body(place);
    let moved = distance(after.position, before.position);
    println!("HOLDS {label}: {changed:?}, posture {} before, moved {moved:.4} m in 30 ticks", before.posture);
    assert!(moved < 0.05, "{label} ({changed:?}): moved {moved:.3} m in the 30 ticks after: {:?} -> {:?}", before.position, after.position);
    assert!(!b.inside(place), "{label} ({changed:?}): inside something at {:?}", after.position);
    changed
}

const SPOTS: [&str; 8] = ["open ground", "a low overhang", "a parked vehicle", "a low ceiling, crouched", "a ledge's edge",
    "a waist-high parapet", "a 40 degree slope", "stairs"];

/// Battles of these maps, each played until every kind of spot was tried somewhere.
const MAPS: [&str; 15] = [
    "?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=off", "?map=yav1&era=gcw&mode=con&side=all&seed=3&ai=off",
    "?map=kas2&era=cw&mode=con&side=rep&seed=3&ai=off", "?map=kam1&era=cw&mode=con&side=rep&seed=3&ai=off",
    "?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=off", "?map=nab2&era=cw&mode=con&side=rep&seed=3&ai=off",
    "?map=uta1&era=cw&mode=con&side=rep&seed=3&ai=off", "?map=hot1&era=gcw&mode=con&side=imp&seed=3&ai=off",
    "?map=hot1&era=gcw&mode=con&side=all&seed=3&ai=off", "?map=geo1&era=cw&mode=con&side=rep&seed=3&ai=off",
    "?map=myg1&era=cw&mode=con&side=rep&seed=3&ai=off", "?map=fel1&era=cw&mode=con&side=rep&seed=3&ai=off",
    "?map=pol1&era=gcw&mode=con&side=all&seed=3&ai=off", "?map=mus1&era=cw&mode=con&side=rep&seed=3&ai=off",
    "?map=dag1&era=gcw&mode=con&side=all&seed=3&ai=off",
];

/// A trooper's change, at every kind of awkward spot, holds for 30 ticks after it:
/// under the Mos Eisley overhang, under a parked vehicle, at a ledge's edge, crouched under a low ceiling (never
/// stood up into it), by a waist-high parapet, on a 40 degree slope and on stairs.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED); several battles"]
fn a_change_holds_every_spot_for_thirty_ticks() {
    let mut tried: Vec<&str> = Vec::new();
    for query in MAPS {
        if SPOTS.iter().all(|kind| tried.contains(kind)) {
            break;
        }
        let mut b = match Battle::try_on(query, 1) {
            Ok(b) => b,
            Err(why) => {
                println!("{query}: not played here ({why})");
                continue;
            }
        };
        let place = b.deploy(0);
        let pending: Vec<&str> = SPOTS.into_iter().filter(|kind| !tried.contains(kind)).collect();
        for kind in pending {
            let Some(found) = spot(&b, place, kind) else { continue };
            let current = b.soldier(place).unwrap().class;
            let class = b.other_class(place, &current);
            let label = format!("{query} {kind}");
            let changed = holds(&mut b, place, found, &class, &label);
            if kind == "open ground" {
                assert!(changed.is_ok(), "{label}: open ground must succeed: {changed:?}");
            }
            if kind.contains("crouched") {
                assert!(changed.is_err(), "{label}: crouched under a low ceiling must be refused");
            }
            tried.push(kind);
            b.idle(40);
        }
    }
    println!("tried: {tried:?}");
    for kind in SPOTS {
        assert!(tried.contains(&kind), "{kind} was tried somewhere");
    }
}

const CW: [&str; 8] = [
    "?map=tat2&era=cw&mode=con&side=cis&seed=3&ai=off", "?map=kas2&era=cw&mode=con&side=cis&seed=3&ai=off",
    "?map=kam1&era=cw&mode=con&side=cis&seed=3&ai=off", "?map=nab2&era=cw&mode=con&side=cis&seed=3&ai=off",
    "?map=uta1&era=cw&mode=con&side=cis&seed=3&ai=off", "?map=geo1&era=cw&mode=con&side=cis&seed=3&ai=off",
    "?map=cor1&era=cw&mode=con&side=cis&seed=3&ai=off", "?map=mus1&era=cw&mode=con&side=cis&seed=3&ai=off",
];

/// A Clone Wars battle of two players with the one whose team fields droidekas deployed: the battle, his place,
/// the droideka's class and his own.
fn droideka_battle() -> (Battle, usize, String, String) {
    for query in CW {
        let Ok(mut b) = Battle::try_on(query, 2) else { continue };
        if let Some((place, droideka)) = b.deploy_beside(|name| name.contains("droideka")) {
            let trooper = b.soldier(place).unwrap().class;
            println!("droideka battle: {query}, {trooper} -> {droideka}");
            return (b, place, droideka, trooper);
        }
    }
    panic!("no Clone Wars battle with droidekas played");
}

/// Makes `place` a trooper (`trooper`) or a droideka again on open ground, when he is not one now.
fn become_(b: &mut Battle, place: usize, droideka: bool, class: &str) {
    if b.body(place).droideka == droideka {
        return;
    }
    let ground = spot(b, place, "open ground").expect("open ground");
    holds(b, place, ground, class, "back on open ground").expect("allowed on open ground");
    b.idle(40);
}

const DROIDEKA_SPOTS: [&str; 5] = ["a wall", "a waist-high parapet", "a 40 degree slope", "stairs", "a ledge's edge"];

/// A trooper becomes a droideka (and back) only where the droideka's own rule for standing
/// finds room: allowed on open ground, and by a wall, a parapet, on a slope, stairs, or a ledge either refused or
/// made where it holds for 30 ticks, never inside anything.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED); several battles"]
fn a_droideka_change_holds_its_spot_or_is_refused() {
    let mut open_done = false;
    let mut tried_to_dk: Vec<&str> = Vec::new();
    let mut wall_refused = false;
    let mut log = Vec::new();
    for query in CW {
        if open_done && DROIDEKA_SPOTS.iter().all(|kind| tried_to_dk.contains(kind)) {
            break;
        }
        let Ok(mut b) = Battle::try_on(query, 2) else { continue };
        let Some((place, droideka)) = b.deploy_beside(|name| name.contains("droideka")) else { continue };
        let trooper = b.soldier(place).unwrap().class;
        if !open_done {
            let ground = spot(&b, place, "open ground").expect("open ground");
            holds(&mut b, place, ground, &droideka, "a droideka on open ground").expect("a droideka where there is room");
            b.idle(40);
            let ground = spot(&b, place, "open ground").expect("open ground");
            holds(&mut b, place, ground, &trooper, "a trooper again on open ground").expect("a trooper where there is room");
            b.idle(40);
            open_done = true;
        }
        let pending: Vec<&str> = DROIDEKA_SPOTS.into_iter().filter(|kind| !tried_to_dk.contains(kind)).collect();
        for kind in pending {
            let Some(found) = spot(&b, place, kind) else { continue };
            for (to_droideka, class) in [(true, droideka.clone()), (false, trooper.clone())] {
                become_(&mut b, place, !to_droideka, if to_droideka { &trooper } else { &droideka });
                let label = format!("{query} {} by {kind}", if to_droideka { "trooper to droideka" } else { "droideka to trooper" });
                let changed = holds(&mut b, place, found, &class, &label);
                if to_droideka && kind == "a wall" && changed.is_err() {
                    wall_refused = true;
                }
                log.push(format!("{label}: {changed:?}"));
                b.idle(40);
            }
            tried_to_dk.push(kind);
        }
    }
    println!("droideka changes: {log:#?}");
    assert!(open_done, "droideka on open ground was tried");
    assert!(wall_refused, "droideka against a wall was refused cleanly");
    for kind in DROIDEKA_SPOTS {
        assert!(tried_to_dk.contains(&kind), "droideka {kind} was tried somewhere");
    }
}

/// No change while his body is not standing still on the ground or something has
/// taken its control away, nor to the class he already is: refused, and his body untouched.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED); several battles"]
fn no_change_unless_he_stands_still_and_free() {
    let soldier = ["same class", "lock", "dive", "landing", "roll", "tumble", "unsupported", "choke", "recon", "grab"];
    for how in soldier {
        let mut b = Battle::on(MAPS[0], 1);
        let place = b.deploy(0);
        b.pose(place);
        b.idle(5);
        let before = b.soldier(place).unwrap();
        let class = if how == "same class" { before.class.clone() } else { b.other_class(place, &before.class) };
        if how != "same class" {
            assert!(b.host.context.owned(|w| w.probe_incapacitate(place, how)).unwrap(), "{how}: applies to a soldier");
        }
        let refused = b.host.context.owned(|w| w.probe_change(place, &class)).unwrap();
        println!("REFUSED soldier {how}: {refused:?}");
        assert!(refused.is_err(), "{how}: refused");
        let after = b.soldier(place).unwrap();
        assert_eq!((after.generation, after.class), (before.generation, before.class), "{how}: untouched");
    }
    for how in ["same class", "ball", "ball jump", "falling", "choke", "grab"] {
        let (mut b, place, droideka, trooper) = droideka_battle();
        become_(&mut b, place, true, &droideka);
        let ground = spot(&b, place, "open ground").expect("open ground");
        assert!(b.host.context.owned(|w| w.probe_pose_body(place, ground.0, ground.1, 0)).unwrap());
        b.idle(70);
        let before = b.body(place);
        assert!(before.droideka);
        let class = if how == "same class" { droideka.clone() } else { trooper.clone() };
        if how != "same class" {
            assert!(b.host.context.owned(|w| w.probe_incapacitate(place, how)).unwrap(), "{how}: applies to a droideka");
        }
        let generation = b.soldier(place).unwrap().generation;
        let refused = b.host.context.owned(|w| w.probe_change(place, &class)).unwrap();
        println!("REFUSED droideka {how}: {refused:?}");
        assert!(refused.is_err(), "droideka {how}: refused");
        assert_eq!(b.soldier(place).map(|s| s.generation), Some(generation), "droideka {how}: untouched");
    }
}

/// What carries goes as shares and is never refilled: a droideka's shield (none from a trooper, its
/// own share back through a trooper), energy, heat, jet fuel, and a burn and a poison continue on the new body
/// (and do not snap back to full on subsequent ticks).
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn shield_energy_heat_and_effects_carry_and_are_never_refilled() {
    let (mut b, place, droideka, trooper) = droideka_battle();
    let share = |pair: Option<(f64, f64)>| pair.filter(|p| p.1 > 0.0).map(|(v, m)| v / m);
    let check = |label: &str, old: &BodyProbe, new: &BodyProbe| {
        if let (Some(was), Some(is)) = (share(old.energy), share(new.energy)) {
            assert!((is - was).abs() < 0.02, "{label}: energy {was} -> {is}");
        }
        if let (Some(was), Some(is)) = (old.fuel, new.fuel) {
            assert!(is <= was + 1e-9, "{label}: fuel {was} -> {is}");
        }
        for channel in [0.0, 1.0] {
            let hottest = |p: &BodyProbe| p.heat.iter().filter(|h| h.2 == channel).map(|h| h.0).fold(None, |m: Option<f64>, h| Some(m.map_or(h, |m| m.max(h))));
            if let (Some(was), Some(is)) = (hottest(old), hottest(new)) {
                assert!(is >= was - 0.02, "{label}: channel {channel} cooled {was} -> {is}");
            }
        }
        for (what, was, is) in [("burn", old.burn, new.burn), ("poison", old.poison, new.poison)] {
            if let Some(was) = was {
                assert!(is.is_some_and(|is| (is - was).abs() < 0.1), "{label}: the {what} continues: {was} -> {is:?}");
            }
        }
    };
    // A trooper worn down becomes a droideka: its shield starts empty (nothing carried one), the rest carried.
    let ground = spot(&b, place, "open ground").expect("open ground");
    assert!(b.host.context.owned(|w| w.probe_pose_body(place, ground.0, ground.1, 0)).unwrap());
    b.idle(10);
    assert!(b.host.context.owned(|w| w.probe_wear(place)).unwrap());
    let old = b.body(place);
    b.host.context.owned(|w| w.probe_change(place, &droideka)).unwrap().expect("a droideka");
    let new = b.body(place);
    assert!(new.droideka);
    assert!(new.shield.is_some_and(|(value, _)| value <= 1e-9), "no shield carried from a trooper: {:?}", new.shield);
    check("trooper to droideka", &old, &new);
    b.idle(5);
    let ticked = b.body(place);
    assert!(share(ticked.energy).is_some_and(|e| e < 0.5), "droideka energy did not snap to full on tick 1: {:?}", ticked.energy);
    assert!(ticked.burn.is_some() && ticked.poison.is_some(), "burn and poison still ticking: {:?} {:?}", ticked.burn, ticked.poison);
    // The droideka worn down to 30 % shield and 25 % energy: through a trooper and back it comes back with no more.
    b.idle(70);
    assert!(b.host.context.owned(|w| w.probe_wear(place)).unwrap());
    let worn = b.body(place);
    let (value, most) = worn.shield.expect("a shield");
    b.host.context.owned(|w| w.probe_change(place, &trooper)).unwrap().expect("a trooper");
    let as_trooper = b.body(place);
    check("droideka to trooper", &worn, &as_trooper);
    b.idle(5);
    let trooper_ticked = b.body(place);
    assert!(share(trooper_ticked.energy).is_some_and(|e| e < 0.6), "trooper energy did not snap to full on tick 1: {:?}", trooper_ticked.energy);
    b.idle(65);
    let before = b.body(place);
    b.host.context.owned(|w| w.probe_change(place, &droideka)).unwrap().expect("a droideka again");
    let back = b.body(place);
    check("trooper to droideka again", &before, &back);
    let (again, again_most) = back.shield.expect("a shield");
    assert!(again / again_most <= value / most + 1e-9, "the shield's share never grows: {} -> {}", value / most, again / again_most);
    // A jet trooper worn down to 20 % fuel: through a regular trooper and back, fuel stays low even after 5 ticks.
    let mut jet_done = false;
    for query in CW {
        let Ok(mut jb) = Battle::try_on(query, 2) else { continue };
        let Some((jp, jet_class)) = jb.deploy_beside(|name| name.contains("jet")) else { continue };
        let plain = jb.soldier(jp).unwrap().class;
        let spot0 = spot(&jb, jp, "open ground").expect("open ground");
        assert!(jb.host.context.owned(|w| w.probe_pose_body(jp, spot0.0, spot0.1, 0)).unwrap());
        jb.idle(10);
        // Non-jet trooper -> jet trooper: fuel starts empty (never refilled) and does not snap to 1.0 on tick 1.
        jb.host.context.owned(|w| w.probe_change(jp, &jet_class)).unwrap().expect("to jet trooper");
        let jet0 = jb.body(jp);
        assert!(jet0.fuel.is_some_and(|f| f <= 1e-9), "fuel from non-jet starts empty: {:?}", jet0.fuel);
        jb.idle(5);
        let jet5 = jb.body(jp);
        assert!(jet5.fuel.is_some_and(|f| f < 0.5), "fuel did not snap to 1.0 on tick 1: {:?}", jet5.fuel);
        // Worn jet trooper (20 % fuel) -> plain trooper -> jet trooper: fuel stays <= 0.25 after ticks.
        jb.idle(70);
        assert!(jb.host.context.owned(|w| w.probe_wear(jp)).unwrap());
        assert!(jb.body(jp).fuel.is_some_and(|f| (f - 0.2).abs() < 0.01));
        jb.host.context.owned(|w| w.probe_change(jp, &plain)).unwrap().expect("jet to plain");
        jb.idle(70);
        jb.host.context.owned(|w| w.probe_change(jp, &jet_class)).unwrap().expect("plain back to jet");
        let jet_back = jb.body(jp);
        assert!(jet_back.fuel.is_some_and(|f| f <= 0.2 + 1e-9), "carried fuel never grows: {:?}", jet_back.fuel);
        jb.idle(5);
        let jet_back5 = jb.body(jp);
        assert!(jet_back5.fuel.is_some_and(|f| f < 0.5), "carried fuel did not snap to 1.0 on tick 1: {:?}", jet_back5.fuel);
        jet_done = true;
        break;
    }
    assert!(jet_done, "a jet trooper class was tested");
}

/// The bytes of a publication a client is sent (its shared snapshots and own packets).
fn published(p: &Option<bfe_server::world_worker::DecodedPublication>) -> Vec<u8> {
    p.iter().flat_map(|p| p.shared.iter().flat_map(|g| g.parts.concat()).chain(p.own_packets.iter().flat_map(|o| o.bytes.clone()))).collect()
}

/// A refused change leaves the world exactly as no request at all, tick for tick: two battles played
/// alike, one asked for refused changes (his own class; while landing; crouched under a low ceiling; droideka by a
/// wall), the other not.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_refused_change_leaves_the_world_as_no_request() {
    let query = "?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=classic";
    let (mut asked, mut quiet) = (Battle::on(query, 1), Battle::on(query, 1));
    let place = asked.deploy(0);
    assert_eq!(quiet.deploy(0), place);
    let digest = |b: &Battle| b.host.context.owned(|w| w.probe_digest()).unwrap();
    let step = |b: &mut Battle| {
        b.now += 1000. / 60.;
        b.host.step(b.now, (1_700_000_000_000.0 + b.now) as _).unwrap()
    };
    for _ in 0..30 {
        assert_eq!(published(&step(&mut asked)), published(&step(&mut quiet)), "alike before anything is asked");
    }
    assert_eq!(digest(&asked), digest(&quiet), "alike before anything is asked");
    let ceiling = spot(&asked, place, "a low ceiling, crouched");
    for how in ["his own class", "while landing", "crouched under a low ceiling"] {
        for b in [&mut asked, &mut quiet] {
            match how {
                "while landing" => {
                    b.pose(place);
                    assert!(b.host.context.owned(|w| w.probe_incapacitate(place, "landing")).unwrap());
                }
                "crouched under a low ceiling" => {
                    let Some((feet, yaw, posture)) = ceiling else { continue };
                    assert!(b.host.context.owned(|w| w.probe_pose_body(place, feet, yaw, posture)).unwrap());
                }
                _ => { b.pose(place); }
            }
            b.now += 1000.;
        }
        if how == "crouched under a low ceiling" && ceiling.is_none() {
            println!("no low ceiling found");
            continue;
        }
        let own = asked.soldier(place).unwrap().class;
        let class = if how == "his own class" { own.clone() } else { asked.other_class(place, &own) };
        assert!(!asked.record(0, POST_CHANGE, json!({ "class": class })), "{how}: refused");
        assert_eq!(digest(&asked), digest(&quiet), "{how}: the world as it was");
        for tick in 0..30 {
            let (a, q) = (step(&mut asked), step(&mut quiet));
            assert_eq!(published(&a), published(&q), "{how}: tick {tick} after");
            assert_eq!(digest(&asked), digest(&quiet), "{how}: tick {tick} after");
        }
        println!("{how}: alike for 30 ticks");
    }
    // Also a droideka refused against a wall (no ghost body, no spawn notice, no generation bump, no cooldown).
    let mut dk_checked = false;
    for cw in CW {
        let (Ok(mut a), Ok(mut q)) = (Battle::try_on(cw, 2), Battle::try_on(cw, 2)) else { continue };
        let Some((dp, droideka)) = a.deploy_beside(|n| n.contains("droideka")) else { continue };
        let Some((qp, _)) = q.deploy_beside(|n| n.contains("droideka")) else { continue };
        assert_eq!(dp, qp);
        let Some((feet, yaw, posture)) = spot(&a, dp, "a wall") else { continue };
        let peer_idx = a.places().iter().position(|&p| p == dp).unwrap();
        for b in [&mut a, &mut q] {
            assert!(b.host.context.owned(|w| w.probe_pose_body(dp, feet, yaw, posture)).unwrap());
            b.idle(30);
            b.now += 1000.;
        }
        assert_eq!(digest(&a), digest(&q), "droideka wall: alike before");
        if !a.record(peer_idx, POST_CHANGE, json!({ "class": droideka })) {
            assert_eq!(digest(&a), digest(&q), "droideka wall: refused leaves digest identical");
            for tick in 0..30 {
                let (pa, pq) = (step(&mut a), step(&mut q));
                assert_eq!(published(&pa), published(&pq), "droideka wall: tick {tick} after");
                assert_eq!(digest(&a), digest(&q), "droideka wall: tick {tick} after");
            }
            dk_checked = true;
            println!("droideka wall ({cw}): alike for 30 ticks");
            break;
        }
    }
    assert!(dk_checked, "droideka refused against a wall was checked for identical digest");
}

/// A refused change tells its player why (his screen stays open with the reason).
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_refused_change_tells_its_player_why() {
    let mut b = Battle::new(1);
    let place = b.deploy(0);
    b.pose(place);
    let own = b.soldier(place).unwrap().class;
    b.now += 1000.;
    assert!(!b.record(0, POST_CHANGE, json!({ "class": own })));
    let mut told = Vec::new();
    b.host.send_notices(|peer, bytes| {
        told.push((peer.to_string(), String::from_utf8_lossy(bytes).into_owned()));
        true
    });
    assert!(told.iter().any(|(peer, text)| *peer == b.peers[0].id && text.contains("post_change.refused:already that class")),
        "the reason sent to him: {told:?}");
}

/// One 2004 tick, the client acknowledging what it was sent.
fn step_2004(host: &mut NativeWorldHost, now: &mut f64) {
    *now += 1000. / 60.;
    if let Some(publication) = host.step(*now, (1_700_000_000_000.0 + *now) as _).unwrap() {
        if publication.shared.iter().any(|g| g.clients.iter().any(|c| c == "one")) {
            let mut ack = ACK_MAGIC.to_le_bytes().to_vec();
            ack.extend_from_slice(&(publication.epoch as u16).to_le_bytes());
            ack.extend_from_slice(&publication.tick.to_le_bytes());
            host.handle_input("one", &ack, *now);
        }
    }
}

/// The 2004 input packet with one spawn edge (`edge` of life `generation`): `class` at post 0.
fn spawn_2004(host: &mut NativeWorldHost, now: f64, generation: u32, edge: u32, class: u16) {
    let mut spawn = INPUT_MAGIC.to_le_bytes().to_vec();
    spawn.extend_from_slice(&1u32.to_le_bytes());
    spawn.extend_from_slice(&generation.to_le_bytes());
    spawn.extend_from_slice(&[0, 0, 1, 0]);
    spawn.extend_from_slice(&edge.to_le_bytes());
    spawn.extend_from_slice(&host.tick.to_le_bytes());
    spawn.push(3);
    spawn.extend_from_slice(&class.to_le_bytes());
    spawn.extend_from_slice(&0u16.to_le_bytes());
    host.handle_input("one", &spawn, now);
}

/// Rounds 5 and 6 (2004): the change asked as a 2004 client asks it (a spawn edge while alive) makes the new
/// soldier at the old place, with his hit shapes there, and he holds it for 30 ticks; his own class is refused.
#[test]
#[ignore = "requires the 2004 content (BFE_CONTENT_DIR)"]
fn a_2004_change_makes_the_soldier_at_the_old_place() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR"));
    let mut host = NativeWorldHost::load_from_content(&root, "?map=nab2&side=rep&ai=classic&seed=1", 1).unwrap();
    let mut now = 1000.;
    let welcome = host.add_player("one", "Player 0", false, false, false).unwrap();
    host.handle_start("one", now);
    let class_id = |host: &NativeWorldHost, name: &str| host.registry_descriptor["classes"].as_array().unwrap().iter()
        .find(|e| e[1].as_str() == Some(name)).unwrap()[0].as_u64().unwrap() as u16;
    let class = class_id(&host, &welcome.class_name);
    // As a 2004 client does: acknowledge the whole snapshots, and after four steady seconds a spawn of his class
    // at post 0 (the 2004 input packet: one edge).
    let mut place = None;
    for tick in 1..=60 * 10u32 {
        step_2004(&mut host, &mut now);
        if tick == 60 * 4 {
            spawn_2004(&mut host, now, welcome.generation, 1, class);
        }
        place = host.context.owned(|w| w.probe_human_places().into_iter().find(|&p| w.probe_soldier(p).is_some())).unwrap();
        if place.is_some() { break; }
    }
    let places = host.context.owned(|w| w.probe_human_places()).unwrap();
    let place = place.unwrap_or_else(|| panic!("his soldier stands: human places {places:?}, welcome unit {}", welcome.unit_id));
    let posed = host.context.owned(|w| w.probe_pose_at_post(place)).unwrap();
    assert!(posed.is_some(), "a post of his team");
    for _ in 0..30 { step_2004(&mut host, &mut now); }
    let before = host.context.owned(|w| w.probe_soldier(place)).unwrap().expect("he lives");
    let life = before.generation as u32;
    // His own class: refused, he plays on.
    let own = class_id(&host, &before.class);
    spawn_2004(&mut host, now, life, 1, own);
    for _ in 0..3 { step_2004(&mut host, &mut now); }
    let same = host.context.owned(|w| w.probe_soldier(place)).unwrap().expect("he lives");
    assert_eq!((same.generation, &same.class), (before.generation, &before.class), "his own class is no change");
    let before = same;
    let other = host.context.owned(|w| w.probe_tail_roster(place)).unwrap().into_iter().find(|c| *c != before.class).expect("another class");
    let other_id = class_id(&host, &other);
    spawn_2004(&mut host, now, life, 2, other_id);
    let mut after = None;
    for _ in 0..3 {
        step_2004(&mut host, &mut now);
        after = host.context.owned(|w| w.probe_soldier(place)).unwrap().filter(|s| s.generation != before.generation);
        if after.is_some() { break; }
    }
    let after = after.expect("the new soldier, asked by the spawn edge while alive");
    assert_eq!(after.class, other);
    assert!(distance(after.position, before.position) < 1e-6, "{:?} -> {:?}", before.position, after.position);
    let (centre, _) = host.context.owned(|w| w.probe_shapes(place)).unwrap().unwrap();
    assert!(close(centre, before.position) < 1.0 && (centre[1] - before.position[1]).abs() < 2.0,
        "hit shapes at {centre:?}, soldier at {:?}", after.position);
    for _ in 0..30 { step_2004(&mut host, &mut now); }
    let held = host.context.owned(|w| w.probe_soldier(place)).unwrap().expect("he lives");
    assert_eq!(held.generation, after.generation);
    assert!(distance(held.position, before.position) < 0.05, "30 ticks after: {:?} -> {:?}", before.position, held.position);
    assert!(!host.context.owned(|w| w.probe_inside(place)).unwrap().unwrap(), "inside something at {:?}", held.position);
}

#[path = "support/snapshot.rs"]
mod snapshot;

#[path = "support/infantry_and_conquest.rs"]
mod infantry_and_conquest;
