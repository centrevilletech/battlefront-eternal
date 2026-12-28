//! Who is aboard a hull, from the authority's records to the 2004 HUD's drawn
//! quads: the seat pips beside the hull's health and the hull's map marker.
//! Every step goes through the real snapshot writer and reader, once as a local
//! battle delivers it and once as a server's packets do.
use super::{heading_tests::empty_hud, hud_model, k, r, seat_pips, Hud, Receiver, A, H, U};
use crate::local::publication::Publication;
use bfe_family::GameFamily::{Swbf1, Swbf2};
use bfe_render::{
    hud_model::{HudModel, GRAY, GREEN, RED, WHITE},
    interface::{Asset, Color},
};
use bfe_sim::{
    gen::{
        WireOwn, WirePublicationOutput, WirePublishedGroup, WirePublishedOwn, WireRecord, WireRecordKind as Kind,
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

/// The authority's side: what it publishes each tick, as a delta on the tick before.
#[derive(Default)]
struct Authority {
    slots: records::SnapshotSlotTable,
    last: Option<WireSnapshot>,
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
            seats: Some(vec![WireSeatAngles { yaw: 0., pitch: 0. }; seats]), ..Default::default()
        },
    ]
}
fn retire(id: u32) -> Vec<WireRecord> {
    vec![WireRecord { kind: Kind::Tombstone, id: id.into(), ..Default::default() }]
}

impl Authority {
    /// Publishes one tick of these rows and hands it to the client.
    fn tick(&mut self, receiver: &mut Receiver, local: bool, rows: &[Vec<WireRecord>]) {
        let bounds = PositionBounds::LEGACY;
        let tick = self.last.as_ref().map_or(6., |last| last.tick + 1.);
        let snapshot = records::snapshot_from_records(
            tick, 1., &rows.concat(), vec![], &mut self.slots, &bounds, self.last.as_ref(), &Strings::new(),
        ).unwrap();
        let packets = codec::encode_entities(&snapshot, self.last.as_ref(), 1., bounds.width()).unwrap();
        let own = codec::own_datagram(&WireOwn {
            tick, epoch: 1., interval: 1., own_parts: 1., baseline_tick: self.last.as_ref().map_or(0., |last| last.tick),
            ..Default::default()
        }).unwrap();
        let now = 100. + tick * 1000. / 60.;
        if local {
            let mut bytes = Vec::new();
            let mut append = |part: &[u8]| {
                let span = WireSpan { offset: bytes.len() as u32, length: part.len() as u32 };
                bytes.extend_from_slice(part);
                span
            };
            let shared = WirePublishedGroup {
                clients: vec![1], parts: packets.iter().map(|part| append(part)).collect(), ..Default::default()
            };
            let output = WirePublicationOutput {
                epoch: 1., tick, shared: vec![shared], own: vec![WirePublishedOwn { client: 1, span: append(&own) }],
                byte_length: bytes.len() as u32, ..Default::default()
            };
            let mut block = Block::new();
            Publication::from_welcome(&output, &bytes, &mut block).unwrap().deliver(1, receiver, now).unwrap();
        } else {
            for packet in &packets {
                receiver.message(false, packet, now);
            }
            receiver.message(false, &own, now);
        }
        assert_eq!(receiver.error(), None);
        assert_eq!(Publication::acknowledgement(receiver), [1., tick], "the client applied the whole tick");
        self.last = Some(snapshot);
    }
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
    hud
}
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
fn draw(hud: &Hud, model: &mut HudModel, receiver: &Receiver) -> Shown {
    let mount = receiver.own.mount.and_then(|(id, life, _)| receiver.record(k::VEHICLE, id.into(), life.into()));
    let x = &mut model.input;
    x[H::DT] = 1. / 60.;
    x[H::SEATS..H::SEATS + 5].copy_from_slice(&seat_pips(receiver, mount));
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
    Shown { slots: places.len(), lit, hulls: hulls.into_iter().map(|(_, color)| color).collect() }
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
        let (hud, mut model) = (hud(), screen());
        let (mut world, mut receiver) = (Authority::default(), client(local));
        let tank = |life| hull(20, life, TANK, 1., 0., 3);
        let mut step = |receiver: &mut Receiver, own: Option<(u32, u32, usize)>, rows: &[Vec<WireRecord>], what: &str, slots, lit: &[(usize, Color)], color| {
            world.tick(receiver, local, rows);
            sit(receiver, own);
            same(&draw(&hud, &mut model, receiver), slots, lit, &[color], &format!("{what} (local: {local})"));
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
fn a_hull_on_the_map_shows_by_whoever_holds_it() {
    for local in [true, false] {
        let (hud, mut model) = (hud(), screen());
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
            draw(&hud, &mut model, receiver).hulls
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
        check(&shown, &[GRAY, GRAY, GRAY, GRAY], "left");
        // Nobody on his team holds the enemy's far tank now, so it fades out as any lost contact does.
        assert!(shown[0][3] < 1. && shown[1..].iter().all(|hull| hull[3] == 1.), "{shown:?}");
    }
}

#[test]
fn an_enemy_who_takes_our_hull_out_of_sensor_range_is_not_given_away() {
    let (hud, mut model) = (hud(), screen());
    let (mut world, mut receiver) = (Authority::default(), client(false));
    let ours = || hull(20, 1, TANK, 1., 100., 2);
    world.tick(&mut receiver, false, &[rider(OWN, 1., None), rider(2, 2., Some((20, 0))), ours()]);
    assert_eq!(draw(&hud, &mut model, &receiver).hulls, Vec::<Color>::new());
}

#[test]
fn an_empty_command_vehicle_keeps_its_teams_colour() {
    let (hud, mut model) = (hud(), screen());
    let (mut world, mut receiver) = (Authority::default(), client(false));
    let walkers = || [hull(20, 1, WALKER, 1., 20., 3), hull(21, 1, WALKER, 2., 40., 3)].concat();
    world.tick(&mut receiver, false, &[rider(OWN, 1., None), walkers()]);
    same(&draw(&hud, &mut model, &receiver), 0, &[], &[RED, GREEN], "empty");
    world.tick(&mut receiver, false, &[rider(OWN, 1., None), rider(2, 2., Some((20, 1))), walkers()]);
    same(&draw(&hud, &mut model, &receiver), 0, &[], &[RED, RED], "taken");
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
    assert_eq!((x[tank + U::TEAM], x[tank + U::VACANT]), (1., 0.));

    let mut gun = [0.; r::STRIDE];
    gun[r::KIND] = k::TURRET.into();
    gun[r::SEAT_COUNT] = 1.;
    assert_eq!(seat_pips(&receiver, Some(&gun)), [-1.; 5]);
    assert_eq!(seat_pips(&receiver, None), [-1.; 5]);
    // The panel has room for five pips, whatever the hull seats.
    gun[r::KIND] = k::VEHICLE.into();
    gun[r::SEAT_COUNT] = 8.;
    assert_eq!(seat_pips(&receiver, Some(&gun)), [0.; 5]);
}
