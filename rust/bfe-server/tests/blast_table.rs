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

/// The 2004 input packet with one spawn edge: `class` at post 0.
fn input_2004(generation: u32, tick: u32, class: u16) -> Vec<u8> {
    let mut spawn = INPUT_MAGIC.to_le_bytes().to_vec();
    spawn.extend_from_slice(&1u32.to_le_bytes());
    spawn.extend_from_slice(&generation.to_le_bytes());
    spawn.extend_from_slice(&[0, 0, 1, 0]);
    spawn.extend_from_slice(&1u32.to_le_bytes());
    spawn.extend_from_slice(&tick.to_le_bytes());
    spawn.push(3);
    spawn.extend_from_slice(&class.to_le_bytes());
    spawn.extend_from_slice(&0u16.to_le_bytes());
    spawn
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

    /// The human player joins and spawns as his team's first class. Whether his soldier stands.
    fn deploy(&mut self) -> bool {
        let team_select = self.family == GameFamily::Swbf2;
        let welcome = self.host.add_player(PEER, "Human 0", false, false, team_select).unwrap();
        self.host.handle_start(PEER, self.now);
        let packet = match self.family {
            GameFamily::Swbf2 => {
                let Some(place) = self.world(|w| w.probe_place_named("Human 0")) else { return false };
                let Some(name) = self.world(|w| w.probe_roster(place)).into_iter().find(|(_, hero)| !hero).map(|(n, _)| n) else { return false };
                let Some(class) = registry_id(&self.host, "classes", &name) else { return false };
                let Some(team) = self.world(|w| w.probe_team(place)) else { return false };
                let post = self.world(|w| w.probe_posts()).into_iter()
                    .find(|p| p.active && p.team == team && p.spawn_table == Some(true))
                    .and_then(|p| registry_id(&self.host, "posts", &p.name)).unwrap_or(0);
                input_2005(welcome.generation, self.host.tick + 1, &[(1, 3, [class.to_le_bytes(), post.to_le_bytes()].concat())])
            }
            GameFamily::Swbf1 => {
                self.idle(240);
                let Some(class) = registry_id(&self.host, "classes", &welcome.class_name) else { return false };
                input_2004(welcome.generation, self.host.tick, class)
            }
        };
        self.host.handle_input(PEER, &packet, self.now);
        for _ in 0..1800 {
            if self.world(|w| w.probe_victims()).iter().any(|v| v.human && v.alive) {
                return true;
            }
            self.step();
        }
        false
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
        let damage = damage.map_or("none".to_string(), |x| format!("{x:.1}"));
        let verdict = match damage.parse::<f64>() {
            Ok(x) if x >= v.max_health => "kills",
            Ok(x) if x > 0.0 => "hurts",
            Ok(_) => "nothing",
            Err(_) => "unmeasured",
        };
        println!("TABLE {} {kind} {} human={} posture={posture} d={d:.1} damage={damage} max={} {verdict}", self.label, v.class, v.human, v.max_health);
    }

    /// Every row of the table for every class seen (one victim each, bots and the human).
    fn table(&mut self) {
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
            let shooter = |part: &str| victims.iter().find(|s| s.alive && s.team != v.team && s.slot != v.slot
                && s.weapons.iter().any(|w| w.contains(part) && !w.contains("award")))
                .and_then(|s| s.weapons.iter().find(|w| w.contains(part) && !w.contains("award")).map(|w| (s.slot, w.clone())));
            let grenade = shooter("thermaldetonator").or_else(|| shooter("grenade"));
            let rocket = shooter("rocket_launcher");
            let Some(v) = self.world(|w| w.probe_victims()).into_iter().find(|x| x.slot == v.slot && x.alive) else { continue };
            let Some((dx, dz)) = self.open_way(v.feet, 7.0) else {
                println!("TABLE {} skip {} human={} no open floor at {:?}", self.label, v.class, v.human, v.feet);
                continue;
            };
            done.push((v.class.clone(), v.human));
            let (feet, yaw) = (v.feet, 0.0);
            let postures: &[u8] = if v.human { &[0, 1, 2] } else { &[0] };
            for &posture in postures {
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
                    // Into the floor beside him, from 2 m above it.
                    for d in ROCKET_FLOOR_AT {
                        let at = [feet[0] + d * dx, feet[1], feet[2] + d * dz];
                        let floor = self.world(|w| w.probe_floor(at)).unwrap_or(feet[1]);
                        let from = [at[0], floor + 2.0, at[2]];
                        let damage = self.take(v.slot, feet, yaw, posture, 20, |w| w.probe_ordnance(*owner, weapon, from, [0.0, -1.0, 0.0], None));
                        self.row("rocket-floor", &v, posture, d, damage);
                    }
                }
            }
            if grenade.is_none() || rocket.is_none() {
                println!("TABLE {} note {} human={} grenade shooter {:?} rocket shooter {:?}", self.label, v.class, v.human, grenade, rocket);
            }
        }
    }
}

fn battle(family: GameFamily, query: &str, label: &str) {
    let mut rig = Rig::load(family, query, label);
    let human = rig.deploy();
    println!("TABLE {label} human deployed={human}");
    // Bots of most classes are out after half a minute.
    rig.idle(60 * 30);
    rig.table();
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
    ] {
        let has = std::env::var_os(if family == GameFamily::Swbf2 { "BFE_SWBF2_PREPARED" } else { "BFE_CONTENT_DIR" }).is_some();
        if has {
            battle(family, query, label);
        }
    }
}
