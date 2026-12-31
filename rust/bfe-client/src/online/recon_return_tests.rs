//! The soldier's camera after his droid is gone (issue #539): however the
//! droid ends, his own view comes back as he left it.
use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use crate::host::World;
use crate::input::BattleInput;
use crate::local::launch::Prepared as BattlePrepared;
use crate::local::options::Options as CliOptions;
use crate::local::publication::Publication;
use crate::local::runtime::Runtime as BattleRuntime;
use crate::local::thread::PublicationSlot;
use crate::online::cameras::Cameras;
use crate::online::clock::Clock;
use crate::online::input::Sender;
use crate::online::receiver::Receiver;
use crate::online::replay::Replay;
use crate::scene::MapCamera;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_content_native::Loader;
use bfe_family::GameFamily;
use bfe_presentation::aim::View as AimView;
use bfe_presentation::cameras::math::V8;
use std::collections::VecDeque;
use winit::{event::MouseButton, keyboard::KeyCode};

/// One command on its way, with what the world reads beside it: the view's tick, the aim and the flight mode.
type Sent = (ClientCommand, ClientLook, ClientFlightCommand, f64, Option<[f64; 2]>, bool);
/// One published snapshot: the client it is for, and its three parts.
type Published = (u32, Vec<f64>, Vec<f64>, Vec<u8>);

const DT: f64 = 1. / 120.;

#[derive(Clone, Copy)]
enum Press {
    Key(KeyCode),
    Mouse(MouseButton),
    /// The mouse moved by this much at once.
    Look(f64, f64),
    /// Each game's own key for first or third person.
    View,
}
use Press::{Key, Look, Mouse, View};

/// What the player does while he flies: (frames after the droid answers, press, frames held).
type Flight = &'static [(usize, Press, usize)];

/// The soldier's view, in his own frame: the camera's place from his feet, and its lens.
#[derive(Clone, Copy, Debug)]
struct Seen {
    side: f64,
    up: f64,
    back: f64,
    lens: f64,
    posture: usize,
    zoom: f64,
    aim: [f64; 2],
    eyes: bool,
}

impl Seen {
    fn apart(&self, other: &Self) -> f64 {
        let place = (self.side - other.side).hypot(self.up - other.up).hypot(self.back - other.back);
        if (self.eyes, self.posture, self.zoom) != (other.eyes, other.posture, other.zoom) {
            return f64::INFINITY;
        }
        let turned = (self.aim[0] - other.aim[0]).hypot(self.aim[1] - other.aim[1]);
        place.max((self.lens - other.lens).abs()).max(turned)
    }
}

#[derive(Debug)]
struct Return {
    before: Seen,
    /// Frames after the droid was lost, with the view then.
    after: Vec<(usize, Seen)>,
    /// Frames each droid flew.
    flown: Vec<usize>,
    /// The droid's strongest zoom.
    zoomed: f64,
}

fn fly(family: GameFamily, root: &str, unit: &str, rtt_ms: f64, ready_with: Flight, flight: Flight) -> Result<Return, String> {
    let mut args: Vec<String> = ["--local", "tat2", root, "--side", "rep", "--seed", "1", "--ai", "classic", "--unit", unit]
        .map(String::from)
        .to_vec();
    if family == GameFamily::Swbf2 {
        args.extend(["--family", "swbf2", "--mode", "con"].map(String::from));
    }
    let mut options = CliOptions::parse(&args, None)?.ok_or("local options")?;
    options.bots = bfe_sim::world::admit::Bots::read("off", "medium", "full");
    let prepared = BattlePrepared::with_spawn_screen(&options, false)?;
    let query = prepared.admission.query.clone();
    let mut slot = PublicationSlot::new_preallocated();
    let mut receiver = Receiver::with_bounds(prepared.admission.registry.clone(), prepared.admission.wire_bounds);
    receiver.control_family = prepared.admission.family;
    receiver.registry = true;
    receiver.welcomed = true;
    receiver.own.id = prepared.admission.player_id;
    let online = rtt_ms > 0.;
    if online {
        receiver.clock = Clock::online();
    } else if family == GameFamily::Swbf2 {
        receiver.enable_local_infantry_view();
    }
    let mut rt = BattleRuntime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot)?;
    Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, &mut receiver, 0.)?;
    let content = if family == GameFamily::Swbf2 {
        Loader::from_resolved_root(root, family).load_for_family(family, "tat2", &query)?
    } else {
        Loader::detect(root).load("tat2", &query)?
    };
    if online {
        receiver.deployed = Some(content.defs()?.registry.deployed.iter().map(|(path, _)| path.clone()).collect());
    } else {
        receiver.deployed_local = true;
    }
    let mut replay = Replay::new(&content)?;
    let mut cameras = Cameras::new(&content, replay.collision.clone(), replay.world)?;
    let mut sender = if family == GameFamily::Swbf2 && online {
        Sender::for_inputs(crate::input_family::WireInputs::new(family))
    } else {
        Sender::new(&[])
    };
    sender.recon_turns = cameras.recon_turns.clone();
    let mut camera = MapCamera::new([0., 2., 0.], [1280, 720])?;
    let mut input = BattleInput::default();
    input.set_profile(family, &bfe_interface::Settings::new());
    let mut commands: VecDeque<(f64, Sent)> = VecDeque::new();
    let mut publications: VecDeque<(f64, Published)> = VecDeque::new();
    let mut batch: Vec<Published> = Vec::new();

    let mut ready: Option<usize> = None;
    let mut piloting: Option<usize> = None;
    let mut lost: Option<usize> = None;
    let mut droids = 0;
    let mut flown = Vec::new();
    let mut again_by = usize::MAX;
    let mut zoomed = 1_f64;
    let mut before = None;
    let mut after = Vec::new();
    // Every key goes down and up again through one list of frames.
    let mut due: Vec<(usize, Press, bool)> = Vec::new();
    let press = |due: &mut Vec<_>, at: usize, press: Press, held: usize| {
        due.push((at, press, true));
        due.push((at + held, press, false));
    };
    let droid = if family == GameFamily::Swbf2 { KeyCode::Digit2 } else { KeyCode::KeyG };
    for frame in 1..=20_000usize {
        let now = frame as f64 * DT * 1000.;
        let step = frame % 2 == 0;
        if frame > again_by && piloting.is_none() {
            break;
        }
        if frame == 4 {
            rt.spawn_human(1, unit, "")?;
        }
        if receiver.own.alive && ready.is_none() {
            ready = Some(frame);
            for &(at, what, held) in ready_with {
                press(&mut due, frame + at, what, held);
            }
            for again in [240, 400] {
                press(&mut due, frame + again, Key(droid), 4);
                press(&mut due, frame + again + 12, Mouse(MouseButton::Right), 6);
            }
        }
        if receiver.own.remote.is_some() && piloting.is_none() {
            piloting = Some(frame);
            due.clear();
            due.push((frame + 1, Mouse(MouseButton::Right), false));
            for &(at, what, held) in flight {
                press(&mut due, frame + at, what, held);
            }
        }
        if piloting.is_some() && receiver.own.remote.is_none() && lost.is_none() {
            lost = Some(frame);
            droids += 1;
        }
        due.retain(|&(at, what, down)| {
            if at == frame {
                match what {
                    Key(key) => input.key(key, down),
                    Mouse(button) => input.mouse(button, down),
                    Look(x, y) if down => input.motion(x, y),
                    Look(..) => {}
                    View => input.key(if family == GameFamily::Swbf2 { KeyCode::KeyV } else { KeyCode::KeyQ }, down),
                };
            }
            at > frame
        });
        let sampled = step.then(|| {
            input.sample_battle((frame / 2) as u32, receiver.own.generation as u32, true, 16. / 9., 1., false)
        });
        if step {
            while commands.front().is_some_and(|&(due, ..)| due <= now + 1e-6) {
                let (_, (cmd, look, flight, view, aim, mode)) = commands.pop_front().unwrap();
                rt.submit(&cmd, &look, &flight, view, aim, mode)?;
            }
            rt.step_into_slot(&mut slot)?;
            if online {
                batch.push((slot.client, slot.block.words.clone(), slot.block.heap.clone(), slot.bytes.clone()));
                if (rt.tick() as u32).is_multiple_of(3) {
                    publications.extend(batch.drain(..).map(|p| (now + rtt_ms * 0.5, p)));
                }
            } else {
                Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, &mut receiver, now)?;
            }
        }
        while publications.front().is_some_and(|&(due, _)| due <= now + 1e-6) {
            let (_, (client, words, heap, bytes)) = publications.pop_front().unwrap();
            let block = bfe_sim::store::block::Block { words, heap };
            Publication::new(&block, &bytes)?.deliver(client, &mut receiver, now)?;
        }
        sender.feedback(&mut receiver);
        if !online {
            sender.local_lateness(0);
        }
        receiver.clock.advance(DT)?;
        if let Some(((mut cmd, look, flight, actions), _)) = sampled {
            if actions.perspective {
                camera.toggle_perspective();
            }
            cmd.first_person = Some(camera.effective_first_person());
            if !online {
                sender.local_next_tick(rt.tick() + 1.);
            }
            sender.tick(&cmd, &look, &flight, &receiver, rtt_ms, now);
            cmd.sequence = sender.command_sequence();
            cmd.tick = sender.command_tick();
            let view = crate::online::clock::rendered_tick(receiver.clock.shown, receiver.latest);
            let mode = receiver.uses_flight_controls();
            if online {
                commands.push_back((now + rtt_ms * 0.5, (cmd, look, flight, view, sender.fire_aim, mode)));
            } else {
                rt.submit(&cmd, &look, &flight, view, sender.fire_aim, mode)?;
            }
        }
        let alpha = if step { 0. } else { 0.5 };
        sender.set_loose(&input.device.loose_look(), 1., false, alpha);
        sender.preview(&receiver);
        if receiver.infantry_view.is_some() {
            replay.present_local(&receiver, &sender, DT);
        } else {
            replay.frame(&receiver, &sender);
            replay.present(alpha, DT, &sender.history.loose, &receiver.own);
        }
        sender.note_replayed_zoom(replay.predicted_zoom());
        let mut own = receiver.own;
        own.zoom = replay.display_zoom(&receiver.own);
        replay.follow(&receiver, &mut sender, &mut own, DT);
        if receiver.corrections != 0 {
            let at = three::Vector3::new(own.position[0], own.position[1], own.position[2]);
            let aim = AimView {
                position: at,
                feet: at,
                yaw: sender.yaw,
                pitch: sender.pitch,
                posture: own.posture,
                air: own.air != 0,
                zoom: own.zoom,
                ..Default::default()
            }
            .sample::<V8>();
            camera.follow([aim.eye.x, aim.eye.y, aim.eye.z], sender.yaw, sender.pitch, DT);
        }
        camera.present(alpha);
        cameras.frame_unmounted(&receiver, &replay, &mut camera, DT);
        receiver.publications.clear();
        zoomed = zoomed.max(replay.recon.map_or(1., |droid| droid.zoom));

        if receiver.own.alive && receiver.own.remote.is_none() {
            let (sin, cos) = sender.yaw.sin_cos();
            let from: [f64; 3] = std::array::from_fn(|i| camera.position[i] - own.position[i]);
            let seen = Seen {
                side: from[0] * cos - from[2] * sin,
                up: from[1],
                back: -(from[0] * sin + from[2] * cos),
                lens: camera.snapshot().values[5],
                posture: own.posture,
                zoom: own.zoom,
                aim: [sender.yaw, sender.pitch],
                eyes: cameras.eye_view,
            };
            if ready == Some(frame.saturating_sub(230)) {
                before = Some(seen);
            }
            if let Some(gone) = lost {
                if matches!(frame - gone, 0 | 1 | 2 | 4 | 8 | 16 | 32 | 64 | 120 | 240) {
                    after.push((frame - gone, seen));
                }
                if frame - gone == 240 {
                    flown.push(gone - piloting.unwrap());
                    if droids == 2 {
                        break;
                    }
                    // And once more with a second droid, if he has one.
                    again_by = frame + 400;
                    (piloting, lost) = (None, None);
                    // It may still be in hand; if not, he takes it out again.
                    press(&mut due, frame + 20, Mouse(MouseButton::Right), 6);
                    press(&mut due, frame + 160, Key(droid), 4);
                    press(&mut due, frame + 172, Mouse(MouseButton::Right), 6);
                }
            }
        }
    }
    rt.close();
    if flown.is_empty() {
        return Err(format!("no droid flew and ended: flew at {piloting:?}, ended at {lost:?}"));
    }
    Ok(Return { before: before.ok_or("no view before")?, after, flown, zoomed })
}

const Z: Press = Key(KeyCode::KeyZ);
const W: Press = Key(KeyCode::KeyW);
const DESTRUCT: Press = Mouse(MouseButton::Right);
const LEAVE: Press = Key(KeyCode::KeyE);
/// He flies clear of his own blast before he sets it off.
const AWAY: (usize, Press, usize) = (10, W, 500);
/// What he does before he sends the droid out, and while it flies.
const FLIGHTS: &[(&str, Flight, Flight)] = &[
    ("left", &[], &[(60, LEAVE, 6)]),
    ("zoomed and turned, left", &[], &[(20, Look(400., 150.), 1), (30, Z, 6), (120, LEAVE, 6)]),
    ("run down", &[], &[]),
    ("blown up", &[], &[AWAY, (520, DESTRUCT, 6)]),
    ("zoomed, blown up", &[], &[AWAY, (490, Z, 6), (520, DESTRUCT, 6)]),
    ("zoom pressed in the charge", &[], &[AWAY, (520, DESTRUCT, 6), (640, Z, 6)]),
    ("turned and looking down, blown up", &[], &[AWAY, (515, Look(300., 400.), 1), (520, DESTRUCT, 6)]),
    ("crouch pressed in flight, blown up", &[], &[AWAY, (515, Key(KeyCode::KeyC), 6), (530, DESTRUCT, 6)]),
    ("own eyes and back, blown up", &[], &[AWAY, (120, View, 6), (200, View, 6), (520, DESTRUCT, 6)]),
    ("crouched soldier, blown up", &[(60, Key(KeyCode::KeyC), 6)], &[AWAY, (520, DESTRUCT, 6)]),
    ("looking up, blown up", &[(60, Look(100., -200.), 1)], &[AWAY, (520, DESTRUCT, 6)]),
    ("own eyes, left", &[(60, View, 6)], &[(60, LEAVE, 6)]),
    ("own eyes, blown up", &[(60, View, 6)], &[AWAY, (520, DESTRUCT, 6)]),
];

fn check(family: GameFamily, root: &str, unit: &str) {
    // The 2004 droid calls down a strike that reaches its pilot in this street.
    let lives = |flight: Flight| family == GameFamily::Swbf2 || flight.iter().all(|&(_, press, _)| !matches!(press, Mouse(_)));
    let mut wrong = Vec::new();
    let all: Vec<_> = FLIGHTS.iter().filter(|run| lives(run.2)).flat_map(|&(label, before, flight)| [0., 100.].map(|rtt| (label, before, flight, rtt))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut runs: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..5)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(&(label, before, flight, rtt)) = all.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        done.push((label, rtt, fly(family, root, unit, rtt, before, flight)));
                    }
                    done
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
    });
    runs.sort_by_key(|&(label, rtt, _)| all.iter().position(|run| (run.0, run.3) == (label, rtt)));
    for (label, rtt, run) in runs {
        let run = match run {
            Ok(run) => run,
            Err(e) => {
                println!("{label}, rtt {rtt}: {e}");
                wrong.push(format!("{label}, rtt {rtt}: {e}"));
                continue;
            }
        };
        println!("{label}, rtt {rtt}: flown {:?} zoomed {} before {:.3?}", run.flown, run.zoomed, run.before);
        assert_eq!(run.before.eyes, label.starts_with("own eyes,"), "{label}: how he looked before");
        assert!(run.zoomed > 1. || !label.starts_with("zoomed"), "{label}: the droid never zoomed");
        for (at, seen) in &run.after {
            println!("    +{at}: {seen:.3?} apart {:.3}", seen.apart(&run.before));
        }
        // He is back at once. Two things take up to a tenth of a second: a wall
        // behind him is looked for a ray a frame, and a 2005 soldier's own eyes
        // start from the chase lens.
        if run.after.iter().any(|(at, seen)| seen.apart(&run.before) > if *at < 16 { 0.2 } else { 0.02 }) {
            wrong.push(format!("{label}, rtt {rtt}"));
        }
    }
    assert!(wrong.is_empty(), "the soldier's view did not come back: {wrong:#?}");
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_lost_droid_gives_the_soldiers_view_back_2005() {
    check(GameFamily::Swbf2, &std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"), "rep_inf_ep3_officer");
}

#[test]
#[ignore = "requires prepared Battlefront content in BFE_CONTENT_DIR"]
fn a_lost_droid_gives_the_soldiers_view_back_2004() {
    check(GameFamily::Swbf1, &std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"), "rep_inf_clone_sharpshooter");
}
