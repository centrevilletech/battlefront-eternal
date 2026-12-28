//! The rocket seat of the Battlefront II AT-ST on Hoth, for a person and for a bot.
use crate::abi::context::Context;
use crate::combat::impacts::HitPacket;
use crate::gen::*;
use crate::host::journal::Event;
use crate::store::{Nullable, Ref};
use crate::vehicles::module::f2::live_seats::command_in;
use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Handles, Options};
use bfe_content::{files::DirFiles, Value};
use bfe_family::GameFamily;

const PACKET: HitPacket = HitPacket { damage: 1e6, scales: [1.0; 5], shield: 1.0 };

struct Rig {
    c: Context,
    h: Handles,
    clock: WorldClockState,
    n: i32,
    cursor: usize,
    gunner: Ref<Unit>,
    life: f64,
    hull: Ref<Vehicle>,
    held: [bool; 2],
    edge: f64,
    shots: usize,
    ai: bool,
    hit: Option<u32>,
    /// Each blast's radius.
    blasts: Vec<f64>,
}

/// One rocket at a tick: its place, speed and whether its gunner has the controls.
#[derive(Clone, Copy)]
struct Rocket { at: [f64; 3], speed: f64, steered: bool }

impl Rig {
    /// The battle runs until everyone has spawned; then the gunner takes seat 1 of an empty AT-ST.
    fn new(bot: bool) -> Self {
        Self::with_options(bot, false)
    }

    fn with_options(bot: bool, enhanced: bool) -> Self {
        let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED");
        let c = Context::new();
        let options = Options {
            family: GameFamily::Swbf2, map: "hot1".into(), side: "imp".into(), mode: "con".into(), seed: 59, enhanced,
            bots: Bots { fielded: true, ..Default::default() }, ..Default::default()
        };
        let mission = MissionSelection { family: GameFamily::Swbf2, map: "hot1".into(), era: "gcw".into(), mode: "con".into(), seed: 59 };
        let preferences = MissionPreferences { direct_spawn: true, bots_per_team: Some(3), ..Default::default() };
        let admission = c.world_admit_mission(&DirFiles::from_resolved_root(root, GameFamily::Swbf2), &options, &mission, preferences).unwrap();
        let h = admission.handles;
        c.world_step_init(admission.setup).unwrap();
        c.world_host_start(None, Default::default()).unwrap();
        c.world_host_client(h.player, h.edges).unwrap();
        let clock = WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() };
        let mut rig = Self { c, h, clock, n: 0, cursor: 0, gunner: Ref::new(0, 0), life: 0., hull: Ref::new(0, 0), held: [false; 2], edge: 0.,
            shots: 0, ai: false, hit: None, blasts: Vec::new() };
        for _ in 0..30 { rig.tick([false; 2], None); }
        let h = rig.h.player;
        (rig.gunner, rig.life, rig.hull) = rig.c.owned(|w| {
            let name = w.sim.strings.intern_str("imp_walk_atst_snow");
            let st = &w.sim.store;
            let hull = st.vehicles.vehicles.iter().copied().find(|&r| {
                let v = st.vehicle.get(r).unwrap();
                v.alive && v.name == name && v.seats.iter().all(|s| s.lease.is_none())
            }).expect("an empty AT-ST");
            let gunner = if bot {
                st.units.list.iter().filter_map(|m| match m { Member::Unit(r) => Some(*r), _ => None })
                    .find(|&r| st.unit.get(r).is_some_and(|u| u.alive && !u.human && u.team == 1. && u.seat.is_none())).expect("an Imperial bot")
            } else {
                let player = w.input.players.pool.get(h as usize).unwrap();
                crate::battle::f4_connections::wire_view_in(&w.battle, st, player.character.as_ref().unwrap()).unwrap().unit.unwrap()
            };
            let life = st.unit.get(gunner).unwrap().generation;
            let hull_life = st.vehicle.get(hull).unwrap().target_generation;
            command_in(w, F2SeatCommand { op: F2SeatOp::Board, unit: Some(gunner), unit_life: life, hull: Some(hull),
                hull_life, index: 1., ..Default::default() });
            (gunner, life, hull)
        }).unwrap();
        assert!(rig.seated(), "the gunner took the rocket seat");
        rig
    }

    fn seated(&self) -> bool {
        let (gunner, hull) = (self.gunner, self.hull);
        self.c.owned(|w| {
            let seat = w.sim.store.unit.get(gunner).and_then(|u| u.seat);
            seat.is_some() && seat == w.sim.store.vehicle.get(hull).unwrap().seats[1].lease
        }).unwrap()
    }

    /// The gunner's buttons, and one action, for a tick.
    fn tick(&mut self, held: [bool; 2], action: Option<&str>) -> Option<Rocket> {
        self.n += 1;
        let (tick, at) = (f64::from(self.n), f64::from(self.n) * 1000. / 60.);
        let (h, life, gunner) = (self.h, self.life, self.gunner);
        let human = self.c.owned(|w| w.sim.store.unit.get(gunner).is_some_and(|u| u.human)).unwrap();
        if human {
            self.c.owned(|w| {
                let codes = ["Mouse0", "Mouse2"].iter().zip(held).filter(|(_, on)| *on).map(|(k, _)| w.sim.strings.intern_str(k)).collect();
                let entry = ImEntry { identity: tick, sequence: tick, tick, generation: life, look_total: Some([0.; 2]), codes, ..Default::default() };
                let input = ImInput { op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default() };
                assert!(w.input.mailboxes.get_mut(h.mailbox as usize).unwrap().run(input, &mut w.sim.strings).accepted);
            }).unwrap();
            self.c.players_input(h.player, at, 1., 1).unwrap();
            for (button, (before, pressed)) in self.held.into_iter().zip(held).enumerate() {
                if before == pressed { continue; }
                self.edge += 1.;
                let edge = IfEdge { id: self.edge, tick, generation: life, button: button as f64, pressed, ..Default::default() };
                self.c.players_fire(h.player, &PlayerFire { epoch_one: true, pressed_valid: true, tick: tick - 1., at, edge }).unwrap();
            }
            self.held = held;
            if let Some(action) = action {
                let id = self.c.owned(|w| w.sim.strings.intern_str(action)).unwrap();
                let entry = IaEntry { id: tick, tick, generation: life, actions: vec![id], ..Default::default() };
                self.c.players_actions(h.player, &PlayerActions { same_epoch: true, payload_valid: true, human_valid: true, tick: tick - 1., at, entry,
                    ..Default::default() }).unwrap();
            }
        } else if life > 0. && !self.ai {
            self.c.owned(|w| if let Some(u) = w.sim.store.unit.get_mut(gunner) { u.intent.buttons = held.map(|on| f64::from(u8::from(on))); }).unwrap();
        }
        let units = self.c.world_prepare_units().unwrap();
        let result = self.c.world_tick(WorldTickInput { dt: 1. / 60., tick, clock: std::mem::take(&mut self.clock), at, units, live: true, ai: self.ai, mouse_scale: 1.,
            ..Default::default() }).unwrap();
        assert!(result.accepted, "tick {tick}");
        self.clock = result.clock;
        let (shots, blasts, cursor) = (&mut self.shots, &mut self.blasts, &mut self.cursor);
        self.c.world_host_journal(|journal| {
            for record in journal.since(*cursor) {
                match &record.event {
                    Event::MountedShot { source: Some(source), seat, .. } if source.id == gunner.slot && *seat as usize == 1 => *shots += 1,
                    Event::HullDamage { target, attacker: Some(a), .. } if a.id == gunner.slot => self.hit = Some(target.id),
                    Event::Explosion { radius, .. } => blasts.push(*radius),
                    _ => {}
                }
            }
            *cursor = journal.seq;
        }).unwrap();
        self.c.owned(|w| {
            let steered = w.sim.store.unit.get(gunner).is_some_and(|u| u.remotes_active == Some(true));
            let mut rockets = w.sim.store.recon_droid.iter().filter(|(_, d)| !d.dead && d.owner.slot == gunner.slot)
                .map(|(_, d)| Rocket { at: d.position, speed: v8math::hypot3(d.velocity[0], d.velocity[1], d.velocity[2]), steered });
            let rocket = rockets.next();
            assert!(rockets.next().is_none(), "one rocket at a time");
            rocket
        }).unwrap()
    }

    /// Hold fire until the rocket is out, then for `ticks` more: where it was at first and at last.
    fn launch(&mut self, ticks: usize) -> (Rocket, Rocket) {
        let first = (0..60).find_map(|_| self.tick([true, false], None)).expect("a rocket left the walker");
        self.blasts.clear();
        let mut last = first;
        for i in 0..ticks { last = self.tick([true, false], None).unwrap_or_else(|| panic!("the rocket ended after {i} ticks")); }
        (first, last)
    }

    fn health(&self, unit: Ref<Unit>) -> f64 {
        self.c.owned(|w| w.sim.store.unit.get(unit).map_or(0., |u| if u.alive { u.combat.health } else { 0. })).unwrap()
    }
}

fn apart(a: [f64; 3], b: [f64; 3]) -> f64 { v8math::hypot3(b[0] - a[0], b[1] - a[1], b[2] - a[2]) }

/// A person steers the rocket he fires from the walker's second seat: held fire boosts it and fires no
/// second one. It hurts what it meets, and he is back in his seat when it ends. If he lets go of it, dies
/// or loses the walker, it blows up at once, without the critical blast.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_person_steers_the_atst_rocket_2005() {
    let mut critical = 0.;
    for ending in ["detonate", "use", "killed", "walker"] {
        let mut rig = Rig::new(false);
        let (gunner, hull) = (rig.gunner, rig.hull);
        let pivot = rig.c.owned(|w| w.fleet.poses[hull.slot as usize].as_ref().unwrap().pose.seats[1].pivot.y).unwrap();
        assert_eq!(pivot, 8., "the gunner sits at the walker's head");
        let (first, last) = rig.launch(40);
        println!("[{ending}] rocket {:?} to {:?}, {:.1} m/s", first.at, last.at, last.speed);
        assert!(first.steered && last.steered && last.speed > 64. && apart(first.at, last.at) > 25., "he boosts it");
        assert_eq!(rig.shots, 1, "held fire is the rocket's boost");
        let enemy = rig.c.owned(|w| {
            let st = &mut w.sim.store;
            let r = st.units.list.iter().filter_map(|m| match m { Member::Unit(r) => Some(*r), _ => None })
                .find(|&r| st.unit.get(r).is_some_and(|u| u.alive && u.team == 2. && u.seat.is_none())).expect("a Rebel bot");
            if let UnitBody::Soldier(s) = &mut st.unit.get_mut(r).unwrap().soldier {
                s.position = [last.at[0], last.at[1] - 1., last.at[2]];
                (s.previous, s.settled) = (s.position, s.position);
            }
            r
        }).unwrap();
        let before = rig.health(enemy);
        let mut rocket = match ending {
            "detonate" => rig.tick([true, true], None),
            "use" => rig.tick([true, false], Some("use")),
            _ => {
                rig.c.owned(|w| crate::units::f3::with_services_in(w, |w, services| {
                    let (services, owner) = (services.unwrap(), OrdnanceOwner::Unit(enemy));
                    if ending == "killed" {
                        crate::combat::live::hit_packet_in(w, gunner, PACKET, last.at, owner, Nullable::Null, [0., 0., 1.], Some(services));
                    } else {
                        let body = w.sim.store.vehicle.get(hull).unwrap().body;
                        crate::combat::live::hit_body_packet_in(w, body, PACKET, owner, None, None, services);
                    }
                })).unwrap();
                rig.tick([true, false], None)
            }
        };
        for _ in 0..3 { if rocket.is_some() { rocket = rig.tick([false; 2], None); } }
        assert!(rocket.is_none(), "{ending}: the rocket ended");
        println!("[{ending}] blasts {:?}, enemy {before} to {}, seated {}", rig.blasts, rig.health(enemy), rig.seated());
        match ending {
            "detonate" => { critical = rig.blasts[0]; assert!(rig.health(enemy) < before, "its blast hurts"); }
            _ => assert!(!rig.blasts.is_empty() && !rig.blasts.contains(&critical), "{ending}: no critical blast"),
        }
        if matches!(ending, "detonate" | "use") {
            assert!(rig.seated(), "back in the seat");
            for _ in 0..90 { rig.tick([false; 2], None); }
            rig.launch(5);
            assert_eq!(rig.shots, 2, "it fires again");
        } else {
            assert!(rig.health(gunner) <= 0., "{ending}: he died");
        }
    }
}

/// Give the gunner a moving target, with no trigger or steering input from the test.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn an_enhanced_gunner_chooses_and_steers_the_atst_rocket_2005() {
    use crate::vehicles::{module::JsWorld, VehicleWorld};
    for enhanced in [false, true] {
        let mut rig = Rig::with_options(true, enhanced);
        let walker = rig.hull;
        let (target, id, eye, dir) = rig.c.owned(|w| {
            let name = w.sim.strings.intern_str("all_fly_snowspeeder");
            let st = &w.sim.store;
            let target = st.vehicles.vehicles.iter().copied().find(|&r| st.vehicle.get(r).is_some_and(|v| v.alive && v.name == name)).unwrap();
            let pilot = st.units.list.iter().find_map(|&m| match m {
                Member::Unit(r) if st.unit.get(r).is_some_and(|u| u.alive && u.team == 2. && u.seat.is_none()) => Some(r),
                _ => None,
            }).unwrap();
            let unit_life = st.unit.get(pilot).unwrap().generation;
            let hull_life = st.vehicle.get(target).unwrap().target_generation;
            assert!(command_in(w, F2SeatCommand { op: F2SeatOp::Board, unit: Some(pilot), unit_life,
                hull: Some(target), hull_life, index: 0., ..Default::default() }).accepted);
            let id = crate::units::registry::target_id(crate::units::f3_hulls::member_in(&w.units, target));
            let (eye, dir) = super::geometry_in(w, walker, |h, _| (h.aim_origin(1), h.seat_forward(1)));
            (target, id, eye, dir)
        }).unwrap();
        rig.ai = true;
        let mut flight = 0;
        let mut speed = 0.;
        for _ in 0..300 {
            // Start 65 m ahead, then cross the launch line at 5 m/s.
            let side = f64::from(flight) / 12.;
            let at = [eye.x + dir.x * 65. + dir.z * side, eye.y + 2., eye.z + dir.z * 65. - dir.x * side];
            rig.c.owned(|w| {
                let v = w.sim.store.vehicle.get_mut(target).unwrap();
                (v.position, v.previous) = (at, at);
                v.matrix[12..15].copy_from_slice(&at);
                let (body, m) = (v.body.slot, three::Matrix4 { elements: v.matrix });
                JsWorld::new_in(w, target.slot).move_body(body, &m);
                crate::vehicles::module::f2::mark_in(&mut w.fleet, target);
            }).unwrap();
            if let Some(rocket) = rig.tick([false; 2], None) {
                flight += 1;
                speed = rocket.speed;
            }
            if rig.hit == Some(id) { break; }
        }
        println!("gunner enhanced={enhanced} shots={} flight={flight} speed={speed} hit={:?} target={id}", rig.shots, rig.hit);
        assert!(rig.seated());
        if enhanced {
            assert_eq!(rig.shots, 1);
            assert!(flight > 0 && speed > 64., "the gunner boosted the rocket");
            assert_eq!(rig.hit, Some(id), "the gunner hit the crossing speeder");
        } else {
            assert_eq!((rig.shots, flight), (0, 0));
        }
    }
}

/// A gunner's trigger can go off without the weapon choice. Only an Enhanced gunner steers that rocket.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_classic_gunner_does_not_steer_a_stray_rocket_2005() {
    use crate::ai::{combat::world::Ref as Aim, owned::entities::Entity};
    for enhanced in [false, true] {
        let mut rig = Rig::with_options(true, enhanced);
        rig.ai = true;
        for _ in 0..5 { rig.tick([false; 2], None); }
        rig.ai = false;
        let (gunner, walker) = (rig.gunner, rig.hull);
        rig.c.owned(|w| {
            // He aims at a Rebel on foot. The rocket leaves above the walker, some 20 degrees aside.
            let st = &w.sim.store;
            let (enemy, at, life) = st.units.list.iter().find_map(|&m| match m {
                Member::Unit(r) => st.unit.get(r).filter(|u| u.alive && u.team == 2. && u.seat.is_none()).map(|u| (r, u.position(), u.generation)),
                _ => None,
            }).unwrap();
            let control = st.seat_lease.get(st.unit.get(gunner).unwrap().seat.unwrap()).unwrap().controllable.unwrap();
            let body = st.vehicle.get(walker).unwrap().body;
            let ai = &mut w.ai.battle_mut().unwrap().state;
            let (key, obj) = (ai.controls.controller_key(control).unwrap(), ai.entities.find(Entity::Unit(enemy)).unwrap());
            ai.controllers.write(&ai.entities, key).unwrap().perception.as_mut().unwrap().fire.weapon_target = Some(Aim { obj, generation: life });
            let mut from = super::geometry_in(w, walker, |h, _| h.aim_origin(1));
            from.y += 15.;
            let (x, z) = (at.x - from.x, at.z - from.z);
            let aside = *three::Vector3::new(x - z * 0.4, 0., z + x * 0.4).normalize();
            let firing = w.fleet.firing.as_ref().unwrap();
            let mount = firing.crafts[walker.slot as usize].as_ref().unwrap().seats[1][0];
            let weapon = firing.weapons.get(mount).unwrap().state.def;
            crate::units::f3::with_services_in(w, |w, services| {
                crate::recon::module::launch_mounted_in(w, weapon, from, aside, gunner, body, services.unwrap()).expect("a rocket");
            });
        }).unwrap();
        let path: Vec<_> = (0..20).map(|_| rig.tick([false; 2], None).expect("the rocket flies on").at).collect();
        let way = |i: usize| [0, 1, 2].map(|k| (path[i + 1][k] - path[i][k]) / apart(path[i], path[i + 1]));
        let turned = apart(way(0), way(18));
        println!("stray rocket enhanced={enhanced} turned {turned}");
        assert_eq!(turned > 0.1, enhanced);
        assert!(enhanced || turned < 1e-6, "a Classic rocket flies straight on");
    }
}

/// With no AI target, a forced shot flies straight on. It ends if the gunner dies.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_bot_fires_the_atst_rocket_2005() {
    let mut rig = Rig::new(true);
    let (first, last) = rig.launch(30);
    println!("[bot] rocket {:?} to {:?}, {:.1} m/s", first.at, last.at, last.speed);
    assert!(!last.steered && last.speed < 40. && apart(first.at, last.at) > 10., "nobody steers or boosts it");
    assert_eq!(rig.shots, 1, "the seat waits for its rocket to end");
    let gunner = rig.gunner;
    rig.c.owned(|w| crate::units::f3::with_services_in(w, |w, services| {
        crate::combat::live::hit_packet_in(w, gunner, PACKET, last.at, OrdnanceOwner::Unit(gunner), Nullable::Null, [0., 0., 1.], services);
    })).unwrap();
    assert!(rig.health(gunner) <= 0., "the bot died");
    assert!(rig.tick([false; 2], None).is_none() && !rig.blasts.is_empty(), "his rocket blew up");
}

/// The vehicles whose seats fire a steered rocket, and those that set a seat's pivot.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn steered_rocket_and_pivot_vehicles_2005() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let (mut steered, mut pivots) = (Vec::new(), Vec::new());
    let mut sides: Vec<_> = std::fs::read_dir(root.join("sides")).unwrap().map(|e| e.unwrap().path()).collect();
    sides.sort();
    for side in sides {
        let read = |name| std::fs::read_to_string(side.join(name)).ok().map(|text| bfe_content::json::parse(&text).unwrap());
        let (Some(units), Some(classes)) = (read("units.json"), read("classes.json")) else { continue };
        for (name, raw) in units.get("units").and_then(Value::as_object).unwrap().entries() {
            let base = raw.get("base").and_then(Value::as_str).unwrap_or("");
            if !matches!(base, "walker" | "commandwalker" | "hover" | "flyer" | "commandflyer") { continue; }
            let set: Vec<_> = bfe_content::map::read_property_pairs(raw.get("properties")).into_iter()
                .filter(|(k, v)| k == "MountPos" && v.split_whitespace().any(|n| n.parse::<f64>().is_ok_and(|n| n != 0.))).map(|(_, v)| v).collect();
            if !set.is_empty() { pivots.push(format!("{name} ({base}): {set:?}")); }
            let unit = bfe_content::battle::materialize_swbf2_unit_with_classes(raw, Some(&classes));
            for weapon in unit.get("weapons").and_then(Value::as_array).unwrap_or(&[]) {
                let guided = |key| weapon.get(key).and_then(|o| o.get("GuidedMissile")).is_some_and(Value::truthy);
                assert!(guided("ordnance") <= matches!(base, "flyer" | "commandflyer"), "{name}: a steered rocket left as a bolt");
                if guided("droid") { steered.push(name.to_string()); }
            }
        }
    }
    println!("steered rockets: {steered:?}\nseat pivots: {pivots:#?}");
    assert!(steered.iter().any(|n| n == "imp_walk_atst_snow"));
}

/// A gunner can lose the firing seat without dying or pressing the use key.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn losing_the_rocket_seat_ends_the_flight_2005() {
    for (op, bot) in [(F2SeatOp::Cycle, false), (F2SeatOp::Unboard, true), (F2SeatOp::Release, false)] {
        let mut rig = Rig::new(bot);
        rig.launch(40);
        let (gunner, hull, life) = (rig.gunner, rig.hull, rig.life);
        rig.c.owned(|w| {
            if op == F2SeatOp::Release {
                // Retire the walker without requesting a replacement from the host on the next tick.
                let pad = w.sim.store.vehicles.slots.iter_mut().find(|s| s.vehicle == Some(hull)).unwrap();
                pad.remaining = 5.;
                assert_eq!(crate::vehicles::module::f2::f2_retire_in(w, hull.slot, hull.gen), 1);
            } else {
                let lease = w.sim.store.unit.get(gunner).unwrap().seat;
                let hull_life = w.sim.store.vehicle.get(hull).unwrap().target_generation;
                let result = command_in(w, F2SeatCommand { op, unit: Some(gunner), unit_life: life, hull: Some(hull),
                    hull_life, lease, force: true, placement: true, direction: 1., ..Default::default() });
                assert!(result.accepted);
            }
        }).unwrap();
        assert!(!rig.seated() && rig.health(gunner) > 0.);
        assert!(rig.tick([false; 2], None).is_none(), "{op:?}");
        assert_eq!(rig.blasts, [5.], "{op:?}");
        assert_ne!(rig.c.owned(|w| crate::recon::module::active_in(w, gunner)).unwrap(), Some(true));
    }
}
