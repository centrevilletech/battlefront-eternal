//! Squad orders in prepared battles, from the player connection to the bot.
use super::*;
use crate::{
    abi::context::Context,
    gen::{AiVoiceNotice, WorldClockState, WorldTickInput, EVENT_AI_VOICE, EVENT_PLAYER_SQUAD},
    host::{journal::SQUAD_LABELS, Capture},
    players::owner::{Player, Players},
    world::admit::Options,
};
use bfe_family::GameFamily::Swbf1;

const KEYS: [&str; 4] = ["squadMoveOut", "squadHold", "squadFollow", "squadAtEase"];
const FOOT: [&str; 4] = ["moveout SCFieldMoveOutSound", "hold SCFieldHoldSound", "follow SCFieldFollowSound", "atease SCFieldMoveOutSound"];
const DRIVER: [&str; 4] = ["", "", "pilein SCDriverGetInSound", "everyoneout SCDriverGetOutSound"];
const GUN: [&str; 4] = ["allclear SCGunnerAllClearSound", "steady SCGunnerSteadySound", "hopin SCGunnerGetInSound", "bailout SCGunnerGetOutSound"];

struct Battle { context: Context, input: WorldTickInput, handles: crate::world::admit::Handles }

impl Battle {
    fn new(root: &std::path::Path, map: &str, side: &str) -> Self {
        let options = Options { family: Swbf1, map: map.into(), side: side.into(), seed: 1, ..Default::default() };
        let context = Context::new();
        let admitted = context.world_admit(&bfe_content::files::DirFiles::new(root, Swbf1), &options).unwrap();
        context.world_step_init(admitted.setup).unwrap();
        let h = admitted.handles;
        let (explosions, tables) = crate::host::content_tables(&context, root, &options, h.store_source).unwrap();
        let capture = Capture { combat: h.combat, presentation: h.presentation, store_source: h.store_source, explosions };
        context.world_host_start(Some(capture), tables).unwrap();
        context.world_host_client(h.player, h.edges).unwrap();
        let clock = WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() };
        Self { context, input: WorldTickInput { clock, dt: 1. / 60., ai: true, live: true, mouse_scale: 1., ..Default::default() }, handles: h }
    }

    fn tick(&mut self) {
        self.input.tick += 1.;
        self.input.at = 1000. + self.input.tick * 1000. / 60.;
        self.input.units = self.context.world_prepare_units().unwrap();
        let output = self.context.world_tick(self.input.clone()).unwrap();
        assert!(output.accepted);
        self.input.clock = output.clock;
    }

    /// Runs `check` with the player's body and a connection that holds the character.
    fn with<R>(&self, check: impl FnOnce(&mut World, &mut Players, usize, Ref<Unit>) -> R) -> R {
        self.context.owned(|w| {
            let character = w.input.players.pool.get(self.handles.player as usize).unwrap().character.clone().unwrap();
            let unit = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, &character).unwrap().unit.unwrap();
            let mut players = Players::new();
            players.activate(&mut w.sim.strings, 1);
            let key = players.admit(Player { character: Some(character), ..Player::new(0, 0., 4) }).unwrap();
            check(w, &mut players, key, unit)
        }).unwrap()
    }
}

/// Presses a squad key and runs the player's own command path.
fn press(w: &mut World, players: &mut Players, key: usize, unit: Ref<Unit>, name: &str, at: f64) {
    let code = w.sim.strings.intern_str(name);
    assert!(players.pool.get_mut(key).unwrap().controls.accept(at, at, at, &[], &[code]));
    apply(w, players, key, unit, &Command::default(), &[], at, 1., at / 60.);
    assert!(!players.pool.get_mut(key).unwrap().controls.take(code), "{name} waits for a later seat");
}

/// What each key shows and says.
fn says(w: &mut World, players: &mut Players, key: usize, unit: Ref<Unit>, at: &mut f64) -> [String; 4] {
    KEYS.map(|name| {
        *at += 1.;
        w.sim.events.clear();
        press(w, players, key, unit, name, *at);
        let (mut label, mut voice, mut pos) = (String::new(), String::new(), 1);
        let words = w.sim.events.words();
        while pos + 1 < words.len() {
            let (event, len) = (words[pos] as u32, words[pos + 1] as usize);
            let record = &words[pos + 2..pos + 2 + len];
            if event == EVENT_PLAYER_SQUAD {
                label = SQUAD_LABELS[PlayerSquad::take(record, &record[PlayerSquad::WORDS..]).label as usize].to_string();
            } else if event == EVENT_AI_VOICE {
                let notice = AiVoiceNotice::take(record, &record[AiVoiceNotice::WORDS..]);
                voice = String::from_utf16_lossy(w.sim.strings.units(notice.property));
            }
            pos += 2 + len;
        }
        format!("{label} {voice}").trim().to_string()
    })
}

/// Empties the hull and seats the player at `index`.
fn seat(w: &mut World, unit: Ref<Unit>, hull: Ref<Vehicle>, index: usize) -> bool {
    let store = &w.sim.store;
    let crew: Vec<_> = store.vehicle.get(hull).unwrap().seats.iter().filter_map(|s| store.seat_lease.get(s.lease?)?.unit).collect();
    for rider in crew.into_iter().chain([unit]) {
        if w.sim.store.unit.get(rider).unwrap().seat.is_some() { leave(w, rider); }
    }
    let life = hull_life(w, hull);
    seat_command(w, unit, F2SeatOp::Board, Some(hull), None, index as f64, life, 1.).accepted
        && seat_of(w, unit).is_some_and(|(.., held)| held == index)
}

/// Out now, even where a wall would refuse a person's exit.
fn leave(w: &mut World, unit: Ref<Unit>) {
    let (lease, hull, ..) = seat_of(w, unit).unwrap();
    let hull_life = hull.map_or(0., |hull| hull_life(w, hull));
    let unit_life = w.sim.store.unit.get(unit).unwrap().generation;
    assert!(seats::command_in(w, F2SeatCommand { op: if hull.is_some() { F2SeatOp::Unboard } else { F2SeatOp::TurretLeave }, unit: Some(unit), unit_life, hull, hull_life, lease: Some(lease), index: 0.,
        placement: true, reason: SeatReason::Exit, safe: false, force: true, promote: None, post: None, direction: 1. }).accepted);
}

fn big_stack(run: impl FnOnce(std::path::PathBuf) + Send + 'static) {
    let root = std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR").into();
    std::thread::Builder::new().stack_size(32 << 20).spawn(move || run(root)).unwrap().join().unwrap();
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn every_seat_speaks_its_own_orders() {
    big_stack(|root| {
        let (mut guns, mut passengers, mut turrets) = (0, 0, 0);
        for (map, side) in [("nab2", "rep"), ("geo1", "rep"), ("hot1", "all")] {
            let mut battle = Battle::new(&root, map, side);
            for _ in 0..5 { battle.tick(); }
            battle.with(|w, players, key, unit| {
                let mut at = 10.;
                assert_eq!(says(w, players, key, unit, &mut at), FOOT, "{map}");
                let hulls: Vec<_> = w.sim.store.vehicle.iter().filter(|(_, v)| v.alive).map(|(r, v)| (r, v.seats.len())).collect();
                for (hull, seats) in hulls {
                    for index in 0..seats {
                        let armed = {
                            let state = &w.ai.battle().unwrap().state;
                            state.mounts.seat(&w.sim.store, &state.entities, hull, index).unwrap().weapons > 0
                        };
                        if !seat(w, unit, hull, index) { continue; }
                        let mut lines = if index > 0 && armed { GUN } else { DRIVER };
                        if index > 0 { if armed { guns += 1 } else { passengers += 1 } }
                        // Nobody to call aboard a full craft.
                        if seats == 1 { lines[2] = ""; }
                        assert_eq!(says(w, players, key, unit, &mut at), lines, "{map} seat {index} of {seats}");
                    }
                    if seat_of(w, unit).is_some() { leave(w, unit); }
                }
                for index in 0..64 {
                    let life = seats::turret_generation_in(w, index);
                    if !seat_command(w, unit, F2SeatOp::Man, None, None, index as f64, life, 1.).accepted { continue; }
                    turrets += 1;
                    let [clear, steady, _, out] = GUN;
                    assert_eq!(says(w, players, key, unit, &mut at), [clear, steady, "", out], "{map} turret {index}");
                    leave(w, unit);
                    break;
                }
                assert_eq!(says(w, players, key, unit, &mut at), FOOT, "{map} on foot again");
            });
            battle.context.dispose().unwrap();
        }
        println!("{guns} gun seats, {passengers} passenger seats, {turrets} turrets");
        assert!(guns > 0 && passengers > 0 && turrets > 0);
    });
}

/// The player takes the wheel of an empty craft once a friendly bot is near it.
fn drive_near_a_bot(root: &std::path::Path, map: &str, side: &str) -> Option<(Battle, Ref<Vehicle>)> {
    let mut battle = Battle::new(root, map, side);
    // Bots that have just spawned take no orders yet.
    for _ in 0..60 * 10 { battle.tick(); }
    let hull = (0..60 * 40).find_map(|_| {
        battle.tick();
        battle.with(|w, _, _, unit| {
            let store = &w.sim.store;
            let me = store.unit.get(unit)?;
            let near = |hull: &Vehicle| store.unit.iter().any(|(r, u)| {
                let UnitBody::Soldier(body) = &u.soldier else { return false };
                let (x, z) = (body.position[0] - hull.position[0], body.position[2] - hull.position[2]);
                r != unit && u.team == me.team && !u.combat.dead && u.seat.is_none()
                    && x * x + z * z < 25. * 25.
            });
            let empty = |v: &Vehicle| v.seats.iter().all(|s| s.lease.is_none());
            let hull = store.vehicle.iter().find(|(_, v)| v.alive && !v.flying && v.seats.len() > 1 && empty(v) && near(v))?.0;
            (!me.combat.dead && seat(w, unit, hull, 0)).then_some(hull)
        })
    });
    if hull.is_none() { battle.context.dispose().unwrap(); }
    hull.map(|hull| (battle, hull))
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn bots_board_and_leave_the_players_vehicle_when_ordered() {
    big_stack(|root| {
        for (map, side) in [("nab2", "rep"), ("geo1", "rep")] {
            // The same battle without orders shows what the bots do on their own.
            let [ordered, alone] = [true, false].map(|orders| {
                let (mut battle, hull) = drive_near_a_bot(&root, map, side).expect("a bot near a craft");
                let bots = |battle: &Battle| battle.with(|w, _, _, _| {
                    let store = &w.sim.store;
                    let riders = store.vehicle.get(hull).unwrap().seats.iter().filter_map(|s| store.seat_lease.get(s.lease?));
                    riders.filter(|l| !crate::seats::lease::person_lease(l, &store.unit)).count()
                });
                // An alert outranks an order, so the key is pressed each second, as a player would.
                let mut wait = |key: usize, seconds: usize, done: fn(usize) -> bool| (0..60 * seconds).position(|at| {
                    if orders && at % 60 == 0 { battle.with(|w, players, player, unit| { press(w, players, player, unit, KEYS[key], 10.); }); }
                    battle.tick();
                    done(bots(&battle))
                });
                let boarded = wait(2, 15, |bots| bots > 0);
                let left = wait(3, 10, |bots| bots == 0);
                battle.context.dispose().unwrap();
                (boarded, left)
            });
            println!("{map}: aboard and out again after {ordered:?} ticks when ordered, {alone:?} alone");
            let sooner = |ordered: Option<usize>, alone: Option<usize>| ordered.is_some_and(|at| alone.is_none_or(|alone| at < alone));
            assert!(sooner(ordered.0, alone.0) && sooner(ordered.1, alone.1), "{map}");
        }
    });
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn swbf2_squad_command_through_the_host_in_a_stock_mission() {
    use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, session};
    use bfe_family::GameFamily::Swbf2;
    let files = bfe_content::files::DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), Swbf2);
    for joined in [false, true] {
        for enhanced in [false, true] {
            let c = Context::new();
            let options = Options { family: Swbf2, map: "geo1".into(), side: "rep".into(), mode: "con".into(),
                seed: 59, enhanced, ..Default::default() };
            let mission = MissionSelection { family: Swbf2, map: options.map.clone(), era: "cw".into(), mode: options.mode.clone(), seed: options.seed };
            let prefs = MissionPreferences { direct_spawn: true, bots_per_team: Some(8), ..Default::default() };
            let admission = if joined {
                c.world_network_admit_mission(&files, &options, &mission, prefs)
            } else {
                c.world_admit_mission(&files, &options, &mission, prefs)
            }.unwrap();
            c.world_step_init(admission.setup).unwrap();
            c.world_host_start(None, Default::default()).unwrap();
            let mut h = admission.handles;
            if joined {
                (h.mailbox, h.edges) = c.owned(|w| {
                    let codes = session::input_codes_for(Swbf2).iter().map(|k| w.sim.strings.intern_str(k)).collect();
                    let setup = InputMailboxSetup { epoch: 1., capacity: 256., codes };
                    w.sim.calls.result(InputMailboxSetup::WORDS, |r, heap| setup.put(r, heap));
                    (crate::input::module::input_mailbox_create_in(w), crate::wire::edges::wire_edges_create_in(w) as u32)
                }).unwrap();
                h.player = c.world_network_join(&files, 1, "1", "Player", false, true, false, h.mailbox, 0.).unwrap().player;
            }
            c.world_host_client(h.player, h.edges).unwrap();
            let clock = WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() };
            let mut battle = Battle { context: c, handles: h, input: WorldTickInput { clock, dt: 1. / 60., ai: true, live: true, mouse_scale: 1., ..Default::default() } };
            for _ in 0..120 { battle.tick(); }
            let (me, target, bot) = battle.context.owned(|w| {
                let p = w.input.players.pool.get(h.player as usize).unwrap();
                let store = &w.sim.store;
                let me = crate::battle::f4_connections::wire_view_in(&w.battle, store, p.character.as_ref().unwrap()).unwrap().unit.unwrap();
                let team = store.unit.get(me).unwrap().team;
                store.unit.iter().find_map(|(r, u)| {
                    if !u.alive || u.human || u.hero || u.team != team || u.seat.is_some() || !matches!(u.soldier, UnitBody::Soldier(_)) { return None; }
                    Some((me, r, store.character.get(u.character?)?.index as usize))
                }).expect("a friendly infantry bot")
            }).unwrap();
            for (id, label) in [(1., 2), (2., 0)] {
                let tick = battle.input.tick + 1.;
                let at = 1000. + tick * 1000. / 60.;
                let c = &battle.context;
                let (life, action) = c.owned(|w| {
                    let store = &mut w.sim.store;
                    let UnitBody::Soldier(other) = &store.unit.get(target).unwrap().soldier else { panic!() };
                    let mut point = other.position;
                    point[2] -= 2.;
                    let u = store.unit.get_mut(me).unwrap();
                    let UnitBody::Soldier(body) = &mut u.soldier else { panic!() };
                    (body.position, body.previous, body.settled) = (point, point, point);
                    // Drop the old aim pivot along with the old position. The
                    // order tests sight before this tick's pose is rebuilt.
                    u.combat.pivot = [0.; 3];
                    (body.aim_yaw, body.aim_pitch) = (0., 0.);
                    (u.generation, w.sim.strings.intern_str("squadFollow"))
                }).unwrap();
                c.players_input(h.player, at, 1., 1).unwrap();
                let entry = IaEntry { id, tick, generation: life, actions: vec![action], ..Default::default() };
                let result = c.players_actions(h.player, &PlayerActions { same_epoch: true, payload_valid: true, human_valid: true,
                    tick: tick - 1., at, entry, ..Default::default() }).unwrap().unwrap();
                assert!(result.accepted);
                battle.tick();
                battle.context.owned(|w| {
                    let player = w.input.players.pool.get(h.player as usize).unwrap();
                    assert_eq!(player.actions.ack, id);
                    let ai = w.ai.battle().unwrap();
                    println!("joined {joined}, enhanced {enhanced}, recipient {bot}, label {:?}, commands {}", ai.runtime.core.squad_label, ai.counters.commands);
                    assert_eq!(ai.runtime.core.squad_label, Some(label));
                }).unwrap();
                for _ in 1..30 { battle.tick(); }
                battle.context.owned(|w| {
                    let core = &w.ai.battle().unwrap().runtime.core;
                    let ci = core.controller_of_character(bot).unwrap();
                    let orders = &core.controllers[ci].commands;
                    assert_eq!(orders.under_order(), label == 2, "joined {joined}, enhanced {enhanced}, active {:?}, pending {:?}", orders.current, &orders.queue[..]);
                }).unwrap();
            }
            battle.context.dispose().unwrap();
        }
    }
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn swbf2_squad_button_fills_a_vehicle_before_it_empties_it() {
    use crate::world::admit::mission::{MissionPreferences, MissionSelection};
    use bfe_family::GameFamily::Swbf2;
    let files = bfe_content::files::DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), Swbf2);
    let context = Context::new();
    let options = Options { family: Swbf2, map: "geo1".into(), side: "rep".into(), mode: "con".into(), seed: 59, ..Default::default() };
    let mission = MissionSelection { family: Swbf2, map: "geo1".into(), era: "cw".into(), mode: "con".into(), seed: 59 };
    let prefs = MissionPreferences { direct_spawn: true, bots_per_team: Some(8), ..Default::default() };
    let admission = context.world_admit_mission(&files, &options, &mission, prefs).unwrap();
    context.world_step_init(admission.setup).unwrap();
    context.world_host_start(None, Default::default()).unwrap();
    let handles = admission.handles;
    context.world_host_client(handles.player, handles.edges).unwrap();
    let clock = WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() };
    let mut battle = Battle { context, handles, input: WorldTickInput { clock, dt: 1. / 60., ai: true, live: true, mouse_scale: 1., ..Default::default() } };
    for _ in 0..120 { battle.tick(); }
    battle.with(|w, players, key, me| {
        let team = w.sim.store.unit.get(me).unwrap().team;
        let hulls: Vec<_> = w.sim.store.vehicle.iter()
            .filter(|(_, v)| v.alive && !v.flying && v.seats.len() > 1 && v.seats.iter().all(|s| s.lease.is_none()))
            .map(|(r, v)| (r, v.seats.len(), v.position)).collect();
        let (hull, seats, at) = hulls.into_iter().find(|&(hull, ..)| seat(w, me, hull, 0)).expect("a ground vehicle with room");
        let bots: Vec<_> = w.sim.store.unit.iter().filter(|(_, u)| u.alive && !u.human && !u.hero && u.team == team && u.seat.is_none())
            .filter(|(_, u)| matches!(u.soldier, UnitBody::Soldier(_))).map(|(r, _)| r).collect();
        assert!(bots.len() >= seats);
        let put = |w: &mut World, bot: Ref<Unit>, x: f64| {
            let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(bot).unwrap().soldier else { panic!() };
            body.position = [at[0] + x, at[1], at[2]];
        };
        for &bot in &bots { put(w, bot, 500.); }
        let mut tick = 10.;
        let mut line = |w: &mut World, players: &mut Players| says(w, players, key, me, &mut tick)[2].clone();
        assert_eq!(line(w, players), "", "nobody near");
        for &bot in &bots { put(w, bot, 5.); }
        assert_eq!(line(w, players), "pilein SC_GetIn");
        for (index, &bot) in (1..seats).zip(&bots) {
            assert_eq!(line(w, players), "pilein SC_GetIn", "{index} of {seats} seats taken");
            let life = hull_life(w, hull);
            assert!(seat_command(w, bot, F2SeatOp::Board, Some(hull), None, index as f64, life, 1.).accepted);
        }
        assert_eq!(line(w, players), "everyoneout SC_GetOut");
    });
    battle.context.dispose().unwrap();
}
