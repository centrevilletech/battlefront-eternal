//! Exercise the authority's actual stagger, retained snapshots and encoder.
//! A large script field still has only one wire identity beside the building.

use bfe_presentation::network::Session;
use bfe_sim::{
    abi::{context::Context, context_step::Publication},
    gen::{Store, WirePublicationOutput, WireWorldFacts, WorldClockState, WorldTickInput},
    world::admit::{mission::{MissionPreferences, MissionSelection}, Admitted, Options},
    store::Strings,
    wire::{
        bounds::Capacity,
        buffered::Encoder,
        records::SnapshotSlotTable,
        retained::Ring,
        stagger::Stagger,
        store_world::{Building, Props, WorldFields},
        world_anim::{self, asteroids},
        PositionBounds,
    },
};

#[global_allocator]
static GLOBAL: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();

struct Map {
    building_state: u8,
    script_prop: Option<(bool, bfe_sim::store::StrId)>,
    rocks: [u8; 200],
}

impl Props for Map {
    fn building_count(&self) -> usize { 1 + self.rocks.len() }
    fn building(&self, index: usize) -> Option<Building> {
        assert_eq!(index, 0, "a scripted rock requested a full building summary");
        Some(Building { turret: false, state: self.building_state, health: 100., team: 1.,
            facing: 0., yaw: 0., station: None })
    }
    fn building_look(&self, index: usize) -> Option<u8> { self.rocks.get(index - 1).copied() }
    fn script_prop(&self, index: usize) -> Option<(bool, bfe_sim::store::StrId)> {
        assert_eq!(index, 0);
        self.script_prop
    }
    fn animation_count(&self) -> usize { 0 }
    fn animation(&self, _: usize) -> Option<[f64; 7]> { None }
    fn trap_count(&self) -> usize { 0 }
    fn trap(&self, _: usize) -> Option<[f64; 3]> { None }
}

#[test]
fn script_prop_visibility_reaches_the_first_capture_and_restores_null() {
    let store = Store::default();
    let mut strings = Strings::new();
    let names = ["unbuilt", "built", "destroyed", "waiting", "active"].map(|s| strings.intern_str(s));
    let mut map = Map { building_state: 1, script_prop: None, rocks: [0; 200] };
    let mut fields = WorldFields::default();
    fields.set_asteroids(200, map.building_count()).unwrap();
    let mut stage = Stagger::with_capacity(2);
    let hidden = strings.intern_str("hidden");
    // The initial session capture precedes space admission. Even when it
    // scheduled an ordinary row for later, the first live pass must show it.
    for (tick, visible) in [(0., None), (1., Some(false)), (2., Some(true)), (3., Some(false))] {
        map.script_prop = visible.map(|v| (v, hidden));
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            stage.begin();
            fields.take(tick, 1., &store, &strings, &map, names, &mut stage).unwrap();
            stage.finish(&[7., f64::from(world_anim::SCHEMA)]);
        });
        assert_eq!(allocations, 0);
        if let Some(visible) = visible {
            let field = stage.entries.iter().filter_map(|e| e.field.as_ref()).find(|f| f.schema == 7.).unwrap();
            let expected: &[u8] = if visible {
                br#"[0,"built",100,1,null,0,0,0,0,false,false]"#
            } else {
                br#"[0,"built",100,1,"hidden",0,0,0,0,false,false]"#
            };
            assert_eq!(field.payload, expected);
        }
    }
}

#[test]
fn two_hundred_asteroids_take_one_field_and_publish_without_allocating() {
    let store = Store::default();
    let mut strings = Strings::new();
    let names = ["unbuilt", "built", "destroyed", "waiting", "active"].map(|s| strings.intern_str(s));
    let mut map = Map { building_state: 1, script_prop: None, rocks: [0; 200] };
    map.rocks[199] = 1; // destroyed before the very first stagger pass
    let mut fields = WorldFields::default();
    assert!(fields.set_asteroids(200, 199).is_err());
    assert!(fields.set_asteroids(513, 513).is_err());
    assert!(fields.set_asteroids(200, 65537).is_err());
    fields.set_asteroids(200, map.building_count()).unwrap();
    let mut stage = Stagger::with_capacity(2);
    let mut committed = Stagger::with_capacity(2);
    // Other producers bring the retained payload above its usual initial
    // 8 KiB. Each new ring slot must already have room when it is first used.
    let others = (0..10).map(|n| bfe_sim::gen::WireField {
        schema: 6., id: 100000. + n as f64, generation: 1., payload: vec![0; 850],
    }).collect::<Vec<_>>();
    let mut ring = Ring::with_payload_capacity(0, 12, 8, Capacity::FULL, 9000).unwrap();
    let mut slots = SnapshotSlotTable::default();
    let bounds = PositionBounds::LEGACY;
    let mut encoder = Encoder::with_capacity(12, Capacity::FULL);
    let schema = f64::from(world_anim::SCHEMA);
    let mut unchanged = 0;
    for round in 1..=32 {
        match round {
            3 => map.rocks[0] = 1,
            4 => map.rocks[109] = 2,
            20 => map.building_state = 2,
            21 => map.rocks.fill(1),
            22 => map.rocks[80] = 0,
            _ => {}
        }
        let tick = f64::from(round) * 3.;
        let (delta, allocations) = bfe_test_alloc::measure_thread(|| {
            stage.copy_native_from(&committed).unwrap();
            stage.begin();
            fields.take(tick, 1., &store, &strings, &map, names, &mut stage).unwrap();
            stage.finish(&[7., schema]);
            std::mem::swap(&mut committed, &mut stage);
            assert_eq!(committed.entries.len(), 2);
            let world = committed.entries.iter().filter_map(|e| e.field.as_ref()).chain(others.iter());
            ring.capture(tick, 1., &[], world, &mut slots, &bounds, &strings).unwrap();
            let (now, previous) = ring.pair(tick, 1., (round > 1).then_some(tick - 3.)).unwrap();
            let field = now.world.iter().find(|f| f.schema == schema).unwrap();
            assert_eq!((field.id, field.payload.len()), (f64::from(asteroids::ID), 56));
            let image = asteroids::Looks::read(&field.payload[2..]).unwrap();
            for (i, &look) in map.rocks.iter().enumerate() {
                assert_eq!(image.get(i + 1), Some(look));
            }
            if round >= 19 {
                let building = now.world.iter().find(|f| f.schema == 7.).unwrap();
                assert_eq!(building.id, 200000.);
                let state = if round >= 20 { b"[0,\"destroyed\"," as &[u8] } else { b"[0,\"built\"," };
                assert!(building.payload.starts_with(state));
            }
            // A fresh peer sees the complete state even after a quiet period.
            assert!(encoder.encode(now, None, 3., bounds.width()).unwrap().len() > 1);
            encoder.encode(now, previous, 3., bounds.width()).unwrap().iter().map(Vec::len).sum::<usize>()
        });
        assert_eq!(allocations, 0, "publication {round} allocated");
        if round == 2 { unchanged = delta; }
        // A one-rock change can use the codec's changed-word patch. Even a
        // field-wide loss takes at most one field header and complete image.
        if matches!(round, 3 | 4 | 21 | 22) {
            assert!(delta > unchanged && delta <= unchanged + 13 + 56, "publication {round}: {delta} bytes");
        }
        if matches!(round, 23..=32) { assert_eq!(delta, unchanged); }
    }
}

fn stock_assault(map: &str, era: &str, side: &str) -> (Context, Admitted) {
    let options = Options { map: map.into(), mode: "ass".into(), side: side.into(), ..Default::default() };
    scripted_mission(options, era, MissionPreferences { bots_per_team: Some(0), ..Default::default() })
}

fn scripted_mission(mut options: Options, era: &str, prefs: MissionPreferences) -> (Context, Admitted) {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let family = bfe_family::GameFamily::Swbf2;
    let files = bfe_content::files::DirFiles::from_resolved_root(root, family);
    options.family = family;
    let selected = MissionSelection { family, map: options.map.clone(), mode: options.mode.clone(),
        era: era.into(), seed: options.seed };
    let authority = Context::new();
    let admitted = authority.world_admit_mission(&files, &options, &selected, prefs).unwrap();
    let handles = admitted.handles;
    authority.world_step_init(admitted.setup.clone()).unwrap();
    authority.world_host_start(None, Default::default()).unwrap();
    authority.world_host_client(handles.player, handles.edges).unwrap();
    (authority, admitted)
}

// With no acknowledgements each shared snapshot is independently decodable
// by a new peer or a replay viewer.
fn keyframe(output: &WirePublicationOutput, bytes: &[u8], bounds: &PositionBounds) -> Session {
    assert!(output.faults.is_empty(), "{:?}", output.faults);
    let mut receiver = Session::new();
    receiver.reserve_receive();
    receiver.admit_swbf2();
    for group in &output.shared {
        for span in &group.parts {
            let part = &bytes[span.offset as usize..(span.offset + span.length) as usize];
            receiver.receive_with_bounds(part, bounds).unwrap();
        }
    }
    receiver
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED with the stock spa1 and spa3 Space Assault missions"]
fn prepared_script_prop_visibility_reaches_a_joiner_on_both_space_maps() {
    use bfe_sim::battle::rules::events::ObjectProperty;
    for (map, era, side) in [("spa1", "gcw", "all"), ("spa3", "cw", "cis")] {
        let (authority, admitted) = stock_assault(map, era, side);
        let signs = authority.owned(|w| w.space().unwrap().buildings.iter().filter_map(|b| {
            let name = b.name.to_ascii_lowercase();
            (name.ends_with("_lightr") || name.ends_with("_lightg"))
                .then_some((b.building_index, name.ends_with("_lightg")))
        }).collect::<Vec<_>>()).unwrap();
        assert_eq!(signs.len(), 12, "{map}");
        let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY,
            ..Default::default() };
        let mut publication = Publication::default();
        for tick in [1., 2.] {
            let at = tick * 1000. / 60.;
            let input = WorldTickInput { dt: 1. / 60., tick, clock, units: authority.world_prepare_units().unwrap(),
                ai: true, live: true, at, mouse_scale: 1., ..Default::default() };
            let output = authority.world_tick(input).unwrap();
            assert!(output.accepted);
            clock = output.clock;
            let mut facts = [0.; WireWorldFacts::WORDS];
            facts[WireWorldFacts::TICK] = tick;
            facts[WireWorldFacts::AT] = at;
            facts[WireWorldFacts::UNIX_MS] = at.floor();
            authority.world_publish_into(admitted.handles.publication, &facts, &mut publication).unwrap();
            let receiver = keyframe(&publication.output(), &publication.bytes, &admitted.wire_bounds);
            let snapshot = receiver.recorded_snapshot().expect("a complete keyframe");
            // Local tape uses a separate encoder over the retained snapshot.
            let mut replay = Session::new();
            replay.reserve_receive();
            replay.admit_swbf2();
            authority.owned(|w| {
                w.record_shared_snapshot(admitted.handles.publication, tick as u32, None, |parts| {
                    for part in parts { replay.receive_with_bounds(part, &admitted.wire_bounds).unwrap(); }
                }).unwrap().expect("recording at the live tick");
            }).unwrap();
            let recorded = replay.recorded_snapshot().expect("a complete replay image");
            for &(sign, green) in &signs {
                let expected = if tick == 1. { green } else { !green };
                let summary = snapshot.fields().find(|&(id, schema, _, _)| schema == 7 && id as usize == 200000 + sign)
                    .expect("all red and green signs immediately have a summary");
                assert!(recorded.fields().any(|row| row == summary), "replay differs for {map} sign {sign}");
                let row: serde_json::Value = serde_json::from_slice(summary.3).unwrap();
                assert_eq!(row[0], sign);
                assert_eq!(row[1], "built");
                assert_eq!(row[4].as_str(), (!expected).then_some("hidden"));
                assert_eq!(row[4].is_null(), expected);
                if tick == 1. {
                    authority.owned(|w| {
                        let before = w.space_building_snapshot(sign).unwrap();
                        assert_eq!(before.visible, green, "PostLoad hides the red signs on {map}");
                        w.space_set_building_property(sign, ObjectProperty::Visible(!green)).unwrap();
                        let after = w.space_building_snapshot(sign).unwrap();
                        assert_eq!(after.visible, !green);
                        assert_eq!((after.collidable, after.health), (before.collidable, before.health));
                    }).unwrap();
                }
            }
        }
    }
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED with the stock spa1 GCW Space Assault mission"]
fn prepared_asteroid_field_reaches_a_joiner_after_an_early_loss() {
    let (authority, admitted) = stock_assault("spa1", "gcw", "all");
    let handles = admitted.handles;
    let ids = authority.owned(|w| {
        let buildings = &w.space().unwrap().buildings;
        let rocks: Vec<_> = buildings.iter().filter(|b| b.name.starts_with("__asteroid_"))
            .map(|b| b.building_index).collect();
        assert_eq!(rocks.len(), 200);
        let ids = rocks[0]..rocks[0] + rocks.len();
        assert!(ids.clone().eq(rocks));
        ids
    }).unwrap();
    let target = ids.start + 103;
    let check = |output: &WirePublicationOutput, bytes: &[u8], lost: bool| {
        let receiver = keyframe(output, bytes, &admitted.wire_bounds);
        let snapshot = receiver.recorded_snapshot().expect("a complete keyframe");
        let mut found = 0;
        for (id, schema, _, payload) in snapshot.fields() {
            if schema == 7 {
                assert!(!ids.contains(&(id as usize - 200000)), "rock kept a building field");
            } else if schema == world_anim::SCHEMA && id == asteroids::ID {
                found += 1;
                assert_eq!(payload.len(), 56);
                let image = asteroids::Looks::read(&payload[2..]).unwrap();
                assert_eq!(image.ids(), ids);
                assert_eq!(image.get(target), Some(u8::from(lost)));
                assert_eq!(image.get(target - 1), Some(0));
                assert_eq!(image.get(target + 1), Some(0));
            }
        }
        assert_eq!(found, 1);
    };
    check(&admitted.publication_output, &admitted.publication, false);
    authority.owned(|w| {
        assert!(w.space_kill_building(target, None));
        assert!(!w.space_building_snapshot(target).unwrap().alive);
    }).unwrap();
    let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY,
        ..Default::default() };
    let mut publication = Publication::default();
    publication.block.words.reserve(8192);
    publication.bytes.reserve(Capacity::FULL.parts * bfe_sim::wire::codec::MAX_DATAGRAM);
    let mut facts = [0.; WireWorldFacts::WORDS];
    let mut frames = 0;
    let mut step_allocs = 0;
    let mut publication_allocs = 0;
    for i in 1..=120 {
        let tick = f64::from(i);
        let at = tick * 1000. / 60.;
        let input = WorldTickInput { dt: 1. / 60., tick, clock, units: authority.world_prepare_units().unwrap(),
            ai: true, live: true, at, mouse_scale: 1., ..Default::default() };
        let (output, stepped) = bfe_test_alloc::measure_thread(|| authority.world_tick(input).unwrap());
        assert!(output.accepted);
        clock = output.clock;
        facts[WireWorldFacts::TICK] = tick;
        facts[WireWorldFacts::AT] = at;
        facts[WireWorldFacts::UNIX_MS] = at.floor();
        let (_, published) = bfe_test_alloc::measure_thread(|| {
            authority.world_publish_into(handles.publication, &facts, &mut publication).unwrap();
        });
        if i > 12 {
            step_allocs += stepped;
            publication_allocs += published;
        }
        let output = publication.output();
        assert!(output.faults.is_empty(), "{:?}", output.faults);
        if output.shared.is_empty() { continue; }
        frames += 1;
        if frames == 1 || frames == 10 { check(&output, &publication.bytes, true); }
    }
    assert!(frames >= 10, "only {frames} keyframes");
    // The enclosing host tick also mirrors players, advances the script
    // and drains notices. Measure the admitted Space simulation on its own
    // as in space_battles, then verify both it and the live publisher.
    let (_, space_allocs) = bfe_test_alloc::measure_thread(|| {
        authority.owned(|w| {
            for _ in 0..108 { assert!(w.space_step_tick(bfe_sim::space::SPACE_FIXED_DT)); }
        }).unwrap();
    });
    println!("200 rocks, {frames} frames, 108 warm ticks: {step_allocs} full host allocations, \
        {space_allocs} isolated Space allocations, {publication_allocs} publication allocations");
    assert_eq!((space_allocs, publication_allocs), (0, 0), "warm Space ticks and publications");
}

/// Both teams have a waiting bot when this seed reaches the XL hero timer.
/// A new peer and a replay must see both maxima after missing the change.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED with the Battlefront II TJW XL missions"]
fn joining_xl_and_replaying_it_see_the_hero_maximum_on_the_correct_life() {
    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
    use bfe_sim::movement::soldier::swbf2::body;
    let options = Options {
        map: "tjw".into(), mode: "xl".into(), seed: 480, heroes: true,
        bots: bfe_sim::world::admit::Bots::read("classic", "medium", "full"),
        ..Default::default()
    };
    let prefs = MissionPreferences { bots_per_team: Some(32), direct_spawn: true, ..Default::default() };
    let (authority, admitted) = scripted_mission(options, "cw", prefs);
    let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY,
        ..Default::default() };
    let mut publication = Publication::default();
    let mut joined = [false; 2];
    let session = admitted.handles.publication;
    for i in 1..=2000 {
        let tick = f64::from(i);
        let at = tick * 1000. / 60.;
        let input = WorldTickInput { dt: 1. / 60., tick, clock, units: authority.world_prepare_units().unwrap(),
            ai: true, live: true, at, mouse_scale: 1., ..Default::default() };
        let output = authority.world_tick(input).unwrap();
        assert!(output.accepted);
        clock = output.clock;
        let mut facts = [0.; WireWorldFacts::WORDS];
        facts[WireWorldFacts::TICK] = tick;
        facts[WireWorldFacts::AT] = at;
        facts[WireWorldFacts::UNIX_MS] = at.floor();
        authority.world_publish_into(session, &facts, &mut publication).unwrap();
        let output = publication.output();
        assert!(output.faults.is_empty(), "{:?}", output.faults);
        if i == 1921 {
            let teams = authority.owned(|w| w.team_census()).unwrap();
            assert_eq!([teams[1].heroes, teams[2].heroes], [1; 2], "both heroes must deploy on the host");
        }
        if i < 1960 || output.shared.is_empty() { continue; }
        let receiver = keyframe(&output, &publication.bytes, &admitted.wire_bounds);
        let frame = receiver.recorded_snapshot().unwrap();
        let mut replay = Session::new();
        replay.reserve_receive();
        replay.admit_swbf2();
        authority.owned(|w| {
            w.record_shared_snapshot(session, i as u32, None, |parts| {
                for part in parts { replay.receive_with_bounds(part, &admitted.wire_bounds).unwrap(); }
            }).unwrap().expect("recorded the live tick");
        }).unwrap();
        let recorded = replay.recorded_snapshot().unwrap();
        assert_eq!((frame.tick(), recorded.tick()), (i as u32, i as u32));
        let soldiers = authority.owned(|w| w.probe_victims()).unwrap();
        for row @ (id, schema, life, payload) in frame.fields() {
            if schema != body::DISPLAY_SCHEMA { continue; }
            let revision = u16::from_le_bytes(payload[..2].try_into().unwrap());
            let display = body::read_display_revision(revision, &payload[2..]).unwrap();
            let Some(maximum) = display.max_health else { continue };
            assert_eq!(maximum, 4000);
            assert!(recorded.fields().any(|copy| copy == row));
            let slot @ (_, _, soldier) = frame.slots().find(|(_, _, data)| {
                data[r::KIND] == f64::from(k::SOLDIER) && data[r::ID] + 100000. == f64::from(id)
                    && data[r::GENERATION] == f64::from(life)
            }).expect("maximum belongs to an active soldier life");
            assert!(recorded.slots().any(|copy| copy == slot));
            assert!(soldier[r::HEALTH] > 0. && soldier[r::HEALTH] <= f64::from(maximum));
            let team = soldier[r::TEAM] as usize;
            let hero = soldiers.iter().find(|u| u.alive && u.slot + 100000 == id).expect("live hero on the host");
            assert_eq!(hero.class, ["rep_hero_obiwan", "cis_hero_jangofett"][team - 1]);
            assert_eq!(hero.team, soldier[r::TEAM]);
            assert_eq!(jsrt::js_round(hero.health), soldier[r::HEALTH]);
            assert_eq!(hero.max_health, f64::from(maximum));
            assert!(!std::mem::replace(&mut joined[team - 1], true), "duplicate hero for {team}");
        }
        break;
    }
    assert_eq!(joined, [true; 2]);
}
