//! A dispenser's own list is bound to the life carrying it before that life can throw.

use super::*;
use crate::combat::defs::{Js, JsObj};
use crate::units::{f3, f3_items::bind_lives_in};

type Carried = (Ref<Unit>, crate::store::DefId);

/// The arena's first living soldier, and a powerup dispenser nobody carries yet.
fn soldier_and_dispenser(w: &mut Root) -> Carried {
    let soldier = w.sim.store.unit.iter()
        .find(|(_, u)| u.alive && !u.dead && !u.removed && !u.human && u.character.is_some())
        .unwrap().0;
    let item = JsObj { fields: vec![("base".into(), Js::Str("powerupitem".into()))], def: None };
    let dispenser = crate::combat::module::test_weapon_js(&mut w.combat, &[
        ("class", Js::Str("test_dispenser".into())),
        ("item", Js::Obj(std::rc::Rc::new(item))),
    ]);
    (soldier, dispenser)
}

/// Puts the dispenser in the soldier's last weapon slot.
fn carry(w: &mut Root, (soldier, dispenser): Carried) {
    w.sim.store.unit.get_mut(soldier).unwrap().combat.weapons.last_mut().unwrap().def = dispenser;
}

/// The list this life's throw takes, by its text. It panics when the dispenser is not bound to the life.
fn thrown_list(w: &mut Root, (soldier, dispenser): Carried) -> String {
    let life = w.sim.store.unit.get(soldier).unwrap().generation;
    let items = f3::items_in(&mut w.units);
    let frame = items.take(soldier.slot, life, dispenser, 0);
    items.restore(frame);
    let key = items.owned_key(soldier.slot, life, dispenser, 0).unwrap();
    String::from_utf16_lossy(w.sim.strings.units(key))
}

/// The invented battle, its soldiers also carrying a mine dispenser.
fn battle_with_dispensers() -> (Box<Root>, u32) {
    use crate::world::admit::mission::{admit_developer_mission, MissionPreferences};
    use bfe_content::files::Files;
    let (mut files, options, selection) = flat_files(FlatMission::invented(), 707, true);
    for (path, class) in [("sides/rep/units.json", "rep_soldier"), ("sides/cis/units.json", "cis_soldier")] {
        let mut army: serde_json::Value = serde_json::from_slice(&files.read(path).unwrap()).unwrap();
        army["items"] = crate::test_json(r#"{"mine": {"base": "mine"}}"#);
        army["units"][class]["weapons"].as_array_mut().unwrap().push(crate::test_json(r#"{
            "class": "arena_mine_dispenser", "base": "launcher", "channel": 1, "RoundsPerClip": 1, "ammo": 4,
            "ordnance": {"base": "grenade", "Damage": 5}, "item": {"base": "mine", "MaxHealth": 30}
        }"#));
        files.insert(path, serde_json::to_vec(&army).unwrap());
    }
    let mut w = Root::new();
    let preferences = MissionPreferences { assault_target: Some(50), bots_per_team: Some(3), direct_spawn: true, ..Default::default() };
    let (admitted, _, _) = admit_developer_mission(&mut w, &files, &options, &selection, preferences).unwrap();
    w.step_init(&admitted.setup);
    (w, admitted.units)
}

#[test]
fn a_respawned_bot_throws_from_a_dispenser_bound_to_the_life_he_lives() {
    // `World::step` alone, as every battle steps: no host binds anything after it.
    let (mut w, units) = battle_with_dispensers();
    let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
    let mut tick = 0;
    let mut step = |w: &mut Root| {
        tick += 1;
        assert!(tick < 3000, "no bot lived twice");
        flat_step(w, units, &mut clock, tick);
    };
    let bot = |w: &Root| w.sim.store.unit.iter()
        .find(|(_, u)| u.alive && !u.dead && !u.removed && !u.human && u.character.is_some() && u.combat.weapons.len() == 2)
        .map(|(r, u)| (r, u.combat.weapons[1].def));
    while bot(&w).is_none() { step(&mut w); }
    let carried = bot(&w).unwrap();
    step(&mut w);
    thrown_list(&mut w, carried);
    let life = w.sim.store.unit.get(carried.0).unwrap().generation;
    end_life(&mut w, carried.0);
    while !w.sim.store.unit.get(carried.0).is_some_and(|u| u.alive && !u.dead && u.generation != life) { step(&mut w); }
    step(&mut w);
    // The list of the character who has the body now.
    let character = w.sim.store.unit.get(carried.0).unwrap().character;
    let list = crate::items::owned_key_text("arena_mine_dispenser", character, 0, 0, 0.);
    assert_eq!(thrown_list(&mut w, carried), list);
}

#[test]
fn a_new_life_a_new_player_and_a_new_arsenal_bind_a_body_again() {
    let mut w = combat_arena();
    let carried = soldier_and_dispenser(&mut w);
    let (soldier, dispenser) = carried;
    let bound = |w: &mut Root| {
        bind_lives_in(w);
        let life = w.sim.store.unit.get(soldier).unwrap().generation;
        f3::items_in(&mut w.units).owned_key(soldier.slot, life, dispenser, 0).is_some()
    };
    assert!(!bound(&mut w));
    // A medal arms him in the middle of a life.
    carry(&mut w, carried);
    f3::sync_rearmed_in(&mut w, soldier);
    assert!(bound(&mut w));
    let list = thrown_list(&mut w, carried);
    w.sim.store.unit.get_mut(soldier).unwrap().generation += 1.;
    assert!(bound(&mut w));
    assert_eq!(thrown_list(&mut w, carried), list);
    // Another player takes the body without a new life: his own list.
    let other = w.sim.store.unit.iter()
        .find_map(|(r, u)| (r != soldier).then_some(u.character).flatten())
        .unwrap();
    w.sim.store.unit.get_mut(soldier).unwrap().character = Some(other);
    assert!(bound(&mut w));
    assert_ne!(thrown_list(&mut w, carried), list);
}
