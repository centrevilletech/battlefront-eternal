//! What each seat's squad keys say in a prepared 2004 battle, and whether the bots obey.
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
