//! Idle, a short turn, release: from the keys or the stick through the sight,
//! the sender and the datagram to the server's own mailbox. Every tick must
//! turn by the speed the gunner's prediction turned by.
use super::*;
use crate::generated_input::{ClientFlightCommand, ClientHeld};
use crate::input::BattleInput;
use crate::input_family::WireInputs;
use crate::online::{input::Sender, receiver::Receiver, turrets::Zoom};
use bfe_family::GameFamily::{self, Swbf1, Swbf2};
use bfe_interface::{hotkeys::ControlContext, Settings};
use bfe_presentation::network_layout::{net_kind, net_preview_command as c};
use bfe_server::world_worker::decode_entity_input_for;
use bfe_sim::{gen::{ImEntry, ImField, ImInput, ImOperation}, input::owner::{view_flags, Mailbox}, store::{StrId, Strings}};
use winit::keyboard::KeyCode;

const TICKS: u32 = 24;
const TAP: u32 = 9;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seat { Gun, Foot, Flight }

#[derive(Clone, Copy, Debug)]
struct Case { family: GameFamily, seat: Seat, stick: bool, zoom: u32, frame: u32, hold: u32, lost: bool }

#[derive(Default)]
struct Outcome {
    // Turn right, pitch and the stick's four axes, by tick after the first.
    predicted: Vec<[f64; 6]>,
    server: Vec<[f64; 6]>,
    looked: [[f64; 2]; 2],
    // The first tick of each frame that sent a packet, and its commands.
    packets: Vec<(u32, usize)>,
}

struct Server { mailbox: Mailbox, strings: Strings, codes: Vec<StrId>, fields: Vec<ImField>, right: StrId, left: StrId }

impl Server {
    fn new(inputs: WireInputs) -> Self {
        let mut strings = Strings::default();
        let codes: Vec<StrId> = inputs.codes().iter().map(|code| strings.intern_str(code)).collect();
        let fields = ["mouseScale", "invertMouse", "firstPerson", "aspect", "viewTick", "flightSettings", "gamepad"]
            .map(|key| ImField { key: strings.intern_str(key), value: 0. }).to_vec();
        let (right, left) = (strings.intern_str("NumpadMultiply"), strings.intern_str("NumpadDivide"));
        let mailbox = Mailbox::new(1., 64., codes.clone(), &mut strings).unwrap();
        Self { mailbox, strings, codes, fields, right, left }
    }

    // As the server queues a datagram's commands: one already received is refused.
    fn receive(&mut self, bytes: &[u8], family: GameFamily) -> usize {
        let packet = decode_entity_input_for(bytes, family).unwrap();
        for command in &packet.commands {
            let sequence = f64::from(command.sequence);
            if sequence <= self.mailbox.state.received { continue; }
            let result = self.mailbox.run(ImInput {
                op: ImOperation::Push, epoch_matches: true, sequence,
                entry: Some(ImEntry {
                    identity: sequence, sequence, tick: f64::from(command.tick), generation: f64::from(command.generation), down: sequence,
                    codes: command.down_codes.iter().map(|&at| self.codes[at]).collect(),
                    look_total: Some(command.look_total), publication: command.view.clone(), view: self.fields.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            }, &mut self.strings);
            assert!(result.accepted, "refused {command:?}");
        }
        packet.commands.len()
    }

    // One tick, with the server's own sum of the turn keys and the stick.
    fn take(&mut self, tick: u32) -> ([f64; 6], [f64; 2]) {
        assert!(self.mailbox.take_command(f64::from(tick), 1., &mut self.strings));
        let held = |code| f64::from(u8::from(self.mailbox.down().contains(&code)));
        let view = &self.mailbox.publication.view;
        let axes = if view.flags as u16 & view_flags::GAMEPAD != 0 { view.axes } else { [0.; 4] };
        let looked = self.mailbox.taken().look.iter().fold([0.; 2], |sum, look| [sum[0] + look.point[0], sum[1] + look.point[1]]);
        let turn = (held(self.right) - held(self.left) + axes[0]).clamp(-1., 1.);
        ([turn, axes[1], axes[0], axes[1], axes[2], axes[3]], looked)
    }
}

fn play(case: Case) -> Outcome {
    let Case { family, seat, stick, zoom, frame, hold, lost } = case;
    let inputs = WireInputs::new(family);
    let mut receiver = Receiver::new(serde_json::Value::Null);
    (receiver.welcomed, receiver.complete, receiver.corrections, receiver.epoch) = (true, true, 1, 1.);
    (receiver.own.generation, receiver.own.alive, receiver.control_family) = (1., true, family);
    receiver.latest = 100.;
    let mut sight = cameras();
    let mut input = BattleInput::default();
    let context = match seat { Seat::Gun => ControlContext::Turret, Seat::Foot => ControlContext::Infantry, Seat::Flight => ControlContext::Starfighter };
    input.set_profile(family, &Settings::new());
    input.set_context(context);
    match seat {
        Seat::Gun => {
            (receiver.own.mount, receiver.own.mount_kind) = (Some((7, 1, 0)), net_kind::TURRET);
            let gun = bfe_content::json::parse(r#"{"weapon":{"ZoomMin":2,"ZoomMax":8,"ZoomRate":60}}"#).unwrap();
            sight.select_turret_zoom(Zoom::read(Swbf2, &gun), true);
            sight.owner.output[o::MODE] = bfe_presentation::layout::camera_mode::TURRET as f64;
            // Zoom in with the player's own keys, one step a tick.
            let mut press = |key, input: &mut BattleInput| {
                input.key(key, true);
                let (mut commands, extra) = input.sample_battle(1, 1, true, 1.6, 1., false);
                input.key(key, false);
                sight.turret_input(&mut commands, &extra, true);
            };
            if zoom > 1 { press(KeyCode::KeyZ, &mut input); }
            for _ in 2..zoom { press(KeyCode::KeyW, &mut input); }
            assert_eq!(sight.sight_zoom(), f64::from(zoom));
        }
        Seat::Foot => receiver.own.zoom = f64::from(zoom),
        Seat::Flight => receiver.own.flight = Some(0),
    }
    if stick {
        input.controller.occupy(family, context);
        input.controller.rate_turret = seat == Seat::Gun;
    }
    let mut sender = Sender::for_inputs(inputs);
    let mut server = Server::new(inputs);
    let mut out = Outcome::default();
    for first in (0..TICKS).step_by(frame as usize) {
        let now = 1000. + f64::from(first) * (1000. / 60.);
        receiver.latest = 100. + f64::from(first);
        sender.feedback(&mut receiver);
        for at in first..first + frame {
            let down = (TAP..TAP + hold).contains(&at);
            if stick {
                input.controller.axes = match (down, seat) { (false, _) => [0.; 4], (true, Seat::Flight) => [0.9, 0.5, 0., 0.], (true, _) => [0., 0., 0.9, 0.5] };
            } else {
                input.key(KeyCode::KeyD, down);
            }
            let (mut commands, extra) = input.sample_battle(at, 1, true, 1.6, 1., false);
            if seat == Seat::Gun { sight.turret_input(&mut commands, &extra, true); }
            let (mut command, look, flight, _) = commands;
            // The turn keys have no default on foot.
            if seat == Seat::Foot && down && !stick { command.held |= 1 << ClientHeld::TurnRight as u8; }
            out.looked[0][0] += look.x;
            out.looked[0][1] += look.y;
            let sent = if seat == Seat::Foot { ClientFlightCommand::default() } else { flight };
            sender.tick(&command, &look, &sent, &receiver, 85., now);
            let p = sent.pad_axes;
            out.predicted.push([0., 0., p[0], p[1], p[2], p[3]]);
        }
        let drop = lost && (first..first + frame).contains(&TAP);
        let mut take = |lane, text: bool, bytes: &[u8]| {
            if lane == bfe_transport::connection::Lane::State && !text && bytes.starts_with(b"BNI1") {
                let count = if drop { 0 } else { server.receive(bytes, family) };
                out.packets.push((first, count));
            }
            Ok(true)
        };
        match family {
            Swbf1 => sender.released_send_with(now, &mut receiver, &mut take).unwrap(),
            Swbf2 => sender.swbf2_send_with(now, &mut receiver, &mut take).unwrap(),
        }
        // A redraw between ticks sends nothing.
        match family {
            Swbf1 => sender.released_send_with(now + 1., &mut receiver, |_, _, _| panic!("sent twice")).unwrap(),
            Swbf2 => sender.swbf2_send_with(now + 1., &mut receiver, |_, _, _| panic!("sent twice")).unwrap(),
        }
    }
    // The speeds the gunner's own view turns by.
    let mut preview = bfe_presentation::network::preview::Phase::new();
    sender.history.preview(&mut preview);
    for (n, row) in out.predicted.iter_mut().enumerate() {
        let command = &preview.commands[n * c::STRIDE..][..c::STRIDE];
        row[0] = -command[c::RATE_TURN];
        row[1] = -command[c::RATE_PITCH];
    }
    // The server's queue then runs tick by tick from the first command's own
    // tick. The first frame's packet holds only its last, idle command.
    let start = server.mailbox.state.queue[0].tick as u32 - (frame - 1);
    for tick in start..start + TICKS {
        let (turn, looked) = server.take(tick);
        out.server.push(turn);
        out.looked[1][0] += looked[0];
        out.looked[1][1] += looked[1];
    }
    out
}

fn check(case: Case) -> Outcome {
    let out = play(case);
    assert!(case.seat == Seat::Foot && case.stick || out.predicted.iter().any(|row| *row != [0.; 6]), "{case:?}: no turn was asked");
    assert_eq!(out.server, out.predicted, "{case:?}");
    for axis in 0..2 { assert!((out.looked[0][axis] - out.looked[1][axis]).abs() < 1e-9, "{case:?}: look {:?}", out.looked); }
    out
}

fn cases(family: GameFamily, seat: Seat, stick: bool, zooms: &[u32], mut each: impl FnMut(Case)) {
    for &zoom in zooms { for frame in [1, 2, 3, 4, 6, 8] { for hold in [1, 2, 3, 5] { for lost in [false, true] {
        each(Case { family, seat, stick, zoom, frame, hold, lost });
    } } } }
}

#[test]
fn a_short_turn_of_a_mounted_gun_reaches_the_server_as_predicted_at_every_zoom_step() {
    for stick in [false, true] {
        cases(Swbf2, Seat::Gun, stick, &[1, 2, 3, 4, 5, 6, 7, 8], |case| {
            let out = check(case);
            if !stick {
                let turned: f64 = out.server.iter().map(|row| row[0]).sum();
                assert!((turned - f64::from(case.hold) / f64::from(case.zoom)).abs() < 1e-12, "{case:?}: turned {turned}");
            }
        });
    }
}

#[test]
fn a_short_turn_on_foot_reaches_the_server_with_and_without_the_sight() {
    for family in [Swbf1, Swbf2] { for stick in [false, true] {
        cases(family, Seat::Foot, stick, &[1, 10], |case| { check(case); });
    } }
}

#[test]
fn a_pilots_short_push_of_the_stick_reaches_the_server_in_both_games() {
    for family in [Swbf1, Swbf2] {
        cases(family, Seat::Flight, true, &[1], |case| { check(case); });
    }
}

#[test]
fn a_turn_sends_no_more_packets_while_nothing_changes() {
    for zoom in [1, 8] { for stick in [false, true] {
        let case = Case { family: Swbf2, seat: Seat::Gun, stick, zoom, frame: 1, hold: 7, lost: false };
        let out = check(case);
        // Every second tick, but for the two on which the turn starts and ends.
        let ticks: Vec<u32> = out.packets.iter().map(|(tick, _)| *tick).collect();
        assert_eq!(ticks, [0, 2, 4, 6, 8, 9, 11, 13, 15, 16, 18, 20, 22], "{case:?}");
        // A change goes in two packets, then only the backup a held key always had.
        if zoom == 8 || stick {
            assert_eq!(out.packets.iter().map(|(_, count)| *count).collect::<Vec<_>>(), [1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 2, 1, 1], "{case:?}");
        }
    } }
}
