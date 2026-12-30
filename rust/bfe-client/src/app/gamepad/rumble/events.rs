//! Dual-motor rumble cue table and battle event observer for both games.
//!
//! Reads authoritative and predicted presentation facts alongside `Sound::frame`
//! (without gating on audio output, so rumble works even with `--no-audio`) and
//! maps each cue to a short, bounded strong/weak motor pulse.
use super::{
    weapon::{Charge, Recoil, Weapon},
    Motors, RumbleMixer, Source,
};
use crate::local::space::{self, instruments::Mount};
use crate::online::{hud::Hud, receiver::Receiver, replay::Replay};
use bfe_content::{defs::Defs, odf, GameFamily, Value};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::{
    combat::powers::PowerEventKind,
    units::infantry::contact::{Cause, Outcome},
};

/// Maximum queued rumble cues retained in a single frame.
const MAX_CUES: usize = 32;
/// Minimum seconds between vehicle crash pulses so scraping along a wall stays quiet.
const CRASH_COOLDOWN_SECS: f32 = 0.25;
/// Minimum seconds between continuous Force power hold ticks (Choke / Lightning).
const POWER_HOLD_COOLDOWN_SECS: f32 = 0.16;

/// Own-weapon fire class driving motor balance and pulse duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WeaponRumble {
    Silent,
    Tool,
    Melee,
    Throw,
    Pistol,
    Blaster,
    Chaingun,
    Shotgun,
    Sniper,
    HeavyLauncher,
    VehicleLight,
    VehicleHeavy,
}

/// One gameplay event translated to a bounded dual-motor pulse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BattleCue {
    Fire(WeaponRumble),
    Recoil(Recoil),
    SaberHit,
    SaberBlock,
    ForcePower { heavy: bool },
    Damage { fraction: f32, vehicle: bool },
    ShieldHit { fraction: f32 },
    Explosion { intensity: f32 },
    VehicleCrash { severity: f32 },
    FallLanding { severity: f32 },
    Death,
}

fn lerp_motor(lo: u16, hi: u16, t: f32) -> u16 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    (f32::from(lo) + (f32::from(hi) - f32::from(lo)) * t)
        .round()
        .clamp(0.0, f32::from(u16::MAX)) as u16
}

fn lerp_secs(lo: f32, hi: f32, t: f32) -> f32 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    lo + (hi - lo) * t
}

/// Dual-motor (strong low-frequency / weak high-frequency) rumble table.
///
/// Every returned duration is at least `0.065 s` (longer than gilrs's 50 ms FF
/// server tick so play and stop never collapse into one tick) and at most `0.28 s`.
pub(crate) fn pulse_for_cue(cue: BattleCue) -> Option<(Motors, f32)> {
    match cue {
        BattleCue::Recoil(_) => None, // sampled per motor by the mixer
        BattleCue::Fire(weapon) => match weapon {
            WeaponRumble::Silent | WeaponRumble::Melee => None,
            WeaponRumble::Tool => Some((Motors { strong: 0x0000, weak: 0x1800 }, 0.065)),
            WeaponRumble::Throw => Some((Motors { strong: 0x1C00, weak: 0x2E00 }, 0.070)),
            WeaponRumble::Pistol => Some((Motors { strong: 0x1600, weak: 0x3400 }, 0.065)),
            WeaponRumble::Blaster => Some((Motors { strong: 0x2600, weak: 0x4400 }, 0.070)),
            // Steady light high-frequency buzz refreshed only while shots actually fire.
            WeaponRumble::Chaingun => Some((Motors { strong: 0x1A00, weak: 0x3C00 }, 0.085)),
            WeaponRumble::Shotgun => Some((Motors { strong: 0x6200, weak: 0x5200 }, 0.110)),
            WeaponRumble::Sniper => Some((Motors { strong: 0x4600, weak: 0x5A00 }, 0.095)),
            WeaponRumble::HeavyLauncher => Some((Motors { strong: 0x9800, weak: 0x4800 }, 0.175)),
            WeaponRumble::VehicleLight => Some((Motors { strong: 0x3800, weak: 0x4C00 }, 0.080)),
            WeaponRumble::VehicleHeavy => Some((Motors { strong: 0xA800, weak: 0x4C00 }, 0.185)),
        },
        BattleCue::SaberHit => Some((Motors { strong: 0x5800, weak: 0x7A00 }, 0.105)),
        BattleCue::SaberBlock => Some((Motors { strong: 0x3C00, weak: 0x8600 }, 0.090)),
        BattleCue::ForcePower { heavy } => {
            if heavy {
                Some((Motors { strong: 0x6000, weak: 0x8400 }, 0.145))
            } else {
                Some((Motors { strong: 0x3000, weak: 0x5C00 }, 0.095))
            }
        }
        BattleCue::Damage { fraction, vehicle } => {
            let f = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
            if f <= 0.0 {
                return None;
            }
            if vehicle {
                Some((
                    Motors {
                        strong: lerp_motor(0x4800, 0xD400, f),
                        weak: lerp_motor(0x3400, 0x7800, f),
                    },
                    lerp_secs(0.105, 0.210, f),
                ))
            } else {
                Some((
                    Motors {
                        strong: lerp_motor(0x3800, 0xC800, f),
                        weak: lerp_motor(0x4000, 0x9000, f),
                    },
                    lerp_secs(0.095, 0.200, f),
                ))
            }
        }
        BattleCue::ShieldHit { fraction } => {
            let f = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
            if f <= 0.0 {
                return None;
            }
            Some((
                Motors {
                    strong: lerp_motor(0x2000, 0x5800, f),
                    weak: lerp_motor(0x5000, 0x9800, f),
                },
                lerp_secs(0.085, 0.140, f),
            ))
        }
        BattleCue::Explosion { intensity } => {
            let t = if intensity.is_finite() { intensity.clamp(0.0, 1.0) } else { 0.0 };
            if t < 0.08 {
                return None;
            }
            Some((
                Motors {
                    strong: lerp_motor(0x3000, 0xE800, t),
                    weak: lerp_motor(0x2000, 0x7800, t),
                },
                lerp_secs(0.110, 0.280, t),
            ))
        }
        BattleCue::VehicleCrash { severity } => {
            let s = if severity.is_finite() { severity.clamp(0.0, 1.0) } else { 0.0 };
            if s <= 0.0 {
                return None;
            }
            Some((
                Motors {
                    strong: lerp_motor(0x4C00, 0xD800, s),
                    weak: lerp_motor(0x3000, 0x7C00, s),
                },
                lerp_secs(0.120, 0.240, s),
            ))
        }
        BattleCue::FallLanding { severity } => {
            let s = if severity.is_finite() { severity.clamp(0.0, 1.0) } else { 0.0 };
            if s <= 0.0 {
                return None;
            }
            Some((
                Motors {
                    strong: lerp_motor(0x2800, 0x8C00, s),
                    weak: lerp_motor(0x1600, 0x4400, s),
                },
                lerp_secs(0.080, 0.150, s),
            ))
        }
        BattleCue::Death => Some((Motors { strong: 0xD800, weak: 0x7800 }, 0.240)),
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ExplosionProfile {
    power: f32,
    range: f32,
}

fn classify_weapon(record: &Value, vehicle: bool) -> WeaponRumble {
    let class_name = record
        .get("class")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let base = record
        .get("base")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let bank = record
        .get("AnimationBank")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let ord = record.get("ordnance");
    let ord_base = ord
        .and_then(|o| o.get("base"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let shot_delay = odf::num(record.get("ShotDelay"), 0.25);
    let pattern = odf::num(record.get("ShotPatternCount"), 1.0)
        .max(odf::num(record.get("ShotsPerSalvo"), 1.0));
    let ord_damage = ord.map_or(0.0, |o| {
        odf::num(o.get("MaxDamage"), odf::num(o.get("Damage"), 0.0))
    });
    let has_explosion = ord
        .and_then(|o| o.get("explosion").or_else(|| o.get("ExplosionImpact")))
        .is_some();

    if vehicle {
        if matches!(ord_base.as_str(), "missile" | "shell" | "grenade" | "sticky")
            || (has_explosion && shot_delay >= 0.35)
            || [
                "rocket",
                "missile",
                "torp",
                "bomb",
                "mortar",
                "shell",
                "proton",
                "concussion",
                "beam",
            ]
            .iter()
            .any(|k| class_name.contains(k))
            || shot_delay >= 0.55
        {
            return WeaponRumble::VehicleHeavy;
        }
        return WeaponRumble::VehicleLight;
    }

    if base == "melee"
        || bank == "lightsabre"
        || bank == "lightsaber"
        || class_name.contains("lightsabre")
        || class_name.contains("lightsaber")
        || class_name.contains("melee")
    {
        return WeaponRumble::Melee;
    }
    if base == "binoculars"
        || class_name.contains("binocular")
        || class_name.contains("recon")
        || class_name.contains("spy")
    {
        return WeaponRumble::Silent;
    }
    if matches!(base.as_str(), "repair" | "dispenser" | "buff")
        || class_name.contains("fusioncutter")
        || class_name.contains("dispenser")
    {
        return WeaponRumble::Tool;
    }
    if matches!(base.as_str(), "throw" | "detonator" | "remote")
        || bank == "grenade"
        || matches!(ord_base.as_str(), "grenade" | "sticky" | "mine")
        || [
            "thermaldetonator",
            "grenade",
            "detpack",
            "mine",
            "imploder",
        ]
        .iter()
        .any(|k| class_name.contains(k))
    {
        return WeaponRumble::Throw;
    }
    if bank == "bazooka"
        || matches!(ord_base.as_str(), "missile" | "shell")
        || [
            "rocket",
            "missile",
            "mortar",
            "launcher",
            "incinerator",
            "wristrocket",
        ]
        .iter()
        .any(|k| class_name.contains(k))
        || (has_explosion && shot_delay >= 0.6)
    {
        return WeaponRumble::HeavyLauncher;
    }
    if pattern >= 3.0
        || ["shotgun", "flechette", "scatter", "bowcaster"]
            .iter()
            .any(|k| class_name.contains(k))
    {
        return WeaponRumble::Shotgun;
    }
    if ["sniper", "beamrifle", "precision", "rail"]
        .iter()
        .any(|k| class_name.contains(k))
        || (shot_delay >= 0.9 && ord_damage >= 120.0 && !has_explosion)
    {
        return WeaponRumble::Sniper;
    }
    if (shot_delay > 0.0 && shot_delay <= 0.11)
        || [
            "chaingun",
            "minigun",
            "rotary",
            "repeating",
            "repeater",
            "gattling",
            "gatling",
            "wristblaster",
        ]
        .iter()
        .any(|k| class_name.contains(k))
    {
        return WeaponRumble::Chaingun;
    }
    if bank == "pistol"
        || ["pistol", "westar"].iter().any(|k| class_name.contains(k))
    {
        return WeaponRumble::Pistol;
    }
    WeaponRumble::Blaster
}

fn classify_explosion(def: &Value) -> ExplosionProfile {
    let damage = odf::num(def.get("MaxDamage"), odf::num(def.get("Damage"), 0.0)).max(0.0);
    let shake = odf::num(def.get("Shake"), 0.0).max(0.0);
    let push = odf::num(def.get("Push"), 0.0).max(0.0);
    if damage <= 0.0 && shake <= 0.0 && push <= 0.0 {
        return ExplosionProfile::default();
    }
    let radius = odf::num(
        def.get("DamageRadiusOuter"),
        odf::num(def.get("DamageRadius"), 0.0),
    )
    .max(odf::num(
        def.get("ShakeRadiusOuter"),
        odf::num(def.get("ShakeRadius"), 0.0),
    ))
    .max(odf::num(def.get("PushRadiusOuter"), 0.0));
    let range = (radius * 3.5).clamp(12.0, 48.0) as f32;
    let power = if damage > 0.0 {
        ((damage / 180.0).clamp(0.45, 1.35)) as f32
    } else {
        (0.45 + shake.min(1.0) * 0.45) as f32
    };
    ExplosionProfile { power, range }
}

fn explosion_intensity(distance: f64, range: f32, power: f32) -> f32 {
    if !distance.is_finite() || distance < 0.0 || range <= 0.0 || power <= 0.0 {
        return 0.0;
    }
    let frac = 1.0 - (distance as f32 / range);
    if frac <= 0.0 {
        return 0.0;
    }
    (frac.powf(1.5) * power).clamp(0.0, 1.0)
}

fn distance3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn speed3(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn own_fighter(frame: &space::Frame) -> Option<(space::instruments::Cockpit, &space::Hull)> {
    let cockpit = frame
        .cockpit
        .filter(|c| matches!(c.mount, Mount::Fighter(_)))?;
    let hull = frame
        .hulls
        .iter()
        .find(|h| h.id == cockpit.slot && h.generation == cockpit.generation)?;
    Some((cockpit, hull))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEvent<'a> {
    kind: &'a str,
    #[serde(default)]
    action: &'a str,
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    target_id: u32,
    #[serde(default)]
    target_generation: u32,
    #[serde(default)]
    weapon_id: usize,
    #[serde(default)]
    channel: usize,
    #[serde(default)]
    mount_id: u32,
    #[serde(default)]
    mount_generation: u32,
    #[serde(default)]
    seat: usize,
    #[serde(default)]
    repair: bool,
}

impl WireEvent<'_> {
    fn already_fired(&self, cues: &mut crate::online::mounted_feedback::MountedFeedback,
        tick: f64, replaying: bool, ahead: &[bool]) -> bool {
        if self.repair {
            return false;
        }
        // The host emits a zero mount for infantry, including thrown weapons.
        if self.mount_id == 0 {
            return replaying && ahead.get(self.weapon_id) == Some(&true);
        }
        cues.claim(self.owner_generation, (self.mount_id, self.mount_generation, self.seat),
            self.weapon_id, self.channel, tick)
    }
}

// A shotgun publishes one round per pellet. Keep the two streams distinct
// until the first server pellet has claimed the predicted blast.
#[derive(Clone, Copy, PartialEq)]
struct Salvo {
    seat: (u32, u32, usize),
    weapon: usize,
    channel: usize,
    tick: f64,
    predicted: bool,
}

/// Observes one battle's shots, hits, explosions, crashes, landings, Force powers,
/// saber clashes, and deaths for gamepad rumble.
pub(crate) struct BattleFeed {
    salvos: std::collections::VecDeque<Salvo>,
    selected: [usize; 2],
    mounted_feedback: crate::online::mounted_feedback::MountedFeedback,
    family: GameFamily,
    weapons: Vec<Weapon>,
    space_weapons: Vec<(u32, usize)>,
    charging: [Charge; 2],
    charge: Motors,
    clear_mixer: bool,
    prev_mount_active: bool,
    droideka: bool,
    explosions: Vec<ExplosionProfile>,
    ahead: Vec<bool>,
    gun_ids: Vec<usize>,
    epoch: f64,
    life: Option<(u32, u32)>,
    was_alive: bool,
    prev_health: Option<f64>,
    prev_shield: Option<f64>,
    prev_mount: Option<(u32, u32)>,
    prev_mount_health: Option<f64>,
    prev_mount_vel: Option<[f64; 3]>,
    crash_cooldown_s: f32,
    power_hold_cooldown_s: f32,
    was_airborne: bool,
    peak_fall_speed: f64,
    saber_contact_seq: u32,
    hero_power_seq: u32,
    space_tick: Option<u32>,
    prev_space_hull: Option<(usize, u32, f32, [f64; 3])>,
    queue: Vec<BattleCue>,
}

impl BattleFeed {
    pub(crate) fn new(
        family: GameFamily,
        defs: &Defs,
        ahead: Vec<bool>,
        gun_ids: Vec<usize>,
    ) -> Self {
        let mut weapons =
            vec![Weapon::fallback(WeaponRumble::Blaster); defs.registry.weapons.len() + 1];
        let load = |record: &Value, vehicle| {
            Weapon::load(family, record, classify_weapon(record, vehicle))
        };
        for weapon in &defs.weapons {
            if let Some(id) = weapon.registry_id.map(usize::from) {
                if let Some(slot) = weapons.get_mut(id) {
                    *slot = load(&weapon.record, false);
                }
            }
        }
        for vehicle in &defs.vehicles {
            for seat in &vehicle.seats {
                for (record, id) in seat.weapons.iter().zip(&seat.weapon_ids) {
                    if let Some(id) = id.map(usize::from) {
                        if let Some(slot) = weapons.get_mut(id) {
                            let def = record.get("def").unwrap_or(record);
                            *slot = load(def, true);
                        }
                    }
                }
            }
        }
        for prop in &defs.props {
            if let Some(id) = prop.weapon_id.map(usize::from) {
                if let Some(slot) = weapons.get_mut(id) {
                    let def = prop.record.get("weapon").unwrap_or(&prop.record);
                    *slot = load(def, true);
                }
            }
        }
        // Local Space publishes a class hash in place of a registry id.
        let mut space_weapons = Vec::new();
        if family == GameFamily::Swbf2 {
            space_weapons.extend(
                defs.registry
                    .weapons
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (audio_control::swbf2::zero_hash(name), i + 1)),
            );
            space_weapons.sort_unstable();
        }
        let mut explosions = vec![ExplosionProfile::default(); defs.registry.combat.len() + 1];
        for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
            explosions[i + 1] = classify_explosion(def);
        }
        Self {
            salvos: std::collections::VecDeque::with_capacity(MAX_CUES),
            selected: [0; 2],
            mounted_feedback: Default::default(),
            family,
            weapons,
            space_weapons,
            charging: Default::default(),
            charge: Motors::ZERO,
            clear_mixer: false,
            prev_mount_active: false,
            droideka: false,
            explosions,
            ahead,
            gun_ids,
            epoch: f64::NAN,
            life: None,
            was_alive: false,
            prev_health: None,
            prev_shield: None,
            prev_mount: None,
            prev_mount_health: None,
            prev_mount_vel: None,
            crash_cooldown_s: 0.0,
            power_hold_cooldown_s: 0.0,
            was_airborne: false,
            peak_fall_speed: 0.0,
            saber_contact_seq: 0,
            hero_power_seq: 0,
            space_tick: None,
            prev_space_hull: None,
            queue: Vec::with_capacity(MAX_CUES),
        }
    }

    pub(crate) fn discard(&mut self) {
        self.queue.clear();
        self.charging = Default::default();
        self.charge = Motors::ZERO;
    }

    pub(in crate::app::gamepad) fn drain_into(
        &mut self,
        mixer: &mut RumbleMixer,
        alive: bool,
        death_tail_s: &mut f32,
    ) {
        let swbf2 = self.family == GameFamily::Swbf2;
        if swbf2 {
            if std::mem::take(&mut self.clear_mixer) {
                mixer.clear_pulses();
            }
            for (previous, current) in self.selected.iter_mut().zip(self.charging) {
                // A missing prediction frame alone is not a weapon switch.
                if current.weapon == 0 || *previous == current.weapon {
                    continue;
                }
                let old = std::mem::replace(previous, current.weapon);
                if old != 0 {
                    // A late server report can arrive in the switch frame.
                    self.queue.retain(|cue| {
                        !matches!(cue, BattleCue::Recoil(curve) if curve.weapon == old)
                    });
                    mixer.pulses.retain(|pulse| {
                        !matches!(pulse.source, Source::Recoil(curve, _) if curve.weapon == old)
                    });
                }
            }
            mixer.set_charge(std::mem::take(&mut self.charge));
            // A weaker follow-up hit should interrupt the last hit's tail.
            // Hits arriving together still mix within this frame.
            if self.queue.iter().any(|cue| {
                matches!(cue, BattleCue::Damage { .. } | BattleCue::ShieldHit { .. })
            }) {
                mixer.end_hits();
            }
        }
        for cue in self.queue.drain(..) {
            if !matches!(cue, BattleCue::Death) && (!alive || *death_tail_s > 0.) {
                continue;
            }
            if let BattleCue::Recoil(curve) = cue {
                mixer.enqueue(Source::Recoil(curve, 0.), curve.duration());
                continue;
            }
            let Some((motors, duration)) = pulse_for_cue(cue) else {
                continue;
            };
            match cue {
                BattleCue::Death => {
                    mixer.replace_with(motors, duration);
                    *death_tail_s = duration + 0.02;
                }
                BattleCue::Damage { .. } | BattleCue::ShieldHit { .. } if swbf2 => {
                    mixer.enqueue(Source::Hit(motors, 0.), duration);
                }
                BattleCue::Fire(_) if swbf2 => mixer.enqueue(Source::Fire(motors), duration),
                _ => mixer.push(motors, duration),
            }
        }
    }

    fn push(&mut self, cue: BattleCue) {
        if self.queue.len() < MAX_CUES {
            self.queue.push(cue);
        }
    }

    fn fire(&mut self, weapon_id: usize, mounted: bool, level: usize) {
        if weapon_id > 0 {
            if let Some(weapon) = self.weapons.get(weapon_id) {
                self.push(weapon.fire(level, weapon_id));
                return;
            }
        }
        self.push(BattleCue::Fire(if mounted {
            WeaponRumble::VehicleLight
        } else {
            WeaponRumble::Blaster
        }));
    }

    fn repeated_salvo(&mut self, salvo: Salvo) -> bool {
        if self.salvos.contains(&salvo) {
            return true;
        }
        if self.salvos.len() == MAX_CUES {
            self.salvos.pop_front();
        }
        self.salvos.push_back(salvo);
        false
    }

    fn predicted_fire(
        &mut self,
        shot: &crate::online::replay::Shot,
        generation: u32,
        mounted: bool,
    ) {
        if shot.suppressed.get() || shot.recon.is_some() {
            return;
        }
        let weapon_id = self.gun_ids.get(shot.weapon).copied().unwrap_or(0);
        if self.ahead.get(weapon_id) != Some(&true) || self.queue.len() >= MAX_CUES {
            return;
        }
        // The host emits a zero mount for infantry, including thrown weapons.
        let seat = shot
            .mount_key()
            .or((self.family == GameFamily::Swbf2).then_some((0, 0, 0)));
        if let Some(seat) = seat {
            if self.family == GameFamily::Swbf2
                && self.repeated_salvo(Salvo {
                    seat,
                    weapon: weapon_id,
                    channel: shot.button as usize,
                    tick: shot.tick,
                    predicted: true,
                })
            {
                return;
            }
            self.mounted_feedback.remember(
                generation,
                seat,
                weapon_id,
                shot.button as usize,
                shot.tick,
            );
        }
        self.fire(weapon_id, mounted, shot.level);
    }

    fn space_fire(&mut self, hash: u32, class: WeaponRumble) {
        let cue = self
            .space_weapons
            .binary_search_by_key(&hash, |entry| entry.0)
            .ok()
            .and_then(|i| self.weapons.get(self.space_weapons[i].1))
            .map_or(BattleCue::Fire(class), |weapon| weapon.fire_for(0, class, 0));
        self.push(cue);
    }

    fn space_shots(&mut self, frame: &space::Frame) {
        // The online launch list has no shooter identity. Only trust fired
        // flags from the current seat's weapons, never another gunner's.
        if let Some((cockpit, hull)) = own_fighter(frame) {
            let count = usize::from(hull.weapon_count).min(hull.weapons.len());
            for (channel, gun) in cockpit.weapons.into_iter().enumerate() {
                let Some(gun) = gun.filter(|w| w.index < count) else {
                    continue;
                };
                let weapon = hull.weapons[gun.index];
                if weapon.fired {
                    let kind = if channel == 1 {
                        WeaponRumble::VehicleHeavy
                    } else {
                        WeaponRumble::VehicleLight
                    };
                    self.space_fire(weapon.class, kind);
                }
            }
        }
        if let Some(chair) = frame.chair {
            if let Some(turret) = frame
                .turrets
                .iter()
                .find(|t| t.building == chair.building && t.fired)
            {
                self.space_fire(turret.weapon, WeaponRumble::VehicleHeavy);
            }
        }
    }

    fn note_mount_state(&mut self, mounted_now: bool) {
        if self.prev_mount_active && !mounted_now && self.family == GameFamily::Swbf2 {
            self.charging = Default::default();
            self.charge = Motors::ZERO;
            self.clear_mixer = true;
        }
        self.prev_mount_active = mounted_now;
    }

    fn observe_wire_shot(
        &mut self,
        event: &WireEvent<'_>,
        life: (u32, u32),
        mounted: bool,
        tick: f64,
        replaying: bool,
    ) {
        if event.owner_id != life.0 || event.owner_generation != life.1 {
            return;
        }
        if self.family == GameFamily::Swbf2 && event.mount_id != 0 && !mounted {
            return;
        }
        self.confirmed_fire(event, tick, replaying);
    }

    fn confirmed_fire(&mut self, event: &WireEvent<'_>, tick: f64, replaying: bool) {
        if self.family == GameFamily::Swbf2 && !event.repair {
            // Prediction can start or stop between firing and confirmation.
            // Only suppress a shot for which we actually scheduled feedback.
            let seat = (event.mount_id, event.mount_generation, event.seat);
            if self.repeated_salvo(Salvo {
                seat,
                weapon: event.weapon_id,
                channel: event.channel,
                tick,
                predicted: false,
            }) {
                return;
            }
            // A droideka's shown round follows the newest server tick, so the
            // report trails it by the whole round trip and no tick can match.
            let felt = if self.droideka && event.mount_id == 0 {
                replaying && self.ahead.get(event.weapon_id) == Some(&true)
            } else {
                self.mounted_feedback.claim(
                    event.owner_generation,
                    seat,
                    event.weapon_id,
                    event.channel,
                    tick,
                )
            };
            if felt {
                return;
            }
        } else if event.already_fired(&mut self.mounted_feedback, tick, replaying, &self.ahead) {
            return;
        }
        // Schema 8 names the weapon, but carries no charge tier.
        self.fire(event.weapon_id, event.mount_id != 0, 0);
    }

    fn reset_life(&mut self) {
        self.salvos.clear();
        self.selected = [0; 2];
        self.mounted_feedback = Default::default();
        self.charging = Default::default();
        self.charge = Motors::ZERO;
        self.was_alive = false;
        self.prev_health = None;
        self.prev_shield = None;
        self.prev_mount = None;
        self.prev_mount_active = false;
        self.prev_mount_health = None;
        self.prev_mount_vel = None;
        self.was_airborne = false;
        self.peak_fall_speed = 0.0;
        self.prev_space_hull = None;
    }

    fn advance_cursors_only(&mut self, receiver: &Receiver) {
        if let Some(events) = receiver.contacts.as_deref() {
            for e in events.since(self.saber_contact_seq) {
                self.saber_contact_seq = e.sequence;
            }
        }
        if let Some(snap) = receiver.hero_audio.as_deref() {
            for ev in snap.power_events_since(self.hero_power_seq) {
                self.hero_power_seq = ev.sequence;
            }
        }
        if let Some(history) = receiver.space.as_ref() {
            if let Some((frame, _)) = history.sample(receiver.clock.shown) {
                self.space_tick = Some(frame.tick);
            }
        }
    }

    fn observe_life(&mut self, receiver: &Receiver, hud: &Hud, dt: f64) -> Option<(u32, u32)> {
        if self.epoch != receiver.epoch {
            self.epoch = receiver.epoch;
            self.life = None;
            self.reset_life();
            self.crash_cooldown_s = 0.0;
            self.power_hold_cooldown_s = 0.0;
            self.saber_contact_seq = 0;
            self.hero_power_seq = 0;
            self.space_tick = None;
            self.queue.clear();
            if self.family == GameFamily::Swbf2 {
                self.clear_mixer = true;
            }
        }
        let dt_s = if dt.is_finite() && dt > 0.0 {
            dt.min(0.25) as f32
        } else {
            0.0
        };
        self.crash_cooldown_s = (self.crash_cooldown_s - dt_s).max(0.0);
        self.power_hold_cooldown_s = (self.power_hold_cooldown_s - dt_s).max(0.0);

        if receiver.spectator {
            self.discard();
            self.reset_life();
            self.advance_cursors_only(receiver);
            if self.family == GameFamily::Swbf2 {
                self.clear_mixer = true;
            }
            return None;
        }

        if !receiver.own.alive {
            if self.was_alive && !hud.game_over && !hud.over {
                self.queue.clear();
                self.push(BattleCue::Death);
            }
            self.reset_life();
            self.advance_cursors_only(receiver);
            return None;
        }

        let life = (receiver.own.id as u32, receiver.own.generation as u32);
        let fresh_life = !self.was_alive || self.life != Some(life);
        if fresh_life {
            if self.family == GameFamily::Swbf2 {
                self.reset_life();
                self.queue.clear();
                self.clear_mixer = true;
            }
            self.life = Some(life);
            self.was_alive = true;
            self.prev_health = Some(receiver.own.health);
            self.prev_shield = receiver.own.shield;
            self.prev_mount = receiver.own.mount.map(|(id, gen, _)| (id, gen));
            self.prev_mount_active = false;
            self.prev_mount_health = None;
            self.prev_mount_vel = None;
            self.was_airborne = false;
            self.peak_fall_speed = 0.0;
            self.prev_space_hull = None;
        }

        // 1. Infantry health and shield damage.
        if !fresh_life {
            if let Some(prev) = self.prev_health {
                let loss = prev - receiver.own.health;
                if loss >= 1.0 && receiver.own.health.is_finite() {
                    let max_hp = if self.family == GameFamily::Swbf2 {
                        receiver
                            .swbf2_max_health(life.0, life.1)
                            .unwrap_or_else(|| hud.class_health(receiver.own.class))
                    } else {
                        hud.class_health(receiver.own.class)
                    }
                    .max(1.0);
                    let fraction = (loss / max_hp).clamp(0.05, 1.0) as f32;
                    self.push(BattleCue::Damage {
                        fraction,
                        vehicle: false,
                    });
                }
            }
            if let (Some(prev), Some(cur)) = (self.prev_shield, receiver.own.shield) {
                let loss = prev - cur;
                if loss >= 2.0 && cur.is_finite() {
                    let max_sh = hud.class_shield(receiver.own.class).max(100.0);
                    let fraction = (loss / max_sh).clamp(0.05, 1.0) as f32;
                    self.push(BattleCue::ShieldHit { fraction });
                }
            }
        }
        self.prev_health = Some(receiver.own.health);
        self.prev_shield = receiver.own.shield;

        Some(life)
    }

    // 2. Mounted ground/flyer vehicle damage, crash impact, and position.
    fn observe_mount(&mut self, receiver: &Receiver, hud: &Hud, mut own_pos: [f64; 3]) -> [f64; 3] {
        if let Some((vid, vgen, _)) = receiver
            .own
            .mount
            .filter(|_| self.family == GameFamily::Swbf1 || receiver.own.mount_kind == k::VEHICLE)
        {
            let row = receiver.active().find(|row| {
                row[r::KIND] == k::VEHICLE as f64
                    && row[r::ID] as u32 == vid
                    && row[r::GENERATION] as u32 == vgen
            });
            if let Some(row) = row {
                own_pos = [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]];
                let cur_health = row[r::HEALTH];
                let cur_vel = [row[r::VELOCITY], row[r::VELOCITY + 1], row[r::VELOCITY + 2]];
                if self.prev_mount == Some((vid, vgen)) {
                    if let Some(prev_h) = self.prev_mount_health {
                        let loss = prev_h - cur_health;
                        if loss >= 2.0 && cur_health.is_finite() {
                            let max_hp = hud.class_health(row[r::CLASS_ID] as usize).max(200.0);
                            let fraction = (loss / max_hp).clamp(0.08, 1.0) as f32;
                            self.push(BattleCue::Damage {
                                fraction,
                                vehicle: true,
                            });
                        }
                    }
                    if let Some(prev_v) = self.prev_mount_vel {
                        let dv = distance3(cur_vel, prev_v);
                        let prev_speed = speed3(prev_v);
                        let cur_speed = speed3(cur_vel);
                        let hard_decel = prev_speed >= 4.0 && cur_speed < prev_speed * 0.85;
                        let hard_drop = cur_vel[1] - prev_v[1] >= 5.5;
                        if (6.5..=80.0).contains(&dv)
                            && (hard_decel || hard_drop)
                            && self.crash_cooldown_s <= 0.0
                        {
                            let severity = ((dv - 6.5) / 14.0).clamp(0.15, 1.0) as f32;
                            self.push(BattleCue::VehicleCrash { severity });
                            self.crash_cooldown_s = CRASH_COOLDOWN_SECS;
                        }
                    }
                }
                self.prev_mount = Some((vid, vgen));
                self.prev_mount_health = Some(cur_health);
                self.prev_mount_vel = Some(cur_vel);
            }
        } else {
            self.prev_mount = None;
            self.prev_mount_health = None;
            self.prev_mount_vel = None;
        }
        own_pos
    }

    pub(crate) fn frame(&mut self, receiver: &Receiver, replay: &Replay, hud: &Hud, dt: f64) {
        let Some(life) = self.observe_life(receiver, hud, dt) else {
            return;
        };
        let body_pos = replay
            .body
            .as_ref()
            .map_or(receiver.own.position, |b| b.position);
        let mut own_pos = self.observe_mount(receiver, hud, body_pos);
        self.droideka = receiver.own.walker;
        let mut in_space_craft = false;
        let mut in_space_chair = false;

        if self.family == GameFamily::Swbf2 {
            self.charge = Charge::observe(
                &mut self.charging,
                &self.weapons,
                &self.gun_ids,
                replay.selected(),
                replay.weapons(),
                |def| hud.weapon_channel(def),
                if dt.is_finite() {
                    dt.max(0.) as f32
                } else {
                    0.
                },
            );
        }

        // 3. Space cockpit shots, hull hits, crashes, and ship destructions (2005 Space).
        if let Some(history) = receiver.space.as_ref() {
            if let Some((frame, _)) = history.sample(receiver.clock.shown) {
                in_space_chair = frame.chair.is_some();
                if let Some((cockpit, hull)) = own_fighter(frame) {
                    in_space_craft = true;
                    own_pos = hull.current.position;
                    if let Some((prev_slot, prev_gen, prev_h, prev_v)) = self.prev_space_hull {
                        if prev_slot == cockpit.slot && prev_gen == cockpit.generation {
                            let loss = prev_h - cockpit.hull;
                            if loss >= 2.0 && cockpit.hull.is_finite() {
                                let fraction =
                                    (loss / cockpit.hull_max.max(100.0)).clamp(0.08, 1.0);
                                self.push(BattleCue::Damage {
                                    fraction,
                                    vehicle: true,
                                });
                            }
                            let dv = distance3(hull.velocity, prev_v);
                            let prev_speed = speed3(prev_v);
                            let cur_speed = speed3(hull.velocity);
                            if (14.0..=180.0).contains(&dv)
                                && prev_speed >= 12.0
                                && cur_speed < prev_speed * 0.80
                                && self.crash_cooldown_s <= 0.0
                            {
                                let severity = ((dv - 14.0) / 36.0).clamp(0.18, 1.0) as f32;
                                self.push(BattleCue::VehicleCrash { severity });
                                self.crash_cooldown_s = CRASH_COOLDOWN_SECS;
                            }
                        }
                    }
                    self.prev_space_hull = Some((
                        cockpit.slot,
                        cockpit.generation,
                        cockpit.hull,
                        hull.velocity,
                    ));
                } else {
                    self.prev_space_hull = None;
                }

                for new in history.after(self.space_tick, frame.tick) {
                    if in_space_craft || in_space_chair {
                        self.space_shots(new);
                    }
                    for death in &new.deaths {
                        let dist = distance3(own_pos, death.position);
                        let intensity = explosion_intensity(dist, 140.0, 1.0);
                        if intensity >= 0.08 {
                            self.push(BattleCue::Explosion { intensity });
                        }
                    }
                    self.space_tick = Some(new.tick);
                }
            }
        }

        self.note_mount_state(receiver.own.mount.is_some() || in_space_craft || in_space_chair);

        // 4. Landing from a fall (on foot only).
        if receiver.own.mount.is_none() && !in_space_craft {
            let airborne = replay
                .body
                .as_ref()
                .map_or(receiver.own.air != 0, |b| b.air.is_some());
            let vy = replay
                .body
                .as_ref()
                .map_or(receiver.own.velocity[1], |b| b.velocity[1]);
            if airborne {
                self.was_airborne = true;
                if vy.is_finite() && vy < 0.0 {
                    self.peak_fall_speed = self.peak_fall_speed.max(-vy);
                }
            } else if self.was_airborne {
                if self.peak_fall_speed >= 5.5 {
                    let severity = ((self.peak_fall_speed - 5.5) / 10.5).clamp(0.15, 1.0) as f32;
                    self.push(BattleCue::FallLanding { severity });
                }
                self.was_airborne = false;
                self.peak_fall_speed = 0.0;
            }
        } else {
            self.was_airborne = false;
            self.peak_fall_speed = 0.0;
        }

        // 5. Predicted own shots (matches Sound::frame deduplication against schema 8).
        let replaying = replay.shots_ahead();
        for shot in &replay.shots {
            self.predicted_fire(shot, life.1, receiver.own.mount.is_some());
        }

        // 6. Local 2005 lightsaber contacts.
        if let Some(events) = receiver.contacts.as_deref() {
            for e in events.since(self.saber_contact_seq) {
                self.saber_contact_seq = e.sequence;
                let own_attacker =
                    e.source.is_some_and(|s| s.slot == life.0 && s.generation == life.1);
                let own_defender = e.target.slot == life.0 && e.target.generation == life.1;
                match (e.cause, e.outcome) {
                    (Cause::Saber { .. } | Cause::Throw { .. }, Outcome::Hit) if own_attacker => {
                        self.push(BattleCue::SaberHit);
                    }
                    (_, Outcome::Blocked | Outcome::Deflected) if own_defender => {
                        self.push(BattleCue::SaberBlock);
                    }
                    _ => {}
                }
            }
        }

        // 7. Local 2005 hero Force powers (discrete casts and continuous holds).
        if let Some(snap) = receiver.hero_audio.as_deref() {
            for ev in snap.power_events_since(self.hero_power_seq) {
                self.hero_power_seq = ev.sequence;
                if ev.caster_slot != life.0 || ev.caster_generation != life.1 {
                    continue;
                }
                match ev.kind {
                    PowerEventKind::Cast | PowerEventKind::Hit | PowerEventKind::Thrown => {
                        self.push(BattleCue::ForcePower { heavy: true });
                    }
                    PowerEventKind::Blocked | PowerEventKind::Buffed => {
                        self.push(BattleCue::ForcePower { heavy: false });
                    }
                    PowerEventKind::Held => {
                        if self.power_hold_cooldown_s <= 0.0 {
                            self.push(BattleCue::ForcePower { heavy: false });
                            self.power_hold_cooldown_s = POWER_HOLD_COOLDOWN_SECS;
                        }
                    }
                }
            }
            if snap
                .holds()
                .any(|h| h.caster_slot == life.0 && h.caster_generation == life.1)
                && self.power_hold_cooldown_s <= 0.0
            {
                self.push(BattleCue::ForcePower { heavy: false });
                self.power_hold_cooldown_s = POWER_HOLD_COOLDOWN_SECS;
            }
        }

        // 8. Authoritative combat publications: schema 5 explosions, schema 8 own shots & online hero cues.
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::COMBAT as f64 {
                continue;
            }
            if field.row[r::SCHEMA] == 5.0 && field.length == 33 {
                let b = &field.bytes[..33];
                let definition = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
                let profile = self
                    .explosions
                    .get(definition)
                    .copied()
                    .unwrap_or_default();
                if profile.power > 0.0 {
                    let pos: [f64; 3] = std::array::from_fn(|i| {
                        f64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap())
                    });
                    let dist = distance3(own_pos, pos);
                    let intensity = explosion_intensity(dist, profile.range, profile.power);
                    if intensity >= 0.08 {
                        self.push(BattleCue::Explosion { intensity });
                    }
                }
                continue;
            }
            if field.row[r::SCHEMA] != 8.0 {
                continue;
            }
            let Ok(ev) = serde_json::from_slice::<WireEvent>(&field.bytes[..field.length]) else {
                continue;
            };
            match ev.kind {
                "shot" => {
                    self.observe_wire_shot(
                        &ev,
                        life,
                        receiver.own.mount.is_some(),
                        field.row[r::TICK],
                        replaying,
                    );
                }
                "contact" if receiver.contacts.is_none() => {
                    let own_attacker = ev.owner_id == life.0 && ev.owner_generation == life.1;
                    let own_defender = ev.target_id == life.0 && ev.target_generation == life.1;
                    match ev.action {
                        "hit" | "throwHit" if own_attacker => self.push(BattleCue::SaberHit),
                        "blocked" | "deflected" if own_defender => {
                            self.push(BattleCue::SaberBlock);
                        }
                        _ => {}
                    }
                }
                "power"
                    if receiver.hero_audio.is_none()
                        && ev.owner_id == life.0
                        && ev.owner_generation == life.1 =>
                {
                    match ev.action {
                        "cast" | "hit" | "thrown" => {
                            self.push(BattleCue::ForcePower { heavy: true });
                        }
                        "blocked" => self.push(BattleCue::ForcePower { heavy: false }),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod swbf2;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::gamepad::rumble::{RumbleMixer, RumbleSink, MAX_PULSE_SECS};
    use crate::input::controller::VibrationLevel;

    #[derive(Default)]
    struct RecordSink {
        now_ms: u32,
        writes: Vec<(u32, Motors)>,
    }

    impl RumbleSink for RecordSink {
        fn write(&mut self, motors: Motors) {
            self.writes.push((self.now_ms, motors));
        }
    }

    fn val(json: &str) -> Value {
        bfe_content::json::parse(json).unwrap()
    }

    #[test]
    fn zero_mount_on_a_returned_infantry_shot_does_not_rumble_twice() {
        let mut cues = crate::online::mounted_feedback::MountedFeedback::default();
        let mut event: WireEvent = serde_json::from_str(
            r#"{"kind":"shot","ownerId":10,"ownerGeneration":1,"weaponId":1,"mountId":0,"mountGeneration":0,"seat":0}"#
        ).unwrap();
        let predicted = [false, true];
        assert!(event.already_fired(&mut cues, 10., true, &predicted));
        assert!(!event.already_fired(&mut cues, 10., false, &predicted));
        event.mount_id = 3;
        event.mount_generation = 1;
        assert!(!event.already_fired(&mut cues, 10., true, &predicted));
        cues.remember(1, (3, 1, 0), 1, 0, 10.);
        assert!(event.already_fired(&mut cues, 11., true, &predicted));
        assert!(!event.already_fired(&mut cues, 12., true, &predicted));
    }

    #[test]
    fn weapon_and_explosion_classification_distinguish_classes_and_ignore_cosmetic_sparks() {
        let pistol = val(r#"{"class":"rep_weap_inf_pistol","AnimationBank":"pistol","ShotDelay":"0.22"}"#);
        let blaster = val(r#"{"class":"rep_weap_inf_rifle","AnimationBank":"rifle","ShotDelay":"0.20"}"#);
        let chaingun = val(r#"{"class":"rep_weap_inf_chaingun","AnimationBank":"rifle","ShotDelay":"0.07"}"#);
        let shotgun = val(r#"{"class":"rep_weap_inf_shotgun","ShotPatternCount":"5","ShotDelay":"0.65"}"#);
        let sniper = val(r#"{"class":"rep_weap_inf_sniperrifle","ShotDelay":"1.2","ordnance":{"MaxDamage":"180"}}"#);
        let rocket = val(r#"{"class":"rep_weap_inf_rocket_launcher","AnimationBank":"bazooka","ordnance":{"base":"missile"}}"#);
        let grenade = val(r#"{"class":"rep_weap_inf_thermaldetonator","base":"throw","ordnance":{"base":"grenade"}}"#);
        let saber = val(r#"{"class":"jed_weap_lightsabre","AnimationBank":"lightsabre","base":"melee"}"#);
        let binocs = val(r#"{"class":"com_weap_inf_binoculars","base":"binoculars"}"#);
        let laser_cannon = val(r#"{"class":"rep_weap_fly_jedifighter_cannon","ShotDelay":"0.18"}"#);
        let torpedo = val(r#"{"class":"rep_weap_fly_jedifighter_torpedo","ShotDelay":"1.5","ordnance":{"base":"missile"}}"#);

        assert_eq!(classify_weapon(&pistol, false), WeaponRumble::Pistol);
        assert_eq!(classify_weapon(&blaster, false), WeaponRumble::Blaster);
        assert_eq!(classify_weapon(&chaingun, false), WeaponRumble::Chaingun);
        assert_eq!(classify_weapon(&shotgun, false), WeaponRumble::Shotgun);
        assert_eq!(classify_weapon(&sniper, false), WeaponRumble::Sniper);
        assert_eq!(classify_weapon(&rocket, false), WeaponRumble::HeavyLauncher);
        assert_eq!(classify_weapon(&grenade, false), WeaponRumble::Throw);
        assert_eq!(classify_weapon(&saber, false), WeaponRumble::Melee);
        assert_eq!(classify_weapon(&binocs, false), WeaponRumble::Silent);
        assert_eq!(classify_weapon(&laser_cannon, true), WeaponRumble::VehicleLight);
        assert_eq!(classify_weapon(&torpedo, true), WeaponRumble::VehicleHeavy);

        // Zero-damage cosmetic sparks produce no explosion profile; real grenades do.
        let spark = val(r#"{"Damage":"0","Shake":"0"}"#);
        let det = val(r#"{"Damage":"220","DamageRadiusOuter":"6.5"}"#);
        assert_eq!(classify_explosion(&spark).power, 0.0);
        let det_prof = classify_explosion(&det);
        assert!(det_prof.power > 1.0 && det_prof.range >= 20.0);
        let near = explosion_intensity(2.0, det_prof.range, det_prof.power);
        let mid = explosion_intensity(10.0, det_prof.range, det_prof.power);
        let far = explosion_intensity(40.0, det_prof.range, det_prof.power);
        assert!(near > mid && mid > 0.08 && far == 0.0);
    }

    #[test]
    fn cue_table_scales_meaningfully_and_respects_tick_and_upper_bounds() {
        let (pistol_m, pistol_s) = pulse_for_cue(BattleCue::Fire(WeaponRumble::Pistol)).unwrap();
        let (blaster_m, blaster_s) = pulse_for_cue(BattleCue::Fire(WeaponRumble::Blaster)).unwrap();
        let (rocket_m, rocket_s) = pulse_for_cue(BattleCue::Fire(WeaponRumble::HeavyLauncher)).unwrap();
        assert!(pistol_m.strong < blaster_m.strong && blaster_m.strong < rocket_m.strong);
        assert!(pistol_s >= 0.065 && blaster_s >= 0.065 && rocket_s > blaster_s);

        let (small_dmg, small_s) = pulse_for_cue(BattleCue::Damage { fraction: 0.1, vehicle: false }).unwrap();
        let (big_dmg, big_s) = pulse_for_cue(BattleCue::Damage { fraction: 0.9, vehicle: false }).unwrap();
        assert!(big_dmg.strong > small_dmg.strong && big_s > small_s);

        let (near_exp, near_s) = pulse_for_cue(BattleCue::Explosion { intensity: 0.95 }).unwrap();
        let (mid_exp, _) = pulse_for_cue(BattleCue::Explosion { intensity: 0.30 }).unwrap();
        assert!(near_exp.strong > mid_exp.strong && near_s <= MAX_PULSE_SECS);
        assert!(pulse_for_cue(BattleCue::Explosion { intensity: 0.02 }).is_none());

        let (hit_m, _) = pulse_for_cue(BattleCue::SaberHit).unwrap();
        let (block_m, _) = pulse_for_cue(BattleCue::SaberBlock).unwrap();
        assert!(block_m.weak > block_m.strong && hit_m.strong > block_m.strong);

        let (fall_m, _) = pulse_for_cue(BattleCue::FallLanding { severity: 0.6 }).unwrap();
        let (crash_m, _) = pulse_for_cue(BattleCue::VehicleCrash { severity: 0.8 }).unwrap();
        let (force_m, _) = pulse_for_cue(BattleCue::ForcePower { heavy: true }).unwrap();
        let (death_m, death_s) = pulse_for_cue(BattleCue::Death).unwrap();
        for (m, s) in [
            (fall_m, 0.1),
            (crash_m, 0.15),
            (force_m, 0.145),
            (death_m, death_s),
        ] {
            assert!(!m.is_zero());
            assert!((0.065..=MAX_PULSE_SECS).contains(&s));
        }
        assert!(pulse_for_cue(BattleCue::Fire(WeaponRumble::Silent)).is_none());
        assert!(pulse_for_cue(BattleCue::Fire(WeaponRumble::Melee)).is_none());
    }

    #[test]
    fn chaingun_buzzes_while_firing_then_stops_and_death_plays_once_then_silences() {
        let mut mixer = RumbleMixer::default();
        let mut sink = RecordSink::default();
        mixer.set_gain(VibrationLevel::Medium.gain());

        // Chaingun fires every 70 ms for 4 shots, then stops.
        let (cg_motors, cg_dur) = pulse_for_cue(BattleCue::Fire(WeaponRumble::Chaingun)).unwrap();
        for tick in 0..40u32 {
            sink.now_ms = tick * 10;
            if tick > 0 {
                mixer.advance(0.010);
            }
            if tick <= 21 && tick % 7 == 0 {
                mixer.push(cg_motors, cg_dur);
            }
            mixer.sync(&mut sink);
        }
        assert!(sink.writes.iter().any(|(_, m)| !m.is_zero()));
        assert_eq!(sink.writes.last().map(|(_, m)| *m), Some(Motors::ZERO));
        let stop_ms = sink.writes.last().unwrap().0;
        assert!(stop_ms <= 320, "chaingun must stop promptly after release: {stop_ms} ms");

        // Vibration level scales live output monotonically: Off < Low < Medium < High.
        let (rocket_m, rocket_s) = pulse_for_cue(BattleCue::Fire(WeaponRumble::HeavyLauncher)).unwrap();
        let mut peaks = Vec::new();
        for level in VibrationLevel::ALL {
            let mut m = RumbleMixer::default();
            let mut s = RecordSink::default();
            m.set_gain(level.gain());
            m.push(rocket_m, rocket_s);
            m.sync(&mut s);
            peaks.push(s.writes.last().map_or(0, |(_, w)| w.strong));
        }
        assert_eq!(peaks[0], 0);
        assert!(peaks[0] < peaks[1] && peaks[1] < peaks[2] && peaks[2] < peaks[3]);

        // Death replaces active pulses with one firm pulse, then stops at zero.
        let mut death_mixer = RumbleMixer::default();
        let mut death_sink = RecordSink::default();
        death_mixer.set_gain(VibrationLevel::High.gain());
        death_mixer.push(cg_motors, 0.5);
        death_mixer.sync(&mut death_sink);
        let (death_m, death_s) = pulse_for_cue(BattleCue::Death).unwrap();
        death_mixer.replace_with(death_m, death_s);
        death_mixer.sync(&mut death_sink);
        assert_eq!(death_sink.writes.last().unwrap().1, death_m);
        for tick in 1..40u32 {
            death_sink.now_ms = tick * 10;
            death_mixer.advance(0.010);
            death_mixer.sync(&mut death_sink);
        }
        assert_eq!(death_sink.writes.last().unwrap().1, Motors::ZERO);
    }
}
