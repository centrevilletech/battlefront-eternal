//! Per-caller tests that spawn protection stops combat hits only and never
//! blocks mandatory system deaths or hazards, and that awarded hero takes do
//! not arm a fresh protection window.
use super::*;

fn protected_player(seconds: u8) -> (Box<Root>, Ref<Unit>, Ref<Character>, Ref<Unit>) {
    let mut w = world();
    let (source, _) = soldier(&mut w, 1.0);
    let (victim, vc) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(victim).unwrap().human = true;
    w.sim.store.character.get_mut(vc).unwrap().human = true;
    prepare_blast(&mut w);
    w.sim.calls.result(F3ImpactRules::WORDS, |r, h| F3ImpactRules { friendly_fire: true }.put(r, h));
    f3::f3_impact_rules_in(&mut w);
    prepare_tail(&mut w);
    f3::set_spawn_protection_in(&mut w.units, seconds);
    f3::note_spawn_in(&mut w.units, victim.slot);
    (w, source, vc, victim)
}

// DamageKind defaults to Hit so any caller constructing DamageInfo::default() is stopped by
// spawn protection unless it explicitly requests DamageKind::Ordered.
#[test]
fn default_damage_kind_is_safe_hit() {
    use crate::combat::world::{DamageInfo, DamageKind};
    assert_eq!(DamageKind::default(), DamageKind::Hit);
    assert_eq!(DamageInfo::default().kind, DamageKind::Hit);
}

// players/step.rs: Suicide followed by Spawn/Team unblocks class and team change
// while spawn protection is active.
#[test]
fn players_step_suicide_opens_team_and_class_change_while_protected() {
    use crate::battle::{f4_connections, f4_core};
    use crate::players::owner::{Player, Players};
    let mut w = world();
    let (victim, vc) = soldier(&mut w, 1.0);
    w.sim.store.unit.get_mut(victim).unwrap().human = true;
    w.sim.store.unit.get_mut(victim).unwrap().generation = 1.0;
    w.sim.store.character.get_mut(vc).unwrap().human = true;
    prepare_tail(&mut w);
    let handle = F4Handle::take(f4_core::f4_character_handle_in(&mut w, 0), &[]);
    f4_connections::f4_connections_init_in(&mut w, 4);
    let admit = F4ConnectionCommand { op: F4ConnectionOp::Admit, target: handle.clone(), ordinal: 1.0, ..Default::default() };
    w.sim.calls.result(F4ConnectionCommand::WORDS, |row, heap| admit.put(row, heap));
    f4_connections::f4_connection_command_in(&mut w);
    f4_connections::set_test_unit(&mut w, &handle, victim);
    f3::set_spawn_protection_in(&mut w.units, 10);
    f3::note_spawn_in(&mut w.units, victim.slot);

    let mut players = Players::new();
    players.activate(&mut w.sim.strings, 4);
    let mb = crate::input::owner::Mailbox::new(1.0, 16.0, Vec::new(), &mut w.sim.strings).unwrap();
    let mailbox = w.input.mailboxes.insert(mb).unwrap();
    let mut player = Player::new(mailbox, 1.0, 4);
    player.character = Some(handle);
    player.team_select = true;
    player.separate_actions = true;
    let key = players.admit(player).unwrap();
    let rifle = w.sim.strings.intern_str("inf_rifle");
    let human = vec![
        IaHuman { valid: true, command: HsCommand { kind: HsCommandKind::Suicide, ..Default::default() } },
        IaHuman { valid: true, command: HsCommand { kind: HsCommandKind::Spawn, class_name: Some(rifle), ..Default::default() } },
    ];
    let entry = IaEntry { id: 1.0, tick: 1.0, generation: 1.0, actions: vec![], human: vec![] };
    assert!(crate::input::actions::push(
        &mut players.pool.get_mut(key).unwrap().actions,
        Some(entry), true, true, true, true, human, 1.0, &w.sim.strings,
    ).unwrap());
    w.input.players = players;

    assert!(is_protected(&w, victim), "victim must be spawn-protected when Suicide runs");
    let input = WorldTickInput {
        tick: 1.0,
        at: 100.0,
        units: 1,
        clock: WorldClockState { tick: 1.0, hz: 60.0, ..Default::default() },
        ..Default::default()
    };
    crate::players::step::run(&mut w, &input);
    assert!(is_protected(&w, victim), "victim remained within protection window on the tick Suicide landed");
    assert!(killed(&w, victim), "Suicide in players::step kills a protected player");
    assert!(!w.sim.store.unit.get(victim).unwrap().alive, "body is dead so Spawn and next-tick Team proceed");
    assert!(
        w.input.players.changed.iter().any(|v| v.handle == key as u32),
        "Spawn choice processed once body died"
    );
}

// battle/native_human.rs: local human kill_player kills a spawn-protected player.
#[test]
fn native_human_kill_player_kills_a_protected_local_player() {
    let mut w = world();
    let (victim, vc) = soldier(&mut w, 1.0);
    w.sim.store.unit.get_mut(victim).unwrap().human = true;
    w.sim.store.character.get_mut(vc).unwrap().human = true;
    w.sim.calls.result(F4LiveSetup::WORDS, |row, heap| F4LiveSetup::default().put(row, heap));
    crate::battle::f4_live::f4_live_init_in(&mut w);
    w.sim.calls.result(F4BattleSetup::WORDS, |row, heap| F4BattleSetup::default().put(row, heap));
    crate::battle::f4_core::f4_battle_init_in(&mut w);
    let setup = F4TailSetup {
        local: Some(victim),
        character: Some(vc),
        command_capacity: 4,
        registry_capacity: w.sim.store.units.list.len() as u32,
        ..Default::default()
    };
    w.sim.calls.result(F4TailSetup::WORDS, |row, heap| setup.put(row, heap));
    f4_tail_init_in(&mut w);
    w.sim.calls.result(F4UnitClass::WORDS, |row, heap| {
        F4UnitClass { captures: true, ..Default::default() }.put(row, heap);
    });
    f4_tail_unit_class_in(&mut w);
    f3::set_spawn_protection_in(&mut w.units, 10);
    f3::note_spawn_in(&mut w.units, victim.slot);

    let cmds = [HsCommand { kind: HsCommandKind::Suicide, ..Default::default() }];
    assert!(f4_tail_write_commands_in(&mut w, &cmds));
    let bank = crate::battle::f4_live::tail_input_bank_mut_in(&mut w).unwrap();
    bank[F4TailInput::DT] = 1.0 / 60.0;
    bank[F4TailInput::SERVER] = 0.0;
    assert!(is_protected(&w, victim), "victim must be spawn-protected when kill_player runs");
    w.tick.running = true;
    f4_tail_in(&mut w);
    w.tick.running = false;
    assert!(is_protected(&w, victim), "victim remained within protection window on the tick kill_player landed");
    assert!(killed(&w, victim), "native_human::kill_player kills a protected player");
}

// battle/rules/hero_award.rs: accepting an open hero offer (via voluntary respawn)
// and the award swap path both kill a protected player.
#[test]
fn hero_award_offer_and_swap_land_while_protected() {
    use crate::battle::rules::hero_award::{self, HeroAssign, HeroAward, HeroSettings, HeroUnlock};
    let (mut w, _, vc, victim) = protected_player(10);
    let rifle = w.sim.strings.intern_str("inf_rifle");
    let hero_class = w.sim.strings.intern_str("inf_hero");
    w.sim.store.spawning.heroes = true;
    w.sim.store.spawning.characters = vec![vc];
    w.sim.store.spawning.teams = vec![
        SpawnTeam::default(),
        SpawnTeam::default(),
        SpawnTeam {
            characters: vec![vc],
            classes: vec![
                SpawnClass { name: rifle, hero: false, ..Default::default() },
                SpawnClass { name: hero_class, hero: true, ..Default::default() },
            ],
            ..Default::default()
        },
    ];
    let mut award = HeroAward::new(
        HeroSettings { unlock: HeroUnlock::Seconds(0), assign: HeroAssign::Best, respawn: Some(90) },
        1,
    );
    award.add_points(vc, 10);
    w.battle.hero_award = Some(award);
    hero_award::advance(&mut w);
    assert!(hero_award::offered_class(&w, vc).is_some(), "offer opens to the human");

    // Player clicks Respawn while spawn-protected to take the hero offer.
    assert!(is_protected(&w, victim), "human must be spawn-protected when respawning for hero offer");
    crate::players::commands::suicide(&mut w, victim);
    assert!(is_protected(&w, victim), "human remained within protection window on the tick respawn landed");
    assert!(killed(&w, victim), "respawn to take hero offer kills protected player");

    // Player spawns into the hero body; hero_award records them as the hero holder.
    let (hero_unit, _) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(hero_unit).unwrap().human = true;
    w.sim.store.unit.get_mut(hero_unit).unwrap().hero = true;
    w.sim.store.character.get_mut(vc).unwrap().unit = Some(hero_unit);
    w.sim.store.character.get_mut(vc).unwrap().hero = Some(true);
    hero_award::advance(&mut w);
    assert!(hero_award::offered_class(&w, vc).is_none(), "offer accepted and closed");
    assert_eq!(w.battle.hero_award.as_ref().unwrap().holder_of(2), Some(vc));

    // Also test the direct award swap kill path (ordered_damage_in in hero_award.rs).
    let (mut w2, _, bc, bot_unit) = protected_player(10);
    w2.sim.store.character.get_mut(bc).unwrap().human = false;
    w2.sim.store.unit.get_mut(bot_unit).unwrap().human = true;
    w2.sim.store.spawning.heroes = true;
    w2.sim.store.spawning.characters = vec![bc];
    w2.sim.store.spawning.teams = vec![
        SpawnTeam::default(),
        SpawnTeam::default(),
        SpawnTeam {
            characters: vec![bc],
            classes: vec![
                SpawnClass { name: w2.sim.strings.intern_str("inf_rifle"), hero: false, ..Default::default() },
                SpawnClass { name: w2.sim.strings.intern_str("inf_hero"), hero: true, ..Default::default() },
            ],
            ..Default::default()
        },
    ];
    let mut award2 = HeroAward::new(
        HeroSettings { unlock: HeroUnlock::Seconds(0), assign: HeroAssign::Best, respawn: Some(90) },
        1,
    );
    award2.add_points(bc, 10);
    w2.battle.hero_award = Some(award2);
    assert!(is_protected(&w2, bot_unit), "body must be spawn-protected when hero_award swap kill runs");
    hero_award::advance(&mut w2);
    assert!(is_protected(&w2, bot_unit), "body remained within protection window on swap tick");
    assert!(killed(&w2, bot_unit), "hero_award direct swap kill lands even on a protected body");
}

// vehicles/module/f2/live_seats.rs: destroying a ground vehicle kills its
// spawn-protected human crew member.
#[test]
fn ground_vehicle_destruction_kills_a_protected_human_crew() {
    let mut w = world();
    let (rider, _) = soldier(&mut w, 1.0);
    let (shooter, _) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(rider).unwrap().human = true;
    let vehicle = crewed_hull(&mut w, rider);
    prepare_tail(&mut w);
    f3::set_spawn_protection_in(&mut w.units, 10);
    f3::note_spawn_in(&mut w.units, rider.slot);

    assert!(is_protected(&w, rider), "rider must be spawn-protected when vehicle is destroyed");
    w.tick.running = true;
    f3::with_services_in(&mut w, |w, services| {
        crate::units::f3_hulls::mutate_in(w, vehicle, 200.0, Some(OrdnanceOwner::Unit(shooter)), services.unwrap());
    });
    w.tick.running = false;
    assert!(is_protected(&w, rider), "rider remained within protection window on vehicle destruction tick");
    assert!(!w.sim.store.vehicle.get(vehicle).unwrap().alive, "vehicle destroyed");
    assert!(killed(&w, rider), "destroyed ground vehicle kills its protected human crew");
    assert!(w.sim.store.unit.get(rider).unwrap().seat.is_none(), "seat lease vacated");
}

// battle/animated.rs & battle/f4_live.rs: Sarlacc / animated prop swallow kills
// a spawn-protected human player and reports death before removing the body.
#[test]
fn animated_prop_swallow_kills_and_removes_a_protected_player() {
    let (mut w, _, vc, victim) = protected_player(10);
    let prop_ref = Ref::new(0, 0);
    let mut birth = F4AnimatedBirth::default();
    birth.settings.root = [1.,0.,0.,0., 0.,1.,0.,0., 0.,0.,1.,0., 0.,0.,0.,1.];
    birth.state.root_world = birth.settings.root;
    birth.state.slot = 0.0;
    birth.state.r#loop = true;
    birth.state.pose = Some(PaPose { root: -1.0, q: vec![], t: vec![], w: vec![] });
    birth.state.victim = Some(PaVictim { unit: f64::from(victim.slot), generation: 0.0, grab: 0.0, since: 0.0 });
    w.sim.calls.result(F4AnimationSetup::WORDS, |row, heap| {
        F4AnimationSetup { prop: prop_ref, birth, body: None }.put(row, heap);
    });
    crate::battle::f4_live::f4_animated_birth_in(&mut w);
    let events = record(&mut w);

    assert!(is_protected(&w, victim), "victim must be spawn-protected when animated prop swallows them");
    live_step(&mut w, 1.0);
    w.tick.running = false;
    assert!(is_protected(&w, victim), "victim remained within protection window on swallow tick");
    tick(&mut w, 1.0 / 60.0);

    let after = w.sim.store.unit.get(victim).unwrap();
    assert!(after.combat.dead, "animated prop swallow kills a protected player");
    assert!(after.removed, "swallowed body is removed after dying");
    assert!(
        events.borrow().iter().any(|e| matches!(e, Event::UnitKilled { victim: Some(who), .. } if *who == vc)),
        "on_death ran before body removal: {:?}",
        events.borrow()
    );
}

// units/module.rs: death regions and water drowning bypass spawn protection.
#[test]
fn death_region_and_drowning_land_on_a_protected_player() {
    use crate::vehicles::native::MapRules;
    // Death region kills immediately.
    let (mut w, _, _, victim) = protected_player(10);
    let map_json = bfe_content::json::parse(
        r#"{"deathRegions":[{"name":"deathregion1","type":"sphere","size":[5,5,5],"center":[0,0,0]}]}"#,
    ).unwrap();
    w.fleet.map = Some(MapRules::from_json(&map_json, -100.0));
    assert!(is_protected(&w, victim), "victim must be spawn-protected in death region");
    f3::with_services_in(&mut w, |w, services| {
        crate::units::module::after_tick_owned_in(w, victim.slot, f64::NAN, 1.0 / 60.0, services);
    });
    assert!(is_protected(&w, victim), "victim remained within protection window on death-region tick");
    assert!(killed(&w, victim), "death region kills a protected player");

    // Deep water drowning hurts a protected player once underwater breath expires.
    let (mut w, _, _, victim) = protected_player(10);
    let water_json = bfe_content::json::parse(
        r#"{"water":{"cell":16,"offset":[0,0],"grid":4,"cells":[0]}}"#,
    ).unwrap();
    let mut rules = MapRules::from_json(&water_json, -100.0);
    rules.level = 5.0;
    w.fleet.map = Some(rules);
    if let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(victim).unwrap().soldier {
        body.position = [2.0, 0.0, 2.0];
    }
    w.sim.store.unit.get_mut(victim).unwrap().combat.pivot = [2.0, 1.5, 2.0];
    let before = w.sim.store.unit.get(victim).unwrap().combat.health;
    for _ in 0..10 {
        assert!(is_protected(&w, victim), "victim must remain spawn-protected while drowning");
        f3::with_services_in(&mut w, |w, services| {
            crate::units::module::after_tick_owned_in(w, victim.slot, 5.0, 1.0, services);
        });
    }
    assert!(is_protected(&w, victim), "victim remained within protection window after drowning ticks");
    let after = w.sim.store.unit.get(victim).unwrap();
    assert!(after.combat.health < before || after.combat.dead, "drowning hurts a protected player");
}

// units/damage.rs: fall collision damage, fall-kill velocity, and out-of-world
// bounds bypass spawn protection.
#[test]
fn fall_damage_and_out_of_world_land_on_a_protected_player() {
    // Fall collision damage.
    let (mut w, _, _, victim) = protected_player(10);
    if let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(victim).unwrap().soldier {
        body.collision_damage = 40.0;
    }
    assert!(is_protected(&w, victim), "victim must be spawn-protected on fall impact");
    f3::with_services_in(&mut w, |w, services| {
        crate::units::module::take_impacts_owned_in(w, victim.slot, services);
    });
    assert!(is_protected(&w, victim), "victim remained within protection window on fall impact tick");
    assert_eq!(w.sim.store.unit.get(victim).unwrap().combat.health, 60.0, "fall damage hurts a protected player");

    // Fall-kill velocity (< -60 m/s).
    let (mut w, _, _, victim) = protected_player(10);
    if let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(victim).unwrap().soldier {
        body.velocity = [0.0, -65.0, 0.0];
    }
    assert!(is_protected(&w, victim), "victim must be spawn-protected on fall-kill velocity");
    f3::with_services_in(&mut w, |w, services| {
        crate::units::module::take_impacts_owned_in(w, victim.slot, services);
    });
    assert!(is_protected(&w, victim), "victim remained within protection window on fall-kill tick");
    assert!(killed(&w, victim), "fall-kill velocity kills a protected player");

    // Out of world (y < -500).
    let (mut w, _, _, victim) = protected_player(10);
    if let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(victim).unwrap().soldier {
        body.position = [0.0, -550.0, 0.0];
    }
    assert!(is_protected(&w, victim), "victim must be spawn-protected when out of world");
    f3::with_services_in(&mut w, |w, services| {
        crate::units::module::take_impacts_owned_in(w, victim.slot, services);
    });
    assert!(is_protected(&w, victim), "victim remained within protection window on out-of-world tick");
    assert!(killed(&w, victim), "out-of-world position kills a protected player");
}

// battle/battlefield.rs, battle/leaving_swbf2.rs & battle/native_actions.rs:
// leaving-battlefield kill lands on a protected player in both 2004 and 2005.
#[test]
fn leaving_battlefield_kills_a_protected_player_in_both_games() {
    for event_driven in [false, true] {
        let mut w = world();
        let (victim, vc) = soldier(&mut w, 2.0);
        w.sim.store.unit.get_mut(victim).unwrap().human = true;
        w.sim.store.character.get_mut(vc).unwrap().human = true;
        w.sim.store.character.get_mut(vc).unwrap().out_of_bounds = -1.0;
        // Origin (victim) is outside the boundary (inside is x >= 4).
        prepare_tail_with_boundary(&mut w, BfConfig {
            polygons: vec![BfPolygon { edges: vec![[4.0, 0.0, -1.0, 0.0]] }],
        });
        if event_driven {
            let _ = record(&mut w);
        }
        f3::set_spawn_protection_in(&mut w.units, 10);
        f3::note_spawn_in(&mut w.units, victim.slot);
        // 2005 gives 6.5 s to return, 2004 gives 10 s; keep spawn protection active when it expires.
        let steps = if event_driven { 14 } else { 21 };
        for _ in 0..steps {
            assert!(
                is_protected(&w, victim),
                "victim must remain spawn-protected while leaving-battlefield timer runs (event_driven={event_driven})"
            );
            tick(&mut w, 0.5);
        }
        assert!(
            is_protected(&w, victim),
            "victim remained within protection window when leaving-battlefield kill landed (event_driven={event_driven})"
        );
        assert!(
            killed(&w, victim),
            "leaving battlefield kills a protected player (event_driven={event_driven})"
        );
    }
}

// battle/rules/hero_health.rs: hero lifetime exhaustion kills even a protected body.
#[test]
fn hero_lifetime_exhaustion_kills_a_protected_hero() {
    let (mut w, _, vc, victim) = protected_player(10);
    w.sim.store.character.get_mut(vc).unwrap().hero = Some(true);
    w.sim.store.spawning.characters = vec![vc];
    w.sim.store.unit.get_mut(victim).unwrap().combat.health = 5.0;
    assert!(is_protected(&w, victim), "victim must be spawn-protected when hero timer drains out");
    crate::battle::rules::hero_health::advance(&mut w, 1.0);
    assert!(is_protected(&w, victim), "victim remained within protection window on hero-timer tick");
    assert!(killed(&w, victim), "hero lifetime exhaustion kills a protected hero");
}

// units/module.rs: real Unit::spawn -> combat_reset arms spawn protection without
// manually calling note_spawn_in, and protection expires after exactly seconds * 60 ticks.
#[test]
fn unit_spawn_reset_arms_spawn_protection_for_combat_hits() {
    let mut w = world();
    let (source, _) = soldier(&mut w, 1.0);
    let (victim, _) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(victim).unwrap().human = true;
    w.sim.store.unit.get_mut(victim).unwrap().shapes = vec![HitShape::default(); 8];
    prepare_blast(&mut w);
    w.sim.calls.result(F3ImpactRules::WORDS, |r, h| F3ImpactRules { friendly_fire: true }.put(r, h));
    f3::f3_impact_rules_in(&mut w);
    prepare_tail(&mut w);
    f3::set_spawn_protection_in(&mut w.units, 5);
    f3::set_tick_in(&mut w.units, 1200);
    // Real Unit::spawn -> combat_reset notes the spawn tick.
    f3::with_services_in(&mut w, |w, services| {
        crate::units::module::lifecycle_owned_in(w, victim.slot, Some(([0.0, 0.0, 0.0], 0.0)), services);
    });
    let full = w.sim.store.unit.get(victim).unwrap().combat.health;
    // Tick 1499 (299 ticks after spawn): still protected from blast.
    f3::set_tick_in(&mut w.units, 1499);
    assert!(is_protected(&w, victim), "protected at tick 299");
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::blast_in(w, crate::store::DefId(0), [0.0; 3], OrdnanceOwner::Unit(source), services);
    });
    assert_eq!(w.sim.store.unit.get(victim).unwrap().combat.health, full, "protected at tick 299");
    // Tick 1500 (300 ticks after spawn): protection expired, blast hurts.
    f3::set_tick_in(&mut w.units, 1500);
    assert!(!is_protected(&w, victim), "unprotected at tick 300");
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::blast_in(w, crate::store::DefId(0), [0.0; 3], OrdnanceOwner::Unit(source), services);
    });
    let after = w.sim.store.unit.get(victim).unwrap();
    assert!(after.combat.health < full || after.combat.dead, "blast hurts once 300 ticks have passed");
}

// units/f3.rs & units/module.rs: taking an awarded hero (c.hero = Some(true)) does NOT arm a fresh
// spawn-protection window (protection is for a spawn at a post), and clears any prior entry on a
// reused unit slot; spawning an ordinary class at a post still arms protection.
#[test]
fn hero_take_does_not_arm_spawn_protection_while_post_spawn_does() {
    let mut w = world();
    let (source, _) = soldier(&mut w, 1.0);
    let (victim, vc) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(victim).unwrap().human = true;
    w.sim.store.unit.get_mut(victim).unwrap().shapes = vec![HitShape::default(); 8];
    w.sim.store.character.get_mut(vc).unwrap().human = true;
    prepare_blast(&mut w);
    w.sim.calls.result(F3ImpactRules::WORDS, |r, h| F3ImpactRules { friendly_fire: true }.put(r, h));
    f3::f3_impact_rules_in(&mut w);
    prepare_tail(&mut w);
    f3::set_spawn_protection_in(&mut w.units, 5);
    f3::set_tick_in(&mut w.units, 600);

    // Ordinary post spawn arms protection and stops a combat blast.
    w.sim.store.character.get_mut(vc).unwrap().hero = Some(false);
    f3::with_services_in(&mut w, |w, services| {
        f3::spawn_native_in(w, victim, vc, [0.0, 0.0, 0.0], 0.0, services.unwrap());
    });
    assert!(is_protected(&w, victim), "ordinary post spawn arms spawn protection");
    let full = w.sim.store.unit.get(victim).unwrap().combat.health;
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::blast_in(w, crate::store::DefId(0), [0.0; 3], OrdnanceOwner::Unit(source), services);
    });
    assert_eq!(w.sim.store.unit.get(victim).unwrap().combat.health, full, "post spawn blocks blast");

    // Taking an awarded hero on the same unit slot gets no fresh protection window.
    f3::set_tick_in(&mut w.units, 660);
    w.sim.store.character.get_mut(vc).unwrap().hero = Some(true);
    f3::with_services_in(&mut w, |w, services| {
        f3::spawn_native_in(w, victim, vc, [0.0, 0.0, 0.0], 0.0, services.unwrap());
    });
    assert!(w.sim.store.unit.get(victim).unwrap().hero, "awarded hero flag set on unit");
    assert!(!is_protected(&w, victim), "hero take must not receive a fresh spawn-protection window");
    let hero_full = w.sim.store.unit.get(victim).unwrap().combat.health;
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::blast_in(w, crate::store::DefId(0), [0.0; 3], OrdnanceOwner::Unit(source), services);
    });
    let after = w.sim.store.unit.get(victim).unwrap();
    assert!(after.combat.health < hero_full || after.combat.dead, "blast hurts an awarded hero immediately");
}
