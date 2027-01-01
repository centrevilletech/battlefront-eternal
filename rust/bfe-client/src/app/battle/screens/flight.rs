//! Mounted observations extend the same mission view used for soldier, deployment and result screens.
use crate::{local::space::{instruments::{ContactName, Label, Mount, Radar, Weapon}, History, Hull, Pose}, scene::View};
use bfe_battle_ui::battle2::{BattleView, Bearing, Caption, Contact, Flight, Gauge, Lock, MapPose, Mode, Sample, Seat, Slot, SlotKind, Subject, System, Target, Vehicle};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};
use three::{Matrix4, Vector3};

#[derive(Default)]
pub(super) struct FlightMap {
    pub(super) chart_extent: Option<([f64; 2], [f64; 2])>,
    pub(super) symbols: BTreeMap<u32, String>,
}

/// Where the flight radar shows a point of the world: the middle of its map, and half the map's
/// reach along X and along Z. A map need not be square.
#[derive(Clone, Copy, Debug)]
pub(super) struct Chart {
    center: [f64; 2],
    half: [f64; 2],
}

impl Chart {
    pub(super) fn place(&self, [x, _, z]: [f64; 3]) -> [f32; 2] {
        let xz = [x, z];
        std::array::from_fn(|i| (0.5 + (xz[i] - self.center[i]) / (2. * self.half[i])) as f32)
    }
}

pub(super) struct Cockpit<'a> {
    pub(super) fraction: f32,
    /// The radar's map while the player is seated. All the radar shows is placed by it, as his
    /// own craft is.
    pub(super) chart: Option<Chart>,
    /// The seat's instruments, or none on foot (the critical systems show either way).
    vehicle: Option<Vehicle<'a>>,
    locked: Option<Target<'a>>,
    pub(super) bounds: Option<crate::graphics::eye_hud::Bounds>,
    /// The channel of the seat's launcher that takes a lock on the target.
    pub(super) launcher: Option<u8>,
    contacts: arrayvec::ArrayVec<Contact<'a>, { bfe_sim::space::MAX_PREPARED_FIGHTERS }>,
    systems: arrayvec::ArrayVec<System<'a>, { bfe_sim::battle::script::state::MAX_CRITICAL_SYSTEMS }>,
    /// The craft the player sits in, or the rocket he steers from it, is outside the
    /// battlefield (its out-of-bounds timer runs): the game shows the same warning for both.
    leaving: bool,
}

impl Cockpit<'_> {
    /// Whether the Space flight frame holds the player's seat (a craft's or a chair gun's).
    pub(super) fn seated(&self) -> bool {
        self.vehicle.is_some()
    }

    /// Where the pilot is on the map. In a one-flag battle the small map turns by his heading as
    /// it runs on this chart, so the scoring zone lies on its own side of him.
    fn map_pose(&self, mode: Mode) -> Option<MapPose> {
        let pose = self.vehicle?.map_pose?;
        let reach = self.chart.filter(|_| mode == Mode::OneFlag).map(|chart| chart.half.map(|half| half as f32));
        Some(MapPose { reach, ..pose })
    }

    pub(super) fn view<'a>(&'a self, mission: BattleView<'a>) -> BattleView<'a> {
        match self.vehicle {
            Some(vehicle) => BattleView {
                body: None,
                vehicle: Some(Vehicle { map_pose: self.map_pose(mission.mode), ..vehicle }),
                locked: self.locked.or(mission.locked),
                contacts: &self.contacts,
                systems: if self.systems.is_empty() { mission.systems } else { &self.systems },
                leaving: mission.leaving || self.leaving,
                enter_prompt: None,
                capture: None,
                jet: None,
                ..mission
            },
            None => BattleView {
                systems: if self.systems.is_empty() { mission.systems } else { &self.systems },
                leaving: mission.leaving || self.leaving,
                ..mission
            },
        }
    }
}

// The map estimates length a pair of axes at a time, including altitude for
// range but only the horizontal bearing for the view cone.
fn map_length(a: f32, b: f32) -> f32 {
    let (a, b) = (a.abs(), b.abs());
    a.max(b) * 0.948_059_44 + a.min(b) * std::f32::consts::FRAC_PI_8
}

fn detected(scan: Radar, forward: [f32; 2], [x, y, z]: [f32; 3], firing: Option<f32>) -> bool {
    let distance = map_length(map_length(x, y), z);
    let [fx, fz] = forward;
    distance < scan.near
        || firing.is_some_and(|range| distance <= range)
        || (distance < scan.view
            && (fx * x + fz * z) / (map_length(fx, fz) * map_length(x, z)) > scan.cosine)
}

impl FlightMap {
    pub(super) fn sample<'a>(&'a self, history: &'a History, clock: f64, camera: Option<&View>, catalog: &bfe_render::hud_model2::catalog::Catalog) -> Option<Cockpit<'a>> {
        let (frame, alpha) = history.sample(clock)?;
        let names = frame.labels.as_ref()?;
        // An online battle's names may hold no mission HUD: then no systems strip.
        let previous = history.previous(frame.tick);
        let systems = names.mission.get().map(|hud| assault_systems(frame, previous, hud, catalog)).unwrap_or_default();
        let Some(now) = frame.cockpit else {
            return Some(Cockpit {
                fraction: alpha as f32,
                chart: None,
                vehicle: None,
                locked: None,
                bounds: None,
                launcher: None,
                contacts: arrayvec::ArrayVec::new(),
                systems,
                leaving: frame.out_of_bounds.is_some() || frame.rocket_out_of_bounds.is_some(),
            });
        };
        let old = previous
            .and_then(|f| f.cockpit)
            .filter(|c| {
                (c.mount, c.slot, c.generation, c.seat)
                    == (now.mount, now.slot, now.generation, now.seat)
            })
            .unwrap_or(now);
        let subject = Subject {
            id: now.slot as u32,
            generation: now.generation,
        };
        let [x, z, half] = frame.radar;
        let (center, half) = self.chart_extent.unwrap_or(([x, z], [half; 2]));
        let chart = Chart { center, half };
        let map = |p: Pose| chart.place(p.position);
        let heading = |p: Pose| {
            let [x, y, z, w] = p.rotation;
            (2. * (x * z + w * y)).atan2(1. - 2. * (x * x + y * y)) as f32
        };
        let default = Radar::read(None);
        let radar = |class| names.radar.get(&class).copied().unwrap_or(default);
        let position = |h: &Hull| std::array::from_fn::<_, 3, _>(|i| {
            h.previous.position[i] + alpha * (h.current.position[i] - h.previous.position[i])
        });
        let observer = match now.mount {
            Mount::Fighter(_) => frame.hulls.iter()
                .find(|h| (h.id, h.generation) == (now.slot, now.generation))
                .map(|h| {
                    let m = h.previous.matrix(&h.current, alpha).elements;
                    let aim = frame.gunner_aim.map_or([m[8], m[10]], |[a, b]| {
                        [0, 2].map(|i| a[i] + alpha * (b[i] - a[i]))
                    });
                    (position(h), aim, radar(h.class))
                }),
            Mount::Turret(_) => frame.chair.map(|gun| {
                let m = gun.matrix;
                let aim = camera.map_or([m[8], m[10]], |c| [-c.values[18], -c.values[26]]);
                ([m[12], m[13], m[14]], aim, radar(gun.class))
            }),
        };
        // The authority bounds the admitted fleet. Borrow symbol names for this draw.
        let mut contacts = arrayvec::ArrayVec::<_, { bfe_sim::space::MAX_PREPARED_FIGHTERS }>::new();
        let mut map_pose = None;
        for hull in &frame.hulls {
            let previous = map(hull.previous);
            let current = map(hull.current);
            let map = std::array::from_fn(|i| Sample {
                previous: previous[i],
                current: current[i],
            });
            let id = Subject {
                id: hull.id as u32,
                generation: hull.generation,
            };
            if matches!(now.mount, Mount::Fighter(_)) && id == subject {
                map_pose = Some(MapPose {
                    map,
                    yaw: Sample {
                        previous: heading(hull.previous),
                        current: heading(hull.current),
                    },
                    reach: None,
                });
            } else {
                let target = radar(hull.class);
                if !target.mapped {
                    continue;
                }
                // An empty command transport keeps its faction. Ordinary
                // fighters become neutral when the last occupant leaves.
                let team = if target.command || hull.piloted || hull.has_gunner { hull.team } else { 0 };
                if team != 0 && team != now.team {
                    let Some((origin, aim, scan)) = observer else { continue };
                    let at = position(hull);
                    let offset = std::array::from_fn(|i| (at[i] - origin[i]) as f32);
                    let fire = (frame.tick < hull.map_fire_until).then_some(target.fire);
                    if !detected(scan, aim.map(|v| v as f32), offset, fire) {
                        continue;
                    }
                }
                contacts.push(Contact {
                    yaw: Some(Sample {
                        previous: heading(hull.previous),
                        current: heading(hull.current),
                    }),
                    post_number: None,
                    post_attacker: None,
                    icon_scale: 1.,
                    subject: id,
                    team,
                    map,
                    icon: self.symbols.get(&hull.class).map_or("", String::as_str),
                });
            }
        }
        let slots = std::array::from_fn(|channel| {
            let w = now.weapons[channel]?;
            let equipment = match now.mount {
                Mount::Fighter(profile) => {
                    names.weapons.get(usize::try_from(profile).ok()?)?.get(w.index)?
                }
                Mount::Turret(building) => names
                    .turret_weapons
                    .get(usize::try_from(building).ok()?)?
                    .as_ref()?,
            };
            let prev = old.weapons[channel].filter(|p| p.index == w.index);
            Some(craft_slot(w, prev, caption(&equipment.label, catalog), &equipment.icon, frame.weapon_changed[channel]))
        });
        let mut bounds = None;
        let locked = now.target.map(|t| {
            let same_target = old.target.filter(|p| (p.id, p.life, p.name) == (t.id, t.life, t.name));
            let prev = same_target.unwrap_or(t);
            let label = match t.name {
                ContactName::Craft(i) => names.craft.get(i),
                ContactName::Building(i) => names.objects.get(i),
            }
            .map(|s| caption(s, catalog))
            .unwrap_or(Caption::Literal(""));
            bounds = Some([(prev.position, prev.radius), (t.position, t.radius)]);
            let current = camera.and_then(|c| bracket(c, t.position, t.radius));
            let previous = camera.and_then(|c| bracket(c, prev.position, prev.radius));
            let progress = t.launcher.map_or_else(Gauge::default, |channel| {
                // A seat can keep its target through a loss of sight. Never blend
                // a previous lock into a new acquisition between snapshots.
                let i = usize::from(channel != 0);
                let continuing = same_target.is_some()
                    && (prev.launcher == t.launcher || prev.fraction == 0.)
                    && prev.fraction <= t.fraction
                    && old.weapons[i].map(|w| w.index) == now.weapons[i].map(|w| w.index);
                // A gap can hide the entire acquisition of a new target.
                // Only its position and health can use the new sample at both ends.
                let from = if continuing { prev.fraction } else if t.locked { 0. } else { t.fraction };
                // The input fraction wraps several times per online snapshot.
                // Sample the mark and reticle together on the craft's clock.
                let amount = Sample { previous: from, current: t.fraction }.at(alpha as f32);
                // Either endpoint can round up to the duration on the wire.
                // Keep a new confirmation on its tick even when both read 1.
                let complete = t.locked && ((continuing && prev.locked) || alpha >= 1.);
                let amount = if complete { 1. } else { amount.min(1_f32.next_down()) };
                Gauge { value: Sample::steady(amount), maximum: 1. }
            });
            Target {
                subject: Subject {
                    id: t.id,
                    generation: t.life,
                },
                team: t.team,
                name: label,
                health: Some(gauge(prev.hp, t.hp, t.max_hp)),
                lock: if t.locked && progress.value.current == 1. { Lock::Locked } else { Lock::Acquiring },
                progress,
                bracket: current.map(|c| {
                    std::array::from_fn(|i| Sample {
                        previous: previous.unwrap_or(c)[i],
                        current: c[i],
                    })
                }),
                range: camera.map_or(0., |c| range(c, t.position)),
                ..Target::default()
            }
        });
        let vehicle = Vehicle {
            subject,
            seat: if now.seat == 0 {
                Seat::Pilot
            } else {
                Seat::Gunner
            },
            map_pose,
            hull: gauge(old.hull, now.hull, now.hull_max),
            speed: gauge(old.speed, now.speed, now.speed_max),
            boost: (now.energy_max > 0.).then(|| gauge(old.energy, now.energy, now.energy_max)),
            slots,
            landing: now.can_land.then_some(Caption::Key("ifs.controls.General.Land_Takeoff")),
            // A Space gun's chair does not fly.
            flight: match (now.mount, now.flight_state) {
                (Mount::Turret(_), _) => Flight::None,
                (_, 0) => Flight::Landed,
                (_, 2) => Flight::Flying,
                _ => Flight::Lifting,
            },
            ground: None,
        };
        Some(Cockpit { fraction: alpha as f32, chart: Some(chart), vehicle: Some(vehicle), locked, bounds, launcher: now.target.and_then(|t| t.launcher), contacts, systems, leaving: frame.out_of_bounds.is_some() || frame.rocket_out_of_bounds.is_some() })
    }
}

/// Only the active map can resolve a class bitmap. Older preparations omit this catalog.
pub(super) fn radar_symbols(
    root: &Path,
    map_id: &str,
    classes: &BTreeMap<u32, String>,
    mut upload: impl FnMut(&str, &Path) -> Result<(), String>,
) -> Result<BTreeMap<u32, String>, String> {
    use bfe_render::hud_model2::catalog::child;
    #[derive(serde::Deserialize)]
    struct Index {
        textures: BTreeMap<String, String>,
    }
    let name = format!("maps/{map_id}/hud/catalog.json");
    if !root.join(&name).try_exists().map_err(|e| e.to_string())? {
        return Ok(BTreeMap::new());
    }
    let catalog = child(root, &name)?;
    let folder = catalog.parent().ok_or("missing map catalog directory")?;
    let mut bytes = Vec::new();
    File::open(&catalog)
        .and_then(|f| f.take((1 << 20) + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 1 << 20 {
        return Err("oversized map symbol catalog".into());
    }
    let index: Index = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let mut symbols = BTreeMap::new();
    let mut loaded = std::collections::BTreeSet::new();
    for (&class, key) in classes {
        let Some(file) = index.textures.get(key) else { continue };
        if loaded.insert(key) {
            if Path::new(file).file_name() != Some(std::ffi::OsStr::new(file)) {
                return Err("expected a map symbol basename".into());
            }
            upload(key, &child(folder, file)?)?;
        }
        symbols.insert(class, key.to_owned());
    }
    Ok(symbols)
}

pub(super) fn caption<'a>(
    label: &'a Label,
    catalog: &bfe_render::hud_model2::catalog::Catalog,
) -> Caption<'a> {
    if catalog.localized(&label.key).is_some() {
        Caption::Key(&label.key)
    } else {
        Caption::Literal(bfe_render::hud_model2::captions::caption(&label.fallback))
    }
}

/// One weapon of the player's craft or Space gun as the screens draw it, its gauges eased
/// from the previous frame's. A craft's guns reload their clips without end, so the count is
/// the infinity mark, as the 2005 game draws every seat weapon; the clip shows in the
/// reticle's rings.
fn craft_slot<'a>(w: Weapon, prev: Option<Weapon>, name: Caption<'a>, icon: &'a str, changed_at: Option<u32>) -> Slot<'a> {
    let clip = w.clip.map(|(v, max)| gauge(prev.and_then(|p| p.clip).map_or(v, |(p, _)| p), v, max));
    let heat = w.heat.map(|(v, max)| gauge(prev.and_then(|p| p.heat).map_or(v, |(p, _)| p), v, max));
    let refire = w.refire.map(|v| gauge(prev.and_then(|p| p.refire).unwrap_or(v), v, 1.));
    Slot {
        kind: SlotKind::Weapon,
        name,
        icon,
        rounds: None,
        reserve: None,
        changed_at,
        ready_at: None,
        charge: None,
        clip,
        heat,
        overheated: w.overheated,
        refire,
    }
}

fn gauge(previous: f32, current: f32, maximum: f32) -> Gauge {
    Gauge {
        value: Sample { previous, current },
        maximum,
    }
}

/// How far a point is from the camera, in metres.
pub(super) fn range(camera: &View, [x, y, z]: [f64; 3]) -> f32 {
    let mut m = Matrix4::default();
    m.elements.copy_from_slice(&camera.values[16..32]);
    let mut p = Vector3::new(x, y, z);
    p.apply_matrix4(&m);
    p.length() as f32
}

/// Which way a point lies from the camera, for the lock's corners and edge arrow.
pub(super) fn bearing(camera: &View, [x, y, z]: [f64; 3], covered: bool) -> Option<Bearing> {
    let mut m = Matrix4::default();
    m.elements.copy_from_slice(&camera.values[16..32]);
    let mut p = Vector3::new(x, y, z);
    p.apply_matrix4(&m);
    let length = p.length();
    if !length.is_finite() || length < 1e-6 {
        return None;
    }
    // The camera looks down its negative z. Behind it, the distance keeps each side its own.
    let depth = p.z.abs().max(1e-6);
    Some(Bearing {
        at: [p.x * camera.values[0] / depth, -p.y * camera.values[5] / depth].map(|v| v as f32),
        facing: (-p.z / length) as f32,
        rise: (p.y / length) as f32,
        covered,
    })
}

pub(super) fn bracket(camera: &View, [x, y, z]: [f64; 3], radius: f64) -> Option<[f32; 4]> {
    let mut m = Matrix4::default();
    m.elements.copy_from_slice(&camera.values[16..32]);
    let mut p = Vector3::new(x, y, z);
    p.apply_matrix4(&m);
    if p.z >= 0. || radius <= 0. {
        return None;
    }
    let depth = -p.z;
    m.elements.copy_from_slice(&camera.values[..16]);
    p.apply_matrix4(&m);
    let hw = 0.5 * radius * m.elements[0] / depth;
    let hh = 0.5 * radius * m.elements[5] / depth;
    let (cx, cy) = ((1. + p.x) * 0.5, (1. - p.y) * 0.5);
    Some([cx - hw, cy - hh, cx + hw, cy + hh].map(|v| v as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_lock_marks_follow_the_craft_clock_and_never_replay_a_lost_lock() {
        use crate::local::space::{
            instruments::{Cockpit as Instruments, CockpitInput, CockpitLockInput, CockpitTargetFacts, CockpitWeaponInput, Names},
            Frame,
        };
        use bfe_sim::space::flight::{SpaceFlightProfile, SpaceLockTargetKind, SpaceOrdnanceKind, SpaceWeaponSpec};
        use bfe_sim::space::SPACE_FIXED_DT as DT;

        let profile = SpaceFlightProfile {
            weapons: vec![SpaceWeaponSpec {
                channel: 1, launcher: true, ordnance_kind: SpaceOrdnanceKind::Missile, lock_time: 4. * DT,
                ..Default::default()
            }],
            ..Default::default()
        };
        let names = std::sync::Arc::new(Names::from_parts(std::slice::from_ref(&profile), &[], None));
        let map = FlightMap::default();
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        let mut history = History::new(Default::default());
        let publish = |history: &mut History, tick, prev_tick, id, life, ticks: f64, locked| {
            let cockpit = Instruments::build(CockpitInput {
                slot: 0, generation: 1, seat: 0, can_land: false, flight_state: 2, team: 1,
                profile_index: 0, profile: &profile, hull: 1., hull_max: 1., speed: 0., energy: 1.,
                weapons: &[CockpitWeaponInput { index: 0, selected: true, ammo_in_clip: 1, heat: 0. }],
                lock: Some(CockpitLockInput {
                    kind: SpaceLockTargetKind::Fighter, weapon_index: 0, target_index: id, progress: ticks * DT, locked,
                }),
            }, |_, index| Some(CockpitTargetFacts {
                id: index as u32, life, team: 2, name: ContactName::Craft(0), hp: 1., max_hp: 1.,
                position: [0., 0., 100.], radius: 1.,
            }));
            history.publish(&mut Frame {
                tick, prev_tick, labels: Some(names.clone()), cockpit: Some(cockpit), ..Default::default()
            });
        };
        let mark = |history: &History, at| {
            let c = map.sample(history, at, None, &catalog).unwrap();
            let t = c.locked.unwrap();
            // Neither end of an input tick should change the sampled mark.
            assert_eq!(t.progress.fill(0.), t.progress.fill(1.));
            (c.launcher, t.lock, t.progress.fill(0.))
        };
        publish(&mut history, 10, None, 1, 1, 0., false);
        assert_eq!(mark(&history, 10.), (None, Lock::Acquiring, 0.));
        publish(&mut history, 11, None, 1, 1, 1., false);
        assert_eq!(mark(&history, 10.5), (Some(1), Lock::Acquiring, 0.125));
        publish(&mut history, 12, None, 1, 1, 2., false);
        assert_eq!(mark(&history, 11.5), (Some(1), Lock::Acquiring, 0.375));
        publish(&mut history, 15, Some(12), 1, 1, 4., true);
        assert_eq!(mark(&history, 13.5), (Some(1), Lock::Acquiring, 0.75));
        assert_eq!(mark(&history, 15.), (Some(1), Lock::Locked, 1.));
        // The zero after losing sight fell between snapshots.
        publish(&mut history, 18, Some(15), 1, 1, 1., false);
        assert_eq!(mark(&history, 15.5), (Some(1), Lock::Acquiring, 0.25));
        // A different craft and a new life both start with their own sample.
        publish(&mut history, 21, Some(18), 2, 1, 2., false);
        assert_eq!(mark(&history, 19.), (Some(1), Lock::Acquiring, 0.5));
        publish(&mut history, 24, Some(21), 2, 1, 4., true);
        assert_eq!(mark(&history, 24.), (Some(1), Lock::Locked, 1.));
        publish(&mut history, 27, Some(24), 2, 2, 0., false);
        assert_eq!(mark(&history, 25.), (None, Lock::Acquiring, 0.));
        // A gap can span a whole acquisition. The same target was still at
        // zero on the last update, so do not show completion ahead of time.
        publish(&mut history, 33, Some(27), 2, 2, 4., true);
        assert_eq!(mark(&history, 30.), (Some(1), Lock::Acquiring, 0.5));
        assert_eq!(mark(&history, 33.), (Some(1), Lock::Locked, 1.));
        publish(&mut history, 39, Some(33), 2, 2, 4., false);
        let (_, lock, amount) = mark(&history, 39.);
        assert!(lock == Lock::Acquiring && amount < 1.);
        // A rounded observation is still incomplete throughout the interval
        // leading up to the next snapshot's confirmation.
        publish(&mut history, 40, Some(39), 2, 2, 4., true);
        let (_, lock, amount) = mark(&history, 39.75);
        assert!(lock == Lock::Acquiring && amount < 1.);
        // The whole lock on a different target can fit between updates.
        publish(&mut history, 46, Some(40), 3, 1, 4., true);
        assert_eq!(mark(&history, 43.), (Some(1), Lock::Acquiring, 0.5));
        assert_eq!(mark(&history, 46.), (Some(1), Lock::Locked, 1.));
        publish(&mut history, 52, Some(46), 3, 2, 4., true);
        assert_eq!(mark(&history, 49.), (Some(1), Lock::Acquiring, 0.5));
        assert_eq!(mark(&history, 52.), (Some(1), Lock::Locked, 1.));
        publish(&mut history, 55, Some(52), 3, 2, 4., true);
        assert_eq!(mark(&history, 53.), (Some(1), Lock::Locked, 1.));
    }

    #[test]
    fn radar_uses_only_the_selected_maps_symbols_and_shares_class_art() {
        let root = std::env::temp_dir().join(format!("bfe-flight-symbols-{}", std::process::id()));
        let folder = root.join("maps/garden/hud");
        std::fs::create_dir_all(&folder).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(folder.join("leaf.png"), []).unwrap();
        std::fs::write(folder.join("catalog.json"), br#"{"textures":{"sprout":"leaf.png"}}"#).unwrap();
        let classes = [(4, "sprout".into()), (9, "absent".into()), (12, "sprout".into())].into();
        let mut loaded = Vec::new();
        let found = radar_symbols(&root, "garden", &classes, |name, file| {
            loaded.push((name.to_owned(), file.to_owned()));
            Ok(())
        }).unwrap();
        assert_eq!(loaded, [("sprout".into(), folder.join("leaf.png").canonicalize().unwrap())]);
        assert_eq!(found.keys().copied().collect::<Vec<_>>(), [4, 12]);
        assert!(radar_symbols(&root, "meadow", &classes, |_, _| unreachable!()).unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    // On a map twice as wide as it is deep, a scoring zone 100 m ahead of the pilot is ahead of him
    // on the radar too. The launcher's square map would put it behind him, at 0.7 to his 0.8.
    #[test]
    fn a_scoring_zone_ahead_of_the_pilot_is_ahead_on_the_radar_of_a_map_that_is_not_square() {
        use crate::local::space::{instruments, Frame, Hull};
        use bfe_battle_ui::spawn::view::MapProjection;
        let map = FlightMap { chart_extent: Some(([0., 0.], [1_000., 500.])), ..Default::default() };
        let square = MapProjection { map_x: 0., map_z: 0., map_half: 1_000., ..Default::default() };
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        let seated = |mount| {
            let pilot = Pose { position: [0., 40., 300.], rotation: [0., 0., 0., 1.], ..Default::default() };
            let mut history = History::new(Default::default());
            history.publish(&mut Frame {
                tick: 1,
                cockpit: Some(instruments::Cockpit {
                    mount, slot: 4, generation: 2, seat: 0, can_land: false, flight_state: 2, team: 1,
                    hull: 1., hull_max: 1., speed: 0., speed_max: 1., energy: 0., energy_max: 0.,
                    weapons: [None; 2], target: None,
                }),
                labels: Some(std::sync::Arc::new(instruments::Names::from_parts(&[], &[], None))),
                hulls: vec![Hull { id: 4, generation: 2, team: 1, previous: pilot, current: pilot, ..Default::default() }],
                ..Default::default()
            });
            history
        };
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5;
        let place = |cockpit, at| super::super::view::radar_point(cockpit, square, at).map(|s| s.at(1.));

        let history = seated(Mount::Fighter(0));
        let cockpit = map.sample(&history, 1., None, &catalog).unwrap();
        let pose = cockpit.vehicle.and_then(|v| v.map_pose).expect("the pilot's place");
        let own = pose.map.map(|s| s.at(1.));
        assert!(near(own, [0.5, 0.8]), "{own:?}");
        assert_eq!(pose.yaw.at(1.), 0., "he faces +Z");
        // Only a one-flag battle's small map allows for the chart's shape.
        let reach = |mode| cockpit.map_pose(mode).expect("the pilot's place").reach;
        assert_eq!(reach(Mode::OneFlag), Some([1_000., 500.]));
        for mode in [Mode::HeroAssault, Mode::SpaceAssault, Mode::Other] { assert_eq!(reach(mode), None); }
        let ahead = place(Some(&cockpit), [0., 0., 400.]);
        assert!(near(ahead, [0.5, 0.9]), "ahead of him, not behind: {ahead:?}");
        let aside = place(Some(&cockpit), [100., 0., 300.]);
        assert!(near(aside, [0.55, 0.8]), "level with him, on its own side: {aside:?}");

        // A ship's gun has no place of its own on the map, whose marks lie by the same chart.
        let history = seated(Mount::Turret(0));
        let gun = map.sample(&history, 1., None, &catalog).unwrap();
        assert!(gun.vehicle.is_some_and(|v| v.map_pose.is_none()));
        assert!(near(place(Some(&gun), [0., 0., 400.]), [0.5, 0.9]));

        // On foot the player's own place comes from the square map, and so do the marks.
        assert!(near(place(None, [0., 0., 400.]), [0.5, 0.7]));
        assert!(near(place(None, [0., 0., 300.]), [0.5, 0.65]));
    }

    // A launcher half way through a nine-round clip shows the infinity mark, not 4, and
    // its clip gauge eases from the previous frame's count.
    #[test]
    fn a_craft_weapon_with_a_clip_shows_the_infinity_mark_and_keeps_its_clip_gauge() {
        let weapon = |left: f32| Weapon { index: 3, clip: Some((left, 9.)), heat: None, overheated: false, refire: None };
        let slot = craft_slot(weapon(4.), Some(weapon(5.)), Caption::Literal("Ion Lance"), "lance", Some(70));
        assert_eq!(slot.rounds, None);
        assert_eq!(slot.reserve, None);
        let clip = slot.clip.expect("a clip gauge");
        assert_eq!((clip.value.previous, clip.value.current, clip.maximum), (5., 4., 9.));
        assert_eq!((slot.icon, slot.changed_at), ("lance", Some(70)));
    }

    #[test]
    fn target_bounds_follow_camera_depth_and_exclude_objects_behind_it() {
        let mut camera = View {
            values: [0.; bfe_render::shader::FRAME_FLOATS],
        };
        camera.values[16..32].copy_from_slice(&Matrix4::default().elements);
        camera.values[0] = 1.;
        camera.values[5] = 1.;
        camera.values[11] = -1.;
        assert_eq!(
            bracket(&camera, [0., 0., -4.], 2.),
            Some([0.25, 0.25, 0.75, 0.75])
        );
        assert_eq!(bracket(&camera, [0., 0., 4.], 2.), None);
        // Behind the camera a target keeps its own side: right and above stay right and above.
        let behind = bearing(&camera, [3., 1., 2.], false).unwrap();
        assert_eq!(behind.at, [1.5, -0.5]);
        assert!(behind.facing < 0.);
        let ahead = bearing(&camera, [1., -1., -4.], true).unwrap();
        assert_eq!((ahead.at, ahead.covered), ([0.25, 0.25], true));
        assert!(ahead.facing > 0.9);
    }

    #[test]
    fn space_radar_uses_altitude_and_horizontal_aim_and_a_separate_firing_range() {
        let scan = Radar::read(None);
        assert!(!Radar::read(Some(&bfe_content::json::parse(r#"{"MapScale":0}"#).unwrap())).mapped);
        let sees = |offset, fire| detected(scan, [0., 1.], offset, fire);
        assert!(sees([0., 0., -15.], None));
        assert!(!sees([0., 0., -16.], None));
        assert!(sees([0., 0., 55.], None));
        assert!(!sees([0., 50., 55.], None));
        assert!(!sees([40., 0., 10.], None));
        let edge = map_length(0., 500.);
        assert!(sees([0., 0., -500.], Some(edge)));
        assert!(!sees([0., 0., -501.], Some(edge)));
    }

    #[test]
    fn space_fighter_contacts_turn_with_their_hull_headings() {
        use crate::local::space::{instruments, Counts, Frame, Hull};
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

        let pose_at = |x: f64, z: f64, yaw: f64, pitch: f64, roll: f64| -> Pose {
            let mut q = three::Quaternion::default();
            q.set_from_euler(&three::Euler::new(pitch, yaw, roll, three::EulerOrder::YXZ));
            Pose { position: [x, 0., z], rotation: [q.x, q.y, q.z, q.w], bank: 0., gear: 0. }
        };

        let mut frame = Frame {
            tick: 1,
            radar: [0., 0., 1000.],
            labels: Some(std::sync::Arc::new(instruments::Names {
                radar: [
                    (10, Radar::read(Some(&bfe_content::json::parse(r#"{"MapViewMin":400}"#).unwrap()))),
                    (12, Radar { command: true, ..Radar::read(None) }),
                ].into(),
                craft: Vec::new(),
                weapons: Vec::new(),
                turret_weapons: Vec::new(),
                objects: Vec::new(),
                mission: Default::default(),
            })),
            cockpit: Some(instruments::Cockpit {
                mount: Mount::Fighter(0),
                slot: 1,
                generation: 1,
                seat: 0,
                can_land: false,
                flight_state: 2,
                team: 1,
                hull: 100.,
                hull_max: 100.,
                speed: 0.,
                speed_max: 100.,
                energy: 100.,
                energy_max: 100.,
                weapons: [None, None],
                target: None,
            }),
            hulls: vec![
                Hull {
                    id: 1,
                    generation: 1,
                    piloted: true,
                    class: 10,
                    team: 1,
                    previous: pose_at(0., 0., f64::from(PI), 0., 0.),
                    current: pose_at(0., 0., f64::from(PI), 0., 0.),
                    ..Hull::default()
                },
                Hull {
                    id: 2,
                    generation: 1,
                    piloted: true,
                    class: 10,
                    team: 1,
                    previous: pose_at(200., 0., f64::from(3. * FRAC_PI_4), 0.1, -0.15),
                    current: pose_at(220., 0., f64::from(-3. * FRAC_PI_4), 0.1, -0.15),
                    ..Hull::default()
                },
                Hull {
                    id: 3,
                    generation: 1,
                    piloted: true,
                    class: 11,
                    team: 2,
                    previous: pose_at(0., -200., 0.0, -0.08, 0.2),
                    current: pose_at(0., -210., f64::from(FRAC_PI_2), -0.08, 0.2),
                    ..Hull::default()
                },
            ],
            ..Frame::default()
        };

        // A distant friendly still appears. An enemy next to that ally is
        // outside the viewer's scan, but its empty sister ship is neutral.
        let far = pose_at(800., 0., 0., 0., 0.);
        frame.hulls.push(Hull { id: 4, previous: far, current: far, ..frame.hulls[1] });
        frame.hulls.push(Hull { id: 5, previous: far, current: far, ..frame.hulls[2] });
        frame.hulls.push(Hull { id: 6, piloted: false, ..frame.hulls[4] });
        frame.hulls.push(Hull { id: 7, map_fire_until: 2, ..frame.hulls[4] });
        frame.hulls.push(Hull { id: 8, piloted: false, has_gunner: true, ..frame.hulls[4] });
        frame.hulls.push(Hull { id: 9, class: 12, piloted: false, ..frame.hulls[4] });
        frame.hulls.push(Hull { id: 10, map_fire_until: 1, ..frame.hulls[4] });

        let mut history = History::new(Counts::default());
        history.publish(&mut frame);

        let mut map = FlightMap::default();
        map.symbols.insert(10, "ally_ship".into());
        map.symbols.insert(11, "enemy_ship".into());
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        let cockpit = map.sample(&history, 1.0, None, &catalog).expect("cockpit sample");

        assert!(!cockpit.contacts.iter().any(|c| c.subject.id == 5), "undetected enemy");
        assert!(cockpit.contacts.iter().any(|c| c.subject.id == 4 && c.team == 1));
        assert!(cockpit.contacts.iter().any(|c| c.subject.id == 6 && c.team == 0));
        assert!(cockpit.contacts.iter().any(|c| c.subject.id == 7 && c.team == 2));
        assert!(!cockpit.contacts.iter().any(|c| c.subject.id == 8), "the last gunner still holds the ship");
        assert!(!cockpit.contacts.iter().any(|c| c.subject.id == 9), "enemy command transport");
        assert!(!cockpit.contacts.iter().any(|c| c.subject.id == 10), "the weapon flash has ended");
        let ally = cockpit.contacts.iter().find(|c| c.subject == Subject { id: 2, generation: 1 }).expect("ally fighter");
        let ally_yaw = ally.yaw.expect("ally fighter contact should carry heading");
        assert!((ally_yaw.previous - 3. * FRAC_PI_4).abs() < 1e-4);
        assert!((ally_yaw.current - (-3. * FRAC_PI_4)).abs() < 1e-4);
        assert!(ally_yaw.angle_at(0.5).abs() > 3.1, "expected north wrap at midpoint: {}", ally_yaw.angle_at(0.5));

        let enemy = cockpit.contacts.iter().find(|c| c.subject == Subject { id: 3, generation: 1 }).expect("enemy fighter");
        let enemy_yaw = enemy.yaw.expect("enemy fighter contact should carry heading");
        assert!(enemy_yaw.previous.abs() < 1e-4);
        assert!((enemy_yaw.current - FRAC_PI_2).abs() < 1e-4);
        assert!((enemy_yaw.angle_at(0.5) - FRAC_PI_4).abs() < 1e-4);
    }
}

/// The mission's critical systems in the order it registered them, each with its mark's place
/// and its team's ship and shield pictures. A linked set's first system shows the set's health.
fn assault_systems<'a>(
    frame: &'a crate::local::space::Frame,
    previous: Option<&'a crate::local::space::Frame>,
    hud: &'a crate::local::space::instruments::MissionHud,
    catalog: &bfe_render::hud_model2::catalog::Catalog,
) -> arrayvec::ArrayVec<System<'a>, { bfe_sim::battle::script::state::MAX_CRITICAL_SYSTEMS }> {
    let mut systems = arrayvec::ArrayVec::new();
    for registered in &hud.systems {
        let Some(s) = frame.system(registered.building) else { continue };
        let prior = |f: Option<&'a crate::local::space::Frame>, building: usize, now: &crate::local::space::System| {
            f.and_then(|f| f.system(building)).filter(|p| p.generation == now.generation).map_or((now.health, now.max_health), |p| (p.health, p.max_health))
        };
        let (mut health, mut max) = (s.health, s.max_health);
        let (mut before, mut before_max) = prior(previous, s.building, s);
        for &part in &registered.linked {
            if let Some(l) = frame.system(part) {
                health += l.health;
                max += l.max_health;
                let (h, m) = prior(previous, part, l);
                before += h;
                before_max += m;
            }
        }
        let old_shield = previous
            .and_then(|f| f.system(s.building))
            .filter(|p| p.generation == s.generation)
            .map_or(s.shield, |p| p.shield);
        let team = hud.teams.iter().find(|t| t.id == s.team);
        let art = |pick: fn(&crate::local::space::instruments::TeamNames) -> &str| team.map_or("", pick);
        if systems
            .try_push(System {
                subject: Subject { id: s.building as u32, generation: s.generation },
                team: s.team,
                name: caption(&registered.label, catalog),
                icon: art(|t| t.system_icon.as_str()),
                // One maximum for both samples keeps the drawn fraction continuous.
                hull: gauge(
                    (before / before_max.max(1e-9) * max) as f32,
                    health as f32,
                    max as f32,
                ),
                shield: (s.max_shield > 0.)
                    .then(|| gauge(old_shield as f32, s.shield as f32, s.max_shield as f32)),
                destroyed: !s.alive,
                hud: registered.hud,
                marker: registered.show_marker,
                ship: art(|t| t.ship_icon.as_str()),
                shield_art: art(|t| t.shield_icon.as_str()),
            })
            .is_err()
        {
            break;
        }
    }
    systems
}
