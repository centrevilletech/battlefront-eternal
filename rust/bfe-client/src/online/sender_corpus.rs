//! A 2004 battle's online sender on a generated corpus of commands: after
//! every tick, the reliable edges, the latest and backup held states, the
//! backup choice and the refusal count, which together are everything the
//! next BNI1 packet is written from. The summary was captured from the
//! released build with this same file.
use super::*;

use bfe_wide::{Fnv, Wide};

struct Rng(Wide);
impl Rng {
    fn next(&mut self) -> Wide {
        self.0 = self.0.xor(self.0.shl(13));
        self.0 = self.0.xor(self.0.shr(7));
        self.0 = self.0.xor(self.0.shl(17));
        self.0
    }

    fn below(&mut self, n: u32) -> u32 { self.next().rem(n) }
}

fn mix(digest: &mut Fnv, n: f64) {
    digest.bytes(&n.to_le_bytes());
}

const RELEASED: &str = "edges=733181;digest=eb187cacb3fcfeb0";

#[test]
fn a_2004_sender_writes_what_the_released_sender_wrote() {
    let mut r = Rng(Wide::new(0x5e4d, 0x2004_0015));
    let mut digest = Fnv::new();
    let mut edges = 0u32;
    for case in 0..2_000u32 {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.welcomed = true;
        receiver.complete = true;
        receiver.corrections = 1;
        receiver.own.generation = 1. + f64::from(case % 3);
        let mut sender = Sender::new(&[]);
        for step in 0..1 + r.below(24) {
            if r.below(16) == 0 { receiver.own.flight = if receiver.own.flight.is_some() { None } else { Some(0) }; }
            let command = ClientCommand {
                // Every bit a desktop can set, including ones a 2004 battle has no use for.
                held: r.next().low() & 0x7ff,
                actions: r.next().low() & 0xffff & if r.below(3) == 0 { 0xffff } else { 0x7fcf },
                primary_count: r.below(4),
                secondary_count: r.below(3),
                mouse_scale: [1., 0.5, 2.5][r.below(3) as usize],
                has_mouse_scale: r.below(2) == 0,
                ..Default::default()
            };
            let look = ClientLook { x: [0., 0.25, -3.][r.below(3) as usize], y: [0., 0.5][r.below(2) as usize] };
            let flight = ClientFlightCommand { held: r.next().low() & 0x7, actions: r.next().low() & 0xf, ..Default::default() };
            sender.tick(&command, &look, &flight, &receiver, 40., 1000. + step as f64 * 16.);
            for row in &sender.edges[..sender.edge_count] { for &n in row.iter() { mix(&mut digest, n); } }
            edges = edges.saturating_add(u32::try_from(sender.edge_count).unwrap());
            for state in [sender.latest, sender.backup].into_iter().flatten() {
                for n in [state.sequence, state.tick, f64::from(state.held), state.look[0], state.look[1], state.revision] { mix(&mut digest, n); }
            }
            mix(&mut digest, f64::from(u8::from(sender.use_backup)));
            mix(&mut digest, sender.refused as f64);
        }
    }
    let digest = digest.finish();
    let text = format!("edges={edges};digest={digest:016x}");
    println!("released sender {text}");
    assert_eq!(text, RELEASED);
}

#[derive(Clone, Copy, Debug)]
enum Place { Foot, Gun, Driver, Pilot, Ship }

/// Every packet of a scripted match: walks, seats, keys, looks, shots, slow
/// frames, lost sends and late receipts, and no stick turn in a seat. A seat
/// changes once the server has everything asked in the last one.
fn packets(family: bfe_family::GameFamily, place: Place) -> String {
    use bfe_presentation::network_layout::net_kind;
    use bfe_sim::wire::revisions::{plan, Supports, Table, SUPPORTS, WRITES_SPACE};
    let released = family == bfe_family::GameFamily::Swbf1;
    let mut r = Rng(Wide::new(0x5e4d, 0x2005_1228));
    let mut digest = Fnv::new();
    let (mut count, mut size) = (0u32, 0usize);
    for _ in 0..60 {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        (receiver.welcomed, receiver.complete, receiver.corrections, receiver.epoch) = (true, true, 1, 1.);
        (receiver.own.generation, receiver.own.alive, receiver.control_family) = (1., true, family);
        if let Place::Ship = place {
            receiver.swbf2_plan = Some(plan(&Table::of(WRITES_SPACE), &Supports::of(SUPPORTS)).unwrap());
            let mut frame = crate::local::space::Frame::reserved(Default::default());
            frame.mount = Some(1);
            receiver.space.get_or_insert_with(|| crate::local::space::History::new(Default::default())).publish(&mut frame);
        }
        let mut sender = Sender::for_inputs(WireInputs::new(family));
        let (mut clock, mut seated, mut keys, mut turning) = (0u32, false, 0, false);
        for frame in 0..80u32 {
            let now = 1000. + f64::from(clock) * (1000. / 60.);
            receiver.latest = 100. + f64::from(clock);
            let lag = f64::from(3 + r.below(9));
            let mut heard = sender.sequence as f64 - lag;
            if frame % 20 == 10 {
                heard = sender.sequence as f64;
                seated = !seated;
                (receiver.own.mount, receiver.own.mount_kind, receiver.own.flight) = match place {
                    Place::Gun if seated => (Some((7, 1, 0)), net_kind::TURRET, None),
                    Place::Driver if seated => (Some((7, 1, 0)), net_kind::VEHICLE, None),
                    Place::Pilot if seated => (Some((7, 1, 0)), net_kind::VEHICLE, Some(0)),
                    _ => (None, 0, None),
                };
            }
            if heard > receiver.ack {
                (receiver.ack, receiver.ack_measured, receiver.corrected_sequence) = (heard, heard, heard);
                (receiver.ack_tick, receiver.ack_server_tick) = (receiver.latest, receiver.latest);
            }
            sender.feedback(&mut receiver);
            let steps = [1, 1, 1, 2, 3, 4, 8][r.below(if let Place::Ship = place { 6 } else { 7 }) as usize];
            for _ in 0..steps {
                if r.below(5) == 0 { keys = r.next().low() & 0x7ff & r.next().low(); }
                if r.below(9) == 0 { turning = !turning; }
                let command = ClientCommand {
                    held: keys,
                    actions: if r.below(14) == 0 { 1 << r.below(12) } else { 0 },
                    primary_count: u32::from(r.below(12) == 0),
                    secondary_count: u32::from(r.below(20) == 0),
                    first_person: Some(r.below(2) == 0),
                    ..Default::default()
                };
                let look = if turning { ClientLook { x: f64::from(r.below(9)) - 4., y: f64::from(r.below(5)) - 2. } } else { ClientLook::default() };
                let flight = ClientFlightCommand {
                    held: r.below(8), actions: if r.below(14) == 0 { 1 << r.below(4) } else { 0 },
                    scale: 1., curve: 1., pad_buttons: r.below(3),
                    // On foot the stick has no speed to turn by.
                    pad_axes: if receiver.own.mount.is_none() && !released && r.below(3) == 0 { [0.5, 0., 0., 0.25] } else { [0.; 4] },
                    ..Default::default()
                };
                sender.tick(&command, &look, &flight, &receiver, 85., now);
                clock += 1;
            }
            let arrives = r.below(12) != 0;
            let mut take = |lane, text: bool, bytes: &[u8]| {
                digest.bytes(&[lane as u8, u8::from(text)]);
                digest.bytes(bytes);
                count += 1;
                size += bytes.len();
                Ok(arrives)
            };
            if released { sender.released_send_with(now, &mut receiver, &mut take) } else { sender.swbf2_send_with(now, &mut receiver, &mut take) }.unwrap();
        }
    }
    format!("packets={count};bytes={size};digest={:016x}", digest.finish())
}

#[test]
fn without_a_stick_turn_in_a_seat_the_packets_are_preview_499s() {
    use bfe_family::GameFamily::{Swbf1, Swbf2};
    // Captured from Preview 499 with this same function.
    let released = [
        (Swbf1, Place::Foot, "packets=4785;bytes=2595829;digest=fc761f23264e3fdc"),
        (Swbf1, Place::Gun, "packets=4785;bytes=2595829;digest=fc761f23264e3fdc"),
        (Swbf1, Place::Driver, "packets=4785;bytes=2595829;digest=fc761f23264e3fdc"),
        (Swbf1, Place::Pilot, "packets=4785;bytes=2738539;digest=46506df2874ab1e2"),
        (Swbf2, Place::Foot, "packets=4797;bytes=2758145;digest=d2491420a022ab6c"),
        (Swbf2, Place::Gun, "packets=4796;bytes=2662953;digest=9e1f2efb307c0a87"),
        (Swbf2, Place::Driver, "packets=4796;bytes=2662953;digest=9e1f2efb307c0a87"),
        (Swbf2, Place::Pilot, "packets=4796;bytes=2810182;digest=5c5c29b252f3e003"),
        (Swbf2, Place::Ship, "packets=4800;bytes=1415161;digest=9f4d3faf682187be"),
    ];
    let mut wrong = 0;
    for (family, place, expected) in released {
        let sent = packets(family, place);
        println!("PACKETS {family:?} {place:?} {sent}");
        wrong += u32::from(sent != expected);
    }
    assert_eq!(wrong, 0);
}
