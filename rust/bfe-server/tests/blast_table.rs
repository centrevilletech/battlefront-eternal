//! A table rig: what a grenade put down at 0 to 7 m from a soldier, a rocket fired straight into him and a rocket
//! into the floor beside him do to each soldier class, bots and a human player, in real battles of both games
//! through the dedicated server's world, Classic and Enhanced. The victim stands still on open, level floor with
//! a health far above any class's, so a row reads the whole damage a blast or hit does; one `TABLE` line per row,
//! one `HEALTH` line per class seen. `#[ignore]`: it needs prepared content (`BFE_SWBF2_PREPARED` for the 2005
//! game, `BFE_CONTENT_DIR` for the 2004 game).
use bfe_family::GameFamily;
use bfe_server::udp_peer::{ACK_MAGIC, INPUT_MAGIC};
use bfe_server::world_worker::NativeWorldHost;
use bfe_sim::battle::rules::blast_probe::Victim;
use bfe_sim::world::owner::World;
use bfe_test_gate::OPEN;
use std::f64::consts::FRAC_1_SQRT_2 as H;

const PEER: &str = "one";
/// A victim's health while a row is read: no class has a tenth of it.
const BIG: f64 = 100_000.0;
const GRENADE_AT: [f64; 10] = [0.0, 0.5, 1.0, 2.0, 3.0, 4.0, 5.0, 5.5, 6.0, 7.0];
const ROCKET_FLOOR_AT: [f64; 5] = [0.5, 1.0, 2.0, 3.0, 4.0];
/// How far a rocket flies before it meets him.
const ROCKET_RANGE: f64 = 6.0;
const WAYS: [(f64, f64); 8] = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (H, H), (-H, H), (-H, -H), (H, -H)];

/// The 2005 input packet (as post_change.rs builds it): `edges` of life `generation` at `tick`.
fn input_2005(generation: u32, tick: u32, edges: &[(u32, u8, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = INPUT_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&generation.to_le_bytes());
    bytes.extend_from_slice(&[1, 1, edges.len() as u8, 0]);
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1.0f64.to_le_bytes());
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.push(0);
    bytes.extend_from_slice(&[0u8; 16]);
    bytes.extend_from_slice(&0f64.to_le_bytes());
    bytes.extend_from_slice(&0f64.to_le_bytes());
    for (id, kind, payload) in edges {
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.push(*kind);
        bytes.extend_from_slice(payload);
    }
    bytes
}

/// A heavy class (rockets and mines), by its name in either game.
fn heavy(name: &str) -> bool {
    ["rocketeer", "assault", "arc_trooper", "vanguard", "shock"].iter().any(|k| name.contains(k))
}

/// The 2004 input packet with one spawn edge (`edge` of life `generation`): `class` at post 0.
fn input_2004(generation: u32, tick: u32, edge: u32, class: u16) -> Vec<u8> {
    let mut spawn = INPUT_MAGIC.to_le_bytes().to_vec();
    spawn.extend_from_slice(&1u32.to_le_bytes());
    spawn.extend_from_slice(&generation.to_le_bytes());
    spawn.extend_from_slice(&[0, 0, 1, 0]);
    spawn.extend_from_slice(&edge.to_le_bytes());
    spawn.extend_from_slice(&tick.to_le_bytes());
    spawn.push(3);
    spawn.extend_from_slice(&class.to_le_bytes());
    spawn.extend_from_slice(&0u16.to_le_bytes());
    spawn
}

/// A living soldier of a team other than `team` (not `not`) who carries a weapon whose class names `part` (no
/// award weapon): his slot and that weapon's class.
fn shooter(victims: &[Victim], team: f64, not: u32, part: &str) -> Option<(u32, String)> {
    victims.iter().filter(|s| s.alive && s.team != team && s.slot != not)
        .find_map(|s| s.weapons.iter().find(|w| w.contains(part) && !w.contains("award")).map(|w| (s.slot, w.clone())))
}

fn shown(damage: Option<f64>) -> String {
    damage.map_or("none".to_string(), |x| format!("{x:.1}"))
}

fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn registry_id(host: &NativeWorldHost, table: &str, name: &str) -> Option<u16> {
    host.registry_descriptor[table].as_array()?.iter().find(|e| e[1].as_str() == Some(name)).and_then(|e| e[0].as_u64()).map(|id| id as u16)
}

struct Rig {
    host: NativeWorldHost,
    now: f64,
    family: GameFamily,
    label: String,
}

impl Rig {
    fn load(family: GameFamily, query: &str, label: &str) -> Rig {
        let env = if family == GameFamily::Swbf2 { "BFE_SWBF2_PREPARED" } else { "BFE_CONTENT_DIR" };
        let root = std::path::PathBuf::from(std::env::var_os(env).unwrap_or_else(|| panic!("set {env}")));
        let host = match family {
            GameFamily::Swbf2 => NativeWorldHost::load_for(&root, query, 1, family, OPEN),
            GameFamily::Swbf1 => NativeWorldHost::load_from_content(&root, query, 1),
        }
        .unwrap_or_else(|why| panic!("{query}: {why}"));
        Rig { host, now: 1000.0, family, label: label.to_string() }
    }

    fn world<R>(&self, run: impl FnOnce(&mut World) -> R) -> R {
        self.host.context.owned(run).unwrap()
    }

    fn step(&mut self) {
        self.now += 1000.0 / 60.0;
        let publication = self.host.step(self.now, (1_700_000_000_000.0 + self.now) as _).unwrap();
        // A 2004 client acknowledges the whole snapshots, or the server never lets it spawn.
        let Some(publication) = publication.filter(|_| self.family == GameFamily::Swbf1) else { return };
        if publication.shared.iter().any(|g| g.clients.iter().any(|c| c == PEER)) {
            let mut ack = ACK_MAGIC.to_le_bytes().to_vec();
            ack.extend_from_slice(&(publication.epoch as u16).to_le_bytes());
            ack.extend_from_slice(&publication.tick.to_le_bytes());
            self.host.handle_input(PEER, &ack, self.now);
        }
    }

    fn idle(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.step();
        }
    }

    /// The human player joins and spawns as his team's heavy class (rocket and mines; else its first class).
    /// Whether his soldier stands.
    fn deploy(&mut self) -> bool {
        let team_select = self.family == GameFamily::Swbf2;
        let welcome = self.host.add_player(PEER, "Human 0", false, false, team_select).unwrap();
        self.host.handle_start(PEER, self.now);
        let packet = match self.family {
            GameFamily::Swbf2 => {
                let Some(place) = self.world(|w| w.probe_place_named("Human 0")) else { return false };
                let roster: Vec<String> = self.world(|w| w.probe_roster(place)).into_iter().filter(|(_, hero)| !hero).map(|(n, _)| n).collect();
                let Some(name) = roster.iter().find(|n| heavy(n)).or(roster.first()).cloned() else { return false };
                let Some(class) = registry_id(&self.host, "classes", &name) else { return false };
                let Some(team) = self.world(|w| w.probe_team(place)) else { return false };
                let post = self.world(|w| w.probe_posts()).into_iter()
                    .find(|p| p.active && p.team == team && p.spawn_table == Some(true))
                    .and_then(|p| registry_id(&self.host, "posts", &p.name)).unwrap_or(0);
                input_2005(welcome.generation, self.host.tick + 1, &[(1, 3, [class.to_le_bytes(), post.to_le_bytes()].concat())])
            }
            GameFamily::Swbf1 => {
                // The 2004 player spawns as his welcome class (a 2004 client asks for no other first).
                self.idle(240);
                let Some(class) = registry_id(&self.host, "classes", &welcome.class_name) else { return false };
                input_2004(welcome.generation, self.host.tick, 1, class)
            }
        };
        self.host.handle_input(PEER, &packet, self.now);
        for _ in 0..1800 {
            if self.world(|w| w.probe_victims()).iter().any(|v| v.human && v.alive) {
                if self.family == GameFamily::Swbf1 {
                    self.change_2004_to_heavy();
                }
                return true;
            }
            self.step();
        }
        false
    }

    /// The 2004 player at a post of his team changes to its heavy class as a 2004 client asks it (a spawn edge
    /// while alive).
    fn change_2004_to_heavy(&mut self) {
        let Some(place) = self.world(|w| w.probe_human_places().into_iter().find(|&p| w.probe_soldier(p).is_some())) else { return };
        if self.world(|w| w.probe_pose_at_post(place)).is_none() {
            return;
        }
        self.idle(30);
        let Some(soldier) = self.world(|w| w.probe_soldier(place)) else { return };
        let Some(name) = self.world(|w| w.probe_tail_roster(place)).into_iter().find(|n| heavy(n) && *n != soldier.class) else { return };
        let Some(class) = registry_id(&self.host, "classes", &name) else { return };
        let packet = input_2004(soldier.generation as u32, self.host.tick, 2, class);
        self.host.handle_input(PEER, &packet, self.now);
        for _ in 0..10 {
            self.step();
            if self.world(|w| w.probe_soldier(place)).is_some_and(|s| s.class == name) {
                println!("TABLE {} human changed to {name}", self.label);
                return;
            }
        }
        println!("TABLE {} human did not change to {name}", self.label);
    }

    /// A way from `feet` along which the floor stays level and open for `reach`: the floor's height at each
    /// half metre, and nothing fixed between a grenade lying there and his eyes.
    fn open_way(&self, feet: [f64; 3], reach: f64) -> Option<(f64, f64)> {
        WAYS.into_iter().find(|&(dx, dz)| self.world(|w| {
            let eye = [feet[0], feet[1] + 1.4, feet[2]];
            (0..=(reach * 2.0) as u32).all(|step| {
                let d = f64::from(step) * 0.5;
                let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
                w.probe_floor(at).is_some_and(|y| (y - feet[1]).abs() < 0.2)
                    && !w.probe_blast_blocked([at[0], feet[1] + 0.1, at[2]], eye)
                    && !w.probe_blast_blocked([at[0], feet[1] + 1.2, at[2]], [feet[0], feet[1] + 1.2, feet[2]])
            })
        }))
    }

    /// The damage `victim` takes from what `fire` sets off, standing still at `feet` in `posture`: his health
    /// put at BIG, held there for up to `ticks` ticks until something hurts him.
    fn take(&mut self, victim: u32, feet: [f64; 3], yaw: f64, posture: u8, ticks: u32, fire: impl FnOnce(&mut World) -> bool) -> Option<f64> {
        if !self.world(|w| w.probe_stand(victim, feet, yaw, posture, Some(BIG))) || !self.world(fire) {
            return None;
        }
        for _ in 0..ticks {
            self.world(|w| w.probe_stand(victim, feet, yaw, posture, None));
            self.step();
            let (health, alive) = self.world(|w| w.probe_health(victim))?;
            if !alive {
                return None;
            }
            if health < BIG {
                return Some(BIG - health);
            }
        }
        Some(0.0)
    }

    fn row(&self, kind: &str, v: &Victim, posture: u8, d: f64, damage: Option<f64>) {
        let damage = shown(damage);
        let verdict = match damage.parse::<f64>() {
            Ok(x) if x >= v.max_health => "kills",
            Ok(x) if x > 0.0 => "hurts",
            Ok(_) => "nothing",
            Err(_) => "unmeasured",
        };
        println!("TABLE {} {kind} {} human={} posture={posture} d={d:.1} damage={damage} max={} {verdict}", self.label, v.class, v.human, v.max_health);
    }

    /// A soldier's own blasts beside him, as his: his thermal detonator at 1 m and 3 m, his rocket into the floor
    /// 0.5 m away, his mine 3 m away set off by an enemy stood on it. Rows `grenade-own`, `rocket-own`, `mine-own`.
    fn own_rows(&mut self, v: &Victim, posture: u8, (dx, dz): (f64, f64)) {
        let (feet, yaw) = (v.feet, 0.0);
        let carried = |part: &str| v.weapons.iter().find(|w| w.contains(part) && !w.contains("award")).cloned();
        let floor_at = |rig: &Rig, d: f64| {
            let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
            [at[0], rig.world(|w| w.probe_floor(at)).unwrap_or(feet[1]), at[2]]
        };
        if let Some(weapon) = carried("thermaldetonator").or_else(|| carried("grenade")) {
            for d in [1.0, 3.0] {
                let at = floor_at(self, d);
                let at = [at[0], at[1] + 0.1, at[2]];
                let damage = self.take(v.slot, feet, yaw, posture, 3, |w| w.probe_ordnance(v.slot, &weapon, at, [0.0; 3], Some(0.0)));
                self.row("grenade-own", v, posture, d, damage);
            }
        }
        if let Some(weapon) = carried("rocket_launcher") {
            let at = floor_at(self, 0.5);
            let from = [at[0], at[1] + 1.0, at[2]];
            let damage = self.take(v.slot, feet, yaw, posture, 6, |w| w.probe_ordnance(v.slot, &weapon, from, [0.0, -1.0, 0.0], None));
            self.row("rocket-own", v, posture, 0.5, damage);
        }
        if let Some(weapon) = carried("mine") {
            let at = floor_at(self, 3.0);
            // An enemy alive now (the last mine row's may have died on it).
            let enemy = self.world(|w| w.probe_victims()).into_iter().find(|e| e.alive && e.team != v.team && e.slot != v.slot).map(|e| e.slot);
            let damage = enemy.and_then(|enemy| self.mine_take(v.slot, feet, posture, enemy, &weapon, at));
            self.row("mine-own", v, posture, 3.0, damage);
        }
    }

    /// The damage the soldier in `victim` takes from his own mine put down at `at` and set off by the enemy in
    /// `enemy` stood on it (both held still), within a second.
    fn mine_take(&mut self, victim: u32, feet: [f64; 3], posture: u8, enemy: u32, weapon: &str, at: [f64; 3]) -> Option<f64> {
        let before: Vec<(u32, u32)> = self.world(|w| w.probe_items()).into_iter().map(|i| (i.0, i.1)).collect();
        if !self.world(|w| w.probe_stand(victim, feet, 0.0, posture, Some(BIG))) || !self.world(|w| w.probe_put_item(victim, weapon, at)) {
            return None;
        }
        let mine = self.world(|w| w.probe_items()).into_iter().map(|i| (i.0, i.1)).find(|i| !before.contains(i))?;
        for _ in 0..60 {
            self.world(|w| (w.probe_stand(victim, feet, 0.0, posture, None), w.probe_stand(enemy, at, 0.0, 0, None)));
            self.step();
            let (health, alive) = self.world(|w| w.probe_health(victim))?;
            if !alive {
                return None;
            }
            let gone = !self.world(|w| w.probe_items()).iter().any(|i| (i.0, i.1) == mine && !i.3);
            if gone {
                // It went off this tick: whatever it did to him is all there is.
                return Some(BIG - health);
            }
        }
        // It never went off: nothing measured.
        None
    }

    /// Every row of the table for every class seen (one victim each, bots and the human); with `own_only`, only
    /// the rows of their own blasts.
    fn table(&mut self, own_only: bool) {
        let mut seen: Vec<(String, bool)> = Vec::new();
        let victims = self.world(|w| w.probe_victims());
        for v in &victims {
            if !seen.contains(&(v.class.clone(), v.human)) {
                seen.push((v.class.clone(), v.human));
                println!("HEALTH {} {} human={} max={}", self.label, v.class, v.human, v.max_health);
            }
        }
        let mut done: Vec<(String, bool)> = Vec::new();
        for v in victims.iter().filter(|v| v.alive) {
            if done.contains(&(v.class.clone(), v.human)) {
                continue;
            }
            // A shooter of another team who carries the weapon.
            let grenade = shooter(&victims, v.team, v.slot, "thermaldetonator").or_else(|| shooter(&victims, v.team, v.slot, "grenade"));
            let rocket = shooter(&victims, v.team, v.slot, "rocket_launcher");
            let Some(v) = self.world(|w| w.probe_victims()).into_iter().find(|x| x.slot == v.slot && x.alive) else { continue };
            let Some((dx, dz)) = self.open_way(v.feet, 7.0) else {
                println!("TABLE {} skip {} human={} no open floor at {:?}", self.label, v.class, v.human, v.feet);
                continue;
            };
            done.push((v.class.clone(), v.human));
            let (feet, yaw) = (v.feet, 0.0);
            let postures: &[u8] = if v.human { &[0, 1, 2] } else { &[0] };
            for &posture in postures {
                self.own_rows(&v, posture, (dx, dz));
                if own_only {
                    continue;
                }
                // Nothing fired: what the battle's other soldiers do to him while he is held for 20 ticks.
                let control = self.take(v.slot, feet, yaw, posture, 20, |_| true);
                self.row("control", &v, posture, 0.0, control);
                if let Some((owner, weapon)) = &grenade {
                    for d in GRENADE_AT {
                        let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
                        let floor = self.world(|w| w.probe_floor(at)).unwrap_or(feet[1]);
                        let at = [at[0], floor + 0.1, at[2]];
                        let damage = self.take(v.slot, feet, yaw, posture, 3, |w| w.probe_ordnance(*owner, weapon, at, [0.0; 3], Some(0.0)));
                        self.row("grenade", &v, posture, d, damage);
                    }
                }
                if let Some((owner, weapon)) = &rocket {
                    // Straight into his chest from ROCKET_RANGE m.
                    let chest = [feet[0], feet[1] + if posture == 0 { 1.2 } else if posture == 1 { 0.8 } else { 0.3 }, feet[2]];
                    let from = [chest[0] + ROCKET_RANGE * dx, chest[1], chest[2] + ROCKET_RANGE * dz];
                    let damage = self.take(v.slot, feet, yaw, posture, 40, |w| w.probe_ordnance(*owner, weapon, from, [-dx, 0.0, -dz], None));
                    self.row("rocket-direct", &v, posture, ROCKET_RANGE, damage);
                    // Into the floor beside him, from 1 m above it (it meets the floor within a few ticks).
                    for d in ROCKET_FLOOR_AT {
                        let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
                        let floor = self.world(|w| w.probe_floor(at)).unwrap_or(feet[1]);
                        let from = [at[0], floor + 1.0, at[2]];
                        let damage = self.take(v.slot, feet, yaw, posture, 6, |w| w.probe_ordnance(*owner, weapon, from, [0.0, -1.0, 0.0], None));
                        self.row("rocket-floor", &v, posture, d, damage);
                    }
                }
            }
            if !own_only && (grenade.is_none() || rocket.is_none()) {
                println!("TABLE {} note {} human={} grenade shooter {:?} rocket shooter {:?}", self.label, v.class, v.human, grenade, rocket);
            }
        }
    }

    /// The human stood at a reported spot (on the floor found there): a thermal detonator on the floor about him
    /// (eight ways, 1 to 5 m, wherever a floor lies within 2 m of his height) and a rocket from eight ways at 8 m
    /// into his chest. Each row: the damage, and whether the blast test finds something fixed (the terrain or
    /// not) between the grenade and his eyes, or the rocket's start and his chest.
    fn spot(&mut self, name: &str, spot: [f64; 3]) {
        let victims = self.world(|w| w.probe_victims());
        let Some(human) = victims.iter().find(|v| v.human && v.alive).cloned() else {
            println!("SPOT {} {name} no living human", self.label);
            return;
        };
        let Some(floor) = self.world(|w| w.probe_floor(spot)) else {
            println!("SPOT {} {name} no floor at {spot:?}", self.label);
            return;
        };
        let feet = [spot[0], floor, spot[2]];
        let (eye, chest) = ([feet[0], feet[1] + 1.4, feet[2]], [feet[0], feet[1] + 1.2, feet[2]]);
        let grenade = shooter(&victims, human.team, human.slot, "thermaldetonator");
        let rocket = shooter(&victims, human.team, human.slot, "rocket_launcher");
        println!("SPOT {} {name} feet={feet:?} grenade={grenade:?} rocket={rocket:?}", self.label);
        for (way, (dx, dz)) in WAYS.into_iter().enumerate() {
            if let Some((owner, weapon)) = &grenade {
                for d in [1.0, 2.0, 3.0, 4.0, 5.0] {
                    let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
                    let Some(y) = self.world(|w| w.probe_floor(at)) else {
                        println!("SPOT {} {name} grenade way={way} d={d:.1} no floor", self.label);
                        continue;
                    };
                    let g = [at[0], y + 0.1, at[2]];
                    let (blocked, terrain) = self.world(|w| (w.probe_blast_blocked(g, eye), w.probe_terrain_cuts(g, eye)));
                    let damage = self.take(human.slot, feet, 0.0, 0, 3, |w| w.probe_ordnance(*owner, weapon, g, [0.0; 3], Some(0.0)));
                    println!("SPOT {} {name} grenade way={way} d={d:.1} floor={:.2} blocked={blocked} terrain={terrain} damage={}",
                        self.label, y - feet[1], shown(damage));
                }
            }
            if let Some((owner, weapon)) = &rocket {
                let from = [chest[0] + 8.0 * dx, chest[1], chest[2] + 8.0 * dz];
                let blocked = self.world(|w| w.probe_blast_blocked(from, chest));
                let damage = self.take(human.slot, feet, 0.0, 0, 40, |w| w.probe_ordnance(*owner, weapon, from, [-dx, 0.0, -dz], None));
                println!("SPOT {} {name} rocket way={way} blocked={blocked} damage={}", self.label, shown(damage));
            }
        }
    }

    /// The bots fight for `seconds`: each grenade a soldier threw, how far it went from where it was first seen,
    /// whether it came to rest or held where it met something, and the nearest soldier of another team (the
    /// tick before it went off) from the spot it went off. One `THROW` line each, then a summary.
    fn throws(&mut self, seconds: u32) {
        type Key = (u32, u32);
        let mut live: Vec<(Key, [f64; 3], [f64; 3], f64)> = Vec::new();
        let mut soldiers = self.world(|w| w.probe_victims());
        let (mut count, mut near, mut total) = (0u32, 0u32, 0.0);
        for _ in 0..seconds * 60 {
            self.step();
            let now = self.world(|w| w.probe_grenades());
            for (key, first, last, team) in live.iter().filter(|g| !now.iter().any(|n| (n.0, n.1) == g.0)) {
                let nearest = soldiers.iter().filter(|s| s.alive && s.team != *team).map(|s| apart(s.feet, *last)).fold(f64::INFINITY, f64::min);
                if !nearest.is_finite() || team.is_nan() {
                    continue;
                }
                count += 1;
                total += nearest;
                if nearest < 5.0 {
                    near += 1;
                }
                println!("THROW {} grenade={key:?} travel={:.1} nearest={nearest:.1}", self.label, apart(*first, *last));
            }
            live = now.iter().map(|&(slot, gen, at, _, team)| {
                let first = live.iter().find(|g| g.0 == (slot, gen)).map_or(at, |g| g.1);
                ((slot, gen), first, at, team)
            }).collect();
            soldiers = self.world(|w| w.probe_victims());
        }
        let mean = if count > 0 { total / f64::from(count) } else { f64::NAN };
        println!("THROWS {} count={count} within5m={near} meanNearest={mean:.2}", self.label);
    }
}

fn battle(family: GameFamily, query: &str, label: &str) {
    let mut rig = Rig::load(family, query, label);
    let human = rig.deploy();
    println!("TABLE {label} human deployed={human}");
    // Bots of most classes are out after half a minute.
    rig.idle(60 * 30);
    let own_only = query.contains("ff=0");
    rig.table(own_only);
    // Where the players stood when they reported the grenade and the rocket (Coruscant, Clone Wars).
    if label.starts_with("2005-cor1") && !own_only {
        rig.spot("grenade-report", [-23.6, 8.1, -7.9]);
        rig.spot("rocket-report", [-12.1, 7.0, -10.8]);
        rig.spot("near-report", [-18.6, 7.0, -12.6]);
    }
}

/// The 2004 rocket fired into the floor 1 to 4 m from a soldier, tick by tick: the weapon's round and blasts as the
/// battle admitted them, every round in flight within 12 m of him, his damage so far and where he stands.
/// `TRACE` lines.
#[test]
#[ignore = "requires the 2004 content (BFE_CONTENT_DIR)"]
fn a_2004_rocket_into_the_floor_traced() {
    let mut rig = Rig::load(GameFamily::Swbf1, "?map=nab2&side=rep&ai=classic&seed=1", "2004-trace");
    rig.idle(60 * 30);
    let victims = rig.world(|w| w.probe_victims());
    for v in victims.iter().filter(|v| v.alive) {
        let Some((owner, weapon)) = shooter(&victims, v.team, v.slot, "rocket_launcher") else { continue };
        let Some((dx, dz)) = rig.open_way(v.feet, 7.0) else { continue };
        println!("TRACE victim {} weapon {weapon} {}", v.class, rig.world(|w| w.probe_weapon_blast(owner, &weapon)).unwrap_or_default());
        let feet = v.feet;
        for d in [1.0, 2.0, 3.0, 4.0] {
            let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
            let floor = rig.world(|w| w.probe_floor(at)).unwrap_or(feet[1]);
            let from = [at[0], floor + 1.0, at[2]];
            if !rig.world(|w| w.probe_stand(v.slot, feet, 0.0, 0, Some(BIG))) {
                break;
            }
            let fired = rig.world(|w| w.probe_ordnance(owner, &weapon, from, [0.0, -1.0, 0.0], None));
            println!("TRACE d={d} fired={fired} from={from:?} floor={floor:.3} feet={feet:?}");
            for tick in 0..8 {
                let rounds: Vec<_> = rig.world(|w| w.probe_rounds()).into_iter().filter(|r| apart(r.2, feet) < 12.0).collect();
                println!("TRACE d={d} tick={tick} rounds={rounds:?}");
                rig.world(|w| w.probe_stand(v.slot, feet, 0.0, 0, None));
                rig.step();
                let (health, alive) = rig.world(|w| w.probe_health(v.slot)).unwrap_or((f64::NAN, false));
                let at = rig.world(|w| w.probe_victims()).into_iter().find(|x| x.slot == v.slot).map(|x| x.feet);
                println!("TRACE d={d} tick={tick} damage={:.1} alive={alive} at={at:?}", BIG - health);
            }
        }
        break;
    }
}

/// Bot battles on Coruscant (Clone Wars), Classic and Enhanced: where the grenades the soldiers throw go off
/// against the nearest enemy (run on a build before and after a change to what a grenade holds to).
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn grenade_throws() {
    for (query, label) in [
        ("?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=classic", "2005-cor1-classic"),
        ("?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=enhanced", "2005-cor1-enhanced"),
        ("?map=geo1&era=cw&mode=con&side=rep&seed=3&ai=classic", "2005-geo1-classic"),
    ] {
        let mut rig = Rig::load(GameFamily::Swbf2, query, label);
        rig.throws(240);
    }
}

/// The table over both games, Classic and Enhanced: the reported battle (Coruscant, Clone Wars), an outdoor 2005
/// battle on terrain, and the 2004 game's Naboo.
#[test]
#[ignore = "requires prepared content of both games (BFE_SWBF2_PREPARED, BFE_CONTENT_DIR)"]
fn blast_table() {
    for (family, query, label) in [
        (GameFamily::Swbf2, "?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=classic", "2005-cor1-classic"),
        (GameFamily::Swbf2, "?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=enhanced", "2005-cor1-enhanced"),
        (GameFamily::Swbf2, "?map=geo1&era=cw&mode=con&side=rep&seed=3&ai=classic", "2005-geo1-classic"),
        (GameFamily::Swbf1, "?map=nab2&side=rep&ai=classic&seed=1", "2004-nab2-classic"),
        (GameFamily::Swbf1, "?map=nab2&side=rep&ai=enhanced&seed=1", "2004-nab2-enhanced"),
        // Friendly fire off: the own-blast rows only.
        (GameFamily::Swbf2, "?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=classic&ff=0", "2005-cor1-classic-ff0"),
        (GameFamily::Swbf2, "?map=cor1&era=cw&mode=con&side=rep&seed=3&ai=enhanced&ff=0", "2005-cor1-enhanced-ff0"),
        (GameFamily::Swbf1, "?map=nab2&side=rep&ai=classic&seed=1&ff=0", "2004-nab2-classic-ff0"),
        (GameFamily::Swbf1, "?map=nab2&side=rep&ai=enhanced&seed=1&ff=0", "2004-nab2-enhanced-ff0"),
    ] {
        let has = std::env::var_os(if family == GameFamily::Swbf2 { "BFE_SWBF2_PREPARED" } else { "BFE_CONTENT_DIR" }).is_some();
        // BFE_TABLE_ONLY: only the battles whose label holds it.
        let wanted = std::env::var("BFE_TABLE_ONLY").map(|only| label.contains(&only)).unwrap_or(true);
        if has && wanted {
            battle(family, query, label);
        }
    }
}
