//! Who is aboard a hull, from the authority's records to the 2004 HUD's drawn
//! quads: the seat pips beside the hull's health and the hull's map marker.
//! Every step goes through the real snapshot writer and reader, once as a local
//! battle delivers it and once as a server's packets do.
use super::{heading_tests::empty_hud, hud_model, k, r, seat_pips, Hud, Post, Receiver, A, H, P, PC, U};
use crate::local::publication::Publication;
use bfe_family::GameFamily::{Swbf1, Swbf2};
use bfe_render::{
    hud_model::{HudModel, GRAY, GREEN, RED, WHITE},
    interface::{Asset, Color},
};
use bfe_sim::{
    gen::{
        WireField, WireOwn, WirePublicationOutput, WirePublishedGroup, WirePublishedOwn, WireRecord, WireRecordKind as Kind,
        WireRecordState, WireSeatAngles, WireSnapshot, WireSpan,
    },
    store::{block::Block, Strings},
    wire::{codec, records, PositionBounds},
};
use serde_json::Value;

const TROOPER: f64 = 0.;
const TANK: f64 = 1.;
const WALKER: f64 = 2.;
const HULL_ICON: u32 = 40;
const MAP_PICTURE: u32 = 41;
/// The player: unit 1 of team 1.
const OWN: u32 = 1;

/// The authority's side: what it publishes each tick, as a delta on the last tick the client has whole.
#[derive(Default)]
struct Authority {
    slots: records::SnapshotSlotTable,
    last: Option<WireSnapshot>,
    acked: Option<(WireSnapshot, Vec<WireField>)>,
    /// Whether the battle is decided and the posts the player may spawn at, as they stand.
    posts: Option<(bool, Vec<usize>)>,
    /// The player's own summary of them and the tick it was last written at: the publisher
    /// sends one for six ticks (`summaries_due`).
    list: Option<(f64, WireField)>,
}
/// One tick's packets, delivered or not.
struct Sent {
    tick: f64,
    parts: Vec<Vec<u8>>,
    own: Vec<u8>,
    state: (WireSnapshot, Vec<WireField>),
}

fn rider(id: u32, team: f64, seat: Option<(u32, usize)>) -> Vec<WireRecord> {
    let mut rows = vec![WireRecord {
        kind: Kind::Soldier, id: id.into(), generation: 1., class_id: Some(TROOPER), team: Some(team), health: Some(1.),
        yaw: Some(0.), pitch: Some(0.), state: WireRecordState::F64(0.), position: Some([0.; 3]), ..Default::default()
    }];
    rows.push(WireRecord {
        kind: Kind::Seat, id: id.into(), generation: 1., vehicle_id: Some(seat.map_or(0., |(hull, _)| hull.into())),
        seat_index: Some(seat.map_or(0., |(_, index)| index as f64)), ..Default::default()
    });
    rows
}
fn hull(id: u32, generation: u32, class: f64, team: f64, x: f64, seats: usize) -> Vec<WireRecord> {
    vec![
        WireRecord {
            kind: Kind::Vehicle, id: id.into(), generation: generation.into(), class_id: Some(class), team: Some(team),
            health: Some(1.), state: WireRecordState::F64(5.), position: Some([x, 0., 0.]), quaternion: Some([0., 0., 0., 1.]),
            ..Default::default()
        },
        WireRecord {
            kind: Kind::Mount, id: id.into(), generation: generation.into(),
            // Hull 20 stands on the first pad, 21 on the second.
            slot: Some(f64::from(id) - 20.), seats: Some(vec![WireSeatAngles { yaw: 0., pitch: 0. }; seats]), ..Default::default()
        },
    ]
}
fn retire(id: u32) -> Vec<WireRecord> {
    vec![WireRecord { kind: Kind::Tombstone, id: id.into(), ..Default::default() }]
}

impl Authority {
    /// Publishes one tick of these rows and hands it whole to the client.
    fn tick(&mut self, receiver: &mut Receiver, local: bool, rows: &[Vec<WireRecord>]) {
        let Sent { tick, parts, own, state } = self.publish(rows);
        receiver.publications.clear();
        if local {
            let mut bytes = Vec::new();
            let mut append = |part: &[u8]| {
                let span = WireSpan { offset: bytes.len() as u32, length: part.len() as u32 };
                bytes.extend_from_slice(part);
                span
            };
            let shared = WirePublishedGroup {
                clients: vec![1], parts: parts.iter().map(|part| append(part)).collect(), ..Default::default()
            };
            let output = WirePublicationOutput {
                epoch: 1., tick, shared: vec![shared], own: vec![WirePublishedOwn { client: 1, span: append(&own) }],
                byte_length: bytes.len() as u32, ..Default::default()
            };
            let mut block = Block::new();
            Publication::from_welcome(&output, &bytes, &mut block).unwrap().deliver(1, receiver, arrival(tick)).unwrap();
            assert_eq!(receiver.error(), None);
        } else {
            arrive(receiver, tick, &parts);
            arrive(receiver, tick, &[own]);
        }
        assert_eq!(Publication::acknowledgement(receiver), [1., tick], "the client applied the whole tick");
        self.acked = Some(state);
    }
    fn publish(&mut self, rows: &[Vec<WireRecord>]) -> Sent {
        let bounds = PositionBounds::LEGACY;
        let tick = self.next();
        let snapshot = records::snapshot_from_records(
            tick, 1., &rows.concat(), vec![], &mut self.slots, &bounds, self.last.as_ref(), &Strings::new(),
        ).unwrap();
        let (base, sent) = self.acked.as_ref().map_or((None, &[][..]), |(base, sent)| (Some(base), sent));
        let parts = codec::encode_entities(&snapshot, base, 1., bounds.width()).unwrap();
        if self.lists_anew() {
            self.list = self.posts.as_ref().map(|(ended, posts)| {
                (tick, WireField { id: 65536., schema: 3., generation: 1., payload: summary(*ended, posts) })
            });
        }
        let fields: Vec<_> = self.list.iter().map(|(_, field)| field.clone()).collect();
        let own = codec::own_datagram(&WireOwn {
            tick, epoch: 1., interval: 1., own_parts: 1., baseline_tick: base.map_or(0., |base| base.tick),
            summaries: Some(fields.clone()), baseline_summaries: Some(sent.to_vec()), ..Default::default()
        }).unwrap();
        self.last = Some(snapshot.clone());
        Sent { tick, parts, own, state: (snapshot, fields) }
    }
    fn next(&self) -> f64 {
        self.last.as_ref().map_or(6., |last| last.tick + 1.)
    }
    /// Whether the next tick writes the list again.
    fn lists_anew(&self) -> bool {
        self.list.as_ref().is_none_or(|(written, _)| self.next() >= written + 6.)
    }
}
fn arrive(receiver: &mut Receiver, tick: f64, packets: &[Vec<u8>]) {
    for packet in packets {
        receiver.message(false, packet, arrival(tick));
    }
    assert_eq!(receiver.error(), None);
}
fn arrival(tick: f64) -> f64 {
    100. + tick * 1000. / 60.
}
/// The server's own summary for a player of team 1.
fn summary(ended: bool, posts: &[usize]) -> Vec<u8> {
    let mut bytes = vec![0; 24];
    bytes[8] = 1;
    bytes[15] = ended.into();
    bytes.extend([0, 0, posts.len() as u8]);
    bytes.extend(posts.iter().flat_map(|post| (*post as u16).to_le_bytes()));
    bytes.extend([0, 0]);
    bytes
}
/// The record of a shot fired from the hull's first seat at `tick`, whenever it arrives.
fn shot(receiver: &mut Receiver, tick: f64, owner: u32, hull: u32) {
    let mut row = [0.; r::STRIDE];
    row[r::KIND] = k::COMBAT.into();
    row[r::ID] = 1000. * tick + receiver.latest;
    row[r::GENERATION] = 1.;
    row[r::TICK] = tick;
    row[r::SCHEMA] = 8.;
    let event = format!(r#"{{"kind":"shot","ownerId":{owner},"ownerGeneration":1,"mountId":{hull},"mountGeneration":1,"seat":0,"weaponId":5}}"#);
    receiver.publications.push(&row, event.as_bytes());
}

fn client(local: bool) -> Receiver {
    let mut receiver = Receiver::new(Value::Null);
    receiver.control_family = Swbf1;
    receiver.registry = true;
    receiver.welcomed = true;
    receiver.deployed_local = local;
    receiver.own.id = OWN.into();
    receiver.own.generation = 1.;
    receiver.own.team = 1;
    receiver.own.alive = true;
    receiver
}
/// The player's own correction, which names his seat apart from the public records.
fn sit(receiver: &mut Receiver, seat: Option<(u32, u32, usize)>) {
    receiver.own.mount = seat;
    receiver.own.mount_kind = if seat.is_some() { k::VEHICLE } else { 0 };
}

/// A HUD whose vehicles have a map picture (soldiers have none), with teams 1 and 2 at war.
fn hud() -> Hud {
    let mut hud = empty_hud();
    let mut relations = [[0.; 8]; 8];
    for (a, b, relation) in [(1, 1, 1.), (2, 2, 1.), (1, 2, -1.), (2, 1, -1.)] {
        relations[a][b] = relation;
    }
    hud.radar = super::super::radar::Teams::fixture(relations, [false; 8]);
    hud.teams = [[200.; 4]; 8];
    hud.feed = super::super::hud_feed::Feed::new(super::super::hud_feed::Tables::with_command_class(WALKER as usize));
    let mut soldier = [0.; U::WORDS];
    soldier[U::SOLDIER] = 1.;
    soldier[U::HAS_MAP_TEXTURE] = 1.;
    let mut vehicle = [0.; U::WORDS];
    vehicle[U::KIND] = 2.;
    vehicle[U::TEXTURE] = HULL_ICON.into();
    vehicle[U::HAS_MAP_TEXTURE] = 1.;
    vehicle[U::SCALE] = 2.;
    hud.unit_defs = vec![soldier, vehicle, vehicle];
    for slot in 0..2 {
        hud.posts.push(Post {
            id: PAD + slot, row: [0.; P::WORDS], label: String::new(), map: String::new(), region: None, counts: [[0.; PC::WORDS]; 8],
            count: 0, building: false, seen: None, mobile: Some((slot, vec![super::MobileClass { id: WALKER as usize, label: String::new(), spawns: true }])),
        });
    }
    hud
}
/// The registry id of the first pad's post.
const PAD: usize = 30;
fn screen() -> HudModel {
    let mut model = HudModel::new();
    for (i, asset) in model.assets.iter_mut().enumerate() {
        *asset = Asset { texture: i as i32, width: 32., height: 32., ready: true };
    }
    let x = &mut model.input;
    x[H::HEIGHT] = 768.;
    x[H::ASPECT] = 4. / 3.;
    x[H::FOV] = 60.;
    x[H::COUNTDOWN] = f64::NAN;
    x[H::PLAYER] = 1.;
    x[H::ARSENAL] = 1.;
    x[H::HEALTH] = 1.;
    x[H::MAP] = 1.;
    x[H::MAP_IMAGE] = MAP_PICTURE.into();
    x[H::MAP_HALF] = 500.;
    x[H::MAP_SCALE] = 2.5;
    model
}

/// What the HUD draws: each lit pip's place and colour, how many pips there are, and
/// each hull marker's colour, from left to right.
#[derive(Debug, PartialEq)]
struct Shown {
    slots: usize,
    lit: Vec<(usize, Color)>,
    hulls: Vec<Color>,
}
fn draw(hud: &mut Hud, model: &mut HudModel, receiver: &Receiver) -> Shown {
    frame(hud, model, receiver).1
}
/// One frame of the HUD: the command vehicles' posts lost in it, and what it draws.
fn frame(hud: &mut Hud, model: &mut HudModel, receiver: &Receiver) -> (Vec<(u8, usize)>, Shown) {
    let (lost, count) = hud.read_battle(model, receiver);
    let mount = receiver.own.mount.and_then(|(id, life, _)| receiver.record(k::VEHICLE, id.into(), life.into()));
    let x = &mut model.input;
    x[H::DT] = 1. / 60.;
    x[H::SEATS..H::SEATS + 5].copy_from_slice(&seat_pips(&hud.feed, receiver, mount));
    x[H::VEHICLE] = f64::from(receiver.own.mount_kind == k::VEHICLE);
    hud.radar.publish(x, receiver, &hud.teams);
    x[H::HAS_VIEWER] = 1.;
    x[H::HAS_CONTROL] = 1.;
    x[H::CONTROL_SCAN] = 50.;
    hud.publish_units(x, receiver);
    model.update();
    model.build(0);
    let batch = &model.batch;
    let tint = |quad: usize| std::array::from_fn(|i| f64::from(batch.tint[quad * 16 + i]));
    let quads = |texture: u32| batch.draws.iter().filter(move |d| d.texture == texture).flat_map(|d| {
        (d.first / 6..(d.first + d.count) / 6).collect::<Vec<_>>()
    });
    let pip = |v: f64| quads(A::HUD2).filter(move |q| {
        (batch.uv[q * 8] - 0.015625).abs() < 1e-6 && (f64::from(batch.uv[q * 8 + 1]) - v).abs() < 1e-6
    });
    let places: Vec<f32> = pip(0.351562).map(|q| batch.position[q * 12]).collect();
    let lit = pip(0.5).map(|q| {
        let place = places.iter().position(|x| (x - batch.position[q * 12]).abs() < 1e-4).expect("a lit pip has a slot");
        (place, tint(q))
    }).collect();
    let mut hulls: Vec<(f32, Color)> = quads(HULL_ICON).map(|q| (batch.position[q * 12], tint(q))).collect();
    hulls.sort_by(|a, b| a.0.total_cmp(&b.0));
    (lost[..count].to_vec(), Shown { slots: places.len(), lit, hulls: hulls.into_iter().map(|(_, color)| color).collect() })
}
fn same(shown: &Shown, slots: usize, lit: &[(usize, Color)], hulls: &[Color], step: &str) {
    // The colours only: the panel and the radar each fade by their own clock.
    let close = |a: &Color, b: &Color| a.iter().zip(b).take(3).all(|(a, b)| (a - b).abs() < 1e-3);
    assert!(
        shown.slots == slots
            && shown.lit.len() == lit.len()
            && shown.lit.iter().zip(lit).all(|(a, b)| a.0 == b.0 && close(&a.1, &b.1))
            && shown.hulls.len() == hulls.len()
            && shown.hulls.iter().zip(hulls).all(|(a, b)| close(a, b)),
        "{step}: drew {shown:?}, expected {slots} pips, {lit:?} lit and hulls {hulls:?}"
    );
}

#[test]
fn seat_pips_and_the_map_follow_everyone_aboard_locally_and_online() {
    for local in [true, false] {
        let (mut hud, mut model) = (hud(), screen());
        let (mut world, mut receiver) = (Authority::default(), client(local));
        let tank = |life| hull(20, life, TANK, 1., 0., 3);
        let mut step = |receiver: &mut Receiver, own: Option<(u32, u32, usize)>, rows: &[Vec<WireRecord>], what: &str, slots, lit: &[(usize, Color)], color| {
            world.tick(receiver, local, rows);
            sit(receiver, own);
            same(&draw(&mut hud, &mut model, receiver), slots, lit, &[color], &format!("{what} (local: {local})"));
        };
        let on_foot = |id| rider(id, 1., None);
        let aboard = |id, seat| rider(id, 1., Some((20, seat)));
        let r = &mut receiver;
        // On foot beside an empty tank of his own team: no pips, and a neutral marker.
        step(r, None, &[on_foot(OWN), on_foot(2), tank(1)], "empty", 0, &[], GRAY);
        // A teammate drives it away; whether he is a bot or a person, the record is the same.
        step(r, None, &[on_foot(OWN), aboard(2, 0), tank(1)], "a teammate drives", 0, &[], GREEN);
        // The player takes the gun, then the teammate and a third man fill it.
        step(r, Some((20, 1, 1)), &[aboard(OWN, 1), aboard(2, 0), tank(1)], "the player boards", 3, &[(0, GREEN), (1, WHITE)], GREEN);
        step(r, Some((20, 1, 1)), &[aboard(OWN, 1), aboard(2, 0), aboard(3, 2), tank(1)], "full", 3, &[(0, GREEN), (1, WHITE), (2, GREEN)], GREEN);
        // The driver gets out, and the passenger moves to his seat.
        step(r, Some((20, 1, 1)), &[aboard(OWN, 1), on_foot(2), aboard(3, 2), tank(1)], "the driver leaves", 3, &[(1, WHITE), (2, GREEN)], GREEN);
        step(r, Some((20, 1, 1)), &[aboard(OWN, 1), on_foot(2), aboard(3, 0), tank(1)], "the passenger moves up", 3, &[(0, GREEN), (1, WHITE)], GREEN);
        // The player's own correction may come before the public record of his new seat.
        step(r, Some((20, 1, 2)), &[aboard(OWN, 1), on_foot(2), aboard(3, 0), tank(1)], "the player moves back", 3, &[(0, GREEN), (2, WHITE)], GREEN);
        step(r, Some((20, 1, 2)), &[aboard(OWN, 2), on_foot(2), on_foot(3), tank(1)], "alone", 3, &[(2, WHITE)], GREEN);
        // The last one out leaves it neutral, though his public record still has him aboard.
        step(r, None, &[aboard(OWN, 2), on_foot(2), on_foot(3), tank(1)], "the player leaves", 0, &[], GRAY);
        // A rider gone with his whole record holds no seat.
        step(r, None, &[on_foot(OWN), aboard(3, 0), tank(1)], "a last ride", 0, &[], GREEN);
        step(r, None, &[on_foot(OWN), retire(3), tank(1)], "the rider is removed", 0, &[], GRAY);
        // The tank is lost with a man aboard, and a new one takes its number.
        step(r, None, &[on_foot(OWN), aboard(2, 0), tank(1)], "driven again", 0, &[], GREEN);
        step(r, None, &[on_foot(OWN), on_foot(2), tank(2)], "its number reused", 0, &[], GRAY);
        step(r, Some((20, 2, 0)), &[aboard(OWN, 0), on_foot(2), tank(2)], "the new one boarded", 3, &[(0, WHITE)], GREEN);
        // A correction from the lost tank's life lights nothing on the new one.
        step(r, Some((20, 1, 0)), &[on_foot(OWN), on_foot(2), tank(2)], "an old life's seat", 0, &[], GRAY);
    }
}

#[test]
fn a_passenger_without_a_weapon_sees_who_is_aboard() {
    let (mut hud, mut model) = (hud(), screen());
    model.input[H::ARSENAL] = 0.;
    let (mut world, mut receiver) = (Authority::default(), client(false));
    let tank = || hull(20, 1, TANK, 1., 0., 3);
    sit(&mut receiver, Some((20, 1, 2)));
    world.tick(&mut receiver, false, &[rider(OWN, 1., Some((20, 2))), rider(2, 1., Some((20, 0))), tank()]);
    same(&draw(&mut hud, &mut model, &receiver), 3, &[(0, GREEN), (2, WHITE)], &[GREEN], "a passenger");
    // On foot without a weapon the panel stays away, as in a seat whose vehicle has not come.
    for seat in [None, Some((77, 1, 0))] {
        sit(&mut receiver, seat);
        same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[GREEN], "no vehicle");
        assert!(!model.batch.draws.iter().any(|draw| draw.texture == A::HUD_HEALTH), "{seat:?}");
    }
}

#[test]
fn the_first_seat_taken_says_whose_a_hull_is() {
    let (mut hud, mut model) = (hud(), screen());
    let (mut world, mut receiver) = (Authority::default(), client(false));
    for (ours, colour) in [((20, 1), RED), ((20, 0), GREEN)] {
        let enemy = (20, 1 - ours.1);
        world.tick(&mut receiver, false, &[rider(OWN, 1., None), rider(2, 2., Some(enemy)), rider(3, 1., Some(ours)), hull(20, 1, TANK, 1., 20., 2)]);
        same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[colour], "both aboard");
    }
}

#[test]
fn a_hull_on_the_map_shows_by_whoever_holds_it() {
    for local in [true, false] {
        let (mut hud, mut model) = (hud(), screen());
        let (mut world, mut receiver) = (Authority::default(), client(local));
        // The player's sensor reaches 50 m. A tank of each team stands inside it and one of each outside.
        let mut look = |receiver: &mut Receiver, crews: [Option<(f64, u32)>; 4]| {
            let mut rows = vec![rider(OWN, 1., None)];
            for (i, crew) in (2..).zip(crews) {
                rows.push(match crew {
                    Some((team, tank)) => rider(i, team, Some((tank, 0))),
                    None => rider(i, 1., None),
                });
            }
            rows.extend([(20, 1., 20.), (21, 2., 40.), (22, 1., 80.), (23, 2., 100.)].map(|(id, team, x)| hull(id, 1, TANK, team, x, 2)));
            world.tick(receiver, local, &rows);
            draw(&mut hud, &mut model, receiver).hulls
        };
        let check = |shown: &[Color], expected: &[Color], step: &str| {
            same(&Shown { slots: 0, lit: vec![], hulls: shown.to_vec() }, 0, &[], expected, step);
        };
        // Empty hulls are neutral, but still show by their own team's rule: his team's always, the
        // enemy's only where a sensor finds it.
        // The map is turned about the player, so the furthest hull comes first.
        let shown = look(&mut receiver, [None; 4]);
        check(&shown, &[GRAY, GRAY, GRAY], "empty");
        // Taken by the other side, a hull is that side's: the player's team drives the enemy's far tank.
        let shown = look(&mut receiver, [Some((2., 20)), Some((1., 21)), None, Some((1., 23))]);
        check(&shown, &[GREEN, GRAY, GREEN, RED], "taken");
        // Everyone gets out again.
        let shown = look(&mut receiver, [None; 4]);
        // Nobody on his team holds the enemy's far tank now, so it is off the map at once: left to fade,
        // it would show the next enemy to board it.
        check(&shown, &[GRAY, GRAY, GRAY], "left");
    }
}

/// Team zero stays visible on the map even outside sensor range. Boarding restores the crew's visibility rules.
#[test]
fn neutral_vehicles_show_even_outside_sensor_range() {
    for local in [true, false] {
        let (mut hud, mut model) = (hud(), screen());
        let (mut world, mut receiver) = (Authority::default(), client(local));
        let mut look = |team: f64, seat: Option<(u32, usize)>, x: f64, expected: &[Color], what: &str| {
            world.tick(&mut receiver, local, &[rider(OWN, 1., None), rider(2, 1., seat), hull(20, 1, TANK, team, x, 2)]);
            same(&draw(&mut hud, &mut model, &receiver), 0, &[], expected, &format!("{what} (local: {local})"));
        };
        look(0., None, 100., &[GRAY], "far away");
        look(1., Some((20, 0)), 100., &[GREEN], "a friend drives it");
        look(0., None, 100., &[GRAY], "left out of sensor range");
    }
}

#[test]
fn an_enemy_who_takes_our_hull_out_of_sensor_range_is_not_given_away() {
    for (local, class) in [(true, TANK), (false, TANK), (false, WALKER)] {
        let (mut hud, mut model) = (hud(), screen());
        let (mut world, mut receiver) = (Authority::default(), client(local));
        let empty = if class == WALKER { GREEN } else { GRAY };
        let mut look = |hud: &mut Hud, seat: Option<(u32, usize)>, x: f64| {
            world.tick(&mut receiver, local, &[rider(OWN, 1., None), rider(2, 2., seat), hull(20, 1, class, 1., x, 2)]);
            draw(hud, &mut model, &receiver).hulls
        };
        let check = |shown: &[Color], expected: &[Color], step: &str| {
            same(&Shown { slots: 0, lit: vec![], hulls: shown.to_vec() }, 0, &[], expected, &format!("{step} (local: {local}, class {class})"));
        };
        // Ours and empty, it is on the map wherever it stands.
        for _ in 0..3 {
            check(&look(&mut hud, None, 100.), &[empty], "empty");
        }
        for _ in 0..3 {
            check(&look(&mut hud, Some((20, 0)), 100.), &[], "taken unseen");
        }
        // A sensor finds it, and it fades from there as any lost contact does.
        check(&look(&mut hud, Some((20, 0)), 40.), &[RED], "found");
        let shown = look(&mut hud, Some((20, 0)), 100.);
        check(&shown, &[RED], "lost again");
        assert!(shown[0][3] < 1., "{shown:?}");
        // An enemy army down to its last soldiers is on the map in full.
        hud.teams[2] = [0.; 4];
        let shown = look(&mut hud, Some((20, 0)), 100.);
        check(&shown, &[RED], "few left");
        assert_eq!(shown[0][3], 1.);
    }
}

#[test]
fn a_captured_command_vehicle_stays_its_captors_until_it_is_replaced() {
    for local in [true, false] {
        let (mut hud, mut model) = (hud(), screen());
        let (mut world, mut receiver) = (Authority::default(), client(local));
        // Hull 21 is the furthest, so its marker comes first; `owners` is each pad's post.
        let mut step = |crews: [Option<(u32, usize)>; 2], life: u32, dying: bool, hulls: &[Color], owners: [u8; 2], lost: &[(u8, usize)], what: &str| {
            let mut ours = hull(20, life, WALKER, 1., 20., 3);
            if dying {
                ours[0].state = WireRecordState::F64(6.);
            }
            world.tick(&mut receiver, local, &[
                rider(OWN, 1., None), rider(2, 2., crews[0]), rider(3, 1., crews[1]), ours, hull(21, 1, WALKER, 2., 40., 3),
            ]);
            let what = format!("{what} (local: {local})");
            let (gone, shown) = frame(&mut hud, &mut model, &receiver);
            same(&shown, 0, &[], hulls, &what);
            let held = [(20, life), (21, 1)].map(|(id, life)| hud.feed.holder(id, life).unwrap().0);
            assert_eq!(held, owners, "{what}");
            assert_eq!(gone, lost, "{what}");
        };
        step([None; 2], 1, false, &[RED, GREEN], [1, 2], &[], "empty");
        // Each side takes the other's, by any seat.
        step([Some((20, 1)), Some((21, 0))], 1, false, &[GREEN, RED], [2, 1], &[], "taken");
        for _ in 0..3 {
            step([None; 2], 1, false, &[GREEN, RED], [2, 1], &[], "left");
        }
        // Destroyed, it was its captors' post, and so is its wreck.
        for lost in [&[(2, WALKER as usize)][..], &[]] {
            step([None; 2], 1, true, &[GREEN, RED], [2, 1], lost, "burning out");
        }
        // The next one on the pad is ours again.
        step([None; 2], 2, false, &[GREEN, GREEN], [1, 1], &[], "replaced");
    }
}

/// The rows of two walkers, ours at 20 m and the enemy's at 40 m, with a man of each side to board them.
fn walkers(crews: [Option<(u32, usize)>; 2], ours: f64) -> Vec<Vec<WireRecord>> {
    let mut near = hull(20, 1, WALKER, 1., 20., 3);
    near[0].state = WireRecordState::F64(ours);
    vec![rider(OWN, 1., None), rider(2, 2., crews[0]), rider(3, 1., crews[1]), near, hull(21, 1, WALKER, 2., 40., 3)]
}
/// Enough men on the move that a tick takes more than one packet. Vehicles come first in it, and
/// then whoever was here before them.
fn crowd(tick: f64) -> Vec<Vec<WireRecord>> {
    let walk = |id: u32| {
        let mut man = rider(id, 1., None);
        man[0].position = Some([(f64::from(id) + tick) % 50., 0., 0.]);
        man
    };
    (100..350).map(walk).collect()
}
const STANDING: f64 = 5.;
const BURNING: f64 = 6.;
fn owners(hud: &mut Hud, model: &mut HudModel, receiver: &Receiver) -> [u8; 2] {
    draw(hud, model, receiver);
    [20, 21].map(|id| hud.feed.holder(id, 1).unwrap().0)
}

#[test]
fn a_late_joiner_learns_who_holds_an_empty_command_vehicle_from_his_spawn_list() {
    // Both were captured before he came: only the enemy's old one is his to spawn at.
    let captured = || Authority { posts: Some((false, vec![5, PAD + 1])), ..Default::default() };
    for local in [true, false] {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), captured(), client(local));
        let mut lists = 0;
        for tick in 0..20 {
            world.tick(&mut receiver, local, &walkers([None; 2], STANDING));
            lists += receiver.publications.iter().filter(|field| field.row[r::KIND] == f64::from(k::SUMMARY) && field.row[r::SCHEMA] == 3.).count();
            // Until it is as new as the first sight of them empty, the team each spawned for is all there is.
            assert_eq!(owners(&mut hud, &mut model, &receiver), if tick < 6 { [1, 2] } else { [2, 1] }, "{tick}");
        }
        assert_eq!(lists, 1, "the same list is not sent again");
        same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[GREEN, RED], "listed");
        // A boarding he never saw shows in a later list.
        world.posts = Some((false, vec![PAD, PAD + 1]));
        for _ in 0..6 {
            world.tick(&mut receiver, local, &walkers([None; 2], STANDING));
        }
        assert_eq!(owners(&mut hud, &mut model, &receiver), [1, 1]);
    }
    // A list that says nothing of who holds them changes nothing, however long it stands.
    for case in ["ended", "no spawn points", "no list", "2005"] {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), captured(), client(false));
        match case {
            "ended" => world.posts = Some((true, vec![])),
            "no spawn points" => hud.posts.iter_mut().for_each(|post| post.mobile.as_mut().unwrap().1[0].spawns = false),
            "no list" => world.posts = None,
            _ => receiver.control_family = Swbf2,
        }
        for _ in 0..20 {
            world.tick(&mut receiver, false, &walkers([None; 2], STANDING));
            assert_eq!(owners(&mut hud, &mut model, &receiver), [1, 2], "{case}");
        }
    }
}

#[test]
fn a_list_written_before_the_last_crew_left_does_not_undo_their_capture() {
    let (mut hud, mut model, mut receiver) = (hud(), screen(), client(false));
    let mut world = Authority { posts: Some((false, vec![PAD])), ..Default::default() };
    let mut tick = |world: &mut Authority, crews| {
        world.tick(&mut receiver, false, &walkers(crews, STANDING));
        owners(&mut hud, &mut model, &receiver)
    };
    for _ in 0..12 {
        assert_eq!(tick(&mut world, [None; 2]), [1, 2]);
    }
    while !world.lists_anew() {
        tick(&mut world, [None; 2]);
    }
    // The list is written, and then one of ours takes the enemy's and gets out. It is still sent for five ticks.
    tick(&mut world, [None; 2]);
    world.posts = Some((false, vec![PAD, PAD + 1]));
    assert_eq!(tick(&mut world, [None, Some((21, 0))]), [1, 1]);
    for _ in 0..20 {
        assert_eq!(tick(&mut world, [None; 2]), [1, 1]);
    }
}

#[test]
fn a_destroyed_command_vehicle_is_its_holders_loss_whichever_packet_comes_first() {
    for reordered in [false, true] {
        let (mut hud, mut model, mut receiver) = (hud(), screen(), client(false));
        let mut world = Authority { posts: Some((false, vec![5, PAD])), ..Default::default() };
        let rows = |world: &Authority, ours| [walkers([None; 2], ours), crowd(world.next())].concat();
        let mut ticks = 0;
        while ticks < 14 || !world.lists_anew() {
            let rows = rows(&world, STANDING);
            world.tick(&mut receiver, false, &rows);
            assert_eq!(owners(&mut hud, &mut model, &receiver), [1, 2]);
            ticks += 1;
        }
        // Ours is destroyed, and the list that leaves it out is the first to come.
        world.posts = Some((false, vec![5]));
        let burning = rows(&world, BURNING);
        let loss = world.publish(&burning);
        let next = rows(&world, BURNING);
        let next = world.publish(&next);
        let mut still_ours = |receiver: &Receiver| {
            assert_eq!(receiver.record(k::VEHICLE, 20., 1.).unwrap()[r::STATE], STANDING);
            for _ in 0..3 {
                assert_eq!(frame(&mut hud, &mut model, receiver).0, []);
                assert_eq!(hud.feed.holder(20, 1), Some((1, false)));
            }
        };
        receiver.publications.clear();
        arrive(&mut receiver, loss.tick, &[loss.own]);
        still_ours(&receiver);
        if reordered {
            // Another part of the next tick overtakes the rest, which then completes its own tick
            // without its records being shown: they are older than what is.
            let (hulls, others) = next.parts.split_first().unwrap();
            assert!(!others.is_empty());
            arrive(&mut receiver, next.tick, others);
            arrive(&mut receiver, loss.tick, &loss.parts);
            assert_eq!(Publication::acknowledgement(&receiver), [1., loss.tick]);
            still_ours(&receiver);
            arrive(&mut receiver, next.tick, std::slice::from_ref(hulls));
        } else {
            arrive(&mut receiver, loss.tick, &loss.parts);
        }
        assert_eq!(frame(&mut hud, &mut model, &receiver).0, [(1, WALKER as usize)], "reordered: {reordered}");
    }
}

#[test]
fn a_command_vehicle_destroyed_before_its_new_owner_is_drawn_is_that_owners_loss() {
    for whole in [false, true] {
        let (mut hud, mut model, mut receiver) = (hud(), screen(), client(false));
        // The enemy took ours before the player came.
        let mut world = Authority { posts: Some((false, vec![5])), ..Default::default() };
        for _ in 0..6 {
            world.tick(&mut receiver, false, &walkers([None; 2], STANDING));
            assert_eq!(owners(&mut hud, &mut model, &receiver), [1, 2]);
        }
        // The first tick whose list can tell comes, and then its loss, in one frame.
        world.tick(&mut receiver, false, &walkers([None; 2], STANDING));
        if whole {
            world.tick(&mut receiver, false, &walkers([None; 2], BURNING));
        } else {
            let loss = world.publish(&walkers([None; 2], BURNING));
            arrive(&mut receiver, loss.tick, &loss.parts);
        }
        assert_eq!(frame(&mut hud, &mut model, &receiver).0, [(2, WALKER as usize)], "whole: {whole}");
        assert_eq!(frame(&mut hud, &mut model, &receiver).0, []);
    }
}

#[test]
fn an_empty_command_vehicle_keeps_the_crew_that_boarded_and_left_between_frames() {
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    // The enemy takes our walker and leaves. There is no spawn list to correct the map.
    for crew in [Some((20, 0)), None] {
        world.tick(&mut receiver, false, &walkers([crew, None], STANDING));
        assert_eq!(owners(&mut hud, &mut model, &receiver), [2, 2]);
    }
    world.tick(&mut receiver, false, &walkers([None, Some((20, 1))], STANDING));
    for _ in 0..8 {
        world.tick(&mut receiver, false, &walkers([None; 2], STANDING));
        assert_eq!(owners(&mut hud, &mut model, &receiver), [1, 2]);
    }
}

#[test]
fn a_command_vehicle_retaken_and_destroyed_between_two_frames_is_its_last_crews_loss() {
    for left in [false, true] {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        // The enemy takes ours and gets out.
        for crew in [Some((20, 0)), None] {
            world.tick(&mut receiver, false, &walkers([crew, None], STANDING));
            assert_eq!(owners(&mut hud, &mut model, &receiver), [2, 2]);
        }
        // Before the next frame one of ours takes it back, by any seat, and it is lost, with him aboard or just out.
        world.tick(&mut receiver, false, &walkers([None, Some((20, 1))], STANDING));
        if left {
            world.tick(&mut receiver, false, &walkers([None; 2], STANDING));
        }
        world.tick(&mut receiver, false, &walkers([None; 2], BURNING));
        assert_eq!(frame(&mut hud, &mut model, &receiver).0, [(1, WALKER as usize)], "left: {left}");
    }
}

#[test]
fn a_command_vehicle_keeps_a_crew_whose_tick_came_whole_long_after() {
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    // The enemy takes our walker and leaves.
    for crew in [Some((20, 0)), None] {
        world.tick(&mut receiver, false, &walkers([crew, None], STANDING));
        assert_eq!(owners(&mut hud, &mut model, &receiver), [2, 2]);
    }
    // One of ours takes it back and gets out, but the packets of that tick are held up.
    let late = world.publish(&walkers([None, Some((20, 1))], STANDING));
    for _ in 0..20 {
        world.tick(&mut receiver, false, &walkers([None; 2], STANDING));
        assert_eq!(owners(&mut hud, &mut model, &receiver), [2, 2]);
    }
    arrive(&mut receiver, late.tick, &late.parts);
    arrive(&mut receiver, late.tick, &[late.own]);
    for _ in 0..2 {
        assert_eq!(owners(&mut hud, &mut model, &receiver), [1, 2]);
    }
}

/// A tick with these rows arrives after men who walk on in the next one. The next one's first
/// packet, with whoever was here before the crowd, never does.
fn overtaken(world: &mut Authority, receiver: &mut Receiver, rows: impl Fn(&Authority) -> Vec<Vec<WireRecord>>) {
    let late = rows(world);
    let late = world.publish(&late);
    let next = rows(world);
    let next = world.publish(&next);
    assert!(next.parts.len() > 1);
    arrive(receiver, next.tick, &next.parts[1..]);
    arrive(receiver, late.tick, &late.parts);
    arrive(receiver, late.tick, &[late.own]);
    assert_eq!(Publication::acknowledgement(receiver), [1., late.tick]);
    world.acked = Some(late.state);
}

#[test]
fn a_man_has_his_own_marker_only_on_foot_though_his_boarding_or_exit_was_overtaken() {
    const FOOT_ICON: u32 = 42;
    for boards in [true, false] {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        hud.unit_defs[TROOPER as usize][U::TEXTURE] = FOOT_ICON.into();
        let rows = |world: &Authority, aboard: bool| {
            let friend = rider(2, 1., aboard.then_some((20, 0)));
            [vec![rider(OWN, 1., None), friend, hull(20, 1, TANK, 1., 20., 2)], crowd(world.next())].concat()
        };
        let mut markers = |receiver: &Receiver| {
            draw(&mut hud, &mut model, receiver);
            model.batch.draws.iter().filter(|draw| draw.texture == FOOT_ICON).map(|draw| draw.count / 6).sum::<usize>()
        };
        let before = rows(&world, !boards);
        world.tick(&mut receiver, false, &before);
        let before = markers(&receiver);
        overtaken(&mut world, &mut receiver, |world| rows(world, boards));
        assert_eq!(receiver.record(k::SOLDIER, 2., 1.).unwrap()[r::SEAT_PRESENT], f64::from(u8::from(!boards)));
        assert_eq!(markers(&receiver), if boards { before - 1 } else { before + 1 }, "boards: {boards}");
    }
}

#[test]
fn a_boarding_overtaken_by_the_next_tick_is_not_missed() {
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    // Our tank is at 100 m, out of sensor range.
    let rows = |world: &Authority, seat| [vec![rider(OWN, 1., None), rider(2, 2., seat), hull(20, 1, TANK, 1., 100., 2)], crowd(world.next())].concat();
    for _ in 0..3 {
        let rows = rows(&world, None);
        world.tick(&mut receiver, false, &rows);
        same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[GRAY], "empty");
    }
    // An enemy boards.
    overtaken(&mut world, &mut receiver, |world| rows(world, Some((20, 1))));
    for _ in 0..3 {
        // He sits still, so the server has nothing more to say of him: his live record is of before.
        assert_eq!(receiver.record(k::SOLDIER, 2., 1.).unwrap()[r::SEAT_PRESENT], 0.);
        same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[], "taken unseen");
        assert_eq!((hud.feed.holder(20, 1), hud.feed.aboard(20, 1)), (Some((2, false)), 0b10));
        let rows = rows(&world, Some((20, 1)));
        world.tick(&mut receiver, false, &rows);
    }
    // He gets out. That is known from the first packet with him, before the rest of its tick is.
    let left = rows(&world, None);
    let left = world.publish(&left);
    arrive(&mut receiver, left.tick, &left.parts[..1]);
    same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[GRAY], "left");
    assert_eq!((hud.feed.holder(20, 1), hud.feed.aboard(20, 1)), (Some((1, true)), 0));
}

#[test]
fn a_shot_its_last_crew_fired_does_not_give_a_takeover_away() {
    // Our tank is at 100 m, out of sensor range. Our gunner fires and gets out, and the enemy takes it.
    let rows = |crew: Option<f64>| match crew {
        Some(1.) => vec![rider(OWN, 1., None), rider(2, 2., None), rider(3, 1., Some((20, 0))), hull(20, 1, TANK, 1., 100., 2)],
        Some(_) => vec![rider(OWN, 1., None), rider(2, 2., Some((20, 0))), rider(3, 1., None), hull(20, 1, TANK, 1., 100., 2)],
        None => vec![rider(OWN, 1., None), rider(2, 2., None), rider(3, 1., None), hull(20, 1, TANK, 1., 100., 2)],
    };
    let (ours, enemy) = (Some(1.), Some(2.));
    for wait in 0..3 {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        let mut tick = |crew, shots: &[(f64, u32)]| {
            world.tick(&mut receiver, false, &rows(crew));
            for &(fired, owner) in shots {
                shot(&mut receiver, fired, owner, 20);
            }
            (receiver.latest, draw(&mut hud, &mut model, &receiver).hulls.len())
        };
        let (fired, _) = tick(ours, &[]);
        assert_eq!(tick(None, &[]).1, 1);
        for _ in 0..wait {
            assert_eq!(tick(enemy, &[]).1, 0);
        }
        // It arrives with the takeover or after it.
        assert_eq!(tick(enemy, &[(fired, 3)]).1, 0, "{wait} ticks after");
        assert_eq!(tick(enemy, &[]).1, 0);
        // The new crew's own shot shows them.
        let now = tick(enemy, &[]).0;
        assert_eq!(tick(enemy, &[(now, 2)]).1, 1);
        // Ours take it back, and lose it again: a late shot of the enemy who had it before is not of this crew.
        for _ in 0..3 {
            assert_eq!(tick(ours, &[]).1, 1);
        }
        assert_eq!(tick(enemy, &[(now - 1., 2)]).1, 0, "an earlier crew of the same side");
        assert_eq!(tick(enemy, &[]).1, 0);
    }
    // A crew first seen in a hull they took before shows by a shot of that very tick.
    {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        world.tick(&mut receiver, false, &rows(enemy));
        let now = receiver.latest;
        shot(&mut receiver, now, 2, 20);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1);
    }
    // A shot that outruns the record of who boarded waits for it, and then shows them,
    // even if the hull was first drawn, empty, when the tick they boarded in was in part here.
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    world.tick(&mut receiver, false, &rows(None));
    let late = world.publish(&rows(enemy));
    receiver.publications.clear();
    arrive(&mut receiver, late.tick, &[late.own]);
    shot(&mut receiver, late.tick, 2, 20);
    same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[GRAY], "before the record");
    receiver.publications.clear();
    arrive(&mut receiver, late.tick, &late.parts);
    let shown = draw(&mut hud, &mut model, &receiver).hulls;
    assert_eq!(shown.len(), 1);
    assert!(shown[0][0] > shown[0][1], "{shown:?}");
}

#[test]
fn a_shot_of_a_crew_that_left_between_frames_does_not_show_the_next() {
    let rows = |gunner, driver| vec![rider(OWN, 1., None), rider(2, 2., gunner), rider(3, 2., driver), hull(20, 1, TANK, 1., 100., 2)];
    // He fires, and gets out in the next tick or in that one.
    for wait in [0., 1.] {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        world.tick(&mut receiver, false, &rows(Some((20, 0)), None));
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
        let fired = receiver.latest + wait;
        // Two ticks before the next frame: our tank stands empty, and another enemy takes it.
        world.tick(&mut receiver, false, &rows(None, None));
        world.tick(&mut receiver, false, &rows(None, Some((20, 0))));
        shot(&mut receiver, fired, 2, 20);
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{wait}");
        // His own shot shows him.
        let now = receiver.latest;
        world.tick(&mut receiver, false, &rows(None, Some((20, 0))));
        shot(&mut receiver, now, 3, 20);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{wait}");
    }
}

/// The rows of a hull that spawned for `side`, `x` metres away (a sensor reaches 50), with one of
/// two enemies, 2 or 3, in its first seat, or nobody.
fn crewed(class: f64, side: f64, x: f64, aboard: Option<u32>) -> Vec<Vec<WireRecord>> {
    let seat = |id| (aboard == Some(id)).then_some((20, 0));
    vec![rider(OWN, 1., None), rider(2, 2., seat(2)), rider(3, 2., seat(3)), hull(20, 1, class, side, x, 2)]
}

#[test]
fn a_shot_already_drawn_does_not_show_the_next_crew_of_the_same_side() {
    // The gunner stays; or he leaves and another enemy boards before the next frame; or
    // the tick in which the hull stood empty comes only after the other enemy was drawn;
    // or a frame shows it empty.
    for (class, side) in [(TANK, 1.), (TANK, 2.), (WALKER, 1.), (WALKER, 2.)] {
        for (left, late, seen) in [(false, false, false), (true, false, false), (true, true, false), (true, false, true)] {
            let what = format!("class {class} of {side}, left: {left}, late: {late}, seen: {seen}");
            let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
            world.tick(&mut receiver, false, &crewed(class, side, 100., Some(2)));
            let fired = receiver.latest;
            shot(&mut receiver, fired, 2, 20);
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
            let next = if left { 3 } else { 2 };
            let after = crewed(class, side, 100., Some(next));
            let between = world.publish(&crewed(class, side, 100., (!left).then_some(2)));
            receiver.publications.clear();
            if late {
                world.tick(&mut receiver, false, &after);
                assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "nothing says he left yet: {what}");
            }
            arrive(&mut receiver, between.tick, &between.parts);
            arrive(&mut receiver, between.tick, &[between.own]);
            if seen {
                // Empty, it is what the player found; it is ours again if it was, and on the map as such.
                assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
            }
            if !late {
                world.tick(&mut receiver, false, &after);
            }
            for _ in 0..3 {
                assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), usize::from(!left), "{what}");
            }
            // Nor does another record of that shot, or one of the tick it stood empty.
            if left {
                for fired in [fired, between.tick] {
                    shot(&mut receiver, fired, 2, 20);
                }
                assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
            }
            // The one aboard shows by his own shot, and then fades as any contact does.
            let now = receiver.latest;
            world.tick(&mut receiver, false, &after);
            shot(&mut receiver, now, next, 20);
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
            world.tick(&mut receiver, false, &after);
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
        }
    }
}

#[test]
fn a_late_empty_tick_leaves_what_was_found_of_the_crew_after_it() {
    // The next crew is found by a shot of its own, by a sensor, or not at all.
    for (class, side) in [(TANK, 1.), (TANK, 2.), (WALKER, 2.)] {
        for (fires, near) in [(true, false), (false, true), (false, false)] {
            let what = format!("class {class} of {side}, fires: {fires}, near: {near}");
            let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
            world.tick(&mut receiver, false, &crewed(class, side, 100., Some(2)));
            let fired = receiver.latest;
            shot(&mut receiver, fired, 2, 20);
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
            // Nobody is aboard in the next tick, whose packets are held up, and then the other enemy is.
            let late = world.publish(&crewed(class, side, 100., None));
            world.tick(&mut receiver, false, &crewed(class, side, if near { 40. } else { 100. }, Some(3)));
            if fires {
                let now = receiver.latest;
                shot(&mut receiver, now, 3, 20);
            }
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
            // It is out of the sensor again.
            world.tick(&mut receiver, false, &crewed(class, side, 100., Some(3)));
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
            arrive(&mut receiver, late.tick, &late.parts);
            arrive(&mut receiver, late.tick, &[late.own]);
            for _ in 0..3 {
                let shown = draw(&mut hud, &mut model, &receiver).hulls;
                assert_eq!(shown.len(), usize::from(fires || near), "{what}");
                assert!(shown.iter().all(|color| color[3] < 1.), "it fades: {what}, {shown:?}");
            }
        }
    }
}

#[test]
fn a_shot_that_comes_before_the_record_of_its_crew_keeps_showing_them() {
    // Drawn empty first. The boarders' shot flashes a hull of their own side at once, and one of ours when their record comes.
    for (class, side) in [(TANK, 1.), (TANK, 2.), (WALKER, 1.), (WALKER, 2.)] {
        let what = format!("class {class} of {side}");
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        world.tick(&mut receiver, false, &crewed(class, side, 100., None));
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), usize::from(side == 1.), "{what}");
        let boarding = world.publish(&crewed(class, side, 100., Some(2)));
        receiver.publications.clear();
        arrive(&mut receiver, boarding.tick, &[boarding.own]);
        shot(&mut receiver, boarding.tick, 2, 20);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
        receiver.publications.clear();
        arrive(&mut receiver, boarding.tick, &boarding.parts);
        for _ in 0..3 {
            let shown = draw(&mut hud, &mut model, &receiver).hulls;
            assert_eq!(shown.len(), 1, "{what}");
            assert!(shown[0][0] > shown[0][1] && shown[0][3] < 1., "theirs, and it fades: {what}, {shown:?}");
        }
    }
    // The last crew's shot of the tick they got out in is not the next crew's, though it comes the same way.
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    world.tick(&mut receiver, false, &crewed(TANK, 2., 100., Some(2)));
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
    let left = world.publish(&crewed(TANK, 2., 100., None));
    receiver.publications.clear();
    arrive(&mut receiver, left.tick, &left.parts);
    shot(&mut receiver, left.tick, 2, 20);
    assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "the hull they left");
    receiver.publications.clear();
    arrive(&mut receiver, left.tick, &[left.own]);
    world.tick(&mut receiver, false, &crewed(TANK, 2., 100., Some(3)));
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
}

#[test]
fn a_boarders_shot_that_comes_before_the_last_crews_exit_keeps_showing_them() {
    for (class, side) in [(TANK, 2.), (WALKER, 1.), (WALKER, 2.)] {
        let what = format!("class {class} of {side}");
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        world.tick(&mut receiver, false, &crewed(class, side, 100., Some(2)));
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        // He gets out, and the next enemy boards and fires. The shot is here before either record.
        let left = world.publish(&crewed(class, side, 100., None));
        let boarding = world.publish(&crewed(class, side, 100., Some(3)));
        receiver.publications.clear();
        arrive(&mut receiver, boarding.tick, &[boarding.own]);
        shot(&mut receiver, boarding.tick, 3, 20);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
        receiver.publications.clear();
        arrive(&mut receiver, left.tick, &left.parts);
        arrive(&mut receiver, left.tick, &[left.own]);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "empty: {what}");
        assert_eq!(hud.feed.aboard(20, 1), 0, "{what}");
        arrive(&mut receiver, boarding.tick, &boarding.parts);
        for _ in 0..3 {
            assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "boarded: {what}");
            assert_eq!(hud.feed.aboard(20, 1), 1, "{what}");
        }
    }
    // One the last crew fired while aboard does not show the next, though no tick without them came whole.
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    world.tick(&mut receiver, false, &crewed(TANK, 2., 100., Some(2)));
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
    let fired = world.publish(&crewed(TANK, 2., 100., Some(2)));
    receiver.publications.clear();
    arrive(&mut receiver, fired.tick, &[fired.own]);
    shot(&mut receiver, fired.tick, 2, 20);
    assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1);
    receiver.publications.clear();
    let left = world.publish(&crewed(TANK, 2., 100., None));
    arrive(&mut receiver, left.tick, &left.parts);
    assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "the hull they left");
    world.tick(&mut receiver, false, &crewed(TANK, 2., 100., Some(3)));
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
}

#[test]
fn a_shot_from_before_a_crew_no_frame_showed_does_not_show_the_hull_they_left() {
    // The tick in which the hull stood empty before them is drawn, or not.
    for (class, seen) in [(TANK, false), (TANK, true), (WALKER, false), (WALKER, true)] {
        let what = format!("class {class}, seen: {seen}");
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        world.tick(&mut receiver, false, &crewed(class, 2., 100., Some(2)));
        let fired = receiver.latest;
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        world.tick(&mut receiver, false, &crewed(class, 2., 100., None));
        if seen {
            assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        }
        // Another enemy boards and gets out before the next frame.
        world.tick(&mut receiver, false, &crewed(class, 2., 100., Some(3)));
        let now = receiver.latest;
        world.tick(&mut receiver, false, &crewed(class, 2., 100., None));
        shot(&mut receiver, fired, 2, 20);
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        // His own late shot still shows the hull he left.
        receiver.publications.clear();
        shot(&mut receiver, now, 3, 20);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
    }
}

#[test]
fn a_shot_ruled_out_by_the_next_crew_stays_so_when_they_get_out() {
    // The tick in which the hull stood empty between the two crews is drawn, or not.
    for (class, seen) in [(TANK, false), (TANK, true), (WALKER, false), (WALKER, true)] {
        let what = format!("class {class}, seen: {seen}");
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        world.tick(&mut receiver, false, &crewed(class, 2., 100., Some(2)));
        let fired = receiver.latest;
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        world.tick(&mut receiver, false, &crewed(class, 2., 100., None));
        if seen {
            assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        }
        world.tick(&mut receiver, false, &crewed(class, 2., 100., Some(3)));
        let now = receiver.latest;
        shot(&mut receiver, fired, 2, 20);
        assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        for _ in 0..3 {
            world.tick(&mut receiver, false, &crewed(class, 2., 100., None));
            assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty(), "{what}");
        }
        // A late one of the crew that got out last still shows the hull they left.
        shot(&mut receiver, now, 3, 20);
        assert_eq!(draw(&mut hud, &mut model, &receiver).hulls.len(), 1, "{what}");
    }
}

#[test]
fn an_incomplete_exit_does_not_let_an_old_shot_show_the_next_crew() {
    let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
    let rows = |gunner, driver| vec![rider(OWN, 1., None), rider(2, 2., gunner), rider(3, 2., driver), hull(20, 1, TANK, 1., 100., 2)];
    world.tick(&mut receiver, false, &rows(Some((20, 0)), None));
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
    // New information about the seated shooter, then his exit. Both own packets are still missing.
    let mut changed = rows(Some((20, 0)), None);
    changed[1][0].position = Some([1., 0., 0.]);
    let fired = world.publish(&changed);
    arrive(&mut receiver, fired.tick, &fired.parts);
    assert_eq!(receiver.record(k::SOLDIER, 2., 1.).unwrap()[r::TICK], fired.tick);
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
    let left = world.publish(&rows(None, None));
    arrive(&mut receiver, left.tick, &left.parts);
    same(&draw(&mut hud, &mut model, &receiver), 0, &[], &[GRAY], "left");
    // Another enemy takes the tank. The previous occupant's shot arrives while he is on foot.
    world.tick(&mut receiver, false, &rows(None, Some((20, 0))));
    shot(&mut receiver, fired.tick, 2, 20);
    assert!(draw(&mut hud, &mut model, &receiver).hulls.is_empty());
}

#[test]
fn a_late_shot_does_not_give_away_a_takeover_first_known_from_the_list() {
    let (mut hud, mut model, mut receiver) = (hud(), screen(), client(false));
    let mut world = Authority { posts: Some((false, vec![PAD])), ..Default::default() };
    // Our walker stands 100 m away, out of sensor range.
    let rows = |crew| vec![rider(OWN, 1., None), rider(3, 1., crew), hull(20, 1, WALKER, 1., 100., 2)];
    world.tick(&mut receiver, false, &rows(Some((20, 0))));
    let fired = receiver.latest;
    draw(&mut hud, &mut model, &receiver);
    // He gets out. An enemy boards it and leaves with none of his records received: only the list says so.
    world.posts = Some((false, vec![5]));
    let mut hidden = 0;
    for _ in 0..20 {
        world.tick(&mut receiver, false, &rows(None));
        shot(&mut receiver, fired, 3, 20);
        let shown = draw(&mut hud, &mut model, &receiver).hulls.len();
        let ours = hud.feed.holder(20, 1).unwrap().0 == 1;
        assert_eq!(shown, usize::from(ours));
        hidden += usize::from(!ours);
    }
    assert!(hidden > 6 && hidden < 20, "{hidden}");
}

#[test]
fn a_player_who_changes_sides_does_not_still_see_his_old_sides_vehicles() {
    for (class, crew) in [(TANK, Some((20, 0))), (TANK, None), (WALKER, None)] {
        let (mut hud, mut model, mut world, mut receiver) = (hud(), screen(), Authority::default(), client(false));
        let mut tick = |team: u8, x: f64, fired: Option<f64>| {
            world.tick(&mut receiver, false, &[rider(OWN, team.into(), None), rider(3, 1., crew), hull(20, 1, class, 1., x, 2)]);
            receiver.own.team = team;
            if let Some(fired) = fired {
                shot(&mut receiver, fired, 3, 20);
            }
            (draw(&mut hud, &mut model, &receiver).hulls.len(), receiver.latest)
        };
        let (_, before) = tick(1, 100., None);
        assert_eq!(tick(1, 100., None).0, 1);
        // Nor does a shot fired while it was his side's show it, whenever that comes.
        let mut now = before;
        for _ in 0..3 {
            let shown;
            (shown, now) = tick(2, 100., Some(before));
            assert_eq!(shown, 0, "class {class}");
        }
        // One fired since does, and it is found, and lost, as any enemy's.
        assert_eq!(tick(2, 100., Some(now)).0, 1);
        assert_eq!([tick(2, 40., None).0, tick(2, 100., None).0], [1, 1]);
        assert_eq!(tick(1, 100., None).0, 1);
    }
}

#[test]
fn the_radar_uses_the_disguise_only_for_the_opposing_army() {
    let mut hud = hud();
    hud.unit_defs[1] = hud.unit_defs[0];
    hud.unit_defs[1][U::TEXTURE] = 42.;
    let mut receiver = client(false);
    receiver.control_family = Swbf2;
    let mut row = [0.; r::STRIDE];
    (row[r::KIND], row[r::ID], row[r::GENERATION], row[r::TEAM], row[r::HEALTH]) = (k::SOLDIER.into(), 3., 1., 2., 80.);
    receiver.set_test_row(1, row);
    receiver.set_test_disguise(3, 1, 1);
    let mut x = vec![0.; hud_model::INPUT_LEN];
    for (viewer, expected) in [(1, (1., 42.)), (2, (2., 0.)), (0, (2., 0.))] {
        receiver.own.team = viewer;
        hud.publish_units(&mut x, &receiver);
        let shown = &x[hud_model::UNITS..];
        assert_eq!((shown[U::TEAM], shown[U::TEXTURE]), expected);
    }
}

#[test]
fn a_2005_battle_and_a_turret_keep_their_own_look() {
    let hud = hud();
    let mut receiver = client(false);
    Authority::default().tick(&mut receiver, false, &[rider(OWN, 1., None), hull(20, 1, TANK, 1., 0., 2)]);
    receiver.control_family = Swbf2;
    let mut x = vec![0.; hud_model::INPUT_LEN];
    hud.publish_units(&mut x, &receiver);
    let tank = (0..2).map(|i| hud_model::UNITS + i * U::WORDS).find(|at| x[at + U::KIND] == 2.).unwrap();
    assert_eq!((x[tank + U::TEAM], x[tank + U::VACANT], x[tank + U::TEAM_BY_CREW]), (1., 0., 0.));

    let mut gun = [0.; r::STRIDE];
    gun[r::KIND] = k::TURRET.into();
    gun[r::SEAT_COUNT] = 1.;
    assert_eq!(seat_pips(&hud.feed, &receiver, Some(&gun)), [-1.; 5]);
    assert_eq!(seat_pips(&hud.feed, &receiver, None), [-1.; 5]);
    // The panel has room for five pips, whatever the hull seats.
    gun[r::KIND] = k::VEHICLE.into();
    gun[r::SEAT_COUNT] = 8.;
    assert_eq!(seat_pips(&hud.feed, &receiver, Some(&gun)), [0.; 5]);
}
