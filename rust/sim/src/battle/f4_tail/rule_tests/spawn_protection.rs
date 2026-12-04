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

fn push_test_js(words: &mut Vec<f64>, strings: &mut crate::store::Strings, val: &crate::combat::defs::Js) {
    use crate::combat::defs::Js;
    match val {
        Js::Undefined => words.push(0.0),
        Js::Null => words.push(1.0),
        Js::Bool(false) => words.push(2.0),
        Js::Bool(true) => words.push(3.0),
        Js::Num(n) => {
            words.push(4.0);
            words.push(*n);
        }
        Js::Str(s) => {
            words.push(5.0);
            words.push(strings.intern_str(s).0 as f64);
        }
        Js::Arr(items) => {
            words.push(6.0);
            words.push(items.len() as f64);
            for item in items.iter() {
                push_test_js(words, strings, item);
            }
        }
        Js::Obj(obj) => {
            words.push(7.0);
            words.push(obj.fields.len() as f64);
            for (k, v) in &obj.fields {
                words.push(strings.intern_str(k).0 as f64);
                push_test_js(words, strings, v);
            }
        }
    }
}

fn register_test_weapon(w: &mut Root, id: u32, fields: Vec<(&str, crate::combat::defs::Js)>) {
    use crate::combat::defs::{Js, JsObj};
    use std::rc::Rc;
    let js = Js::Obj(Rc::new(JsObj {
        fields: fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect(),
        def: None,
    }));
    let mut words = Vec::new();
    push_test_js(&mut words, &mut w.sim.strings, &js);
    w.sim.calls.result(words.len(), |row, _| row.copy_from_slice(&words));
    crate::combat::module::cmb_weapon_in(w, id);
}

fn step_soldier_tick(w: &mut Root, unit: Ref<Unit>) {
    let info = UnitsPhaseUnit { unit: f64::from(unit.slot), ..Default::default() };
    f3::with_services_in(w, |w, services| {
        crate::units::module::tick_owned_in(
            w,
            &info,
            f64::NAN,
            1.0 / 60.0,
            crate::combat::combat::Edges::default(),
            services,
        );
    });
}

fn ready_weapon(def_id: u32, per_shot: f64) -> Weapon {
    Weapon {
        def: crate::store::DefId(def_id),
        clip: 1.0,
        reserve: 4.0,
        per_shot,
        heat: 0.0,
        wait: 0.0,
        throw_time: -1.0,
        ..Default::default()
    }
}

#[test]
fn on_foot_gun_throw_melee_and_deploy_each_end_spawn_protection_on_that_tick() {
    use crate::combat::defs::{Js, JsObj};
    use std::rc::Rc;

    let mut w = crate::battle::script::tests::combat_arena();
    let player = w.sim.store.unit.iter()
        .find(|(_, u)| u.team == 1.0 && u.alive && !u.dead && !u.removed)
        .unwrap().0;
    let enemy = w.sim.store.unit.iter()
        .find(|(_, u)| u.team == 2.0 && u.alive && !u.dead && !u.removed)
        .unwrap().0;
    w.sim.store.unit.get_mut(player).unwrap().human = true;
    w.sim.store.unit.get_mut(player).unwrap().hero = false;
    w.sim.store.unit.get_mut(player).unwrap().controller = None;

    // Reuse an existing prepared weapon-service slot (def id 1) sequentially for synthetic defs.
    let synth_def = 1u32;
    let blaster_def = w.sim.store.unit.get(player).unwrap().combat.weapons[0].def.0;

    let arm = |w: &mut Root, u: Ref<Unit>| {
        f3::set_tick_in(&mut w.units, 100);
        f3::set_spawn_protection_in(&mut w.units, 10);
        f3::note_spawn_in(&mut w.units, u.slot);
        let unit = w.sim.store.unit.get_mut(u).unwrap();
        unit.intent = Intent::default();
        unit.controls = Controls { pressed: vec![false, false], ..Default::default() };
        assert!(is_protected(w, u));
    };

    // 1. Firing primary blaster ends protection on that exact tick, and enemy damage lands immediately.
    arm(&mut w, player);
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.combat.weapons = vec![ready_weapon(blaster_def, 0.1)];
        u.combat.seen = vec![Seen::default(); u.combat.weapons.len()];
        u.combat.selected = [0.0, 0.0];
        u.controls.pressed = vec![true, false];
        u.intent.buttons[0] = 1.0;
    }
    step_soldier_tick(&mut w, player);
    assert!(!is_protected(&w, player), "firing primary weapon ends protection on that tick");
    let full = w.sim.store.unit.get(player).unwrap().combat.health;
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::burn_damage_in(
            w,
            player,
            25.0,
            Attacker::Unit(enemy),
            services,
            crate::combat::world::DamageKind::Hit,
        );
    });
    assert!(w.sim.store.unit.get(player).unwrap().combat.health < full, "enemy hit hurts right after player fires");

    // 2. Throwing a grenade with InitialSalvoDelay > 0 ends protection on the throw-start tick.
    let grenade_ord = Js::Obj(Rc::new(JsObj {
        fields: vec![("base".into(), Js::Str("grenade".into()))],
        def: None,
    }));
    register_test_weapon(&mut w, synth_def, vec![
        ("base", Js::Str("grenade".into())),
        ("channel", Js::Num(1.0)),
        ("RoundsPerClip", Js::Num(4.0)),
        ("InitialSalvoDelay", Js::Num(0.25)),
        ("ShotDelay", Js::Num(0.5)),
        ("ordnance", grenade_ord),
    ]);
    arm(&mut w, player);
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.combat.weapons = vec![ready_weapon(blaster_def, 0.1), ready_weapon(synth_def, 0.25)];
        u.combat.seen = vec![Seen::default(); u.combat.weapons.len()];
        u.combat.selected = [0.0, 0.0];
        u.controls.pressed = vec![false, true];
        u.intent.buttons[1] = 1.0;
    }
    step_soldier_tick(&mut w, player);
    assert!(!is_protected(&w, player), "throwing a grenade ends protection on the start tick");

    // 3. 2004 melee swing ends protection on the swing start tick.
    {
        use bfe_content::install::CollisionKernel;
        let (mut w2004, _, _, p2004) = protected_player(10);
        assert_eq!(w2004.movement.family(), GameFamily::Swbf1);
        let set = w2004.collision.fixed_set(0, &[], &[], 0.0);
        w2004.collision.world_statics(0, set);
        w2004.sim.calls.result(F3WeaponService::WORDS, |r, h| F3WeaponService::default().put(r, h));
        f3::f3_weapon_services_in(&mut w2004, 0, 1);
        register_test_weapon(&mut w2004, 0, vec![
            ("base", Js::Str("melee".into())),
            ("channel", Js::Num(0.0)),
            ("ShotDelay", Js::Num(0.4)),
        ]);
        {
            let u = w2004.sim.store.unit.get_mut(p2004).unwrap();
            u.shapes = vec![HitShape::default(); 8];
            if let UnitBody::Soldier(body) = &mut u.soldier {
                body.grounded = true;
                body.air = None;
            }
            let mut melee_weapon = ready_weapon(0, 0.0);
            melee_weapon.bottomless = true;
            melee_weapon.reserve = f64::INFINITY;
            melee_weapon.melee = Some(crate::gen::Melee { time: -1.0, index: 0.0, active: false });
            u.combat.weapons = vec![melee_weapon];
            u.combat.seen = vec![Seen::default(); 1];
            u.combat.selected = [0.0, 0.0];
            u.controls = Controls { pressed: vec![false, false], ..Default::default() };
            u.intent.buttons[0] = 1.0;
        }
        assert!(is_protected(&w2004, p2004));
        step_soldier_tick(&mut w2004, p2004);
        assert!(!is_protected(&w2004, p2004), "2004 melee swing ends protection on that tick");
    }

    // 4. Deploying an item (dispenser) ends protection on the deploy-start tick.
    let item_obj = Js::Obj(Rc::new(JsObj {
        fields: vec![("base".into(), Js::Str("powerupitem".into()))],
        def: None,
    }));
    register_test_weapon(&mut w, synth_def, vec![
        ("base", Js::Str("dispenser".into())),
        ("channel", Js::Num(1.0)),
        ("RoundsPerClip", Js::Num(4.0)),
        ("InitialSalvoDelay", Js::Num(0.25)),
        ("ShotDelay", Js::Num(0.5)),
        ("item", item_obj),
    ]);
    arm(&mut w, player);
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.combat.weapons = vec![ready_weapon(blaster_def, 0.1), ready_weapon(synth_def, 0.25)];
        u.combat.seen = vec![Seen::default(); u.combat.weapons.len()];
        u.combat.selected = [0.0, 0.0];
        u.controls.pressed = vec![false, true];
        u.intent.buttons[1] = 1.0;
    }
    step_soldier_tick(&mut w, player);
    assert!(!is_protected(&w, player), "deploying a dispenser item ends protection on that tick");

    // 5. Detonating a deployed detpack (TriggerAll) ends protection on that tick.
    assert_eq!(w.movement.family(), GameFamily::Swbf2);
    let mine_obj = Js::Obj(Rc::new(JsObj {
        fields: vec![("base".into(), Js::Str("mine".into()))],
        def: None,
    }));
    register_test_weapon(&mut w, synth_def, vec![
        ("base", Js::Str("detonator".into())),
        ("channel", Js::Num(1.0)),
        ("RoundsPerClip", Js::Num(4.0)),
        ("InitialSalvoDelay", Js::Num(0.25)),
        ("ShotDelay", Js::Num(0.5)),
        ("TriggerAll", Js::Num(1.0)),
        ("item", mine_obj),
    ]);
    arm(&mut w, player);
    let mine_base = w.sim.strings.intern_str("mine");
    let mut item_words = [0.0; 2 * crate::items::module::ITEM_FIELDS.len()];
    item_words[0] = 5.0;
    item_words[1] = f64::from(mine_base.0);
    w.sim.calls.result(item_words.len(), |row, _| row.copy_from_slice(&item_words));
    crate::items::module::items_def_in(&mut w, 0);
    let det_name = w.sim.strings.intern_str("test_detpack");
    let owned_key = w.sim.strings.intern_str("test_detpack:owned");
    let unit_key = F3UnitKey::of(player, w.sim.store.unit.get(player).unwrap());
    crate::units::f3::items_in(&mut w.units).bind(
        &mut w.sim,
        F3DispenserBinding {
            key: unit_key,
            weapon: crate::store::DefId(synth_def),
            level: 0,
            name: det_name,
            owned_key,
        },
    );
    let mine_ref = w.sim.store.item.insert(Item {
        def: crate::store::DefId(0),
        mine: true,
        gone: Some(false),
        team: 1.0,
        owner: ItemOwner::Unit(player),
        ..Default::default()
    });
    w.sim.store.items.owned.set(owned_key, vec![mine_ref]);
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.combat.weapons = vec![ready_weapon(blaster_def, 0.1), ready_weapon(synth_def, 0.25)];
        u.combat.seen = vec![Seen::default(); u.combat.weapons.len()];
        u.combat.selected = [0.0, 0.0];
        u.controls.pressed = vec![false, true];
        u.intent.buttons[1] = 1.0;
    }
    step_soldier_tick(&mut w, player);
    assert_eq!(w.sim.store.item.get(mine_ref).unwrap().gone, Some(true), "detpack detonated");
    assert!(!is_protected(&w, player), "detonating a deployed detpack ends protection on that tick");
}

#[test]
fn moving_jumping_rolling_reloading_weapon_switch_and_vehicle_entry_keep_spawn_protection() {
    use crate::combat::defs::Js;

    let mut w = crate::battle::script::tests::combat_arena();
    let player = w.sim.store.unit.iter()
        .find(|(_, u)| u.team == 1.0 && u.alive && !u.dead && !u.removed)
        .unwrap().0;
    let enemy = w.sim.store.unit.iter()
        .find(|(_, u)| u.team == 2.0 && u.alive && !u.dead && !u.removed)
        .unwrap().0;
    w.sim.store.unit.get_mut(player).unwrap().human = true;
    w.sim.store.unit.get_mut(player).unwrap().hero = false;
    w.sim.store.unit.get_mut(player).unwrap().controller = None;
    let rifle_def = 1u32;
    register_test_weapon(&mut w, rifle_def, vec![
        ("base", Js::Str("cannon".into())),
        ("channel", Js::Num(0.0)),
        ("RoundsPerClip", Js::Num(10.0)),
        ("ReloadTime", Js::Num(1.5)),
        ("ShotDelay", Js::Num(0.1)),
    ]);
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        let mut w0 = ready_weapon(rifle_def, 0.1);
        w0.clip = 0.5;
        let w1 = ready_weapon(rifle_def, 0.1);
        u.combat.weapons = vec![w0, w1];
        u.combat.seen = vec![Seen::default(); 2];
        u.combat.selected = [0.0, 0.0];
        u.controls = Controls { pressed: vec![false, false], ..Default::default() };
    }
    f3::set_tick_in(&mut w.units, 100);
    f3::set_spawn_protection_in(&mut w.units, 10);
    f3::note_spawn_in(&mut w.units, player.slot);
    assert!(is_protected(&w, player));

    // 1. Moving and aiming.
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.intent = Intent { forward: 1.0, right: 0.5, ..Default::default() };
        if let UnitBody::Soldier(s) = &mut u.soldier {
            s.aim_yaw += 0.4;
        }
    }
    step_soldier_tick(&mut w, player);
    assert!(is_protected(&w, player), "moving and aiming keep protection");

    // 2. Reloading (while standing unblocked).
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.combat.weapons[0].clip = 0.5;
        u.combat.weapons[0].reserve = 2.0;
        u.combat.weapons[0].reload_left = 0.0;
        u.intent = Intent { reload: true, ..Default::default() };
    }
    step_soldier_tick(&mut w, player);
    assert!(w.sim.store.unit.get(player).unwrap().combat.weapons[0].reloading(), "reload actually started");
    assert!(is_protected(&w, player), "reloading keeps protection");

    // 3. Changing weapon (clear reload so NextPrimary switches to slot 1).
    {
        let u = w.sim.store.unit.get_mut(player).unwrap();
        u.combat.weapons[0].reload_left = 0.0;
        u.intent = Intent { next_primary: true, ..Default::default() };
    }
    step_soldier_tick(&mut w, player);
    assert_eq!(w.sim.store.unit.get(player).unwrap().combat.selected[0], 1.0, "primary weapon switched");
    assert!(is_protected(&w, player), "changing weapon keeps protection");

    // 4. Jumping.
    w.sim.store.unit.get_mut(player).unwrap().intent = Intent { jump: true, ..Default::default() };
    step_soldier_tick(&mut w, player);
    assert!(is_protected(&w, player), "jumping keeps protection");

    // 5. Rolling / diving (crouch + lateral move in 2004).
    w.sim.store.unit.get_mut(player).unwrap().intent = Intent { right: 1.0, crouch: true, ..Default::default() };
    step_soldier_tick(&mut w, player);
    assert!(is_protected(&w, player), "rolling keeps protection");

    // 6. Entering a vehicle without firing keeps protection.
    let (mut vw, _, _, rider) = protected_player(10);
    let vehicle = crewed_hull(&mut vw, rider);
    vw.sim.store.vehicles.vehicles.push(vehicle);
    let birth = FfBirth {
        hull: vehicle,
        life: 1.0,
        seats: vec![FfSeatBirth { weapons: vec![] }],
        ..Default::default()
    };
    vw.sim.calls.result(FfBirth::WORDS, |row, heap| birth.put(row, heap));
    crate::vehicles::module::f2::firing::live::f2_firing_adopt_in(&mut vw);
    crate::vehicles::module::f2::live_seats::reserve_unit_slots_in(&mut vw, 4);
    // Unseat rider cleanly, then board via real live_seats::command_in(Board).
    let old_lease = vw.sim.store.unit.get(rider).unwrap().seat.unwrap();
    vw.sim.store.unit.get_mut(rider).unwrap().seat = None;
    vw.sim.store.unit.get_mut(rider).unwrap().network_human = Some(true);
    vw.sim.store.vehicle.get_mut(vehicle).unwrap().seats[0].lease = None;
    vw.sim.store.seat_lease.remove(old_lease);
    let unit_life = vw.sim.store.unit.get(rider).unwrap().generation;
    let hull_life = vw.sim.store.vehicle.get(vehicle).unwrap().target_generation;
    let res = crate::vehicles::module::f2::live_seats::command_in(
        &mut vw,
        F2SeatCommand {
            op: F2SeatOp::Board,
            unit: Some(rider),
            unit_life,
            hull: Some(vehicle),
            hull_life,
            index: 0.0,
            ..Default::default()
        },
    );
    assert!(res.accepted && vw.sim.store.unit.get(rider).unwrap().seat.is_some(), "player boarded vehicle");
    assert!(is_protected(&vw, rider), "entering a vehicle without firing keeps protection");

    // Enemy hit is still blocked after all non-ending actions.
    let full = w.sim.store.unit.get(player).unwrap().combat.health;
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::burn_damage_in(
            w,
            player,
            25.0,
            Attacker::Unit(enemy),
            services,
            crate::combat::world::DamageKind::Hit,
        );
    });
    assert_eq!(w.sim.store.unit.get(player).unwrap().combat.health, full, "protection still blocks enemy hits");
}

#[test]
fn vehicle_seat_and_turret_fire_end_spawn_protection_while_bots_are_unaffected() {
    use crate::combat::defs::Js;
    use crate::vehicles::module::f2::{firing, live_seats};

    // --- Part A: Ground vehicle seat fire (human clears protection; bot leaves human untouched) ---
    let mut w = world();
    let (human, _) = soldier(&mut w, 1.0);
    let (bot, _) = soldier(&mut w, 1.0);
    w.sim.store.unit.get_mut(human).unwrap().human = true;
    w.sim.store.unit.get_mut(bot).unwrap().human = false;
    register_test_weapon(&mut w, 0, vec![
        ("base", Js::Str("cannon".into())),
        ("ShotDelay", Js::Num(0.1)),
        ("RoundsPerClip", Js::Num(10.0)),
    ]);
    let vehicle = {
        use crate::vehicles::module::{self as fleet, f2};
        let name = w.sim.strings.intern_str("armed_carrier");
        let class = w.sim.strings.intern_str("{}");
        let pads = w.sim.strings.intern_str("[{}]");
        fleet::veh_class_in(&mut w, name.0, class.0, 0.0);
        w.sim.store.vehicles.slots.push(SpawnSlot::default());
        f2::f2_init_in(&mut w, pads.0, 0.0, 0.0);
        let v = w.sim.store.vehicle.insert(Vehicle {
            name, alive: true, team: Some(1.0), health: 100.0, max_health: 100.0, target_generation: 1.0,
            seats: vec![VehicleSeat::default()], seat_views: vec![SeatView::default()], seat_leases: vec![SeatLeaseView::default()], ..Default::default()
        });
        let pack = br#"{"models":{"frame":{"parts":[],"bones":[]}},"collision":{"frame":{}},"classes":{"armed_carrier":{"model":"frame","seats":[{"weapons":[{}]}]}}}"#;
        let bytes = fleet::veh_bytes_in(&mut w, (pack.len().next_multiple_of(4)) as u32).unwrap();
        bytes[..pack.len()].copy_from_slice(pack);
        assert_eq!(fleet::veh_pack_in(&mut w, pack.len() as u32, 0, 0, 0), 1);
        let (pose, _) = fleet::new_pose_in(&mut w, "armed_carrier").unwrap();
        let words = crate::vehicles::posing::pull_len(&pose) as u32;
        fleet::veh_input_in(&mut w, words);
        assert_eq!(fleet::veh_pull_in(&mut w, v.slot, 1.0, words, 0), 1);
        f2::f2_register_in(&mut w, v.slot, v.gen, 0);
        let id = w.sim.store.units.list.len() as u32;
        let member = Member::VehicleTarget(Ref::new(id, 0));
        w.sim.store.units.list.push(member);
        w.sim.calls.result(F3HullSetup::WORDS, |r, h| F3HullSetup { hull: v, member: Some(member), ..Default::default() }.put(r, h));
        crate::units::f3_hulls::f3_hull_in(&mut w);
        w.sim.calls.result(SeatHullFacts::WORDS, |r, h| SeatHullFacts {
            vehicle: v, weapons: vec![1.0], turret_nodes: vec![false], ..Default::default()
        }.put(r, h));
        f2::live_seats::f2_seats_adopt_in(&mut w, 0);
        let lease = w.sim.store.seat_lease.insert(SeatLease {
            vehicle: Some(v), unit: Some(human), team: 1.0, ..Default::default()
        });
        w.sim.store.unit.get_mut(human).unwrap().seat = Some(lease);
        w.sim.store.vehicle.get_mut(v).unwrap().seats[0].lease = Some(lease);
        v
    };
    w.sim.store.vehicles.vehicles.push(vehicle);
    w.sim.store.vehicle.get_mut(vehicle).unwrap().seat_leases[0] = SeatLeaseView {
        unit: Nullable::Value(human),
        human: Some(false),
        ..Default::default()
    };
    let birth = FfBirth {
        hull: vehicle,
        life: 1.0,
        seats: vec![FfSeatBirth {
            weapons: vec![FfWeaponBirth {
                state: ready_weapon(0, 0.1),
                ordnance: None,
                tow: false,
                range: 40.0,
                cable_length: 0.0,
                channel: 0.0,
                weapon_node: -1.0,
                fallback_node: -1.0,
                emitter_node: -1.0,
                emitter_aimer: -1.0,
                ..Default::default()
            }],
        }],
        ..Default::default()
    };
    w.sim.calls.result(FfBirth::WORDS, |row, heap| birth.put(row, heap));
    firing::live::f2_firing_adopt_in(&mut w);
    prepare_tail(&mut w);

    f3::set_tick_in(&mut w.units, 100);
    f3::set_spawn_protection_in(&mut w.units, 10);
    f3::note_spawn_in(&mut w.units, human.slot);
    let lease = w.sim.store.vehicle.get(vehicle).unwrap().seats[0].lease.unwrap();

    // Seated without firing keeps protection.
    w.sim.store.seat_lease.get_mut(lease).unwrap().input.pressed = vec![false];
    w.sim.store.seat_lease.get_mut(lease).unwrap().input.held = vec![false];
    f3::with_services_in(&mut w, |w, services| {
        firing::live::step_in(w, 1.0 / 60.0, 1.0, services);
    });
    assert!(is_protected(&w, human), "sitting in vehicle without firing keeps protection");

    // Firing from vehicle seat ends human's protection on that exact tick.
    w.sim.store.seat_lease.get_mut(lease).unwrap().input.pressed = vec![true];
    w.sim.store.seat_lease.get_mut(lease).unwrap().input.held = vec![true];
    f3::with_services_in(&mut w, |w, services| {
        firing::live::step_in(w, 1.0 / 60.0, 1.0, services);
    });
    assert!(!is_protected(&w, human), "firing from a vehicle seat ends protection on that tick");

    // Bot firing from vehicle seat never gets protection and never clears a protected human.
    f3::note_spawn_in(&mut w.units, human.slot);
    f3::note_spawn_in(&mut w.units, bot.slot);
    assert!(is_protected(&w, human) && !is_protected(&w, bot));
    w.sim.store.vehicle.get_mut(vehicle).unwrap().seat_leases[0].unit = Nullable::Value(bot);
    w.sim.store.seat_lease.get_mut(lease).unwrap().unit = Some(bot);
    w.sim.store.seat_lease.get_mut(lease).unwrap().input.pressed = vec![true];
    w.sim.store.seat_lease.get_mut(lease).unwrap().input.held = vec![true];
    for _ in 0..8 {
        f3::with_services_in(&mut w, |w, services| {
            firing::live::step_in(w, 1.0 / 60.0, 1.0, services);
        });
    }
    assert!(is_protected(&w, human), "bot firing vehicle weapon does not clear human protection");
    assert!(!is_protected(&w, bot), "bot never gets spawn protection");

    // --- Part B: Manned stationary turret fire ---
    let mut tw = crate::battle::script::tests::combat_arena();
    let team1: Vec<Ref<Unit>> = tw.sim.store.unit.iter()
        .filter(|(_, u)| u.team == 1.0 && u.alive && !u.dead && !u.removed)
        .map(|(r, _)| r)
        .collect();
    let gunner = team1[0];
    let bot_gunner = team1[1];
    tw.sim.store.unit.get_mut(gunner).unwrap().human = true;
    tw.sim.store.unit.get_mut(gunner).unwrap().hero = false;
    tw.sim.store.unit.get_mut(bot_gunner).unwrap().human = false;
    let turret_weapon_def = 55u32;
    register_test_weapon(&mut tw, turret_weapon_def, vec![
        ("base", Js::Str("cannon".into())),
        ("ShotDelay", Js::Num(0.05)),
        ("RoundsPerClip", Js::Num(10.0)),
    ]);
    let ord_def = crate::store::DefId(0);
    let turret = Ref::new(0, 1);
    let mut birth = F2TurretBirth {
        life: 1.0,
        turret: PcTurret {
            turret,
            alive: true,
            weapon: true,
            ..Default::default()
        },
        weapon: Some(ready_weapon(turret_weapon_def, 0.1)),
        ordnance: Some(ord_def),
        ..Default::default()
    };
    birth.settings.matrix = [1.,0.,0.,0., 0.,1.,0.,0., 0.,0.,1.,0., 0.,0.,0.,1.];
    tw.sim.calls.result(F2TurretBirth::WORDS, |row, heap| birth.put(row, heap));
    live_seats::f2_turret_adopt_in(&mut tw);

    let turret_idx = tw.fleet.seats_owner().crews.turrets.len() - 1;
    let t_lease = tw.sim.store.seat_lease.insert(SeatLease {
        turret: Some(turret),
        unit: Some(gunner),
        team: 1.0,
        generation: tw.sim.store.unit.get(gunner).unwrap().generation,
        input: SeatInput {
            held: vec![false, false],
            pressed: vec![false, false],
            ..Default::default()
        },
        ..Default::default()
    });
    tw.sim.store.turret_seats.leases.push(t_lease);
    tw.sim.store.unit.get_mut(gunner).unwrap().seat = Some(t_lease);
    {
        let mount = &mut tw.fleet.seats_owner().crews.turrets[turret_idx];
        mount.lease = Some(t_lease);
        mount.gunner = Some(gunner.slot);
    }

    f3::set_tick_in(&mut tw.units, 100);
    f3::set_spawn_protection_in(&mut tw.units, 10);
    f3::note_spawn_in(&mut tw.units, gunner.slot);

    // Manning turret without firing keeps protection.
    tw.sim.store.unit.get_mut(gunner).unwrap().intent.buttons = [0.0, 0.0];
    f3::with_services_in(&mut tw, |w, services| {
        live_seats::turret_tick_in(w, 1.0 / 60.0, services);
    });
    assert!(is_protected(&tw, gunner), "manning turret without firing keeps protection");

    // Firing from manned turret ends human's protection on that exact tick.
    tw.sim.store.unit.get_mut(gunner).unwrap().intent.buttons = [1.0, 0.0];
    f3::with_services_in(&mut tw, |w, services| {
        live_seats::turret_tick_in(w, 1.0 / 60.0, services);
    });
    assert!(!is_protected(&tw, gunner), "firing from a manned turret ends protection on that tick");

    // Bot firing the turret leaves the protected human untouched.
    f3::note_spawn_in(&mut tw.units, gunner.slot);
    f3::note_spawn_in(&mut tw.units, bot_gunner.slot);
    tw.sim.store.seat_lease.get_mut(t_lease).unwrap().unit = Some(bot_gunner);
    tw.sim.store.seat_lease.get_mut(t_lease).unwrap().generation = tw.sim.store.unit.get(bot_gunner).unwrap().generation;
    tw.sim.store.unit.get_mut(bot_gunner).unwrap().seat = Some(t_lease);
    tw.fleet.seats_owner().crews.turrets[turret_idx].gunner = Some(bot_gunner.slot);
    tw.sim.store.unit.get_mut(bot_gunner).unwrap().intent.buttons = [1.0, 0.0];
    for _ in 0..5 {
        f3::with_services_in(&mut tw, |w, services| {
            live_seats::turret_tick_in(w, 1.0 / 60.0, services);
        });
    }
    assert!(is_protected(&tw, gunner), "bot turret fire leaves protected human untouched");
    assert!(!is_protected(&tw, bot_gunner), "bot never gets spawn protection");
}
