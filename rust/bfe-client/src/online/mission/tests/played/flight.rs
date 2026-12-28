//! What a pilot sees, drawn frame by drawn frame: his hull, the chase camera and the hull as that
//! camera frames it, in a battle against this machine's own world (Instant Action) and against a server.
use super::*;
use crate::{
    generated_input::{ClientFlightAction as Press, ClientFlightHeld as Hold},
    host::STEP,
    local::{context::Native, launch, options::Options, publication::Publication, runtime::Runtime, thread::PublicationSlot},
    online::{hulls::rig_records, seat_view::View},
};
use bfe_presentation::{
    cameras::{math::V8, Cast, Content, Phase},
    layout::{camera_frame as f, camera_output as o, VERSION},
};
use three::{Quaternion, Vector3};

const TICK_MS: f64 = 1000. / 60.;
const ENTRY: &str = "swbf1/bes1:rep:conquest";

fn var(name: &str, or: &str) -> String { std::env::var(name).unwrap_or_else(|_| or.into()) }
fn root() -> std::path::PathBuf {
    std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR").into()
}
fn v(a: [f64; 3]) -> Vector3 { Vector3::new(a[0], a[1], a[2]) }
fn q(a: [f64; 4]) -> Quaternion { Quaternion::new(a[0], a[1], a[2], a[3]) }
fn turn(a: [f64; 4], b: [f64; 4]) -> f64 {
    let d: f64 = a.iter().zip(b).map(|(a, b)| a * b).sum();
    2. * d.abs().min(1.).acos()
}
fn gap(a: [f64; 3], b: [f64; 3]) -> f64 { v(a).distance_to(&v(b)) }

/// What the pilot's hands do.
#[derive(Clone, Copy, Default)]
struct Hands {
    /// Mouse counts a second.
    mouse: [f64; 2],
    held: u32,
    /// Pressed in the next command only.
    press: u32,
    board: bool,
}

#[derive(Clone, Copy, Debug)]
struct Frame {
    dt: f64,
    position: [f64; 3],
    frame: [f64; 4],
    camera: [f64; 3],
    view: [f64; 4],
    /// A walker driver's shown aim.
    aim: f64,
    /// The hull's middle in the camera's own axes: right, up, back.
    seen: [f64; 3],
    /// The newest predicted tick and how it was changed since the last frame drew it.
    tick: f64,
    corrected: [f64; 2],
    /// Predicted ticks the authority has not answered yet.
    pending: f64,
}

struct OpenAir;
impl Cast for OpenAir {
    fn cast(&mut self, _: Vector3, _: Vector3, _: f64, _: bool) -> Option<f64> { None }
}

/// The chase camera of the craft's pilot, fed as `Hulls::camera` and `Cameras::frame` feed it.
struct Chase {
    phase: Phase,
    views: Vec<(usize, View, [f64; 6])>,
}
impl Chase {
    fn new(content: &bfe_content_native::BattleContent) -> Self {
        let defs = content.defs().unwrap();
        let views = defs.vehicles.iter().filter_map(|class| {
            let t = &content.content.vehicle_templates[class.template?];
            let row = rig_records(t, class, bfe_content_native::loader::authored_json(&class.record)).unwrap();
            let (lo, hi) = bfe_sim::vehicles::build::local_bounds(&t.shape.positions, &t.shape.indices);
            Some((class.registry_id? as usize, View::new(&row["seats"][0]["view"]), [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]]))
        }).collect();
        let mut phase = Phase::new(Content::default());
        phase.set_authored_pilot_chase(true);
        Self { phase, views }
    }
    /// `aim` is a walker driver's shown aim; a craft has none.
    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, class: usize, id: f64, reset: bool, (position, frame): ([f64; 3], [f64; 4]), aim: Option<[f64; 2]>, dt: f64) -> ([f64; 3], [f64; 4]) {
        let (_, view, bounds) = self.views.iter().find(|(c, ..)| *c == class).expect("a seat view");
        let old: Vec<f64> = self.phase.output[o::POSITION..o::QUATERNION + 4].to_vec();
        let x = &mut self.phase.input;
        x.fill(0.);
        x[f::VERSION] = VERSION as f64;
        x[f::DT] = dt;
        x[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&old[..3]);
        x[f::CAMERA_QUATERNION..f::CAMERA_QUATERNION + 4].copy_from_slice(&old[3..]);
        if old[3..].iter().all(|n| *n == 0.) { x[f::CAMERA_QUATERNION + 3] = 1.; }
        x[f::CAMERA_UP + 1] = 1.;
        x[f::CAMERA_FOV] = 60.;
        x[f::CAMERA_ASPECT] = 16. / 9.;
        x[f::CAMERA_NEAR] = 0.3;
        x[f::CAMERA_FAR] = 20000.;
        x[f::VEHICLE_ACTIVE] = 1.;
        x[f::VEHICLE_RESET] = reset as u8 as f64;
        x[f::VEHICLE_ID] = id;
        x[f::VEHICLE_FLYING] = aim.is_none() as u8 as f64;
        x[f::VEHICLE_WALKING] = aim.is_some() as u8 as f64;
        if let Some([yaw, pitch]) = aim {
            let nose = v([0., 0., 1.]).apply_quaternion(&q(frame)).to_owned();
            (x[f::VEHICLE_YAW], x[f::SEAT_YAW], x[f::SEAT_PITCH]) = (nose.x.atan2(nose.z), yaw, pitch);
        }
        x[f::VEHICLE_HUMAN] = 1.;
        x[f::VEHICLE_HEALTH] = 100.;
        let mut matrix = three::Matrix4::default();
        matrix.compose(&v(position), &q(frame), &Vector3::new(1., 1., 1.));
        x[f::VEHICLE_HULL..f::VEHICLE_HULL + 16].copy_from_slice(&matrix.elements);
        for at in [f::VEHICLE_POSITION, f::SEAT_POSITION] { x[at..at + 3].copy_from_slice(&position); }
        for at in [f::VEHICLE_DRAWN, f::VEHICLE_FLIGHT_FRAME] { x[at..at + 4].copy_from_slice(&frame); }
        x[f::VEHICLE_BOUNDS..f::VEHICLE_BOUNDS + 6].copy_from_slice(bounds);
        view.seat(x);
        self.phase.frame::<V8, _>(&mut OpenAir);
        let out = &self.phase.output;
        assert_eq!(out[o::STATUS], 0.);
        (std::array::from_fn(|i| out[o::POSITION + i]), std::array::from_fn(|i| out[o::QUATERNION + i]))
    }
}

enum Host {
    Local {
        runtime: Box<Runtime<Native>>,
        context: bfe_sim::abi::context::Context,
        slot: Box<PublicationSlot>,
        receiver: Box<Receiver>,
        sender: Box<Sender>,
        replay: Box<Replay>,
        /// Commands the world thread takes before its next tick.
        inbox: Vec<(ClientCommand, ClientLook, ClientFlightCommand, f64)>,
        late: u32,
        now: f64,
    },
    Server(Box<SteppedBattle>),
}
struct Pilot {
    host: Host,
    chase: Chase,
    preview: bfe_presentation::network::preview::Phase,
    /// A walker and not a craft: drawn and followed as `Hulls` draws one.
    walks: bool,
    /// Display time, ahead of the authority's last tick by less than one.
    shown: f64,
    accumulator: f64,
    mouse: [f64; 2],
    press: u32,
    board: bool,
    life: Option<(f64, f64)>,
    last: Option<(f64, [f64; 3], [f64; 4])>,
}
impl Pilot {
    fn content(entry: &str) -> bfe_content_native::BattleContent {
        let query = bfe_server::config::query_for_rotation(entry, "off").unwrap();
        if let Some(place) = bfe_family::swbf2::Entry::parse_complete(entry).filter(|_| entry.starts_with("swbf2/")) {
            let query = bfe_family::swbf2::content_query(&query, &place.map).unwrap();
            let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
            return crate::scene::Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(&root()), &place.map, &query, textures, None).unwrap();
        }
        let query = bfe_content::mission::Query::parse(&query);
        let (mut loader, map) = bfe_content_native::loader::Loader::for_map(&root(), query.get("map"));
        (loader.compressed, loader.max_texture_size) = (false, 4096);
        loader.load_for_family(GameFamily::Swbf1, map, &bfe_server::config::query_for_rotation(entry, "off").unwrap()).unwrap()
    }
    fn with(host: Host, chase: Chase, shown: f64) -> Self {
        Self { host, chase, preview: Default::default(), walks: false, shown, accumulator: 0.004, mouse: [0.; 2], press: 0, board: false, life: None, last: None }
    }
    fn solo(entry: &str) -> Self {
        let parts: Vec<&str> = entry.trim_start_matches("swbf1/").split(':').collect();
        let root = root();
        let args: Vec<String> = ["--local", parts[0], root.to_str().unwrap(), "--side", parts[1], "--seed", "1"].map(String::from).to_vec();
        let options = Options::parse(&args, None).unwrap().unwrap();
        let prepared = launch::Prepared::new(&options).unwrap();
        let context = prepared.engine.world_context();
        let (query, registry, bounds, player) = (prepared.admission.query.clone(), prepared.admission.registry.clone(),
            prepared.admission.wire_bounds, prepared.admission.player_id);
        let mut slot = Box::new(PublicationSlot::new_preallocated());
        let runtime = Box::new(Runtime::new_into_slot(*prepared.engine, *prepared.admission, 1000., 1.7e12, &mut slot).unwrap());
        let mut receiver = Box::new(Receiver::with_bounds(registry, bounds));
        receiver.control_family = GameFamily::Swbf1;
        receiver.registry = true;
        receiver.welcomed = true;
        receiver.own.id = player;
        receiver.deployed_local = true;
        Publication::new(&slot.block, &slot.bytes).unwrap().deliver(slot.client, &mut receiver, 0.).unwrap();
        let (mut loader, map) = bfe_content_native::loader::Loader::for_map(&root, parts[0]);
        (loader.compressed, loader.max_texture_size) = (false, 4096);
        let content = loader.load_for_family(GameFamily::Swbf1, map, &query).unwrap();
        let mut sender = Box::new(Sender::new(&[]));
        sender.auto_spawn = false;
        let host = Host::Local { runtime, context, slot, receiver, sender, replay: Box::new(Replay::new(&content).unwrap()), inbox: vec![], late: 0, now: 0. };
        Self::with(host, Chase::new(&content), 7.)
    }
    fn online(entry: &str, delay_ms: f64, rough: bool) -> Self {
        let mut battle = SteppedBattle::start(&root(), entry, "off");
        let i = battle.join(&root(), entry, "off", "pilot", true, true, delay_ms / 2., rough);
        battle.clients[i].up_ms = delay_ms / 2.;
        let shown = battle.now + 7.;
        Self::with(Host::Server(Box::new(battle)), Chase::new(&Self::content(entry)), shown)
    }
    fn parts(&mut self) -> (&mut Receiver, &mut Sender, &mut Replay) {
        match &mut self.host {
            Host::Local { receiver, sender, replay, .. } => (receiver, sender, replay),
            Host::Server(b) => { let c = &mut b.clients[0]; (&mut c.receiver, &mut c.sender, &mut c.replay) }
        }
    }
    fn context(&self) -> &bfe_sim::abi::context::Context {
        match &self.host { Host::Local { context, .. } => context, Host::Server(b) => &b.host.context }
    }

    /// One drawn frame `dt` seconds after the last, in the order the client's loop works.
    fn frame(&mut self, dt: f64, hands: Hands) -> Option<Frame> {
        self.shown += dt * 1000.;
        for (moved, speed) in self.mouse.iter_mut().zip(hands.mouse) { *moved += speed * dt; }
        self.press |= hands.press;
        self.board |= hands.board;
        // The authority's ticks since the last frame, on their own thread or machine.
        match &mut self.host {
            Host::Local { runtime, inbox, slot, receiver, late, now, .. } => while *now + TICK_MS <= self.shown {
                *now += TICK_MS;
                for (command, look, flight, view) in inbox.drain(..) {
                    *late += u32::from(command.tick <= runtime.tick());
                    runtime.submit(&command, &look, &flight, view, None, receiver.uses_flight_controls()).unwrap();
                }
                runtime.step_into_slot(slot).unwrap();
                Publication::new(&slot.block, &slot.bytes).unwrap().deliver(slot.client, receiver, self.shown).unwrap();
            },
            Host::Server(b) => {
                while b.now + TICK_MS <= self.shown { b.step_host(None); }
                let client = &mut b.clients[0];
                client.to_client.make_contiguous().sort_by(|a, b| a.0.total_cmp(&b.0));
                while client.to_client.front().is_some_and(|(at, ..)| *at <= self.shown) {
                    let (_, text, bytes) = client.to_client.pop_front().unwrap();
                    client.receiver.message(text, &bytes, self.shown);
                }
                assert_eq!(client.receiver.error(), None);
            }
        }
        let shown = self.shown;
        let (mut accumulator, mut mouse) = (self.accumulator, self.mouse);
        let (mut press, mut board) = (self.press, self.board);
        let walks = self.walks;
        let world_tick = match &self.host { Host::Local { runtime, late, .. } => Some((runtime.tick(), *late)), _ => None };
        let rtt = match &self.host { Host::Server(b) => b.clients[0].delay_ms + b.clients[0].up_ms, _ => 0. };
        let (receiver, sender, replay) = self.parts();
        accumulator = (accumulator + dt * sender.pace()).min(0.25);
        let mut steps = 0;
        while accumulator >= STEP && steps < 8 { accumulator -= STEP; steps += 1; }
        let alpha = (accumulator / STEP).clamp(0., 1.);
        sender.feedback(receiver);
        if let Some((_, late)) = world_tick { sender.local_lateness(late.into()); }
        receiver.clock.advance(dt).unwrap();
        let mut sent = Vec::new();
        for _ in 0..steps {
            // A pilot's throttle and roll keys are also the ordinary movement keys on the wire, in the same order.
            let held = hands.held & 0xf;
            let mut command = ClientCommand { held, actions: u32::from(board) << ClientAction::Use as u8, mouse_scale: 1., has_mouse_scale: true,
                aspect: 16. / 9., has_aspect: true, ..Default::default() };
            let look = ClientLook { x: mouse[0], y: mouse[1] };
            let flight = ClientFlightCommand { held: hands.held, default_held: hands.held, actions: press, scale: 1., curve: 1.35, ..Default::default() };
            (mouse, press, board) = ([0.; 2], 0, false);
            if let Some((tick, _)) = world_tick { sender.local_next_tick(tick + 1.); }
            sender.tick(&command, &look, &flight, receiver, rtt, shown);
            command.sequence = sender.command_sequence();
            command.tick = sender.command_tick();
            sent.push((command, look, flight, crate::online::clock::rendered_tick(receiver.clock.shown, receiver.latest)));
        }
        sender.set_loose(&ClientLook { x: mouse[0], y: mouse[1] }, 1., false, alpha);
        sender.preview(receiver);
        replay.frame(receiver, sender);
        replay.present(alpha, dt, &sender.history.loose, &receiver.own);
        receiver.publications.clear();
        let mut drawn = None;
        if let (Some(position), Some(hull), Some(life)) = (replay.fleet.shown_position(), replay.fleet.state.as_ref(), replay.fleet.identity) {
            let mut frame = Quaternion::default();
            if walks {
                let from = |tick: Option<f64>, now: f64| { let from = tick.unwrap_or(now); from + wrapped(now - from) * alpha };
                let (yaw, tilt, roll) = (from(hull.tick_from_yaw, hull.yaw), from(hull.tick_from_tilt, hull.tilt), from(hull.tick_from_roll, hull.roll));
                frame.set_from_euler(&three::Euler::new(-tilt, yaw, roll, three::EulerOrder::YXZ));
            } else {
                frame.slerp_quaternions(&q(hull.flight_tick_q.unwrap_or(hull.quaternion)), &q(hull.quaternion), alpha);
            }
            let class = receiver.record(k::VEHICLE, life.0, life.1).map_or(0, |row| row[r::CLASS_ID] as usize);
            drawn = Some((life, class, position, [frame.x, frame.y, frame.z, frame.w],
                (replay.fleet.prediction_tick, hull.position, hull.quaternion), replay.fleet.prediction_tick - receiver.latest));
        }
        match &mut self.host {
            Host::Local { inbox, .. } => inbox.extend(sent),
            Host::Server(b) => {
                let c = &mut b.clients[0];
                c.sender.spawn(&c.receiver);
                let (to_server, at) = (&mut c.to_server, shown + c.up_ms);
                let send = |_, text, bytes: &[u8]| { to_server.push_back((at, text, bytes.to_vec())); Ok(true) };
                match c.receiver.control_family {
                    GameFamily::Swbf1 => c.sender.released_send_with(shown, &mut c.receiver, send),
                    GameFamily::Swbf2 => c.sender.swbf2_send_with(shown, &mut c.receiver, send),
                }.unwrap();
            }
        }
        (self.accumulator, self.mouse, self.press, self.board) = (accumulator, mouse, press, board);
        let Some((life, class, position, frame, newest, pending)) = drawn else { self.life = None; self.last = None; return None };
        let (sender, replay) = match &self.host { Host::Local { sender, replay, .. } => (&**sender, &**replay), Host::Server(b) => (&*b.clients[0].sender, &b.clients[0].replay) };
        let seat = &self.chase.views.iter().find(|(c, ..)| *c == class).expect("a seat view").1;
        let aim = self.walks.then(|| replay.fleet.shown_aim(seat, &sender.history, &mut self.preview));
        let (camera, view) = self.chase.draw(class, life.0, self.life != Some(life), (position, frame), aim, dt);
        self.life = Some(life);
        let mut seen = v(position);
        seen.sub(&v(camera)).apply_quaternion(&q([-view[0], -view[1], -view[2], view[3]]));
        let corrected = self.last.filter(|l| l.0 == newest.0).map_or([0.; 2], |l| [gap(l.1, newest.1), turn(l.2, newest.2)]);
        self.last = Some(newest);
        Some(Frame { dt, position, frame, camera, view, aim: aim.unwrap_or_default()[0], seen: [seen.x, seen.y, seen.z], tick: newest.0, corrected, pending })
    }

    /// Boards a live craft whose class name holds `name` and flies it off, up and level.
    fn take_off(&mut self, name: &str) {
        for _ in 0..1200 {
            self.frame(STEP, Hands::default());
            if self.parts().0.own.alive { break; }
        }
        for _ in 0..60 { self.frame(STEP, Hands::default()); }
        let mut seen = Vec::new();
        let mut crafts = Vec::new();
        self.context().owned(|w| w.vehicle_positions(|_, n, alive, at, _| {
            let n = String::from_utf16_lossy(n);
            if alive && n.contains(name) { crafts.push(at); }
            seen.push(n);
        })).unwrap();
        assert!(!crafts.is_empty(), "no {name} among {seen:?}");
        let slot = self.parts().0.own.id as u32;
        for at in crafts {
            for side in 0..8 {
                let yaw = f64::from(side) * std::f64::consts::FRAC_PI_4;
                let feet = [at[0] - 5. * yaw.sin(), at[1], at[2] - 5. * yaw.cos()];
                if !self.context().owned(|w| w.probe_stand(slot, feet, yaw, 0, None)).unwrap() { continue; }
                for _ in 0..30 { self.frame(STEP, Hands::default()); }
                self.frame(STEP, Hands { board: true, ..Default::default() });
                for _ in 0..40 { self.frame(STEP, Hands::default()); }
                let own = &self.parts().0.own;
                if !own.mount.is_some_and(|(.., seat)| own.mount_kind == k::VEHICLE && seat == 0) { continue; }
                let throttle = 1 << Hold::Throttle as u8;
                self.frame(STEP, Hands { press: 1 << Press::Takeoff as u8, ..Default::default() });
                for _ in 0..240 { self.frame(STEP, Hands::default()); }
                assert_eq!(self.parts().0.own.flight, Some(bfe_sim::gen::FlightState::Flying as u8), "in the air");
                // Up, clear of the buildings and the hills.
                for i in 0..240 {
                    self.frame(STEP, Hands { held: throttle, mouse: [0., if i < 60 { 250. } else if i > 180 { -125. } else { 0. }], ..Default::default() });
                }
                return;
            }
        }
        panic!("could not board {name}");
    }
}

/// Frame times of a display: steady at `hz`, or uneven round it as a busy machine's are.
fn times(hz: f64, uneven: bool, count: usize) -> Vec<f64> {
    let mut state = 12345u32;
    (0..count).map(|_| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let n = f64::from(state >> 16 & 0x7fff) / 32767.;
        if uneven { (0.6 + 0.8 * n) / hz } else { 1. / hz }
    }).collect()
}

/// How far each frame's value stands from the smooth curve through the two frames on either side: worst and mean.
fn uneven(values: &[(f64, f64)]) -> [f64; 2] {
    let (mut worst, mut sum) = (0f64, 0.);
    for w in values.windows(5) {
        let at = w[2].0;
        let near = [w[0], w[1], w[3], w[4]];
        let smooth: f64 = near.iter().map(|&(t, x)| near.iter().filter(|n| n.0 != t).fold(x, |x, n| x * (at - n.0) / (t - n.0))).sum();
        worst = worst.max((w[2].1 - smooth).abs());
        sum += (w[2].1 - smooth).abs();
    }
    [worst, sum / values.len().saturating_sub(4).max(1) as f64]
}

/// A craft flown straight, then turned, pitched and rolled hard, on every display.
fn measure(name: &str, start: &dyn Fn() -> Pilot, label: &str, shaking: &mut Vec<String>) {
    let mut pilot = start();
    pilot.take_off(name);
    let list = std::env::var_os("BFE_FLIGHT_FRAMES").is_some();
    let throttle = 1 << Hold::Throttle as u8;
    let moves = [
        ("straight", Hands { held: throttle, ..Default::default() }),
        ("yaw", Hands { held: throttle, mouse: [900., 0.], ..Default::default() }),
        ("pitch", Hands { held: throttle, mouse: [0., 900.], ..Default::default() }),
        ("roll", Hands { held: throttle | 1 << Hold::RollRight as u8, ..Default::default() }),
        ("reverse", Hands { held: throttle, mouse: [-900., 0.], ..Default::default() }),
    ];
    for (hz, rough) in [(60., false), (75., false), (120., false), (144., false), (165., false), (60., true), (144., true)] {
        for (what, hands) in moves {
            for dt in times(hz, rough, (hz * 0.8) as usize) { pilot.frame(dt, hands); }
            let frames: Vec<Frame> = times(hz, rough, (hz * 0.8) as usize).into_iter().filter_map(|dt| pilot.frame(dt, hands)).collect();
            if frames.len() != (hz * 0.8) as usize {
                eprintln!("{label} {hz} {what}: lost the craft");
                pilot = start();
                pilot.take_off(name);
                continue;
            }
            let mut at = 0.;
            let time: Vec<f64> = frames.iter().map(|f| { at += f.dt; at }).collect();
            let along = |value: &dyn Fn(&Frame) -> f64| uneven(&time.iter().copied().zip(frames.iter().map(value)).collect::<Vec<_>>());
            // Pixels of a 1080 line picture with a 48 degree tall view.
            let pixels = 540. / 24_f64.to_radians().tan();
            let (x, y) = (along(&|f| f.seen[0] / -f.seen[2] * pixels), along(&|f| f.seen[1] / -f.seen[2] * pixels));
            let back = along(&|f| -f.seen[2]);
            let steps: Vec<(f64, f64)> = frames.windows(2).map(|w| (gap(w[0].position, w[1].position) / w[1].dt, turn(w[0].frame, w[1].frame) / w[1].dt)).collect();
            // Frame by frame, to tell what the craft did where it jumps in the picture.
            for (i, w) in frames.windows(2).enumerate().filter(|_| list) {
                let (f, [x, y, z]) = (&w[1], w[1].position);
                eprintln!("{label} {hz}{} {what} {} x {:.2} y {:.2} px  at {x:.1} {y:.1} {z:.1}  speed {:.1} turn {:.2}  tick {} fixed {:.3} m", if rough { "~" } else { "" }, i + 1,
                    f.seen[0] / -f.seen[2] * pixels, f.seen[1] / -f.seen[2] * pixels, steps[i].0, steps[i].1, f.tick, f.corrected[0]);
            }
            let range = |v: &mut dyn Iterator<Item = f64>| v.fold((f64::INFINITY, 0f64), |(a, b), n| (a.min(n), b.max(n)));
            let speed = range(&mut steps.iter().map(|s| s.0));
            let rate = range(&mut steps.iter().map(|s| s.1));
            let mut corrected = [0f64; 2];
            let mut times = 0;
            for f in &frames { for (most, now) in corrected.iter_mut().zip(f.corrected) { *most = now.max(*most); } times += usize::from(f.corrected[0] > 1e-3 || f.corrected[1] > 1e-4); }
            let pending = frames.iter().map(|f| f.pending).fold(f64::INFINITY, f64::min);
            let still = frames.windows(2).filter(|w| gap(w[0].position, w[1].position) < 1e-9).count();
            let ticks = frames.windows(2).map(|w| w[1].tick - w[0].tick).fold(0f64, f64::max);
            eprintln!("{label} {hz:>3}{} {what:<8} x {:.2}/{:.2} px  y {:.2}/{:.2} px  back {:.3}/{:.3} m of {:.1}  speed {:.1}..{:.1}  turn {:.3}..{:.3}  fixes {times} worst {:.3} m {:.4} rad  still {still}  jump {ticks}  pending {pending}+",
                if rough { "~" } else { " " }, x[0], x[1], y[0], y[1], back[0], back[1], -frames[frames.len() / 2].seen[2], speed.0, speed.1, rate.0, rate.1, corrected[0], corrected[1]);
            // Worst frames include the turn back from the map's edge; what a pilot sees as shaking is every frame's.
            if x[1].max(y[1]) > 0.3 { shaking.push(format!("{label} {hz} Hz{} {what}: {:.2} px a frame", if rough { ", uneven" } else { "" }, x[1].max(y[1]))); }
            if times > frames.len() / 20 { shaking.push(format!("{label} {hz} Hz {what}: corrected on {times} of {} frames", frames.len())); }
        }
    }
}

#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn a_flown_craft_holds_still_in_the_picture() {
    let (entry, craft) = (var("BFE_FLIGHT_ENTRY", ENTRY), var("BFE_FLIGHT_CRAFT", "_fly_"));
    let mut shaking = Vec::new();
    for case in var("BFE_FLIGHT_LINKS", "solo,0,60,120,120r").split(',') {
        let start = || if case == "solo" { Pilot::solo(&entry) } else {
            Pilot::online(&entry, case.trim_end_matches('r').parse().unwrap(), case.ends_with('r'))
        };
        measure(&craft, &start, case, &mut shaking);
    }
    assert!(shaking.is_empty(), "{shaking:#?}");
}

fn heading(frame: &Frame) -> f64 {
    let mut nose = Vector3::new(0., 0., 1.);
    nose.apply_quaternion(&q(frame.frame));
    nose.x.atan2(nose.z)
}
fn wrapped(angle: f64) -> f64 { angle.sin().atan2(angle.cos()) }

impl Pilot {
    /// Starts measuring how far the authority's answers move the craft that was already drawn.
    fn watch_corrections(&mut self) {
        let fleet = &mut self.parts().2.fleet;
        (fleet.smoother.worst, fleet.snaps) = (0., 0);
    }
    /// The worst such move since, in metres, and whether any was a snap.
    fn corrections(&mut self) -> (f64, bool) {
        let fleet = &self.parts().2.fleet;
        (fleet.smoother.worst, fleet.snaps != 0)
    }
}

/// A pilot who holds his course flies out of Bespin: Platforms where the map's boundary says, is
/// not turned back, and loses the craft when the ten seconds outside are over.
#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn a_pilot_who_holds_his_course_leaves_the_battlefield_at_its_boundary() {
    let (entry, craft) = (var("BFE_FLIGHT_ENTRY", ENTRY), var("BFE_FLIGHT_CRAFT", "_fly_"));
    let map = entry.trim_start_matches("swbf1/").split(':').next().unwrap();
    let nav: serde_json::Value = serde_json::from_slice(&std::fs::read(root().join("maps").join(map).join("ai-nav.json")).unwrap()).unwrap();
    let polygons: Vec<Vec<_>> = nav["boundary"]["references"].as_array().unwrap().iter().map(|reference| {
        let points = nav["paths"][reference["path"].as_f64().unwrap() as usize]["points"].as_array().unwrap();
        points.iter().map(|p| bfe_sim::ai::nav::math::Vec3 { x: p[0].as_f64().unwrap(), y: 0., z: p[2].as_f64().unwrap() }).collect()
    }).collect();
    let boundary = bfe_sim::ai::nav::boundary::Boundary::new(&polygons);
    let outside = |p: [f64; 3]| boundary.outside(bfe_sim::ai::nav::math::Vec3 { x: p[0], y: p[1], z: p[2] });
    for case in var("BFE_FLIGHT_LINKS", "solo,120").split(',') {
        let mut pilot = if case == "solo" { Pilot::solo(&entry) } else { Pilot::online(&entry, case.parse().unwrap(), false) };
        pilot.take_off(&craft);
        let hands = Hands { held: 1 << Hold::Throttle as u8, ..Default::default() };
        let first = pilot.frame(STEP, hands).expect("a predicted craft");
        pilot.watch_corrections();
        let (mut off, mut out, mut last) = (0f64, None, first);
        let mut lost = None;
        for tick in 0..60 * 90 {
            let frame = pilot.frame(STEP, hands);
            if !pilot.parts().0.own.alive { lost = Some(tick); break; }
            if let Some(frame) = frame {
                off = off.max(wrapped(heading(&frame) - heading(&first)).abs());
                if out.is_none() && outside(frame.position) { out = Some((tick, frame.position)); }
                last = frame;
            }
            if out.is_some_and(|(at, _)| tick > at + 60 * 15) { break; }
        }
        let (worst, snapped) = pilot.corrections();
        let (left, at) = out.unwrap_or_else(|| panic!("{case}: never left; at {:?}, turned {off:.2} rad", last.position));
        let count = lost.map(|tick| f64::from(tick - left) / 60.);
        eprintln!("{case}: from {:.0?} out at {at:.0?}, lost {count:.2?} s later, turned at most {off:.3} rad, last flown at {:.0?}, worst correction {worst:.4} m, snapped {snapped}",
            first.position, last.position);
        assert!(off < 0.05, "{case}: turned {off} rad with no stick");
        assert!(count.is_some_and(|s| (9.5..11.).contains(&s)), "{case}: the count is ten seconds, not {count:?}");
        assert!(worst < 0.5 && !snapped, "{case}: corrected by {worst} m, snapped {snapped}");
        assert!(gap(at, last.position) > 100., "{case}: the count must leave time to turn round");
    }
}

/// The record every client gets of a 2004 craft stops at 1024 m from the middle. The pilot's own
/// craft comes to him exactly, so he flies on past that and back without being pulled to it.
#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn a_pilot_flies_past_the_edge_of_the_shared_record_and_back() {
    const EDGE: f64 = -1024.;
    for case in var("BFE_FLIGHT_LINKS", "solo,120").split(',') {
        let mut pilot = if case == "solo" { Pilot::solo(ENTRY) } else { Pilot::online(ENTRY, case.parse().unwrap(), false) };
        pilot.take_off("_fly_");
        let mut frame = pilot.frame(STEP, Hands { held: 1 << Hold::Throttle as u8, ..Default::default() }).expect("a predicted craft");
        pilot.watch_corrections();
        // By the western corner of the boundary, out over it, and back.
        let (mut leg, mut farthest, mut told, mut record) = (0, 0f64, 0f64, 0f64);
        let mut back = false;
        for _ in 0..60 * 60 {
            let p = frame.position;
            if leg == 0 && gap([p[0], 0., p[2]], [-790., 0., -410.]) < 60. { leg = 1; }
            if leg == 1 && p[0] < EDGE - 40. { leg = 2; }
            if leg == 2 && p[0] > EDGE + 30. { back = true; break; }
            let to = [[-790., -410.], [-3000., -410.], [0., -300.]][leg];
            let error = wrapped((to[0] - p[0]).atan2(to[1] - p[2]) - heading(&frame));
            let hands = Hands { mouse: [-900. * (error * 2.).clamp(-1., 1.), 0.], held: 1 << Hold::Throttle as u8, ..Default::default() };
            let Some(next) = pilot.frame(STEP, hands) else { break };
            frame = next;
            farthest = farthest.min(frame.position[0]);
            let own = &pilot.parts().0;
            told = told.min(own.own.position[0]);
            record = record.min(own.record(k::VEHICLE, own.own.vehicle, own.own.vehicle_generation).map_or(0., |row| row[r::POSITION]));
        }
        let (worst, snapped) = pilot.corrections();
        eprintln!("{case}: flew to x {farthest:.0} (the server's own word {told:.0}, the shared record {record:.0}), now {:.0?} on leg {leg}, worst correction {worst:.4} m, snapped {snapped}", frame.position);
        assert!(back, "{case}: did not come back");
        assert!(farthest < EDGE - 40. && told < EDGE - 40., "{case}: never flew past the edge");
        assert!(record > EDGE - 1., "{case}: the shared record ends at the edge");
        assert!(worst < 0.5 && !snapped, "{case}: corrected by {worst} m, snapped {snapped}");
    }
}

impl Pilot {
    /// Boards the driver's seat of a live hull whose class name holds `name`.
    fn board(&mut self, name: &str) {
        for _ in 0..1200 {
            self.frame(STEP, Hands::default());
            if self.parts().0.own.alive { break; }
        }
        for _ in 0..60 { self.frame(STEP, Hands::default()); }
        let (mut hulls, mut seen) = (Vec::new(), Vec::new());
        self.context().owned(|w| w.vehicle_positions(|_, n, alive, at, _| {
            let n = String::from_utf16_lossy(n);
            if alive && n.contains(name) { hulls.push(at); }
            seen.push(n);
        })).unwrap();
        let slot = self.parts().0.own.id as u32;
        for &at in &hulls {
            for far in [3., 5., 7., 9.] {
                for side in 0..8 {
                    let yaw = f64::from(side) * std::f64::consts::FRAC_PI_4;
                    let feet = [at[0] - far * yaw.sin(), at[1], at[2] - far * yaw.cos()];
                    if !self.context().owned(|w| w.probe_stand(slot, feet, yaw, 0, None)).unwrap() { continue; }
                    for _ in 0..30 { self.frame(STEP, Hands::default()); }
                    self.frame(STEP, Hands { board: true, ..Default::default() });
                    for _ in 0..40 { self.frame(STEP, Hands::default()); }
                    let own = &self.parts().0.own;
                    if own.mount.is_some_and(|(.., seat)| own.mount_kind == k::VEHICLE && seat == 0) { self.walks = true; return; }
                }
            }
        }
        panic!("could not board {name}: {hulls:?} among {seen:?}");
    }
}

/// A walker driven by keys and mouse, drawn frame by frame at 60 and 144 frames a second: it goes only where it
/// faces, a look inside the driver's arc does not turn it in 2004 (a 2005 walker walks where he looks), and his view
/// turns and moves evenly between the ticks.
#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn a_driven_walker_goes_where_it_faces_and_its_view_is_steady() {
    let (entry, name) = (var("BFE_WALK_ENTRY", "swbf1/tat1:imp:conquest"), var("BFE_WALK_CLASS", "_walk_atst"));
    let arc = var("BFE_WALK_ARC", "35").parse::<f64>().unwrap().to_radians();
    // The four movement keys, in the order of the wire: ahead, back, left, right.
    let (w, a, d) = (1, 4, 8);
    let moves = [("ahead", w, 0f64), ("look about", w, 300.), ("look back", w, -300.), ("turn by mouse", w, 3000.), ("turn back", w, -3000.),
        ("ahead left", w | a, 0.), ("ahead right", w | d, 0.), ("on the spot", a, 0.), ("stands", 0, 0.)];
    let mut wrong = Vec::new();
    for case in var("BFE_WALK_LINKS", "solo,120").split(',') {
        for hz in var("BFE_WALK_HZ", "60,144").split(',').map(|hz| hz.parse::<f64>().unwrap()) {
            let mut pilot = if case == "solo" { Pilot::solo(&entry) } else { Pilot::online(&entry, case.parse().unwrap(), false) };
            pilot.board(&name);
            pilot.watch_corrections();
            for (what, held, mouse) in moves {
                // The mouse first turns the view back to the middle, so that a look about starts inside the arc.
                let mut centre = pilot.frame(1. / hz, Hands::default());
                for _ in 0..(hz * 0.7) as usize {
                    let off = centre.map_or(0., |f| wrapped(f.aim - heading(&f)));
                    centre = pilot.frame(1. / hz, Hands { held, mouse: [off * 2048. * 5., 0.], ..Default::default() });
                }
                for _ in 0..if mouse.abs() > 1000. { (hz * 0.8) as usize } else { 0 } { pilot.frame(1. / hz, Hands { held, mouse: [mouse, 0.], ..Default::default() }); }
                let count = (hz * 1.5) as usize;
                let frames: Vec<Frame> = (0..count).filter_map(|_| pilot.frame(1. / hz, Hands { held, mouse: [mouse, 0.], ..Default::default() })).collect();
                if frames.len() < count { wrong.push(format!("{case} {hz} {what}: lost the walker")); pilot.board(&name); continue; }
                let of = |value: &dyn Fn(&Frame) -> f64| {
                    let first = value(&frames[0]);
                    uneven(&frames.iter().enumerate().map(|(i, f)| (i as f64 / hz, value(f) - first)).collect::<Vec<_>>())
                };
                let angles = |value: &dyn Fn(&Frame) -> f64| of(&|f| wrapped(value(f) - value(&frames[0])).to_degrees());
                let looks = |f: &Frame| { let mut to = Vector3::new(0., 0., -1.); to.apply_quaternion(&q(f.view)); to.x.atan2(to.z) };
                let (view, hull) = (angles(&looks), angles(&|f| heading(f)));
                let (x, z) = (of(&|f| f.camera[0] * 100.), of(&|f| f.camera[2] * 100.));
                let (camera, body) = ([x[0].max(z[0]), x[1].max(z[1])], { let (x, z) = (of(&|f| f.position[0] * 100.), of(&|f| f.position[2] * 100.)); x[1].max(z[1]) });
                let (mut aside, mut along, mut off, mut turned, mut led) = (0f64, 0f64, [f64::MAX, f64::MIN], 0., 0f64);
                for pair in frames.windows(2) {
                    let [from, to] = [&pair[0], &pair[1]];
                    let step = wrapped(heading(to) - heading(from));
                    let (sin, cos) = (heading(from) + step / 2.).sin_cos();
                    let (x, z) = ((to.position[0] - from.position[0]) * hz, (to.position[2] - from.position[2]) * hz);
                    aside = aside.max((x * cos - z * sin).abs());
                    along = along.max((x * sin + z * cos).abs());
                    let head = wrapped(to.aim - heading(to));
                    off = [off[0].min(head), off[1].max(head)];
                    turned += step;
                    if held & (a | d) == 0 && head.abs() < arc - 0.05 { led = led.max(step.abs() * hz); }
                }
                let waiting = frames.iter().map(|f| f.pending).fold(f64::INFINITY, f64::min);
                eprintln!("{case:>4} {hz:>3} {what:<13} {waiting}+ ticks unanswered, along {along:.2} aside {aside:.2} m/s | hull turned {:>6.1} deg, head {:>5.1}..{:>5.1} off it, hull {:.2} deg/s inside the arc | camera {:.2}/{:.3} cm (hull {body:.3}), view {:.3}/{:.4} deg (hull {:.4})",
                    turned.to_degrees(), off[0].to_degrees(), off[1].to_degrees(), led.to_degrees(), camera[0], camera[1], view[0], view[1], hull[1]);
                if std::env::var_os("BFE_WALK_FRAMES").is_some() {
                    for (i, f) in frames.iter().enumerate() {
                        eprintln!("frame {case} {hz} {what} {i} hull {:.3} head {:.3} camera {:.4} {:.4} {:.4} view {:.3} tick {}",
                            heading(f).to_degrees(), f.aim.to_degrees(), f.camera[0], f.camera[1], f.camera[2], looks(f).to_degrees(), f.tick);
                    }
                }
                if held & w != 0 && along < 1. { wrong.push(format!("{case} {hz} {what}: only {along:.2} m/s along")); }
                // Without a turn, only something it walked into pushes it aside.
                if turned.abs() > 0.5 && aside > 0.15 { wrong.push(format!("{case} {hz} {what}: slides {aside:.2} m/s")); }
                if led > 0.02 && entry.starts_with("swbf1") { wrong.push(format!("{case} {hz} {what}: turns with the head by {led:.2} rad/s")); }
                if view[1] > 0.02 { wrong.push(format!("{case} {hz} {what}: view shakes {:.3} degrees a frame", view[1])); }
            }
            let (worst, snapped) = pilot.corrections();
            eprintln!("{case} {hz}: worst correction {worst:.4} m, snapped {snapped}");
            if worst > 0.5 || snapped { wrong.push(format!("{case} {hz}: corrected by {worst} m, snapped {snapped}")); }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
