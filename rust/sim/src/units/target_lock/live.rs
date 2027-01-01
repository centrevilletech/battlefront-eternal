//! A rocket trooper of the prepared Battlefront II game marks, locks and hits an
//! AT-TE at Geonosis with the player's own controls.
use crate::abi::context::Context;
use crate::gen::*;
use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
use bfe_content::files::DirFiles;
use bfe_family::GameFamily;

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_rocket_locks_on_the_marked_walker_only() {
    let c = Context::new();
    let options = Options {
        family: GameFamily::Swbf2, map: "geo1".into(), side: "cis".into(), mode: "con".into(), seed: 59,
        unit: Some("cis_inf_rocketeer".into()), bots: Bots { fielded: false, ..Default::default() }, ..Default::default()
    };
    let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), GameFamily::Swbf2);
    let selection = MissionSelection {
        family: GameFamily::Swbf2, map: options.map.clone(), era: "cw".into(), mode: options.mode.clone(), seed: options.seed,
    };
    let admission = c.world_admit_mission(&files, &options, &selection, MissionPreferences {
        direct_spawn: true, bots_per_team: Some(0), ..Default::default()
    }).unwrap();
    let h = admission.handles;
    c.world_step_init(admission.setup).unwrap();
    c.world_host_start(None, Default::default()).unwrap();
    c.world_host_client(h.player, h.edges).unwrap();
    let (unit, life) = c.owned(|w| {
        let player = w.input.players.pool.get(h.player as usize).unwrap();
        let view = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, player.character.as_ref().unwrap()).unwrap();
        let unit = view.unit.unwrap();
        (unit, w.sim.store.unit.get(unit).unwrap().generation)
    }).unwrap();
    let mut clock = WorldClockState {
        hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default()
    };
    let hull = std::cell::Cell::new(None);
    let mut held = false;
    let mut edge = 0.;
    // An early shot flies free, a press and the charge guide the next one, a
    // hold lets the target go again.
    const EARLY: i32 = 200;
    const PRESS: i32 = 700;
    const FIRE: i32 = 1100;
    const HOLD: i32 = 1500;
    let (mut marked, mut locked, mut cleared) = (None, None, None);
    let (mut early, mut late) = (Vec::new(), Vec::new());
    let mut healths = Vec::new();
    for n in 1..=1600 {
        let tick = f64::from(n);
        let at = tick * 1000. / 60.;
        if n == 35 {
            hull.set(Some(c.owned(|w| {
                let name = w.sim.strings.intern_str("rep_walk_atte");
                let st = &mut w.sim.store;
                let own = st.unit.get(unit).unwrap().team;
                let hull = st.vehicles.vehicles.iter().copied().find(|&r| {
                    let v = st.vehicle.get(r).unwrap();
                    v.alive && v.name == name
                }).expect("an AT-TE");
                let v = st.vehicle.get_mut(hull).unwrap();
                assert!(v.pad_team.is_some_and(|team| team != own), "an enemy's");
                // Somebody of its pad's side holds it: an empty one is nobody's.
                v.team = v.pad_team;
                let ([x, y, z], radius) = (v.item_center, v.radius);
                let UnitBody::Soldier(s) = &mut st.unit.get_mut(unit).unwrap().soldier else { panic!() };
                s.air = None;
                (s.aim_yaw, s.aim_pitch) = (0., 0.);
                s.position = [x, y - 1.7, z - radius - 14.];
                s.previous = s.position;
                s.settled = s.position;
                hull
            }).unwrap()));
        }
        let fire = (EARLY..EARLY + 6).contains(&n) || (FIRE..FIRE + 6).contains(&n);
        let lock = (PRESS..PRESS + 6).contains(&n) || (HOLD..HOLD + 40).contains(&n);
        c.owned(|w| {
            let codes = [(fire, "Mouse0"), (lock, "KeyQ")].into_iter().filter(|c| c.0).map(|c| w.sim.strings.intern_str(c.1)).collect();
            let entry = ImEntry { identity: tick, sequence: tick, tick, generation: life, look_total: Some([0.; 2]), codes, ..Default::default() };
            let result = w.input.mailboxes.get_mut(h.mailbox as usize).unwrap().run(ImInput {
                op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default()
            }, &mut w.sim.strings);
            assert!(result.accepted);
        }).unwrap();
        c.players_input(h.player, at, 1., 1).unwrap();
        if held != fire {
            held = fire;
            edge += 1.;
            c.players_fire(h.player, &PlayerFire {
                epoch_one: true, pressed_valid: true, tick: tick - 1., at,
                edge: IfEdge { id: edge, tick, generation: life, button: 0., pressed: held, ..Default::default() },
            }).unwrap();
        }
        if n == PRESS || n == HOLD {
            let id = c.owned(|w| w.sim.strings.intern_str("targetLock")).unwrap();
            let result = c.players_actions(h.player, &PlayerActions {
                same_epoch: true, payload_valid: true, human_valid: true, tick: tick - 1., at,
                entry: IaEntry { id: tick, tick, generation: life, actions: vec![id], ..Default::default() },
                ..Default::default()
            }).unwrap().unwrap();
            assert!(result.accepted);
        }
        let result = c.world_tick(WorldTickInput {
            dt: 1. / 60., tick, clock, at, units: c.world_prepare_units().unwrap(),
            live: true, ai: true, mouse_scale: 1., ..Default::default()
        }).unwrap();
        assert!(result.accepted, "tick {n}");
        clock = result.clock;
        let Some(hull) = hull.get() else { continue };
        c.owned(|w| {
            let mark = super::marked_in(w, unit.slot, life);
            let u = w.sim.store.unit.get(unit).unwrap();
            let weapon = &u.combat.weapons[0];
            if n < PRESS { assert!(mark.is_none() && weapon.lock_target_id < 0., "nothing locks by itself, tick {n}"); }
            if let Some((target, target_life)) = mark.filter(|_| marked.is_none()) {
                assert!(matches!(target, super::Target::Member(Member::VehicleTarget(_))), "{mark:?}");
                // His own record names a living hull only.
                let living = |w: &crate::world::owner::World| crate::units::f3_hulls::living_in(&w.units, &w.sim.store, target.id());
                assert_eq!(living(w), Some(target_life));
                w.sim.store.vehicle.get_mut(hull).unwrap().alive = false;
                assert_eq!(living(w), None);
                w.sim.store.vehicle.get_mut(hull).unwrap().alive = true;
                marked = Some(n);
            }
            if weapon.lock_complete && locked.is_none() { locked = Some(n); }
            if n > HOLD && mark.is_none() && cleared.is_none() { cleared = Some(n); }
            for (_, r) in w.sim.store.round.iter() {
                if matches!(r.owner, OrdnanceOwner::Unit(who) if who == unit) {
                    if n < PRESS { &mut early } else { &mut late }.push(r.target_id);
                }
            }
            let health = w.sim.store.vehicle.get(hull).unwrap().health;
            if healths.last().is_none_or(|&(_, h)| h != health) { healths.push((n, health)); }
        }).unwrap();
    }
    assert_eq!(marked, Some(PRESS));
    assert!(!early.is_empty() && early.iter().all(|t| t.is_none_or(|t| t < 0.)), "a rocket fired before the lock flies free");
    assert!(late.iter().any(|t| t.is_some_and(|t| t >= 0.)), "a rocket fired with the lock is guided");
    assert_eq!(locked, Some(PRESS + 60), "its LockTime is one second");
    assert_eq!(healths.len(), 3, "both rockets hit: {healths:?}");
    assert!(cleared.is_some_and(|n| (HOLD + 18..HOLD + 21).contains(&n)), "a hold lets go");
}

/// A Space marine who boarded an enemy ship marks a craft parked in its hangar
/// and his rocket finds it.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_marines_rocket_locks_on_a_parked_craft() {
    use super::{craft_center_in, Field, Target, CRAFT_ID};
    let c = Context::new();
    let options = Options {
        family: GameFamily::Swbf2, map: "spa6".into(), side: "rep".into(), mode: "ass".into(), seed: 59,
        unit: Some("rep_inf_ep3_marine".into()), bots: Bots { fielded: false, ..Default::default() }, ..Default::default()
    };
    let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), GameFamily::Swbf2);
    let selection = MissionSelection {
        family: GameFamily::Swbf2, map: options.map.clone(), era: "cw".into(), mode: options.mode.clone(), seed: options.seed,
    };
    let admission = c.world_admit_mission(&files, &options, &selection, MissionPreferences {
        direct_spawn: true, bots_per_team: Some(0), ..Default::default()
    }).unwrap();
    let h = admission.handles;
    c.world_step_init(admission.setup).unwrap();
    c.world_host_start(None, Default::default()).unwrap();
    c.world_host_client(h.player, h.edges).unwrap();
    let (unit, life) = c.owned(|w| {
        let player = w.input.players.pool.get(h.player as usize).unwrap();
        let view = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, player.character.as_ref().unwrap()).unwrap();
        let unit = view.unit.unwrap();
        (unit, w.sim.store.unit.get(unit).unwrap().generation)
    }).unwrap();
    let mut clock = WorldClockState {
        hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default()
    };
    const PLACE: i32 = 35;
    const PRESS: i32 = 240;
    const FIRE: i32 = 420;
    let (mut craft, mut marked, mut locked, mut held, mut edge) = (None, None, None, false, 0.);
    let mut guided = false;
    let mut healths = Vec::new();
    for n in 1..=640 {
        let tick = f64::from(n);
        let at = tick * 1000. / 60.;
        if n == PLACE {
            craft = Some(c.owned(|w| {
                let u = w.sim.store.unit.get_mut(unit).unwrap();
                let own = u.team as i32;
                // The launcher is his other primary weapon.
                u.combat.selected[0] = 1.0;
                let parked: Vec<(usize, [f64; 3], [f64; 3])> = w.space().expect("a Space battle").fighters.iter()
                    .filter(|f| f.alive && f.team != own && f.team != 0)
                    .map(|f| (f.id, f.position, craft_center_in(w, f))).collect();
                assert!(!parked.is_empty(), "the enemy has craft in its hangar");
                // The first with an open line to it from 14 m away.
                let (craft, eye, yaw) = parked.iter().flat_map(|&(id, _, [x, y, z])| (0..16).map(move |k| {
                    let yaw = f64::from(k) * std::f64::consts::PI / 8.;
                    (id, [x - 14. * v8math::sin(yaw), y + 0.5, z - 14. * v8math::cos(yaw)], yaw)
                })).find(|&(id, eye, _)| {
                    let mut field = super::Sensors { w };
                    let to = field.point(Target::Craft(id));
                    Field::sight(&mut field, &super::super::shapes::v3(eye), &to, Target::Craft(id))
                }).expect("a craft in the open");
                let UnitBody::Soldier(s) = &mut w.sim.store.unit.get_mut(unit).unwrap().soldier else { panic!() };
                s.air = None;
                (s.aim_yaw, s.aim_pitch) = (yaw, 0.);
                s.position = [eye[0], eye[1] - 1.7, eye[2]];
                s.previous = s.position;
                s.settled = s.position;
                craft
            }).unwrap());
        }
        let fire = (FIRE..FIRE + 6).contains(&n);
        let lock = (PRESS..PRESS + 6).contains(&n);
        c.owned(|w| {
            let codes = [(fire, "Mouse0"), (lock, "KeyQ")].into_iter().filter(|c| c.0).map(|c| w.sim.strings.intern_str(c.1)).collect();
            let entry = ImEntry { identity: tick, sequence: tick, tick, generation: life, look_total: Some([0.; 2]), codes, ..Default::default() };
            let result = w.input.mailboxes.get_mut(h.mailbox as usize).unwrap().run(ImInput {
                op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default()
            }, &mut w.sim.strings);
            assert!(result.accepted);
        }).unwrap();
        c.players_input(h.player, at, 1., 1).unwrap();
        if held != fire {
            held = fire;
            edge += 1.;
            c.players_fire(h.player, &PlayerFire {
                epoch_one: true, pressed_valid: true, tick: tick - 1., at,
                edge: IfEdge { id: edge, tick, generation: life, button: 0., pressed: held, ..Default::default() },
            }).unwrap();
        }
        if n == PRESS {
            let id = c.owned(|w| w.sim.strings.intern_str("targetLock")).unwrap();
            let result = c.players_actions(h.player, &PlayerActions {
                same_epoch: true, payload_valid: true, human_valid: true, tick: tick - 1., at,
                entry: IaEntry { id: tick, tick, generation: life, actions: vec![id], ..Default::default() },
                ..Default::default()
            }).unwrap().unwrap();
            assert!(result.accepted);
        }
        let result = c.world_tick(WorldTickInput {
            dt: 1. / 60., tick, clock, at, units: c.world_prepare_units().unwrap(),
            live: true, ai: true, mouse_scale: 1., ..Default::default()
        }).unwrap();
        assert!(result.accepted, "tick {n}");
        clock = result.clock;
        let Some(craft) = craft else { continue };
        c.owned(|w| {
            let mark = super::marked_in(w, unit.slot, life).map(|(key, _)| key);
            if n < PRESS { assert_eq!(mark, None); }
            if mark.is_some() && marked.is_none() { marked = Some((n, mark)); }
            let weapon = &w.sim.store.unit.get(unit).unwrap().combat.weapons[1];
            if weapon.lock_complete && locked.is_none() { locked = Some(n); }
            guided |= w.sim.store.round.iter().any(|(_, r)| matches!(r.owner, OrdnanceOwner::Unit(who) if who == unit)
                && r.target_id == Some(f64::from(CRAFT_ID + craft as u32)));
            let health = w.space().unwrap().fighters[craft].health;
            if healths.last().is_none_or(|&(_, h)| h != health) { healths.push((n, health)); }
        }).unwrap();
    }
    println!("marked {marked:?}, locked {locked:?}, health {healths:?}");
    assert_eq!(marked, craft.map(|craft| (PRESS, Some(Target::Craft(craft)))));
    assert_eq!(locked, Some(PRESS + 60), "its LockTime is one second");
    assert!(guided, "the rocket is guided");
    assert!(healths.len() >= 2 && healths[1].0 > FIRE && healths[1].1 < healths[0].1, "it hit: {healths:?}");
}
