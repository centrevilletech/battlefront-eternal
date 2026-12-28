//! A 2005 match's receiver checks every 2005 record before anything of its
//! part is stored or acknowledged, finds the kind, revision and extent of a
//! record it does not know from the carrier alone, and skips what the match
//! marks optional or leaves unnamed when this build does not know the kind;
//! a 2004 battle's receiver reads every field as released.
use bfe_presentation::{network::{RecordChecks, Session}, network_layout::net_header as h};
use bfe_sim::gen::{WireField, WireSnapshot};
use bfe_sim::movement::soldier::swbf2::{body, ControlSpeed, Tuning};
use bfe_sim::wire::{buffered::Encoder, codec::{own_datagram_into, OwnParts, Writer}, revisions::{self, Checks, Entry, Plan, Supports, Table,
    SUPPORTS, WRITES}, PositionBounds};

fn tuning() -> Tuning {
    let row = ControlSpeed { forward: 1.0, strafe: 1.0, turn: 1.0 };
    Tuning { stand: row, crouch: row, sprint: row, jump: row, jet: row, jetpack: None, roll: row, tumble: row,
        sprint_accelerate_time: 0.4, energy_capacity: 70.0, energy_floor: 0.0, energy_restore: 4.0, energy_restore_idle: 6.0,
        energy_drain_sprint: 9.0, energy_min_sprint: 12.0, energy_cost_jump: 3.0, energy_cost_jump_sprint: None, energy_cost_roll: 11.0,
        jump_height: 1.2, jump_forward_speed_factor: 1.1, jump_strafe_speed_factor: 0.9, roll_speed_factor: 1.7, roll_frames: 25,
        recover_from_tumble: false, getup_front_seconds: 1.0, getup_back_seconds: 1.0 }
}

fn checks(plan: Plan) -> Box<dyn RecordChecks> { Box::new(Checks::new(plan, vec![None, Some(tuning())])) }

fn plan_of(table: &[Entry]) -> Plan { revisions::plan(&Table::of(table), &Supports::of(SUPPORTS)).unwrap() }

// One complete snapshot carrying `fields`, through a receiver with or
// without 2005 checks: whether it completed, and the world fields published.
fn deliver(fields: Vec<WireField>, checks: Option<Box<dyn RecordChecks>>, correction: Option<Vec<u8>>) -> (Result<(), &'static str>, bool, f64) {
    let bounds = PositionBounds::LEGACY;
    let snapshot = WireSnapshot { tick: 3., epoch: 1., slots: vec![], world: fields };
    let mut encoder = Encoder::new(8);
    let parts = encoder.encode(&snapshot, None, 3., bounds.width()).unwrap();
    let mut receiver = Session::new();
    receiver.reserve_receive();
    if let Some(checks) = checks { receiver.check_records(checks); }
    let mut correction_section = Writer::default();
    if let Some(payload) = &correction { bfe_sim::wire::codec::own_correction_into(&mut correction_section, 7., 1., 11., payload, None).unwrap(); }
    let mut own = Writer::default();
    own_datagram_into(&mut own, OwnParts { epoch: 1., tick: 3., interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
        correction: correction.as_ref().map(|_| correction_section.0.as_slice()), summaries: None, cosmetics: None }).unwrap();
    let (mut result, mut records) = (Ok(()), 0.);
    for packet in parts.iter().map(Vec::as_slice).chain(std::iter::once(own.0.as_slice())) {
        if let Err(e) = receiver.receive_with_bounds(packet, &bounds) { result = Err(e); }
        records += receiver.header[h::RECORDS];
    }
    (result, receiver.header[h::ACK_TICK] == 3. && receiver.header[h::COMPLETE] != 0., records)
}

fn field(id: f64, schema: u16, payload: Vec<u8>) -> WireField { WireField { id, schema: f64::from(schema), generation: 1., payload } }

// The packets of one snapshot and its own datagram through `receiver`: the
// first error, and whether the snapshot was acknowledged.
fn feed(receiver: &mut Session, parts: &[Vec<u8>], tick: f64, baseline: f64) -> (Result<(), &'static str>, bool) {
    let bounds = PositionBounds::LEGACY;
    let mut own = Writer::default();
    own_datagram_into(&mut own, OwnParts { epoch: 1., tick, interval: 3., baseline, ack: 0., second: false, count: 1.,
        correction: None, summaries: None, cosmetics: None }).unwrap();
    let mut result = Ok(());
    for packet in parts.iter().map(Vec::as_slice).chain(std::iter::once(own.0.as_slice())) {
        if let Err(e) = receiver.receive_with_bounds(packet, &bounds) { result = Err(e); }
    }
    (result, receiver.header[h::ACK_TICK] == tick && receiver.header[h::COMPLETE] != 0.)
}

// A keyframe of `sent` at tick 3, then `second` at tick 6 written against
// `assumed` as the tick 3 version, through one receiver: whether the
// keyframe was acknowledged, and the second snapshot's result and
// acknowledgement.
fn deliver_pair(sent: Vec<WireField>, assumed: Vec<WireField>, second: Vec<WireField>, checks: Box<dyn RecordChecks>)
    -> (bool, Result<(), &'static str>, bool) {
    let width = PositionBounds::LEGACY.width();
    let at = |tick: f64, world: Vec<WireField>| WireSnapshot { tick, epoch: 1., slots: vec![], world };
    let mut encoder = Encoder::new(8);
    let mut receiver = Session::new();
    receiver.reserve_receive();
    receiver.check_records(checks);
    let parts = encoder.encode(&at(3., sent), None, 3., width).unwrap().to_vec();
    let (keyframe, acknowledged) = feed(&mut receiver, &parts, 3., 0.);
    let parts = encoder.encode(&at(6., second), Some(&at(3., assumed)), 3., width).unwrap().to_vec();
    let (result, delta) = feed(&mut receiver, &parts, 6., 3.);
    (keyframe.is_ok() && acknowledged, result, delta)
}
fn record(revision: u16, body: &[u8]) -> Vec<u8> { [&revision.to_le_bytes()[..], body].concat() }

#[test]
fn a_2005_match_refuses_invalid_and_unnamed_records_a_2004_battle_reads_them_as_released() {
    let display = revisions::field_schema(revisions::SOLDIER_DISPLAY);
    for (schema, payload) in [
        (display, record(2, &[0xff])),
        (display, record(1, &[0, 128, 8])),
        (display, record(2, &[0, 128, 16, 0, 0])),
        (display, vec![1]),
        (revisions::field_schema(revisions::COMBAT_DISPLAY), record(1, &[1, 2])),
        // A kind this build knows, missing from the ground table, is refused.
        (revisions::field_schema(revisions::FIGHTER), record(1, &[])),
        // An unknown unannounced kind at revision 0 or truncated is refused.
        (0x0277, record(0, &[])),
        (0x0277, vec![1]),
    ] {
        // As released: any field is published and the snapshot acknowledged.
        let (result, complete, _) = deliver(vec![field(2., schema, payload.clone())], None, None);
        assert!(result.is_ok() && complete, "2004 {schema:#x}");
        // A 2005 match acknowledges nothing of that snapshot.
        let (result, complete, _) = deliver(vec![field(2., schema, payload)], Some(checks(plan_of(WRITES))), None);
        assert!(result.is_err() && !complete, "2005 {schema:#x}: {result:?}");
    }
    // An unannounced kind this build does not know at a nonzero revision is
    // skipped (acknowledged, never published); a 2004 battle publishes it.
    let (result, complete, records) = deliver(vec![field(2., 0x0277, record(1, &[]))], None, None);
    assert!(result.is_ok() && complete && records == 1.);
    let (result, complete, records) = deliver(vec![field(2., 0x0277, record(1, &[]))], Some(checks(plan_of(WRITES))), None);
    assert!(result.is_ok() && complete && records == 0., "{result:?} {records}");
    // Both advertised display revisions are readable. The optional
    // maximum is accepted only for the new one and must be positive.
    for (revision, bytes, valid) in [
        (1, &[0, 128, 8][..], true),
        (1, &[0, 128, 16, 160, 15], false),
        (2, &[0, 128, 8], true),
        (2, &[0, 128, 16, 160, 15], true),
        (2, &[0, 128, 16, 0, 0], false),
        (2, &[0, 128, 16, 160], false),
    ] {
        let mut table = WRITES.to_vec();
        table.iter_mut().find(|e| e.kind == revisions::SOLDIER_DISPLAY).unwrap().revision = revision;
        let (result, complete, records) = deliver(vec![field(100_002., display, record(revision, bytes))],
            Some(checks(plan_of(&table))), None);
        assert_eq!(result.is_ok(), valid);
        assert_eq!(complete, valid);
        if valid { assert!(records >= 1.); }
    }
}

#[test]
fn soldier_buffs_are_optional_on_both_sides_and_checked_before_publication() {
    use bfe_sim::wire::{revisions::{Use, BUFFS, WRITES_SPACE}, store_world::buffs::{REVISION, SCHEMA}};
    let older: Vec<_> = SUPPORTS.iter().copied().filter(|s| s.kind != BUFFS).collect();
    let surrounding = |body: &[u8]| vec![
        field(1., 7, vec![9; 12]), field(0., SCHEMA, record(REVISION, body)), field(3., 7, vec![8; 12]),
    ];
    let buffs = [7, 3, 0, 0, 0, 15, 81, 2, 0, 0, 0, 8];
    for table in [WRITES, WRITES_SPACE] {
        let old_client = revisions::plan(&Table::of(table), &Supports::of(&older)).unwrap();
        assert_eq!(old_client.of(BUFFS), Use::Skip(REVISION));
        assert_eq!(deliver(surrounding(&buffs), Some(checks(old_client.clone())), None), (Ok(()), true, 2.));
        assert_eq!(deliver_pair(surrounding(&buffs), surrounding(&buffs), surrounding(&[]), checks(old_client)), (true, Ok(()), true));
        assert_eq!(deliver(surrounding(&buffs), Some(checks(plan_of(table))), None), (Ok(()), true, 3.));
        let mut first = table.to_vec();
        first.iter_mut().find(|e| e.kind == BUFFS).unwrap().revision = 1;
        let receive = |mask| deliver(vec![field(0., SCHEMA, record(1, &[0, 1, 0, 0, 0, mask]))],
            Some(checks(plan_of(&first))), None);
        assert_eq!(receive(7), (Ok(()), true, 1.));
        assert!(receive(8).0.is_err());
        let old_server: Vec<_> = table.iter().copied().filter(|e| e.kind != BUFFS).collect();
        assert_eq!(plan_of(&old_server).of(BUFFS), Use::Unnamed);
        assert_eq!(deliver(vec![field(1., 7, vec![9; 12])], Some(checks(plan_of(&old_server))), None), (Ok(()), true, 1.));
    }
    for bad in [&buffs[..5], &[128, 1, 0, 0, 0, 1], &[0, 1, 0, 0, 0, 0], &[0, 1, 0, 0, 0, 16],
                &[7, 1, 0, 0, 0, 2, 7, 1, 0, 0, 0, 1]] {
        let (result, complete, _) = deliver(surrounding(bad), Some(checks(plan_of(WRITES))), None);
        assert!(result.is_err() && !complete, "{bad:?}");
    }
}

// A mission's fields are read whole before anything of their snapshot is
// acknowledged: one of another revision, one that does not read, and one of a
// match that does not carry the kind leave it unacknowledged.
#[test]
fn a_mission_field_is_checked_before_its_snapshot_is_acknowledged() {
    use bfe_sim::wire::mission::{write_state, write_system, ClassRoom, Match, State, System, STATE_SCHEMA, SYSTEM_SCHEMA};
    let (mut state, mut room, mut system) = (Vec::new(), Vec::new(), Vec::new());
    write_state(&State::Match(Match { points: [40, 10], ..Default::default() }), &mut state);
    let room_state = State::ClassRoom(ClassRoom { count: [4, 3], available: [0b0101, 0b110] });
    write_state(&room_state, &mut room);
    write_system(&System { index: 2, name: "generator", ..Default::default() }, &mut system);
    for (id, schema, body) in [(0., STATE_SCHEMA, &state), (f64::from(room_state.id()), STATE_SCHEMA, &room), (2., SYSTEM_SCHEMA, &system)] {
        let sent = |payload: Vec<u8>, table: &[Entry]| deliver(vec![field(1., 7, vec![9; 12]), field(id, schema, payload), field(3., 7, vec![8; 12])],
            Some(checks(plan_of(table))), None);
        let (result, complete, records) = sent(record(1, body), WRITES);
        assert!(result.is_ok() && complete && records == 3., "{schema:#x}: {result:?}");
        let mut long = body.clone();
        long.push(0);
        for payload in [record(2, body), record(0, body), record(1, &body[..body.len() - 1]), record(1, &long), record(1, &[]), vec![1], vec![]] {
            let (result, complete, _) = sent(payload.clone(), WRITES);
            assert!(result.is_err() && !complete, "{schema:#x} {payload:?}");
        }
        let without: Vec<Entry> = WRITES.iter().copied().filter(|entry| revisions::field_schema(entry.kind) != schema).collect();
        let (result, complete, _) = sent(record(1, body), &without);
        assert!(result.is_err() && !complete, "{schema:#x}: {result:?}");
    }
}

#[test]
fn a_field_whose_id_does_not_match_its_body_is_refused() {
    use bfe_sim::wire::mission::{write_state, write_system, Match, State, System, STATE_SCHEMA, SYSTEM_SCHEMA};
    let display = revisions::field_schema(revisions::SOLDIER_DISPLAY);
    let (mut state, mut system) = (Vec::new(), Vec::new());
    write_state(&State::Match(Match { points: [40, 10], ..Default::default() }), &mut state);
    write_system(&System { index: 2, name: "generator", ..Default::default() }, &mut system);
    for (id, schema, payload) in [
        (2., display, record(2, &[0, 128, 8])),
        (100_512., display, record(2, &[0, 128, 8])),
        (2., STATE_SCHEMA, record(1, &state)),
        (3., SYSTEM_SCHEMA, record(1, &system)),
    ] {
        let (result, complete, _) = deliver(vec![field(id, schema, payload)], Some(checks(plan_of(WRITES))), None);
        assert!(result.is_err() && !complete, "id={id} schema={schema:#x}: {result:?}");
    }
}

// Optional records of kinds this build does not implement, between two
// ordinary fields, in a match whose table names them.
#[test]
fn optional_records_this_build_does_not_implement_are_skipped_whole() {
    let table = [WRITES[0], WRITES[1], WRITES[2], Entry { kind: revisions::COMBAT_DISPLAY, revision: 1, required: false },
        Entry { kind: 0x77, revision: 9, required: false }];
    let fields = vec![field(1., 7, vec![9; 12]), field(2., revisions::field_schema(revisions::COMBAT_DISPLAY), record(1, &[0xff; 5])),
        field(3., 0x0277, record(9, &[1, 2, 3])), field(4., 7, vec![8; 12])];
    let (result, complete, records) = deliver(fields.clone(), Some(checks(plan_of(&table))), None);
    assert!(result.is_ok() && complete, "{result:?}");
    // Both surrounding fields are published; neither skipped record is.
    let (_, _, all) = deliver(fields, None, None);
    assert_eq!((records, all), (2., 4.));
    // A display field of a revision this build does not read, in a match
    // whose optional display is that revision, is skipped too.
    let newer = [WRITES[0], WRITES[1], Entry { kind: revisions::SOLDIER_DISPLAY, revision: 3, required: false }];
    let (result, complete, records) = deliver(vec![field(2., revisions::field_schema(revisions::SOLDIER_DISPLAY), record(3, &[0xff; 7]))],
        Some(checks(plan_of(&newer))), None);
    assert!(result.is_ok() && complete && records == 0.);
}

// An optional kind this build does not implement, advertised at revision 2,
// between two ordinary fields: a well-formed record of revision 2 is skipped
// and both neighbours are published. A payload without its revision, a
// one-byte header, revision zero or a revision the match never advertised
// leaves the snapshot unacknowledged, whether written whole or as a word
// delta; a delta that keeps the revision word of a held version passes.
#[test]
fn a_skipped_record_shows_the_advertised_revision_before_it_is_passed_over() {
    let table = [WRITES[0], WRITES[1], revisions::written(revisions::SIT_OUT).unwrap(), Entry { kind: 91, revision: 2, required: false }];
    let skipped = revisions::field_schema(91);
    let around = |payload: Vec<u8>| vec![field(1., 7, vec![9; 12]), field(2., skipped, payload), field(3., 7, vec![8; 12])];
    let (result, complete, records) = deliver(around(record(2, &[11])), Some(checks(plan_of(&table))), None);
    assert!(result.is_ok() && complete && records == 2., "{result:?} {records}");
    for payload in [vec![], vec![2], record(0, &[]), record(3, &[]), record(3, &[11])] {
        let (result, complete, _) = deliver(around(payload.clone()), Some(checks(plan_of(&table))), None);
        assert!(result.is_err() && !complete, "{payload:?}: {result:?}");
    }
    // Word deltas of a 64-byte record of revision 2, rebuilt from the
    // acknowledged version and checked whole: a change in its last word keeps
    // the revision word and passes; a change of the revision word to 3 is
    // refused, and so is a delta of a version this receiver never held.
    let long = |revision: u16, last: u8| record(revision, &[[5; 61].as_slice(), &[last]].concat());
    let (keyframe, result, acknowledged) = deliver_pair(around(long(2, 14)), around(long(2, 14)), around(long(2, 15)), checks(plan_of(&table)));
    assert!(keyframe && result.is_ok() && acknowledged, "{result:?}");
    let (keyframe, result, acknowledged) = deliver_pair(around(long(2, 14)), around(long(2, 14)), around(long(3, 14)), checks(plan_of(&table)));
    assert!(keyframe && result.is_err() && !acknowledged, "{result:?}");
    let neighbours = || vec![field(1., 7, vec![9; 12]), field(3., 7, vec![8; 12])];
    let (keyframe, result, acknowledged) = deliver_pair(neighbours(), around(long(2, 14)), around(long(2, 15)), checks(plan_of(&table)));
    assert!(keyframe && result.is_err() && !acknowledged, "{result:?}");
}

// A complete own correction: header, the counted body, the life facts and
// weapon view, an empty arsenal, then the control section.
fn own_payload(class: u16, body_schema: u8, body: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(1u32.to_le_bytes()); b.extend(1u32.to_le_bytes()); b.extend(class.to_le_bytes()); b.push(1); b.push(body_schema);
    b.extend(0u32.to_le_bytes()); b.extend(0u32.to_le_bytes());
    b.extend((body.len() as u16).to_le_bytes()); b.extend_from_slice(body);
    b.extend(100f64.to_le_bytes()); b.push(0); b.extend(0f64.to_le_bytes()); b.extend(0f64.to_le_bytes()); b.push(0);
    for _ in 0..3 { b.extend(0f64.to_le_bytes()); }
    b.push(0); b.extend(1f64.to_le_bytes()); b.push(0); b.extend([255, 255]);
    b.push(0);
    b.extend([0; 16]); b.extend(0u16.to_le_bytes()); b.extend(0u16.to_le_bytes()); b.extend(0u32.to_le_bytes()); b.push(0);
    b
}
// A standing, grounded compact body, then a 2005 suffix.
fn compact(suffix: &[u8]) -> Vec<u8> {
    let mut b = vec![0, 0, 0, 1];
    for n in [0f64; 6].into_iter().chain([1., 2., 3., 0., 0., 0., 0., 1., 0.]) { b.extend(n.to_le_bytes()); }
    b.extend_from_slice(suffix);
    b
}

#[test]
fn a_2005_correction_is_checked_whole_before_it_commits() {
    let idle = [&50f64.to_le_bytes()[..], &[0], &0f64.to_le_bytes(), &0u32.to_le_bytes()].concat();
    let over = [&90f64.to_le_bytes()[..], &[0], &0f64.to_le_bytes(), &0u32.to_le_bytes()].concat();
    let soldier = |suffix: &[u8]| record(body::REVISION, &compact(suffix));
    let complete = own_payload(1, body::SCHEMA, &soldier(&idle));
    // The envelope the header-only reader accepted: cut before its control section.
    let header_only = complete[..complete.len() - 25].to_vec();
    for (payload, accepted) in [
        (complete.clone(), true),
        (header_only, false),
        // Energy beyond the class's capacity.
        (own_payload(1, body::SCHEMA, &soldier(&over)), false),
        // A class without movement numbers, and no class at all.
        (own_payload(2, body::SCHEMA, &soldier(&idle)), false),
        (own_payload(0, body::SCHEMA, &soldier(&idle)), false),
        // Neither a 2004 body nor another revision of the same 2005 body can be used.
        (own_payload(1, 6, &compact(&[])), false),
        (own_payload(1, body::SCHEMA, &record(1, &compact(&idle))), false),
        (own_payload(1, body::SCHEMA, &record(3, &compact(&idle))), false),
        // A compact body whose flag claims more bytes than the body holds.
        (own_payload(1, body::SCHEMA, &record(body::REVISION, &[1, 0, 0, 1])), false),
        // A 2005 body of a kind the match does not carry.
        (own_payload(1, revisions::body_schema(revisions::COMBAT), &record(1, &[])), false),
    ] {
        let (result, complete, _) = deliver(vec![], Some(checks(plan_of(WRITES))), Some(payload));
        assert_eq!((result.is_ok(), complete), (accepted, accepted), "{result:?}");
    }
    // A match whose table lacks the soldier body cannot be described at all, so
    // its corrections never meet a plan without it.
    let empty = revisions::Descriptor { mode: "eli".into(), map: "swbf2/kam9".into(), token: "0".repeat(32), records: Table::default() };
    assert!(revisions::Descriptor::read(&empty.json()).is_err());
    let _ = complete;
}

// The outer facts and the payload together: one life of one unit is one
// class, while a late correction of an earlier life or of the unit before a
// respawn is the server's own and is read, not refused.
#[test]
fn a_life_keeps_its_class_and_late_corrections_are_not_refused() {
    let idle = [&50f64.to_le_bytes()[..], &[0], &0f64.to_le_bytes(), &0u32.to_le_bytes()].concat();
    let soldier = |class: u16| own_payload(class, body::SCHEMA, &record(body::REVISION, &compact(&idle)));
    let checks = Checks::new(plan_of(WRITES), vec![None, Some(tuning()), Some(tuning())]);
    assert!(checks.correction(1., 3., 7, 1, 11, &soldier(1)).is_ok());
    assert!(checks.correction(1., 4., 7, 1, 11, &soldier(2)).is_err());
    assert!(checks.correction(1., 4., 7, 1, 12, &soldier(1)).is_err());
    // A new life, then a late one of the old life, then the unit of a respawn.
    for (tick, unit, life, class) in [(5., 7, 2, 2), (4., 7, 1, 1), (6., 9, 1, 1), (7., 7, 2, 2)] {
        assert!(checks.correction(1., tick, unit, life, 11, &soldier(class)).is_ok(), "{unit} {life} {class}");
    }
    // A new epoch starts afresh: the same unit and life may name another class.
    assert!(checks.correction(2., 1., 7, 2, 11, &soldier(1)).is_ok());
}

// Four own datagrams through one receiver, delivered out of order: unit 7 is
// class 1 in life 1 at tick 3 and class 2 in life 2 at tick 9; a late tick 6
// from life 1 is read without replacing the accepted identity; tick 12 then
// names class 1 for life 2 and is refused before anything of it is published
// or acknowledged.
#[test]
fn a_late_correction_cannot_reset_the_class_of_the_current_life() {
    let idle = [&50f64.to_le_bytes()[..], &[0], &0f64.to_le_bytes(), &0u32.to_le_bytes()].concat();
    let soldier = |class: u16| own_payload(class, body::SCHEMA, &record(body::REVISION, &compact(&idle)));
    let bounds = PositionBounds::LEGACY;
    let mut receiver = Session::new();
    receiver.reserve_receive();
    receiver.check_records(Box::new(Checks::new(plan_of(WRITES), vec![None, Some(tuning()), Some(tuning())])));
    let mut encoder = Encoder::new(8);
    let mut seen = Vec::new();
    for (tick, life, class) in [(3., 1., 1), (9., 2., 2), (6., 1., 1), (12., 2., 1)] {
        // The tick's shared parts, then its own datagram with the correction.
        let snapshot = WireSnapshot { tick, epoch: 1., slots: vec![], world: vec![] };
        let parts = encoder.encode(&snapshot, None, 3., bounds.width()).unwrap().to_vec();
        let mut section = Writer::default();
        bfe_sim::wire::codec::own_correction_into(&mut section, 7., life, 11., &soldier(class), None).unwrap();
        let mut own = Writer::default();
        own_datagram_into(&mut own, OwnParts { epoch: 1., tick, interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
            correction: Some(section.0.as_slice()), summaries: None, cosmetics: None }).unwrap();
        let mut result = Ok(());
        for part in &parts { result = result.and(receiver.receive_with_bounds(part, &bounds)); }
        let own_result = receiver.receive_with_bounds(&own.0, &bounds);
        seen.push((tick, result.and(own_result).is_ok(), receiver.header[h::RECORDS], receiver.header[h::ACK_TICK]));
    }
    // Published and acknowledged in turn; the late tick 6 publishes nothing
    // and leaves the acknowledgement at 9.
    assert_eq!(seen[..3], [(3., true, 1., 3.), (9., true, 1., 9.), (6., true, 0., 9.)]);
    // Tick 12 is refused: nothing of it published, the acknowledgement still 9.
    assert_eq!(seen[3], (12., false, 0., 9.));
}

// Kind 37 (TURRET_AIM) travels only inside its gunner's own BNO1 datagram:
// never in shared BNS1, never in a watcher's stream, never for a bot-manned
// turret. Every BNO1 tick carries its matching ask (including when the ask
// returns to [0, 0] against an older [0, 0] baseline), an older client skips
// the optional field in BNO1 with no fault, and a bad/unnamed one is refused.
#[test]
fn turret_aim_travels_only_in_gunners_own_datagram_and_skips_for_older_clients() {
    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
    use bfe_sim::{
        gen::{BlockHeader, WirePublicationOutput, WireSpan},
        store::{StrId, Strings},
        wire::{
            bounds::Capacity,
            codec,
            edges::Host as EdgeHost,
            host::Host,
            journal::Events,
            publisher::{Actor, Correction, Fields, OwnCapture, Personal, Publisher, World},
            revisions::{Support, TURRET_AIM},
            turret_aim, Runtime,
        },
    };
    struct Bench {
        gunner_peer: u32,
        ask: Option<(f64, [f64; 2])>,
        own: Vec<u8>,
        edges: Vec<EdgeHost>,
        strings: Strings,
    }
    impl World for Bench {
        fn capture(&mut self, tick: f64, epoch: f64, runtime: &mut Runtime) -> codec::Result<()> {
            runtime.capture_canonical(tick, epoch, &[], std::iter::empty(), &self.strings)
        }
        fn actor(&self, peer: u32) -> Actor {
            Actor {
                present: true, spectator: false, unit: Some((f64::from(peer), 1.)),
                position: Some([0., 0., 0.]), ack: 1., ack_tick: 1., discarded_input: 0., discarded_actions: 0.,
                spawn_protected: false,
            }
        }
        fn summaries(&mut self, _: u32, _: f64, fields: &mut Fields) -> codec::Result<()> { fields.clear(); Ok(()) }
        fn own(&mut self, peer: u32, _: f64) -> codec::Result<Correction<'_>> {
            Ok(Correction { id: f64::from(peer), generation: 1., schema: 11., payload: &self.own })
        }
        fn own_with_ask(&mut self, peer: u32, _: f64) -> codec::Result<OwnCapture<'_>> {
            let turret_ask = if peer == self.gunner_peer { self.ask } else { None };
            Ok(OwnCapture { correction: Correction { id: f64::from(peer), generation: 1., schema: 11., payload: &self.own }, turret_ask, hero_combo: None, missile: None })
        }
        fn events(&mut self, events: &mut Events) { events.begin(); }
        fn status(&self, id: StrId) -> &[u16] { self.strings.units(id) }
        fn edges(&self, handle: usize) -> Option<&EdgeHost> { self.edges.get(handle) }
    }
    let idle = [&50f64.to_le_bytes()[..], &[0], &0f64.to_le_bytes(), &0u32.to_le_bytes()].concat();
    let payload = own_payload(1, body::SCHEMA, &record(body::REVISION, &compact(&idle)));
    let bounds = PositionBounds::LEGACY;
    let mut runtime = Runtime::for_battle(bounds, Capacity::LEGACY);
    runtime.reserve_world(4, Capacity::LEGACY.fields).unwrap();
    let mut host = Host::new(false, 100_000., 5000., 1.);
    host.interval = 3.;
    let mut publisher = Publisher::for_battle(bounds, Capacity::LEGACY);
    publisher.admit(2);
    for (id, peer, edge) in [(101u32, 1u32, 0usize), (102, 2, 1)] {
        host.add(id, 0.);
        let c = host.client_mut(id);
        (c.started, c.ready) = (true, true);
        c.publication = Some(Personal::new(peer, edge).unwrap());
    }
    let mut bench = Bench {
        gunner_peer: 1, ask: Some((5., [0.0, 0.0])), own: payload.clone(),
        edges: vec![EdgeHost::default(), EdgeHost::default()], strings: Strings::default(),
    };
    let mut gunner = Session::new();
    gunner.reserve_receive();
    gunner.admit_swbf2();
    gunner.check_records(checks(plan_of(WRITES)));

    let mut watcher = Session::new();
    watcher.reserve_receive();
    watcher.admit_swbf2();
    watcher.check_records(checks(plan_of(WRITES)));

    let older_supports: Vec<Support> = SUPPORTS.iter().copied().filter(|s| s.kind != TURRET_AIM).collect();
    let older_plan = revisions::plan(&Table::of(WRITES), &Supports::of(&older_supports)).unwrap();
    let mut old_gunner = Session::new();
    old_gunner.reserve_receive();
    old_gunner.admit_swbf2();
    old_gunner.check_records(checks(older_plan));

    let read_asks = |session: &Session| -> Vec<(u32, f64, Vec<u8>)> {
        let mut out = Vec::new();
        for at in 0..(session.header[h::RECORDS] as usize) {
            let lease = session.leases.publications[at] as usize;
            let row = &session.leases.records[lease * r::STRIDE..][..r::STRIDE];
            if row[r::KIND] as u32 == k::SUMMARY && row[r::SCHEMA] == turret_aim::SCHEMA {
                let off = row[r::PAYLOAD_OFFSET] as usize;
                let len = row[r::PAYLOAD_LENGTH] as usize;
                out.push((row[r::ID] as u32, row[r::TICK], session.leases.payloads[off..off + len].to_vec()));
            }
        }
        out
    };

    // Tick 3: gunner at rest [0, 0] (acked as baseline 3).
    // Tick 6: gunner flicks [0.6, -0.1] (NOT acked yet, so baseline stays 3).
    // Tick 9: gunner stops [0, 0] again while baseline is STILL 3: must still emit [0, 0] at tick 9!
    // Tick 12: gunner vacates (None; simulates bot-only or unmounted): emits Removed, watcher sees none.
    let steps = [
        (3., Some((5., [0.0, 0.0])), true),
        (6., Some((5., [0.6, -0.1])), false),
        (9., Some((5., [0.0, 0.0])), true),
        (12., None, true),
    ];
    for (tick, ask, ack_gunner) in steps {
        bench.ask = ask;
        let at = tick * 1000. / 60.;
        for id in [101u32, 102] { host.client_mut(id).heard_at = at; }
        publisher.run(&mut host, &mut runtime, &mut bench, tick, at, 1_700_000_000_000. + at, 0.);
        let words = &publisher.block.words;
        let heap = words[BlockHeader::HEAP] as usize;
        let out = WirePublicationOutput::take(&words[BlockHeader::WORDS..], &words[heap..]);
        let span = |s: &WireSpan| publisher.bytes[s.offset as usize..(s.offset + s.length) as usize].to_vec();
        let shared_for = |cid: u32| -> Vec<Vec<u8>> {
            out.shared.iter().filter(|g| g.clients.contains(&cid)).flat_map(|g| g.parts.iter().map(span)).collect()
        };
        let own_for = |cid: u32| -> Vec<u8> {
            out.own.iter().find(|o| o.client == cid).map(|o| span(&o.span))
                .unwrap_or_else(|| panic!("missing BNO1 for client {cid} at tick {tick}"))
        };
        let gunner_bno = own_for(101);
        let watcher_bno = own_for(102);

        // Shared BNS1 parts must NEVER carry TURRET_AIM.
        for part in shared_for(101) {
            assert!(gunner.receive_with_bounds(&part, &bounds).is_ok());
            assert!(read_asks(&gunner).is_empty(), "BNS1 carried TURRET_AIM at tick {tick}");
            assert!(old_gunner.receive_with_bounds(&part, &bounds).is_ok());
            assert!(read_asks(&old_gunner).is_empty());
        }
        for part in shared_for(102) {
            assert!(watcher.receive_with_bounds(&part, &bounds).is_ok());
            assert!(read_asks(&watcher).is_empty(), "watcher BNS1 carried TURRET_AIM at tick {tick}");
        }
        // Watcher BNO1 must NEVER carry TURRET_AIM.
        assert!(watcher.receive_with_bounds(&watcher_bno, &bounds).is_ok());
        assert!(read_asks(&watcher).is_empty(), "watcher BNO1 carried TURRET_AIM at tick {tick}");
        host.accept_ack(102, watcher.header[h::ACK_TICK], 1.);

        // Old client receiving gunner's BNO1 skips TURRET_AIM with zero fault and completes.
        assert!(old_gunner.receive_with_bounds(&gunner_bno, &bounds).is_ok(), "old client faulted on BNO1 at tick {tick}");
        assert!(read_asks(&old_gunner).is_empty(), "old client must skip TURRET_AIM");
        assert_eq!(old_gunner.header[h::ACK_TICK], tick);

        // New gunner receives exact TURRET_AIM at tick 3, 6, 9 and Removed at tick 12.
        assert!(gunner.receive_with_bounds(&gunner_bno, &bounds).is_ok());
        let got = read_asks(&gunner);
        match ask {
            Some((id, want)) => {
                assert_eq!(got.len(), 1, "expected TURRET_AIM in gunner BNO1 at tick {tick}");
                assert_eq!((got[0].0, got[0].1), (id as u32, tick));
                assert_eq!(turret_aim::decode(&got[0].2), Some(want));
            }
            None => {
                assert_eq!(got.len(), 1, "expected Removed TURRET_AIM on vacate at tick {tick}");
                assert!(got[0].2.is_empty());
            }
        }
        if ack_gunner {
            host.accept_ack(101, gunner.header[h::ACK_TICK], 1.);
        }
    }

    // Malformed or unnamed TURRET_AIM inside BNO1 is rejected before anything is published
    // or acknowledged (Session::own turns own-section faults into missing/unaccepted).
    let mut bad_payload = Vec::new();
    turret_aim::encode_into([f64::NAN, 0.0], &mut bad_payload);
    let mut summary = Writer::default();
    codec::world_section_into(&mut summary, &[field(5., revisions::field_schema(TURRET_AIM), bad_payload)], &[]).unwrap();
    let mut corr = Writer::default();
    codec::own_correction_into(&mut corr, 1., 1., 11., &payload, None).unwrap();
    let mut bad_own = Writer::default();
    own_datagram_into(&mut bad_own, OwnParts {
        epoch: 1., tick: 3., interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
        correction: Some(&corr.0), summaries: Some(&summary.0), cosmetics: None,
    }).unwrap();
    let mut strict = Session::new();
    strict.reserve_receive();
    strict.admit_swbf2();
    strict.check_records(checks(plan_of(WRITES)));
    assert!(strict.receive_with_bounds(&bad_own.0, &bounds).is_ok());
    assert_eq!((strict.header[h::VALID], strict.header[h::RECORDS], strict.header[h::ACK_TICK]), (0., 0., 0.));

    let mut good_payload = Vec::new();
    turret_aim::encode_into([0.2, 0.0], &mut good_payload);
    codec::world_section_into(&mut summary, &[field(5., revisions::field_schema(TURRET_AIM), good_payload)], &[]).unwrap();
    own_datagram_into(&mut bad_own, OwnParts {
        epoch: 1., tick: 3., interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
        correction: Some(&corr.0), summaries: Some(&summary.0), cosmetics: None,
    }).unwrap();
    let without: Vec<Entry> = WRITES.iter().copied().filter(|e| e.kind != TURRET_AIM).collect();
    let mut unnamed = Session::new();
    unnamed.reserve_receive();
    unnamed.admit_swbf2();
    unnamed.check_records(checks(plan_of(&without)));
    assert!(unnamed.receive_with_bounds(&bad_own.0, &bounds).is_ok());
    assert_eq!((unnamed.header[h::VALID], unnamed.header[h::RECORDS], unnamed.header[h::ACK_TICK]), (0., 0., 0.));
}

// Kind 38 (OWN_MELEE) travels only inside the hero's own BNO1 datagram: never in shared BNS1, never
// in a watcher's stream, nothing for a player who is no hero. It is on the wire while his combo
// state or clock differs from the baseline he acknowledged, and costs nothing while it does not;
// his death removes it. An older client skips it with no fault and acknowledges every tick, and a
// bad or unnamed one is refused before anything of its datagram is stored or acknowledged.
#[test]
fn a_hero_combo_record_travels_only_in_his_own_datagram_while_it_changes() {
    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
    use bfe_sim::{
        gen::{BlockHeader, WirePublicationOutput, WireSpan},
        store::{StrId, Strings},
        wire::{
            bounds::Capacity,
            codec,
            edges::Host as EdgeHost,
            host::Host,
            journal::Events,
            own_melee::{self, OwnMelee},
            publisher::{Actor, Correction, Fields, HeroCombo, OwnCapture, Personal, Publisher, World},
            revisions::{Support, OWN_MELEE},
            Runtime,
        },
    };
    struct Bench {
        hero_peer: u32,
        combo: Option<HeroCombo>,
        own: Vec<u8>,
        edges: Vec<EdgeHost>,
        strings: Strings,
    }
    impl World for Bench {
        fn capture(&mut self, tick: f64, epoch: f64, runtime: &mut Runtime) -> codec::Result<()> {
            runtime.capture_canonical(tick, epoch, &[], std::iter::empty(), &self.strings)
        }
        fn actor(&self, peer: u32) -> Actor {
            Actor {
                present: true, spectator: false, unit: Some((f64::from(peer), 1.)),
                position: Some([0., 0., 0.]), ack: 1., ack_tick: 1., discarded_input: 0., discarded_actions: 0.,
                spawn_protected: false,
            }
        }
        fn summaries(&mut self, _: u32, _: f64, fields: &mut Fields) -> codec::Result<()> { fields.clear(); Ok(()) }
        fn own(&mut self, peer: u32, _: f64) -> codec::Result<Correction<'_>> {
            Ok(Correction { id: f64::from(peer), generation: 1., schema: 11., payload: &self.own })
        }
        fn own_with_ask(&mut self, peer: u32, _: f64) -> codec::Result<OwnCapture<'_>> {
            let hero_combo = if peer == self.hero_peer { self.combo } else { None };
            Ok(OwnCapture { correction: Correction { id: f64::from(peer), generation: 1., schema: 11., payload: &self.own }, turret_ask: None, hero_combo, missile: None })
        }
        fn events(&mut self, events: &mut Events) { events.begin(); }
        fn status(&self, id: StrId) -> &[u16] { self.strings.units(id) }
        fn edges(&self, handle: usize) -> Option<&EdgeHost> { self.edges.get(handle) }
    }
    let idle = [&50f64.to_le_bytes()[..], &[0], &0f64.to_le_bytes(), &0u32.to_le_bytes()].concat();
    let payload = own_payload(1, body::SCHEMA, &record(body::REVISION, &compact(&idle)));
    let bounds = PositionBounds::LEGACY;
    let mut runtime = Runtime::for_battle(bounds, Capacity::LEGACY);
    runtime.reserve_world(4, Capacity::LEGACY.fields).unwrap();
    let mut host = Host::new(false, 100_000., 5000., 1.);
    host.interval = 3.;
    let mut publisher = Publisher::for_battle(bounds, Capacity::LEGACY);
    publisher.admit(2);
    for (id, peer, edge) in [(101u32, 1u32, 0usize), (102, 2, 1)] {
        host.add(id, 0.);
        let c = host.client_mut(id);
        (c.started, c.ready) = (true, true);
        c.publication = Some(Personal::new(peer, edge).unwrap());
    }
    let mut bench = Bench { hero_peer: 1, combo: None, own: payload, edges: vec![EdgeHost::default(), EdgeHost::default()], strings: Strings::default() };
    let session = |plan: Plan| {
        let mut s = Session::new();
        s.reserve_receive();
        s.admit_swbf2();
        s.check_records(checks(plan));
        s
    };
    let (mut hero, mut watcher) = (session(plan_of(WRITES)), session(plan_of(WRITES)));
    let older: Vec<Support> = SUPPORTS.iter().copied().filter(|s| s.kind != OWN_MELEE).collect();
    let mut old_hero = session(revisions::plan(&Table::of(WRITES), &Supports::of(&older)).unwrap());
    let read = |session: &Session| -> Vec<(u32, u32, Vec<u8>)> {
        let mut out = Vec::new();
        for at in 0..(session.header[h::RECORDS] as usize) {
            let lease = session.leases.publications[at] as usize;
            let row = &session.leases.records[lease * r::STRIDE..][..r::STRIDE];
            if row[r::KIND] as u32 == k::SUMMARY && row[r::SCHEMA] == own_melee::SCHEMA {
                let off = row[r::PAYLOAD_OFFSET] as usize;
                let len = row[r::PAYLOAD_LENGTH] as usize;
                out.push((row[r::ID] as u32, row[r::GENERATION] as u32, session.leases.payloads[off..off + len].to_vec()));
            }
        }
        out
    };
    let guard = OwnMelee::plain(4, 0, 1);
    // A swing with Fire held since the step it began on, its press waiting.
    let mut swing = OwnMelee { held: 1, event_count: 1, ..OwnMelee::plain(6, 0, 8) };
    (swing.changed[0], swing.events[0]) = (8, (0, 0, 8));
    // (tick, his combo, whether he acknowledges it, what his datagram carries: a record, nothing, or its removal)
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Want { Record(OwnMelee), Nothing, Removed }
    let steps = [
        (3., Some(guard), true, Want::Record(guard)),
        // The guard runs on: the same record as the acknowledged baseline's, so none on the wire.
        (6., Some(guard), false, Want::Nothing),
        // A swing: on the wire until he acknowledges a datagram that carried it.
        (9., Some(swing), false, Want::Record(swing)),
        (12., Some(swing), true, Want::Record(swing)),
        (15., Some(swing), true, Want::Nothing),
        // Dead (or no longer a saber hero): the record is removed.
        (18., None, true, Want::Removed),
        (21., None, true, Want::Nothing),
    ];
    for (tick, combo, ack, want) in steps {
        bench.combo = combo.map(|c| (100_001., 1., c));
        let at = tick * 1000. / 60.;
        for id in [101u32, 102] { host.client_mut(id).heard_at = at; }
        publisher.run(&mut host, &mut runtime, &mut bench, tick, at, 1_700_000_000_000. + at, 0.);
        let words = &publisher.block.words;
        let heap = words[BlockHeader::HEAP] as usize;
        let out = WirePublicationOutput::take(&words[BlockHeader::WORDS..], &words[heap..]);
        let span = |s: &WireSpan| publisher.bytes[s.offset as usize..(s.offset + s.length) as usize].to_vec();
        let shared_for = |cid: u32| -> Vec<Vec<u8>> { out.shared.iter().filter(|g| g.clients.contains(&cid)).flat_map(|g| g.parts.iter().map(span)).collect() };
        let own_for = |cid: u32| -> Vec<u8> { out.own.iter().find(|o| o.client == cid).map(|o| span(&o.span)).expect("a BNO1 for each client") };
        let (hero_bno, watcher_bno) = (own_for(101), own_for(102));
        for part in shared_for(101) {
            for s in [&mut hero, &mut old_hero] {
                assert!(s.receive_with_bounds(&part, &bounds).is_ok());
                assert!(read(&*s).is_empty(), "BNS1 carried the hero combo record at tick {tick}");
            }
        }
        for part in shared_for(102) {
            assert!(watcher.receive_with_bounds(&part, &bounds).is_ok());
            assert!(read(&watcher).is_empty(), "a watcher's BNS1 carried the hero combo record at tick {tick}");
        }
        assert!(watcher.receive_with_bounds(&watcher_bno, &bounds).is_ok());
        assert!(read(&watcher).is_empty(), "a watcher's BNO1 carried the hero combo record at tick {tick}");
        assert!(old_hero.receive_with_bounds(&hero_bno, &bounds).is_ok(), "an older client faulted at tick {tick}");
        assert!(read(&old_hero).is_empty(), "an older client skips the record");
        assert_eq!((old_hero.header[h::VALID], old_hero.header[h::ACK_TICK]), (1., tick));
        assert!(hero.receive_with_bounds(&hero_bno, &bounds).is_ok());
        assert_eq!(hero.header[h::VALID], 1.);
        let got = read(&hero);
        let extra = hero_bno.len() as i32 - watcher_bno.len() as i32;
        println!("OWNMELEE tick {tick}: his BNO1 {} bytes, a watcher's {}, {extra} more", hero_bno.len(), watcher_bno.len());
        match want {
            Want::Record(pose) => {
                assert_eq!(got.len(), 1, "a record at tick {tick}");
                assert_eq!((got[0].0, got[0].1), (100_001, 1));
                assert_eq!(OwnMelee::decode(&got[0].2), Some(pose));
                // Its whole cost: the field's id, schema, life, mode and length, then the record's own bytes.
                let mut bytes = Vec::new();
                pose.encode_into(&mut bytes);
                assert_eq!(extra, 13 + bytes.len() as i32, "tick {tick}");
            }
            Want::Nothing => {
                assert!(got.is_empty(), "nothing at tick {tick}: {got:?}");
                assert_eq!(extra, 0, "tick {tick}");
            }
            Want::Removed => {
                assert_eq!(got.len(), 1, "a removal at tick {tick}");
                assert!(got[0].2.is_empty());
            }
        }
        // Both acknowledge the same ticks, so both datagrams have the same baseline: they differ by the record alone.
        if ack {
            host.accept_ack(101, hero.header[h::ACK_TICK], 1.);
            host.accept_ack(102, watcher.header[h::ACK_TICK], 1.);
        }
    }

    // A bad record, or one a match does not name, is refused with its datagram.
    let mut corr = Writer::default();
    codec::own_correction_into(&mut corr, 1., 1., 11., &own_payload(1, body::SCHEMA, &record(body::REVISION, &compact(&idle))), None).unwrap();
    let datagram = |payload: Vec<u8>| {
        let mut summary = Writer::default();
        codec::world_section_into(&mut summary, &[WireField { id: 100_001., schema: own_melee::SCHEMA, generation: 1., payload }], &[]).unwrap();
        let mut own = Writer::default();
        own_datagram_into(&mut own, OwnParts {
            epoch: 1., tick: 3., interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
            correction: Some(&corr.0), summaries: Some(&summary.0), cosmetics: None,
        }).unwrap();
        own.0
    };
    let mut good = Vec::new();
    guard.encode_into(&mut good);
    let mut bad = good.clone();
    bad[16] |= 64;
    let without: Vec<Entry> = WRITES.iter().copied().filter(|e| e.kind != OWN_MELEE).collect();
    for (plan, bytes) in [(plan_of(WRITES), datagram(bad)), (plan_of(&without), datagram(good.clone()))] {
        let mut strict = session(plan);
        assert!(strict.receive_with_bounds(&bytes, &bounds).is_ok());
        assert_eq!((strict.header[h::VALID], strict.header[h::RECORDS], strict.header[h::ACK_TICK]), (0., 0., 0.));
    }
    let mut taken = session(plan_of(WRITES));
    assert!(taken.receive_with_bounds(&datagram(good), &bounds).is_ok());
    assert_eq!((taken.header[h::VALID], read(&taken).len()), (1., 1));
}

// The hero combo record is the first thing a full own datagram leaves out: with a 500-byte correction section, a
// 67-byte spawn summary and a personal one that bring his datagram to 967 bytes, a 122-byte record would pass the
// 1,100-byte budget, so his datagram goes without it (his client reconciles that tick from the shared display), never
// without his correction, and nobody is faulted; with room again the record is back.
#[test]
fn a_full_own_datagram_leaves_the_hero_combo_record_out_never_his_correction() {
    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
    use bfe_sim::{
        gen::{BlockHeader, WirePublicationOutput},
        store::{StrId, Strings},
        wire::{
            bounds::Capacity,
            codec::{self, own_correction_into, world_section_into, MAX_DATAGRAM},
            edges::Host as EdgeHost,
            host::Host,
            journal::Events,
            own_melee::{OwnMelee, MAX_LEN, SCHEMA},
            publisher::{Actor, Correction, Fields, HeroCombo, OwnCapture, Personal, Publisher, World},
            Runtime,
        },
    };
    struct Bench {
        combo: Option<HeroCombo>,
        own: Vec<u8>,
        summaries: Vec<WireField>,
        edges: Vec<EdgeHost>,
        strings: Strings,
    }
    impl World for Bench {
        fn capture(&mut self, tick: f64, epoch: f64, runtime: &mut Runtime) -> codec::Result<()> {
            runtime.capture_canonical(tick, epoch, &[], std::iter::empty(), &self.strings)
        }
        fn actor(&self, peer: u32) -> Actor {
            Actor {
                present: true, spectator: false, unit: Some((f64::from(peer), 1.)),
                position: Some([0., 0., 0.]), ack: 1., ack_tick: 1., discarded_input: 0., discarded_actions: 0.,
                spawn_protected: false,
            }
        }
        fn summaries(&mut self, _: u32, _: f64, fields: &mut Fields) -> codec::Result<()> {
            fields.clear();
            self.summaries.iter().try_for_each(|f| fields.push(f))
        }
        fn own(&mut self, peer: u32, _: f64) -> codec::Result<Correction<'_>> {
            Ok(Correction { id: f64::from(peer), generation: 1., schema: 11., payload: &self.own })
        }
        fn own_with_ask(&mut self, peer: u32, _: f64) -> codec::Result<OwnCapture<'_>> {
            let hero_combo = if peer == 1 { self.combo } else { None };
            Ok(OwnCapture { correction: Correction { id: f64::from(peer), generation: 1., schema: 11., payload: &self.own }, turret_ask: None, hero_combo, missile: None })
        }
        fn events(&mut self, events: &mut Events) { events.begin(); }
        fn status(&self, id: StrId) -> &[u16] { self.strings.units(id) }
        fn edges(&self, handle: usize) -> Option<&EdgeHost> { self.edges.get(handle) }
    }
    // The longest record there is: a continued clock, a carry-over, a partial blend, every button timed, eight events.
    let mut longest = OwnMelee { continued: Some((10., 0.5)), grace: Some((2, 0.25)), animated_move_blend: 0.5, held: 1, tap: 2,
        event_count: 8, ..OwnMelee::plain(3, 900, 50) };
    longest.changed = [41, 42, 43, 44, 45, 46];
    longest.events = std::array::from_fn(|i| (i as u8 % 6, 0, 40 + i as u32));
    let mut bytes = Vec::new();
    longest.encode_into(&mut bytes);
    assert_eq!(bytes.len(), MAX_LEN);
    // A 500-byte correction section, a 67-byte spawn summary, and a personal summary sized so the datagram is 967 bytes.
    let own = vec![7u8; 488];
    let mut w = Writer::default();
    own_correction_into(&mut w, 1., 1., 11., &own, None).unwrap();
    let correction = w.0.len();
    let field = |schema: f64, n: usize| WireField { id: 0., schema, generation: 1., payload: vec![3u8; n] };
    let size = |personal: usize| {
        let mut w = Writer::default();
        world_section_into(&mut w, &[field(515., 67), field(516., personal)], &[]).unwrap();
        21 + 2 + correction + 2 + w.0.len()
    };
    let personal = (0..900).find(|&n| size(n) >= 967).unwrap();
    println!("OWNBUDGET correction section {correction}, personal {personal}, datagram {} without the record", size(personal));
    let bounds = PositionBounds::LEGACY;
    let mut runtime = Runtime::for_battle(bounds, Capacity::LEGACY);
    runtime.reserve_world(4, Capacity::LEGACY.fields).unwrap();
    let mut host = Host::new(false, 100_000., 5000., 1.);
    host.interval = 3.;
    let mut publisher = Publisher::for_battle(bounds, Capacity::LEGACY);
    publisher.admit(2);
    for (id, peer, edge) in [(101u32, 1u32, 0usize), (102, 2, 1)] {
        host.add(id, 0.);
        let c = host.client_mut(id);
        (c.started, c.ready) = (true, true);
        c.publication = Some(Personal::new(peer, edge).unwrap());
    }
    let mut bench = Bench {
        combo: Some((100_001., 1., longest)), own, summaries: vec![field(515., 67), field(516., personal)],
        edges: vec![EdgeHost::default(), EdgeHost::default()], strings: Strings::default(),
    };
    let mut hero = Session::new();
    hero.reserve_receive();
    hero.admit_swbf2();
    // Tick 9 is the next refresh of his summaries (every six ticks), with the personal one gone.
    for (tick, room) in [(3., false), (9., true)] {
        if room {
            bench.summaries = vec![field(515., 67)];
        }
        let at = tick * 1000. / 60.;
        for id in [101u32, 102] { host.client_mut(id).heard_at = at; }
        publisher.run(&mut host, &mut runtime, &mut bench, tick, at, 1_700_000_000_000. + at, 0.);
        let words = &publisher.block.words;
        let heap = words[BlockHeader::HEAP] as usize;
        let out = WirePublicationOutput::take(&words[BlockHeader::WORDS..], &words[heap..]);
        assert!(out.faults.is_empty(), "nobody faulted at tick {tick}");
        let datagram = |cid: u32| out.own.iter().find(|o| o.client == cid)
            .map(|o| publisher.bytes[o.span.offset as usize..(o.span.offset + o.span.length) as usize].to_vec()).expect("an own datagram");
        let (his, other) = (datagram(101), datagram(102));
        println!("OWNBUDGET tick {tick}: his datagram {} bytes, another player's {}", his.len(), other.len());
        assert!(his.len() <= MAX_DATAGRAM);
        if !room {
            assert!(other.len() + 13 + MAX_LEN > MAX_DATAGRAM, "the record would not have fitted");
        }
        assert!(hero.receive_with_bounds(&his, &bounds).is_ok());
        let corrections = (0..hero.header[h::RECORDS] as usize)
            .filter(|&at| hero.leases.records[hero.leases.publications[at] as usize * r::STRIDE + r::KIND] as u32 == k::CORRECTION).count();
        assert_eq!(corrections, 1, "his correction at tick {tick}");
        let record = hero.own_field(SCHEMA as u16, 100_001).and_then(|(_, bytes)| OwnMelee::decode(bytes));
        assert_eq!(record, room.then_some(longest), "the record at tick {tick}");
    }
}
