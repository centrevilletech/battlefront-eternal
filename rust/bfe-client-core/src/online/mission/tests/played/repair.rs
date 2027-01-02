//! End-to-end 2004 fusion cutter proofs across all four playable pilot classes,
//! online (including a second player watching) and solo (Instant Action), and
//! across vehicles (including mismatched pad/list indices like Bespin Platforms),
//! turrets, and supply droids (`powerupstation`).
use super::*;
use crate::{
    local::{context::Native, launch, options::Options, publication::Publication, runtime::Runtime, thread::PublicationSlot},
    online::{first_person, hud::Hud, hud_feed::RepairLock, replicas::presented::RepairShots},
};
use std::path::PathBuf;

const RTT: f64 = 85.;

fn root() -> PathBuf {
    PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"))
}

fn step_both(battle: &mut SteppedBattle, command: ClientCommand, look: ClientLook) {
    for c in &mut battle.clients {
        c.receiver.publications.clear();
    }
    battle.step_with_rtt(Some(RTT), |i, _| {
        if i == 0 { (command.clone(), look.clone()) } else { Default::default() }
    });
    for c in &mut battle.clients {
        c.sender.preview(&c.receiver);
        c.replay.frame(&c.receiver, &c.sender);
    }
}

fn stand(battle: &mut SteppedBattle, client: usize, feet: [f64; 3], yaw: f64, pitch: f64) {
    let own = battle.clients[client].receiver.own;
    let slot = own.id as u32;
    let soldier = server_soldier(&battle.host, slot).expect("living soldier");
    assert_eq!(soldier.generation, own.generation);
    assert!(battle.host.context.owned(|w| w.probe_stand(slot, feet, yaw, 0, None)).unwrap());
    battle.clients[client].sender.yaw = yaw;
    battle.clients[client].sender.pitch = pitch;
}

fn build_repair_hud(defs: &bfe_content::defs::Defs, content: &bfe_content::battle::Battle) -> Hud {
    let mut max_health = vec![0.; defs.registry.classes.len() + 1];
    let mut target_icons = vec![0u32; defs.registry.classes.len() + 1];
    for vehicle in &defs.vehicles {
        let Some(id) = vehicle.registry_id else { continue };
        let settings = vehicle.record.get("settings").unwrap_or(&vehicle.record);
        max_health[id as usize] = bfe_content::odf::num(settings.get("MaxHealth"), 1000.);
        target_icons[id as usize] = 100 + id as u32;
    }
    let live = bfe_sim::world::admit::rows::props::live_sources(content);
    let mut buildings = vec![(f64::INFINITY, 0u32); live.len()];
    for prop in &defs.props {
        let Some(building) = live.iter().position(|s| *s == prop.index) else { continue };
        let settings = prop.record.get("settings").unwrap_or(&prop.record);
        let icon = if settings.get("HealthTexture").and_then(bfe_content::Value::as_str).is_some_and(|s| !s.is_empty()) {
            200 + building as u32
        } else {
            0
        };
        buildings[building] = (bfe_content::odf::num(settings.get("MaxHealth"), f64::INFINITY), icon);
    }
    Hud::test_repair_hud(max_health, target_icons, buildings, 999)
}

fn spawn_pilot_and_watcher(entry: &str, pilot_class: &str) -> (SteppedBattle, Hud) {
    let content_root = root();
    let mut battle = SteppedBattle::start(&content_root, entry, "off");
    let query = bfe_server::config::query_for_rotation(entry, "off").unwrap();
    let map_q = bfe_content::mission::Query::parse(&query);
    let (mut loader, map) = bfe_content_native::loader::Loader::for_map(&content_root, map_q.get("map"));
    (loader.compressed, loader.max_texture_size) = (false, 4096);
    let loaded = loader.load_for_family(GameFamily::Swbf1, map, &query).unwrap();
    let hud = build_repair_hud(&battle.host.defs, &loaded.content.battle);

    let i0 = battle.join(&content_root, entry, "off", "repairer", false, false, RTT / 2., false);
    battle.clients[i0].up_ms = RTT / 2.;
    battle.clients[i0].sender.auto_spawn = false;
    let i1 = battle.join(&content_root, entry, "off", "watcher", true, true, RTT / 2., false);
    battle.clients[i1].up_ms = RTT / 2.;

    let pilot_def = battle
        .host
        .defs
        .classes
        .iter()
        .find(|c| battle.host.defs.names.text(c.name).eq_ignore_ascii_case(pilot_class))
        .unwrap_or_else(|| panic!("{entry}: missing pilot class def {pilot_class}"));
    let teams = loaded.content.battle.world.get("mission").and_then(|m| m.get("teams"));
    let team = (1u8..=2)
        .find(|&t| {
            teams
                .and_then(|ts| ts.get(&t.to_string()))
                .and_then(|entry| entry.get("classes"))
                .and_then(bfe_content::Value::as_array)
                .is_some_and(|classes| {
                    classes.iter().any(|row| {
                        row.at(0)
                            .and_then(bfe_content::Value::as_str)
                            .is_some_and(|name| name.eq_ignore_ascii_case(pilot_class))
                    })
                })
        })
        .unwrap_or_else(|| panic!("{entry}: {pilot_class} not listed in mission teams"));
    let class_id = usize::from(pilot_def.registry_id.expect("registered pilot class"));
    let posts = battle.host.defs.registry.posts.clone();
    let team_post = battle
        .host
        .context
        .owned(|w| {
            let mut found = None;
            w.post_census(|name, t, _, active| {
                if active && t == f64::from(team) && found.is_none() {
                    let s = String::from_utf16_lossy(name);
                    if let Some(id) = posts.iter().position(|p| p.eq_ignore_ascii_case(&s)) {
                        found = Some(id + 1);
                    }
                }
            });
            found
        })
        .unwrap()
        .unwrap_or_else(|| panic!("{entry}: no active team-{team} command post"));

    let (mut team_sent, mut spawn_sent) = (false, false);
    for _ in 0..900 {
        step_both(&mut battle, Default::default(), Default::default());
        if battle.clients[0].receiver.has_player_state() && !battle.clients[0].receiver.own.alive {
            let SteppedClient { receiver, sender, .. } = &mut battle.clients[0];
            if receiver.own.team != team {
                if !team_sent {
                    sender.request_team(receiver, team);
                    team_sent = true;
                }
            } else if !spawn_sent {
                sender.request_spawn(receiver, team, class_id, team_post);
                spawn_sent = true;
            }
        }
        if battle.clients.iter().all(|c| c.receiver.own.alive && c.replay.body.is_some()) {
            assert_eq!(battle.clients[0].receiver.own.class, class_id, "{entry}: spawned wrong class");
            for _ in 0..30 {
                step_both(&mut battle, Default::default(), Default::default());
            }
            return (battle, hud);
        }
    }
    panic!(
        "{entry}: repairer ({pilot_class}, team={team}, class_id={class_id}, post={team_post}) and watcher failed to spawn: c0=(alive={}, team={}, class={}, corr={}), c1=(alive={}, corr={})",
        battle.clients[0].receiver.own.alive,
        battle.clients[0].receiver.own.team,
        battle.clients[0].receiver.own.class,
        battle.clients[0].receiver.corrections,
        battle.clients[1].receiver.own.alive,
        battle.clients[1].receiver.corrections,
    );
}

fn select_fusion_cutter(battle: &mut SteppedBattle) -> (usize, usize, f64) {
    for _ in 0..4 {
        let found = {
            let defs = &battle.host.defs;
            let selected = battle.clients[0].replay.selected()[1] as usize;
            battle
                .clients[0]
                .replay
                .weapons()
                .filter_map(|w| {
                    let def_idx = w.def.0.checked_sub(1)? as usize;
                    let rec = &defs.weapons.get(def_idx)?.record;
                    (rec.get("channel")?.as_f64()? == 1.).then_some((def_idx, rec))
                })
                .nth(selected)
                .and_then(|(def_idx, rec)| {
                    (rec.get("base").and_then(bfe_content::Value::as_str) == Some("repair")).then(|| {
                        let reg_id = usize::from(defs.weapons[def_idx].registry_id.expect("registered cutter"));
                        let delay = rec.get("ShotDelay").and_then(bfe_content::Value::as_f64).unwrap_or(0.5);
                        (def_idx, reg_id, delay)
                    })
                })
        };
        if let Some(found) = found {
            return found;
        }
        step_both(battle, ClientCommand { actions: 1 << ClientAction::NextSecondary as u8, ..Default::default() }, Default::default());
        for _ in 0..20 {
            step_both(battle, Default::default(), Default::default());
        }
    }
    panic!("pilot has no secondary fusion cutter");
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShotEvent<'a> {
    kind: &'a str,
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    mount_id: u32,
    #[serde(default)]
    weapon_id: usize,
    #[serde(default)]
    repair: bool,
}

fn aim_at(feet: [f64; 3], target: [f64; 3]) -> (f64, f64) {
    let dx = target[0] - feet[0];
    let dz = target[2] - feet[2];
    let dy = target[1] - (feet[1] + 1.65);
    let yaw = dx.atan2(dz);
    let pitch = dy.atan2(dx.hypot(dz).max(1e-3)).clamp(-0.6, 0.6);
    (yaw, pitch)
}

fn place_near(context: &bfe_sim::abi::context::Context, target: [f64; 3], reach: f64) -> ([f64; 3], f64, f64, f64) {
    (0..8)
        .find_map(|side| {
            let angle = f64::from(side) * std::f64::consts::FRAC_PI_4;
            let cand = [target[0] - reach * angle.sin(), target[1], target[2] - reach * angle.cos()];
            let floor = context.owned(|w| w.probe_floor(cand)).unwrap()?;
            let feet = [cand[0], floor, cand[2]];
            let eye = [feet[0], feet[1] + 1.6, feet[2]];
            if context.owned(|w| w.probe_blast_blocked(eye, target)).unwrap() {
                return None;
            }
            let (yaw, pitch) = aim_at(feet, target);
            Some((feet, yaw, pitch, angle))
        })
        .unwrap_or_else(|| {
            let feet = [target[0] - reach, target[1], target[2]];
            let (yaw, pitch) = aim_at(feet, target);
            (feet, yaw, pitch, std::f64::consts::FRAC_PI_2)
        })
}

fn candidate_spots(context: &bfe_sim::abi::context::Context, target: [f64; 3], radius: f64) -> Vec<([f64; 3], f64, f64, f64)> {
    let mut out = Vec::new();
    for extra in [1.0, 1.8, 0.4] {
        let reach = (radius + extra).max(2.0);
        for side in 0..8 {
            let angle = f64::from(side) * std::f64::consts::FRAC_PI_4;
            let cand = [target[0] - reach * angle.sin(), target[1], target[2] - reach * angle.cos()];
            let Some(floor) = context.owned(|w| w.probe_floor(cand)).unwrap() else { continue };
            let feet = [cand[0], floor, cand[2]];
            let (yaw, pitch) = aim_at(feet, target);
            out.push((feet, yaw, pitch, angle));
        }
    }
    if out.is_empty() {
        out.push(place_near(context, target, (radius + 1.0).max(2.0)));
    }
    out
}

fn verify_pilot_online(entry: &str, pilot_class: &str, vehicle_class: &str, expect_pad_mismatch: bool) {
    let (mut battle, mut hud) = spawn_pilot_and_watcher(entry, pilot_class);
    let (cutter_def, cutter_reg_id, shot_delay) = select_fusion_cutter(&mut battle);
    let gun_ids: Vec<usize> = battle.host.defs.weapons.iter().map(|w| w.registry_id.map_or(0, usize::from)).collect();

    let vehicle_slot = battle
        .host
        .context
        .owned(|w| {
            let mut found = None;
            w.vehicle_positions(|slot, name, alive, _, _| {
                if alive && name.iter().copied().eq(vehicle_class.encode_utf16()) {
                    found.get_or_insert(slot);
                }
            });
            found
        })
        .unwrap()
        .unwrap_or_else(|| panic!("{entry}: no live {vehicle_class}"));
    let (target_id, max_health, pos, radius, vehicles_idx, pad_slot) = battle
        .host
        .context
        .owned(|w| w.probe_damage_vehicle(vehicle_slot, 0.25))
        .unwrap()
        .expect("damaged vehicle");
    if expect_pad_mismatch {
        assert_ne!(vehicles_idx, pad_slot, "{entry} {vehicle_class}: expected mismatched vehicles_idx vs pad_slot");
    }

    // Place the pilot facing the damaged vehicle within LockOnRange, and the second player watching.
    let mut placed = None;
    for (feet, yaw, pitch, angle) in candidate_spots(&battle.host.context, pos, radius) {
        stand(&mut battle, 0, feet, yaw, pitch);
        for _ in 0..24 {
            step_both(&mut battle, Default::default(), Default::default());
            hud.test_feed_frame(&battle.clients[0].receiver);
        }
        if hud.test_repair_lock(&battle.clients[0].receiver) == Some(RepairLock::Vehicle(target_id as usize)) {
            placed = Some((feet, angle));
            break;
        }
    }
    let (feet, angle) = placed.unwrap_or_else(|| {
        panic!(
            "{entry} {pilot_class} ({vehicle_class}): could not acquire repair lock on vehicle target_id={target_id} center={pos:?} radius={radius} lock={:?}",
            hud.test_repair_lock(&battle.clients[0].receiver),
        )
    });
    let watch = [feet[0] + 4.5 * angle.cos(), feet[1], feet[2] - 4.5 * angle.sin()];
    let watch_floor = battle.host.context.owned(|w| w.probe_floor(watch)).unwrap().unwrap_or(feet[1]);
    let watch = [watch[0], watch_floor, watch[2]];
    let (watch_yaw, watch_pitch) = aim_at(watch, [feet[0], feet[1] + 1.4, feet[2]]);
    stand(&mut battle, 1, watch, watch_yaw, watch_pitch);
    // Reset vehicle health to 20% after positioning so any setup-time regen does not skew the initial bar.
    battle.host.context.owned(|w| w.probe_damage_vehicle(vehicle_slot, 0.20)).unwrap().expect("re-damaged vehicle");
    for _ in 0..15 {
        step_both(&mut battle, Default::default(), Default::default());
        hud.test_feed_frame(&battle.clients[0].receiver);
    }

    let mut watcher_shots = RepairShots::default();
    let repairer_life = (battle.clients[0].receiver.own.id as u32, battle.clients[0].receiver.own.generation as u32);
    let mut min_fill = f64::INFINITY;
    let mut max_fill = f64::NEG_INFINITY;
    let mut saw_own_restored = 0usize;
    let mut saw_own_repair_clip = 0usize;
    let mut saw_watcher_repair_shot = 0usize;
    let mut watcher_hand_up_ticks = 0usize;
    let mut watcher_hand_dropped = false;
    let mut saw_bar_icon = 0.0;

    let hold = ClientCommand { held: 1 << ClientHeld::Secondary as u8, ..Default::default() };
    for _ in 0..110 {
        step_both(&mut battle, hold.clone(), Default::default());
        let c0 = &battle.clients[0];
        hud.test_feed_frame(&c0.receiver);
        if let Some(RepairLock::Vehicle(id)) = hud.test_repair_lock(&c0.receiver) {
            assert_eq!(id, target_id as usize, "{entry} {pilot_class}: lock must name entity id {target_id}");
            if let Some((icon, fill, look)) = hud.repair_bar(&c0.receiver) {
                if min_fill.is_infinite() {
                    assert!(fill < 0.50, "{entry} {pilot_class}: damaged vehicle bar must not show full health (got {fill})");
                    assert_eq!(look, 1., "{entry} {pilot_class}: damaged vehicle bar under 50% must show red");
                }
                min_fill = min_fill.min(fill);
                max_fill = max_fill.max(fill);
                saw_bar_icon = icon;
            }
        }
        let repairing = c0.replay.restored_repair(&c0.receiver.own);
        if repairing == Some(cutter_def) {
            saw_own_restored += 1;
            assert_eq!(first_person::in_hand_weapon(None, repairing, Some(0)), Some(cutter_def));
        }
        for field in c0.receiver.publications.iter() {
            if field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 8. {
                if let Ok(ev) = serde_json::from_slice::<ShotEvent>(&field.bytes[..field.length]) {
                    if ev.kind == "shot" && ev.repair && ev.mount_id == 0 && (ev.owner_id, ev.owner_generation) == repairer_life {
                        assert_eq!(ev.weapon_id, cutter_reg_id);
                        if first_person::repair_clip_weapon(repairing, &gun_ids, ev.weapon_id) == Some(cutter_def) {
                            saw_own_repair_clip += 1;
                        }
                    }
                }
            }
        }

        // Second player watching online: receives repair shot records and keeps the cutter in repairer's hand.
        let c1 = &battle.clients[1];
        let now_tick = c1.receiver.clock.shown;
        for field in c1.receiver.publications.iter() {
            if field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 8. {
                if let Ok(ev) = serde_json::from_slice::<ShotEvent>(&field.bytes[..field.length]) {
                    if ev.kind == "shot" && ev.mount_id == 0 && (ev.owner_id, ev.owner_generation) == repairer_life {
                        let delay = ev.repair.then_some(shot_delay);
                        watcher_shots.on_shot(ev.weapon_id, field.row[r::TICK], now_tick, field.row[r::ID] as u32, delay, !ev.repair);
                        if ev.repair {
                            assert_eq!(ev.weapon_id, cutter_reg_id);
                            saw_watcher_repair_shot += 1;
                        }
                    }
                }
            }
        }
        if saw_watcher_repair_shot > 0 {
            if watcher_shots.hand.current(now_tick, true) == Some(cutter_reg_id) {
                watcher_hand_up_ticks += 1;
            } else {
                watcher_hand_dropped = true;
            }
        }
    }

    assert!(min_fill < 0.50 && max_fill > min_fill + 0.01,
        "{entry} {pilot_class} ({vehicle_class}, max={max_health}): repair bar did not track damaged healing (min={min_fill}, max={max_fill})");
    assert!(saw_bar_icon >= 100., "{entry} {pilot_class}: expected vehicle health icon, got {saw_bar_icon}");
    assert!(saw_own_restored >= 30, "{entry} {pilot_class}: own fusion cutter not held in hand ({saw_own_restored} ticks)");
    assert!(saw_own_repair_clip >= 2, "{entry} {pilot_class}: first-person tool shoot clip not played ({saw_own_repair_clip})");
    assert!(saw_watcher_repair_shot >= 2, "{entry} {pilot_class}: second player online saw {saw_watcher_repair_shot} repair shots");
    assert!(watcher_hand_up_ticks >= 30 && !watcher_hand_dropped,
        "{entry} {pilot_class}: second player's view dropped cutter mid-repair (up={watcher_hand_up_ticks}, dropped={watcher_hand_dropped})");
    assert_eq!(watcher_shots.fx.0, cutter_reg_id, "{entry} {pilot_class}: watcher sparks not armed for cutter");

    // Releasing secondary immediately lowers repairer's own tool; firing primary puts the gun back in watcher's view.
    step_both(&mut battle, Default::default(), Default::default());
    assert_eq!(battle.clients[0].replay.restored_repair(&battle.clients[0].receiver.own), None,
        "{entry} {pilot_class}: releasing secondary must drop cutter immediately");
    let fire = ClientCommand {
        actions: 1 << ClientAction::FirePrimary as u8,
        held: 1 << ClientHeld::Primary as u8,
        primary_count: 1,
        ..Default::default()
    };
    let mut watcher_put_away = false;
    for frame in 0..45 {
        step_both(&mut battle, if frame == 0 { fire.clone() } else { Default::default() }, Default::default());
        let c1 = &battle.clients[1];
        let now_tick = c1.receiver.clock.shown;
        for field in c1.receiver.publications.iter() {
            if field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 8. {
                if let Ok(ev) = serde_json::from_slice::<ShotEvent>(&field.bytes[..field.length]) {
                    if ev.kind == "shot" && ev.mount_id == 0 && (ev.owner_id, ev.owner_generation) == repairer_life && !ev.repair {
                        watcher_shots.on_shot(ev.weapon_id, field.row[r::TICK], now_tick, field.row[r::ID] as u32, None, true);
                    }
                }
            }
        }
        if watcher_shots.hand.current(now_tick, true).is_none() {
            watcher_put_away = true;
            break;
        }
    }
    assert!(watcher_put_away, "{entry} {pilot_class}: watcher did not put cutter away after primary shot");
}

#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn swbf1_repair_health_bar_and_cutter_in_hand_online_all_pilots() {
    verify_pilot_online("swbf1/bes1:imp:conquest", "imp_inf_pilottie", "imp_fly_tiebomber", true);
    verify_pilot_online("swbf1/bes1:all:conquest", "all_inf_pilot", "all_fly_xwing", true);
    verify_pilot_online("swbf1/nab2:rep:conquest", "rep_inf_clone_pilot", "rep_hover_fightertank", false);
    verify_pilot_online("swbf1/nab2:cis:conquest", "cis_inf_pilotdroid", "cis_hover_aat", false);
}

#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn swbf1_repair_turret_and_droid_health_bars_and_solo_bes1a() {
    // 1. Online Bespin Platforms: damaged turret + destroyed medical/ammo droid (powerupstation).
    let (mut battle, mut hud) = spawn_pilot_and_watcher("swbf1/bes1:imp:conquest", "imp_inf_pilottie");
    let _ = select_fusion_cutter(&mut battle);
    let hold = ClientCommand { held: 1 << ClientHeld::Secondary as u8, ..Default::default() };

    // Damage a turret to 40% health and repair it.
    let (turret_idx, turret_max, turret_at, turret_r) = battle
        .host
        .context
        .owned(|w| w.probe_damage_building(true, 0.0, 200.0))
        .unwrap()
        .expect("bes1 turret");
    let reach = (turret_r + 1.0).max(2.0);
    let (feet, yaw, pitch, _) = place_near(&battle.host.context, turret_at, reach);
    stand(&mut battle, 0, feet, yaw, pitch);
    for _ in 0..35 {
        step_both(&mut battle, Default::default(), Default::default());
        hud.test_feed_frame(&battle.clients[0].receiver);
    }
    let mut turret_fills = Vec::new();
    for _ in 0..95 {
        step_both(&mut battle, hold.clone(), Default::default());
        hud.test_feed_frame(&battle.clients[0].receiver);
        if hud.test_repair_lock(&battle.clients[0].receiver) == Some(RepairLock::Building(turret_idx)) {
            if let Some((_, fill, _)) = hud.repair_bar(&battle.clients[0].receiver) {
                turret_fills.push(fill);
            }
        }
    }
    assert!(!turret_fills.is_empty(), "bes1a turret (max={turret_max}): no repair bar shown");
    assert!(turret_fills[0] < 0.7 && *turret_fills.last().unwrap() > turret_fills[0] + 0.05,
        "bes1a turret repair bar did not rise from damaged ({turret_fills:?})");

    // Destroy a medical/ammo droid (powerupstation, 80 max) to 0 health and rebuild it.
    let (droid_idx, droid_max, droid_at, droid_r) = battle
        .host
        .context
        .owned(|w| w.probe_damage_building(false, 0.0, 0.0))
        .unwrap()
        .expect("bes1 supply droid");
    let reach = (droid_r + 1.0).max(1.8);
    let (feet, yaw, pitch, _) = place_near(&battle.host.context, droid_at, reach);
    stand(&mut battle, 0, feet, yaw, pitch);
    for _ in 0..35 {
        step_both(&mut battle, Default::default(), Default::default());
        hud.test_feed_frame(&battle.clients[0].receiver);
    }
    let mut saw_destroyed_bar = false;
    for _ in 0..60 {
        step_both(&mut battle, hold.clone(), Default::default());
        hud.test_feed_frame(&battle.clients[0].receiver);
        if hud.test_repair_lock(&battle.clients[0].receiver) == Some(RepairLock::Building(droid_idx)) {
            if let Some((icon, fill, look)) = hud.repair_bar(&battle.clients[0].receiver) {
                if fill < 0.5 && look == 1. {
                    saw_destroyed_bar = true;
                    assert_eq!(icon, 999., "supply droid falls back to repair_icon");
                }
            }
        }
    }
    assert!(saw_destroyed_bar, "bes1a supply droid (max={droid_max}) never showed damaged/destroyed repair bar");

    // 2. Solo (Instant Action) Bespin Platforms: TIE Pilot repairing a damaged TIE Bomber.
    let content_root = root();
    let args: Vec<String> = [
        "--local",
        "bes1",
        content_root.to_str().unwrap(),
        "--side",
        "imp",
        "--seed",
        "1",
        "--unit",
        "imp_inf_pilottie",
    ]
    .map(String::from)
    .to_vec();
    let mut opts = Options::parse(&args, None).unwrap().unwrap();
    opts.bots.fielded = false;
    let prepared = launch::Prepared::new(&opts).unwrap();
    let context = prepared.engine.world_context();
    let (query, registry, bounds, player) = (
        prepared.admission.query.clone(),
        prepared.admission.registry.clone(),
        prepared.admission.wire_bounds,
        prepared.admission.player_id,
    );
    let mut slot = Box::new(PublicationSlot::new_preallocated());
    let runtime = Box::new(Runtime::new_into_slot(*prepared.engine, *prepared.admission, 1000., 1.7e12, &mut slot).unwrap());
    let mut receiver = Box::new(Receiver::with_bounds(registry, bounds));
    receiver.control_family = GameFamily::Swbf1;
    receiver.registry = true;
    receiver.welcomed = true;
    receiver.own.id = player;
    receiver.deployed_local = true;
    Publication::new(&slot.block, &slot.bytes).unwrap().deliver(slot.client, &mut receiver, 0.).unwrap();
    let (mut loader, map) = bfe_content_native::loader::Loader::for_map(&content_root, "bes1");
    (loader.compressed, loader.max_texture_size) = (false, 4096);
    let loaded = loader.load_for_family(GameFamily::Swbf1, map, &query).unwrap();
    let solo_defs = loaded.defs().unwrap();
    let mut solo_hud = build_repair_hud(&solo_defs, &loaded.content.battle);
    struct Solo {
        runtime: Box<Runtime<Native>>,
        receiver: Box<Receiver>,
        sender: Box<Sender>,
        replay: Box<Replay>,
        slot: Box<PublicationSlot>,
        now: f64,
    }
    impl Solo {
        fn step(&mut self, cmd: ClientCommand) {
            self.now += 1000. / 60.;
            self.receiver.publications.clear();
            self.sender.feedback(&mut self.receiver);
            self.receiver.clock.advance(1. / 60.).unwrap();
            self.sender.local_next_tick(self.runtime.tick() + 1.);
            let look = ClientLook::default();
            let flight = ClientFlightCommand::default();
            self.sender.tick(&cmd, &look, &flight, &self.receiver, 0., self.now);
            let mut out_cmd = cmd;
            out_cmd.sequence = self.sender.command_sequence();
            out_cmd.tick = self.sender.command_tick();
            self.runtime.submit(&out_cmd, &look, &flight, self.receiver.clock.shown, None, false).unwrap();
            self.runtime.step_into_slot(&mut self.slot).unwrap();
            Publication::new(&self.slot.block, &self.slot.bytes).unwrap().deliver(self.slot.client, &mut self.receiver, self.now).unwrap();
            self.sender.preview(&self.receiver);
            self.replay.frame(&self.receiver, &self.sender);
        }
    }
    let mut solo = Solo {
        runtime,
        receiver,
        sender: Box::new(Sender::new(&[])),
        replay: Box::new(Replay::new(&loaded).unwrap()),
        slot,
        now: 0.,
    };
    for _ in 0..120 {
        solo.step(Default::default());
        if solo.receiver.own.alive && solo.replay.body.is_some() {
            break;
        }
    }
    assert!(solo.receiver.own.alive && solo.replay.body.is_some(), "solo pilot failed to spawn");
    // Switch secondary to fusion cutter.
    let mut solo_cutter_def = None;
    for _ in 0..4 {
        let sel = solo.replay.selected()[1] as usize;
        let cur = solo.replay.weapons().filter_map(|w| {
            let idx = w.def.0.checked_sub(1)? as usize;
            let rec = &solo_defs.weapons.get(idx)?.record;
            (rec.get("channel")?.as_f64()? == 1.).then_some((idx, rec))
        }).nth(sel);
        if let Some((idx, rec)) = cur {
            if rec.get("base").and_then(bfe_content::Value::as_str) == Some("repair") {
                solo_cutter_def = Some(idx);
                break;
            }
        }
        solo.step(ClientCommand { actions: 1 << ClientAction::NextSecondary as u8, ..Default::default() });
        for _ in 0..10 { solo.step(Default::default()); }
    }
    let solo_cutter_def = solo_cutter_def.expect("solo pilot has fusion cutter");
    let vslot = context.owned(|w| {
        let mut found = None;
        w.vehicle_positions(|s, name, alive, _, _| {
            if alive && name.iter().copied().eq("imp_fly_tiebomber".encode_utf16()) { found.get_or_insert(s); }
        });
        found
    }).unwrap().expect("solo TIE bomber");
    let (tid, _, vpos, vrad, vidx, pslot) = context.owned(|w| w.probe_damage_vehicle(vslot, 0.25)).unwrap().expect("solo damaged TIE bomber");
    assert_ne!(vidx, pslot);
    let p_slot = solo.receiver.own.id as u32;
    let mut solo_placed = false;
    for (feet, yaw, pitch, _) in candidate_spots(&context, vpos, vrad) {
        assert!(context.owned(|w| w.probe_stand(p_slot, feet, yaw, 0, None)).unwrap());
        solo.sender.yaw = yaw;
        solo.sender.pitch = pitch;
        for _ in 0..20 {
            solo.step(Default::default());
            solo_hud.test_feed_frame(&solo.receiver);
        }
        if solo_hud.test_repair_lock(&solo.receiver) == Some(RepairLock::Vehicle(tid as usize)) {
            solo_placed = true;
            break;
        }
    }
    assert!(
        solo_placed,
        "solo bes1a: could not acquire repair lock on vehicle tid={tid} center={vpos:?} radius={vrad} lock={:?}",
        solo_hud.test_repair_lock(&solo.receiver),
    );
    let mut solo_min = f64::INFINITY;
    let mut solo_max = f64::NEG_INFINITY;
    let mut solo_cutter_held = 0usize;
    for _ in 0..95 {
        solo.step(hold.clone());
        solo_hud.test_feed_frame(&solo.receiver);
        if solo_hud.test_repair_lock(&solo.receiver) == Some(RepairLock::Vehicle(tid as usize)) {
            if let Some((_, fill, _)) = solo_hud.repair_bar(&solo.receiver) {
                solo_min = solo_min.min(fill);
                solo_max = solo_max.max(fill);
            }
        }
        if solo.replay.restored_repair(&solo.receiver.own) == Some(solo_cutter_def) {
            solo_cutter_held += 1;
        }
    }
    assert!(solo_min < 0.45 && solo_max > solo_min + 0.01, "solo bes1a repair bar broken (min={solo_min}, max={solo_max})");
    assert!(solo_cutter_held >= 30, "solo bes1a cutter not held in hand ({solo_cutter_held})");
}
