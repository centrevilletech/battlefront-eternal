//! Counting-allocator verification that the 2005 medal tick path (`medal_buffs`,
//! `medal_endurance`, `medal_arsenals`, `CombatDefs::arsenal`) allocates nothing
//! on steady ticks and that mid-tick re-arming reuses the unit's pre-sized
//! delta publication cache rather than replacing it.

use bfe_sim::battle::rules::awards::{self, MedalCareer, MEDALS};
use bfe_sim::combat::combat::CombatDefs;
use bfe_sim::combat::defs::{DefTable, Js, JsObj, WeaponClass};
use bfe_sim::store::DefId;
use bfe_sim::units::f3;
use std::rc::Rc;

#[global_allocator]
static ALLOCATOR: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();

fn count_allocations(f: impl FnOnce()) -> u32 {
    bfe_test_alloc::measure_thread(f).1
}

fn weapon(channel: f64, lock: Option<f64>, unlock: Option<f64>) -> WeaponClass {
    let mut fields = vec![
        ("base".into(), Js::Str("cannon".into())),
        ("channel".into(), Js::Num(channel)),
        ("RoundsPerClip".into(), Js::Num(40.0)),
        ("ammo".into(), Js::Num(4.0)),
    ];
    if let Some(m) = lock {
        fields.push(("MedalsTypeToLock".into(), Js::Num(m)));
    }
    if let Some(m) = unlock {
        fields.push(("MedalsTypeToUnlock".into(), Js::Num(m)));
    }
    WeaponClass::new(Rc::new(JsObj { fields, def: None }))
}

fn weapon_ref(id: u32) -> Js {
    Js::Obj(Rc::new(JsObj {
        fields: Vec::new(),
        def: Some((DefTable::Weapon, DefId(id))),
    }))
}

fn sample_defs() -> CombatDefs {
    let mut defs = CombatDefs::default();
    // 0: ordinary rifle (locked by Frenzy = 1)
    // 1: ordinary pistol (locked by Gunslinger = 0)
    // 2: ordinary rocket launcher (not locked by Demolition = 2)
    // 3: award rifle (unlocked by Frenzy = 1)
    // 4: award pistol (unlocked by Gunslinger = 0)
    // 5: remote rockets (unlocked by Demolition = 2, appends a 4th weapon)
    defs.weapons.set(DefId(0), weapon(0.0, Some(1.0), None));
    defs.weapons.set(DefId(1), weapon(0.0, Some(0.0), None));
    defs.weapons.set(DefId(2), weapon(1.0, None, None));
    defs.weapons.set(DefId(3), weapon(0.0, None, Some(1.0)));
    defs.weapons.set(DefId(4), weapon(0.0, None, Some(0.0)));
    defs.weapons.set(DefId(5), weapon(1.0, None, Some(2.0)));
    let class = Rc::new(JsObj {
        fields: vec![
            ("AddHealth".into(), Js::Num(100.0)),
            ("weapons".into(), Js::Arr(Rc::new(vec![weapon_ref(0), weapon_ref(1), weapon_ref(2)]))),
            ("awardWeapons".into(), Js::Arr(Rc::new(vec![weapon_ref(3), weapon_ref(4), weapon_ref(5)]))),
        ],
        def: None,
    });
    defs.set_class(DefId(0), class);
    defs
}

#[test]
fn combat_defs_arsenal_allocates_nothing() {
    let defs = sample_defs();
    let mut want = Vec::with_capacity(16);
    let allocs = count_allocations(|| {
        for mask in [0u16, 1 << 0, 1 << 1, 1 << 2, (1 << 0) | (1 << 1) | (1 << 2)] {
            defs.arsenal(DefId(0), mask, &mut want);
        }
    });
    assert_eq!(want, [DefId(3), DefId(4), DefId(2), DefId(5)]);
    assert_eq!(allocs, 0, "CombatDefs::arsenal must not allocate on the tick path");
}

#[test]
fn the_award_ammo_display_counts_a_split_round_once_without_allocating() {
    use bfe_sim::gen::Weapon;
    use bfe_sim::units::infantry::screen::ammunition;

    let defs = sample_defs();
    let mut gun = Weapon::create(DefId(3), &defs.weapons, true);
    gun.clip = 0.6 * gun.per_shot;
    gun.reserve = gun.clip;
    assert!(!gun.can_shoot() && !gun.empty());
    let (counts, allocations) = bfe_test_alloc::measure_thread(|| ammunition(&gun, 40., "cannon"));
    assert_eq!(allocations, 0);
    assert_eq!(counts, (Some(0), Some(1), Some(0.)));
    assert!(gun.start_reload(defs.weapons.class(gun.def)));
    assert_eq!(ammunition(&gun, 40., "cannon"), counts);
}

#[test]
fn medal_tick_hooks_allocate_nothing_and_rearm_keeps_publication_cache() {
    let (mut w, character, unit) = awards::medal_alloc_world(sample_defs(), &[DefId(0), DefId(1), DefId(2)]);

    // Give the player a tally row holding all nine bonuses (Endurance, Guardian, War Hero, and all award weapons).
    let rules = w.event_rules_mut().unwrap();
    rules.set_medal_career(MedalCareer::Career([64; MEDALS]));
    rules.credit_life_points(character, 0);
    rules.refresh_medal_bonuses();

    let pub_ptr_before = f3::publication_words_ptr(&w, unit.slot).expect("adopted publication cache");

    // Re-arm tick: swaps slots 0 & 1 and appends Remote Rockets as slot 3 (4 weapons total).
    // Must reuse the pre-sized publication cache without replacing it or allocating.
    let rearm_allocs = count_allocations(|| {
        awards::medal_buffs(&mut w);
        awards::medal_arsenals(&mut w);
        awards::medal_endurance(&mut w);
    });
    let pub_ptr_after = f3::publication_words_ptr(&w, unit.slot).expect("publication cache after rearm");
    assert_eq!(w.armed_weapon_defs(unit), [DefId(3), DefId(4), DefId(2), DefId(5)]);
    assert_eq!(pub_ptr_after, pub_ptr_before, "re-arming during a tick must not replace the publication cache");
    assert_eq!(rearm_allocs, 0, "re-arm tick must not allocate");

    // Steady ticks while holding all bonuses must allocate nothing.
    let steady_allocs = count_allocations(|| {
        for _ in 0..20 {
            awards::medal_buffs(&mut w);
            awards::medal_arsenals(&mut w);
            awards::medal_endurance(&mut w);
        }
    });
    assert_eq!(steady_allocs, 0, "steady medal ticks must perform zero allocations");
}
