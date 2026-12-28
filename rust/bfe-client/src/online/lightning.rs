//! The arc caster's lightning, in
//! the look the player's arcCasterEffects setting names. Classic: every live
//! bolt is redrawn as camera-facing ribbons, one dynamic mesh per texture.
//! Enhanced: lit, animated arcs that leap from the gun to whoever they
//! strike, crawl over his body and throw sparks, drawn as glowing capsules.
//! The bolts' lives, shapes, vertices and capsules are the shared owner's
//! (bfe_presentation::effects::lightning); this is its page: the effect
//! library's LightningBolt settings, the server's "lightning" records, what
//! the owner reads of the bodies drawn, and the renderer's mesh and batch.
use super::receiver::Receiver;
use crate::render_bridge::Bridge;
use bfe_content::Value;
use bfe_content_native::BattleContent;
use bfe_presentation::{
    effects::{
        lightning::{Actor, Collision, Definition, DrawCamera, Lightning, PowerEndpoints, Reaction, Ribbon},
        lightning_layout::{
            lightning_bolt as bo, lightning_camera as cam, lightning_capsule as ca, lightning_counts as h, lightning_frame as f,
            lightning_light as li, lightning_limits as lim, lightning_node as no, lightning_readers as rd, lightning_shock as so, lightning_spawn as sp,
            lightning_unit as u,
        },
    },
    network_layout::{net_kind as k, net_record as r},
};
use bfe_render::effects as render;
use std::collections::BTreeMap;

// The mesh holds every vertex the owner can write, three floats of position,
// two of uv and four of colour each, then three indices a vertex.
const RIBBONS: usize = lim::VERTICES * 9 + lim::VERTICES * 3;
// The Enhanced look's capsules follow the ribbons' room, twenty floats each,
// then the batch's five material values.
// After them, the capsules drawn with the first person arms (the crackle on
// the player's own gun and a strike on his arms: a few dozen at most) and
// the same five values.
pub(crate) const VIEW_CAPSULES: usize = 1024;
pub const FLOATS: usize = RIBBONS + lim::CAPSULES * ca::STRIDE + 8 + VIEW_CAPSULES * ca::STRIDE + 8;

// ArcLightning's upper-body joint limits, in radians. Match only bones
// actually present on this model, in the original random sampling order.
const TWITCH: [(&str, f64); lim::JOINTS] = [
    ("bone_b_spine", 0.08), ("bone_ribcage", 0.10), ("bone_neck", 0.12), ("bone_head", 0.18),
    ("bone_l_clavicle", 0.10), ("bone_r_clavicle", 0.10),
    ("bone_l_upperarm", 0.26), ("bone_r_upperarm", 0.26),
    ("bone_l_forearm", 0.32), ("bone_r_forearm", 0.32),
];

/// Only the rig currently drawn in the first-person pass can supply these
/// anchors. Without a fire point a hit may still end on the hand.
#[derive(Clone, Copy)]
pub(crate) struct ArmPose {
    grip: [f64; 3],
    wrist: Option<[f64; 3]>,
    muzzle: Option<[f64; 3]>,
}

impl ArmPose {
    pub(crate) fn new(hand: &[f64; 16], wrist: Option<[f64; 3]>, local: Option<[f64; 3]>) -> Option<Self> {
        let valid = |p: &[f64; 3]| p.iter().all(|&v| (v as f32).is_finite());
        let grip = [hand[12], hand[13], hand[14]];
        if !hand.iter().all(|&v| (v as f32).is_finite()) || (hand[15] - 1.).abs() > 1e-6 {
            return None;
        }
        let muzzle = local.map(|[x, y, z]| {
            let mut point = three::Vector3::new(x, y, z);
            point.apply_matrix4(&three::Matrix4 { elements: *hand });
            [point.x, point.y, point.z]
        }).filter(valid);
        Some(Self { grip, wrist: wrist.filter(valid), muzzle })
    }
}

/// Material inputs for the existing skinned shock overlay. The published
/// intensity already contains the effect's envelope and overlay gain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShockOverlay {
    pub time: f64,
    pub intensity: f64,
    pub seed: f64,
    pub color: [f64; 3],
}

impl ShockOverlay {
    /// The shock shader reads these seven words starting at REC_EXTRA + 4.
    /// Its shell sits twelve millimetres above the posed skin.
    pub fn values(self) -> [f64; 7] {
        let [r, g, b] = self.color;
        [self.time, self.intensity, self.seed, 0.012, r, g, b]
    }
}

/// What the Enhanced look reads of one drawn body (ArcLightning.publishUnits
/// and publishDetails): observations only, the owner decides what to draw.
pub struct Unit {
    pub identity: (u32, u32),
    pub dead: bool,
    pub mounted: bool,
    pub held: bool,
    pub walker: bool,
    pub first_person: bool,
    // The player's own body.
    pub own: bool,
    // Drawn this frame: not gone, not hidden behind the player's own eyes.
    pub shown: bool,
    pub root: [f64; 3],
    // PlayerCombat.drawnGunOrigin, and the fire points of his lightning
    // weapon and of the weapon in his hands, where the body has them.
    pub origin: Option<[f64; 3]>,
    pub muzzle: Option<[f64; 3]>,
    pub current_muzzle: Option<[f64; 3]>,
    // The cone length of the lightning weapon he carries, if any, and the
    // colour of the bolt the weapon in his hands throws.
    pub cone: Option<f64>,
    pub color: Option<[f64; 4]>,
    // The weapon in his hands is a lightning weapon held at a charge, for
    // how long, of how long it can be held.
    pub charging: bool,
    pub pressed: f64,
    pub max_pressed: f64,
    // His shield bubble while it is up and drawn: its centre and radii.
    pub shield: Option<([f64; 3], [f64; 3])>,
}
/// Mounted vehicle/turret muzzle flash and flash-light settings for 2004 battles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MountedFlash {
    pub scale: f64,
    pub length: f64,
    pub color: [f64; 4],
    pub light: Option<([f64; 3], f64, f64)>,
}

/// What the Enhanced look needs to know of the battle's weapons, by their
/// registry ids: where a held gun's muzzle is in its model, how long its
/// muzzle flash shows and in what colour, the colour of the bolt it throws
/// and how long it can be held at a charge; and, by class, the lightning
/// weapon a soldier of it carries with its cone length.
pub struct Guns {
    pub muzzles: Vec<Option<[f64; 3]>>,
    pub flashes: Vec<(f64, [f64; 4])>,
    /// Each weapon's muzzle flash light (`FlashLightColor` 0..1 times its
    /// alpha, `FlashLightRadius`, `FlashLightDuration`), None without one.
    pub flash_lights: Vec<Option<([f64; 3], f64, f64)>>,
    /// Mounted vehicle/turret muzzle flash and light settings, by wire weapon id.
    pub mounted_flashes: Vec<Option<MountedFlash>>,
    /// Mounted weapon primary ordnance combat id, by wire weapon id.
    pub mounted_rounds: Vec<usize>,
    /// Recon droid blaster muzzle flash and light settings, by wire combat round id.
    pub recon_flashes: Vec<Option<MountedFlash>>,
    /// Whether a combat round id is fired by a recon droid (keeps its launch point).
    pub recon_rounds: Vec<bool>,
    pub colors: Vec<Option<[f64; 4]>>,
    pub holds: Vec<f64>,
    pub casters: Vec<Option<(usize, f64)>>,
    /// By a round's wire class: the classes that fire it, each with the
    /// weapon it fires it from.
    pub shooters: Vec<Vec<(usize, usize)>>,
    /// The weapons whose shot the player's own client shows at the trigger
    /// press (PredictedShots.fire: any that fires a round or grenade, but for
    /// emitter lightning), and each weapon's registry id and hand-throw
    /// pose (`Some(true)` grenade, `Some(false)` dispenser/detonator/remote)
    /// by its place in the battle's weapon list.
    pub ahead: Vec<bool>,
    pub ids: Vec<usize>,
    pub thrown: Vec<Option<bool>>,
    /// Each weapon's ChargeUpEffect, the glow at its fire point while it is
    /// held at a charge.
    pub charge_effects: Vec<Option<String>>,
}
pub(crate) fn predicts_ahead(ordnance_base: Option<&str>) -> bool {
    ordnance_base.is_some_and(|base| base != "emitterordnance")
}
/// A weapon can use the grenade or remote timer and still fire from the
/// shoulder. Only an explicit HideOnFire zero keeps it in the hand on release.
pub(crate) fn thrown_weapon_kind(weapon_base: Option<&str>, hide_on_fire: Option<f64>) -> Option<bool> {
    if hide_on_fire == Some(0.) {
        return None;
    }
    match weapon_base? {
        "grenade" => Some(true),
        "dispenser" | "detonator" | "remote" => Some(false),
        _ => None,
    }
}
fn non_empty_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Resolve a weapon's authored `ChargeUpEffect` from its base record, `NextCharge`
/// tiers, ordered ODF `properties` pairs, or (for 2005) the mission effect pack's
/// `bindings["wpnc/<weapon>"]["ChargeUpEffect"]`.
fn charge_up_effect_name(
    record: &Value,
    charges: Option<&[Value]>,
    bindings: Option<&Value>,
    class_name: &str,
    registry_name: &str,
) -> Option<String> {
    if let Some(name) = non_empty_text(record.get("ChargeUpEffect")) {
        return Some(name);
    }
    if let Some(levels) = charges {
        for level in levels {
            if let Some(name) = non_empty_text(level.get("ChargeUpEffect")) {
                return Some(name);
            }
        }
    }
    if let Some(props) = record.get("properties").and_then(Value::as_array) {
        for pair in props.iter().rev() {
            if let Some([k, v]) = pair.as_array() {
                if k.as_str().is_some_and(|k| k.eq_ignore_ascii_case("ChargeUpEffect")) {
                    if let Some(name) = non_empty_text(Some(v)) {
                        return Some(name);
                    }
                }
            }
        }
    }
    let bindings = bindings.and_then(Value::as_object)?;
    for candidate in [class_name, registry_name] {
        if candidate.is_empty() {
            continue;
        }
        let key = format!("wpnc/{candidate}");
        let entry = bindings.get(&key).or_else(|| {
            bindings
                .entries()
                .find(|(k, _)| k.eq_ignore_ascii_case(&key))
                .map(|(_, v)| v)
        });
        if let Some(list) = entry
            .and_then(|e| e.get("ChargeUpEffect"))
            .and_then(Value::as_array)
        {
            if let Some(name) = list.iter().find_map(|v| non_empty_text(Some(v))) {
                return Some(name);
            }
        }
    }
    None
}

/// Read authored `MuzzleFlash`, `FlashLength`, `FlashColor`, and `FlashLight*`
/// for a mounted vehicle or turret weapon. Returns `None` when the weapon
/// authors neither a known muzzle flash preset nor a flash light.
pub(crate) fn mounted_flash_of(record: &Value) -> Option<MountedFlash> {
    // 2004 presets set both scale and default length (small 0.1 s, med 0.15 s,
    // large 0.3 s) with default yellow tint (255, 255, 50). Unknown names
    // (such as `lrg_weap_discharge`) draw no mesh flash in the original game.
    let (scale, default_length) = match record.get("MuzzleFlash").and_then(Value::as_str).map(str::trim) {
        Some(p) if p.eq_ignore_ascii_case("small_muzzle_flash") => (0.6, 0.1),
        Some(p) if p.eq_ignore_ascii_case("med_muzzle_flash") => (1.0, 0.15),
        Some(p) if p.eq_ignore_ascii_case("large_muzzle_flash") => (1.8, 0.3),
        _ => (0.0, 0.1),
    };
    // Prepared 2004 data writes FlashLength 0.1 whenever a weapon omits it;
    // treat 0.1 as unset so the preset's length applies, while any other
    // authored positive value overrides it.
    let length = record
        .get("FlashLength")
        .and_then(Value::as_f64)
        .filter(|l| l.is_finite() && *l > 0. && (*l - 0.1).abs() > 1e-6)
        .unwrap_or(default_length);
    let mut color = [1., 1., 50. / 255., 1.];
    if let Some(Value::Array(list)) = record.get("FlashColor") {
        for (slot, value) in color.iter_mut().zip(list.iter()) {
            *slot = value.as_f64().unwrap_or(255.) / 255.;
        }
    }
    let number = |key: &str| record.get(key).and_then(Value::as_f64).unwrap_or(0.);
    let (radius, duration) = (number("FlashLightRadius"), number("FlashLightDuration"));
    let light = (radius > 0. && duration > 0.).then(|| {
        let mut rgba = [255.; 4];
        if let Some(Value::Array(list)) = record.get("FlashLightColor") {
            for (slot, value) in rgba.iter_mut().zip(list.iter()) {
                *slot = value.as_f64().unwrap_or(255.);
            }
        }
        let a = rgba[3] / 255.;
        ([rgba[0] / 255. * a, rgba[1] / 255. * a, rgba[2] / 255. * a], radius, duration)
    });
    (scale > 0.0 || light.is_some()).then_some(MountedFlash { scale, length, color, light })
}

impl Guns {
    pub fn new(content: &BattleContent) -> Result<Self, String> {
        use bfe_content::derived::Muzzle;
        let defs = content.defs()?;
        let bolts = definitions(content);
        let swbf2 = content.content.battle.family == bfe_family::GameFamily::Swbf2;
        let effect_bindings = swbf2.then(|| content.visual_effects().get("bindings")).flatten();
        let weapons = defs.registry.weapons.len() + 1;
        let mut guns = Self {
            muzzles: vec![None; weapons],
            flashes: vec![(0.1, [1.; 4]); weapons],
            flash_lights: vec![None; weapons],
            mounted_flashes: vec![None; weapons],
            mounted_rounds: vec![0; weapons],
            recon_flashes: vec![None; defs.registry.combat.len() + defs.registry.deployed.len() + 1],
            recon_rounds: vec![false; defs.registry.combat.len() + defs.registry.deployed.len() + 1],
            colors: vec![None; weapons],
            holds: vec![0.; weapons],
            casters: vec![None; defs.registry.classes.len() + 1],
            shooters: vec![Vec::new(); defs.registry.combat.len() + 1],
            ahead: vec![false; weapons],
            charge_effects: vec![None; weapons],
            ids: defs.weapons.iter().map(|weapon| weapon.registry_id.map_or(0, usize::from)).collect(),
            thrown: defs
                .weapons
                .iter()
                .map(|weapon| {
                    let base = weapon.record.get("base").and_then(Value::as_str);
                    let hide = if swbf2 {
                        weapon.record.get("HideOnFire").and_then(Value::as_f64)
                    } else {
                        None
                    };
                    thrown_weapon_kind(base, hide)
                })
                .collect(),
        };
        for weapon in &defs.weapons {
            let Some(id) = weapon.registry_id.map(usize::from) else {
                continue;
            };
            // the point the mesh gives, else the authored one.
            let point = match &weapon.muzzle {
                Some(Muzzle::Found(point)) => Some(*point),
                Some(Muzzle::Authored(Some(Value::Array(list)))) if list.len() >= 3 => {
                    Some(std::array::from_fn(|i| list[i].as_f64().unwrap_or(0.)))
                }
                _ => None,
            };
            if guns.muzzles[id].is_none() {
                guns.muzzles[id] = point;
            }
            // flash: `d.FlashLength || 0.1` seconds in
            // `d.FlashColor || [255, 255, 255, 255]`, alpha 255 when the
            // colour names none.
            let length = weapon.record.get("FlashLength").and_then(Value::as_f64).filter(|length| *length != 0.).unwrap_or(0.1);
            let mut color = [1.; 4];
            if let Some(Value::Array(list)) = weapon.record.get("FlashColor") {
                for (slot, value) in color.iter_mut().zip(list.iter()) {
                    *slot = value.as_f64().unwrap_or(255.) / 255.;
                }
            }
            guns.flashes[id] = (length, color);
            // Its light: `FlashLightRadius` m for `FlashLightDuration` s in
            // `FlashLightColor` (white when it names none).
            let number = |key: &str| weapon.record.get(key).and_then(Value::as_f64).unwrap_or(0.);
            let (radius, duration) = (number("FlashLightRadius"), number("FlashLightDuration"));
            if radius > 0. && duration > 0. {
                let mut rgba = [255.; 4];
                if let Some(Value::Array(list)) = weapon.record.get("FlashLightColor") {
                    for (slot, value) in rgba.iter_mut().zip(list.iter()) {
                        *slot = value.as_f64().unwrap_or(255.);
                    }
                }
                let a = rgba[3] / 255.;
                guns.flash_lights[id] = Some(([rgba[0] / 255. * a, rgba[1] / 255. * a, rgba[2] / 255. * a], radius, duration));
            }
            let charges = weapon.record.get("charges").and_then(Value::as_array);
            if guns.charge_effects[id].is_none() {
                let class_name = weapon.record.get("class").and_then(Value::as_str).unwrap_or("");
                let registry_name = id
                    .checked_sub(1)
                    .and_then(|i| defs.registry.weapons.get(i))
                    .map(String::as_str)
                    .unwrap_or("");
                guns.charge_effects[id] = charge_up_effect_name(
                    &weapon.record,
                    charges,
                    effect_bindings,
                    class_name,
                    registry_name,
                );
            }
            let ordnance = weapon.record.get("ordnance");
            let base = ordnance.and_then(|o| o.get("base")).and_then(Value::as_str);
            guns.ahead[id] |= predicts_ahead(base);
            if let (Some(round), Some(class)) = (ordnance.and_then(|o| defs.combat_id(o)), defs.classes.get(weapon.owner).and_then(|c| c.registry_id)) {
                guns.shooters[round as usize].push((class as usize, id));
            }
            // A charged gun can name its lightning only on a charge level.
            let caster = ordnance.into_iter().chain(
                charges.into_iter().flatten()
                    .filter_map(|level| level.get("ordnance"))
            ).find_map(|o| {
                let effect = o.get("LightningEffect")?.as_str()?;
                let cone = o.get("ConeLength").and_then(Value::as_f64).unwrap_or(30.);
                Some((effect, cone))
            });
            guns.colors[id] = caster.and_then(|(name, _)| bolts.iter().find(|(known, _, _)| known.eq_ignore_ascii_case(name)))
                .and_then(|(_, bolt, _)| bolt.color);
            // `weapon.levels[0].MaxPressedTime`.
            let hold = bfe_content::odf::num(weapon.record.get("MaxPressedTime"), 0.).max(0.);
            if hold > guns.holds[id] {
                guns.holds[id] = hold;
            }
            if swbf2 {
                if let Some(charges) = charges {
                    let class = defs.classes.get(weapon.owner).and_then(|c| c.registry_id);
                    for level in charges {
                        if let (Some(round), Some(class)) = (
                            level.get("ordnance").and_then(|o| defs.combat_id(o)),
                            class,
                        ) {
                            let pair = (class as usize, id);
                            if !guns.shooters[round as usize].contains(&pair) {
                                guns.shooters[round as usize].push(pair);
                            }
                        }
                        let t = bfe_content::odf::num(level.get("MaxPressedTime"), 0.);
                        if t > guns.holds[id] {
                            guns.holds[id] = t;
                        }
                    }
                }
            }
            // A hero's secondary Force power originates at the hand, never the gun.
            if let (Some((_, cone)), Some(class)) = (caster, defs.classes.get(weapon.owner).and_then(|c| c.registry_id)) {
                let secondary = weapon.record.get("channel").and_then(Value::as_f64) == Some(1.);
                if content.family != bfe_family::GameFamily::Swbf2 || !secondary {
                    guns.casters[class as usize].get_or_insert((id, cone));
                }
            }
        }
        // The mounted arsenal continues the infantry definition indices.
        // Keep every slot, including nameless weapons, in that same order.
        for weapon in super::checkpoint::mounted_weapon_defs(&defs) {
            let id = weapon.get("class").and_then(Value::as_str)
                .and_then(|name| defs.registry.weapons.iter().position(|w| w == name))
                .map_or(0, |index| index + 1);
            guns.ids.push(id);
            guns.thrown.push(None);
            if id != 0 {
                let base = weapon.get("ordnance").and_then(|o| o.get("base")).and_then(Value::as_str);
                guns.ahead[id] |= predicts_ahead(base);
                if guns.mounted_flashes[id].is_none() {
                    guns.mounted_flashes[id] = mounted_flash_of(weapon);
                }
                if guns.mounted_rounds[id] == 0 {
                    if let Some(round) = weapon.get("ordnance").and_then(|o| defs.combat_id(o)) {
                        guns.mounted_rounds[id] = round as usize;
                    }
                }
            }
        }
        for (_, def) in defs.registry.definitions() {
            if def.get("base").and_then(Value::as_str) != Some("droid") {
                continue;
            }
            for gun in bfe_sim::world::admit::rows::recon::droid_guns(def)
                .and_then(Value::as_array)
                .unwrap_or_default()
            {
                let Some(round) = gun
                    .get("ordnance")
                    .and_then(|o| defs.registry.definitions().position(|(_, d)| d.same(o)))
                    .map(|at| at + 1)
                else {
                    continue;
                };
                // A round soldiers fire too still leaves their guns.
                if let Some(flag) = guns.recon_rounds.get_mut(round) {
                    *flag = guns.shooters.get(round).is_none_or(Vec::is_empty);
                }
                if let Some(slot) = guns.recon_flashes.get_mut(round) {
                    if slot.is_none() {
                        *slot = mounted_flash_of(gun);
                    }
                }
            }
        }
        Ok(guns)
    }

    /// The weapon a soldier of registry `class` fires the round of wire class
    /// `round` from, for the gun its bolt is drawn leaving: 0 (whatever he
    /// holds) when no weapon of his class is listed for it. None for a round
    /// past the combat registry: a 2005 deployable's (an auto turret's, a
    /// recon droid's, numbered after the registry), which no soldier's gun
    /// fires even though its wire owner is the soldier who placed it. Such a
    /// bolt keeps the point the battle launched it from.
    pub fn drawn_weapon(&self, round: usize, class: usize) -> Option<usize> {
        if self.recon_rounds.get(round).copied().unwrap_or(false) {
            return None;
        }
        let listed = self.shooters.get(round)?;
        Some(listed.iter().find(|(c, _)| *c == class).map_or(0, |(_, w)| *w))
    }
}
// The world's collision as the owner asks for it: the distance to the first
// surface along a ray, and that surface's normal.
pub struct Casts<'a> {
    pub collision: &'a super::replay::Collision,
    pub world: u32,
}
impl Collision for Casts<'_> {
    fn cast(&mut self, from: three::Vector3, direction: three::Vector3, length: f64) -> Option<(f64, three::Vector3)> {
        let ray = bfe_sim::collision::Ray { ox: from.x, oy: from.y, oz: from.z, dx: direction.x, dy: direction.y, dz: direction.z };
        self.collision.borrow_mut().ray_hit(self.world, ray, length, -1).map(|(_, hit)| (hit.distance, three::Vector3::new(hit.nx, hit.ny, hit.nz)))
    }
}

/// Effects' `lightning` table: for each effect of the
/// battle's merged library whose definitions hold a LightningBolt, its name,
/// its settings and its texture's name. The libraries merge as the battle's
/// effects do: props, common, the other sides, the played side, vehicles.
pub fn definitions(content: &BattleContent) -> Vec<(String, Definition, String)> {
    let battle = &content.content.battle;
    let mut libraries = vec![battle.props.as_ref().and_then(|v| v.get("effects")), content.visual_effects().get("effects")];
    for side in battle.sides.iter().skip(1) {
        libraries.push(side.fx.as_ref().and_then(|v| v.get("effects")));
    }
    libraries.push(battle.side_fx.as_ref().and_then(|v| v.get("effects")));
    libraries.push(battle.vehicle_def.as_ref().and_then(|v| v.get("effects")));
    let library = bfe_content_native::effects::merge(libraries);
    let mut out = Vec::new();
    // `defs.find((def) => def.lightning)`: the group's first LightningBolt.
    for (name, group) in library.as_object().into_iter().flat_map(|o| o.entries()) {
        let Some(bolt) = group.as_array().into_iter().flatten().find_map(|def| def.get("lightning").filter(|v| v.truthy())) else {
            continue;
        };
        let number = |key: &str| bolt.get(key).and_then(Value::as_f64);
        let color = |key: &str| {
            let list = bolt.get(key).and_then(Value::as_array)?;
            Some(std::array::from_fn(|i| list.get(i).and_then(Value::as_f64).unwrap_or(0.)))
        };
        out.push((
            name.to_string(),
            Definition {
                width: number("Width"),
                fade_time: number("FadeTime"),
                spread_factor: number("SpreadFactor"),
                interpolation_speed: number("InterpolationSpeed"),
                branch_factor: number("BranchFactor"),
                branch_spread_factor: number("BranchSpreadFactor"),
                branch_length: number("BranchLength"),
                max_branches: number("MaxBranches"),
                break_distance: number("BreakDistance"),
                texture_size: number("TextureSize"),
                child_break_distance: number("ChildBreakDistance"),
                child_texture_size: number("ChildTextureSize"),
                child_width: number("ChildWidth"),
                child_spread_factor: number("ChildSpreadFactor"),
                num_children: number("NumChildren"),
                color: color("Color"),
                child_color: color("ChildColor"),
            },
            bolt.get("Texture").and_then(Value::as_str).unwrap_or("").to_string(),
        ));
    }
    out
}

// The payload's own names, borrowed. `channel` is absent unless the bolt is
// held to its shooter's gun.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input<'a> {
    kind: &'a str,
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    name: Option<&'a str>,
    #[serde(default)]
    from: Option<[f64; 3]>,
    #[serde(default)]
    to: Option<[f64; 3]>,
    #[serde(default)]
    charge: Option<f64>,
    #[serde(default)]
    channel: Option<u8>,
}
pub struct Arcs {
    owner: Box<Lightning>,
    // Each effect's name and its definition in the owner.
    names: Vec<(String, usize)>,
    // Each definition's mesh: one per texture, shared by the definitions
    // that name it. None when the content lacks the texture.
    meshes: Vec<Option<u32>>,
    // The modern material bank uses content image indices. Record one per
    // admitted mesh, including when several definitions share its texture.
    mesh_images: Vec<(u32, usize)>,
    // The shooter a bolt's start follows, by the owner's bolt slot.
    shooters: Vec<Option<(u32, u32)>>,
    rng: jsrt::rng::ClassicRandom,
    // Where the mesh's vertices start in the renderer's effect data.
    data: usize,
    epoch: f64,
    /// The Enhanced look (`arcCasterEffects` is not "classic").
    pub enhanced: bool,
    // The definitions whose look an enabled mod changed: drawn as the game draws them.
    own: std::collections::BTreeSet<usize>,
    // The Enhanced look's capsule batch and the camera facts its shader
    // sizes thin arcs by.
    batch: u32,
    lens: DrawCamera,
    // A presentation slot can be reused by a different soldier with the same
    // wire generation. Preserve the complete life key separately from the
    // local generation that qualifies the owner's retained associations.
    identities: Vec<Option<(u32, u32)>>,
    actors: Vec<Option<usize>>,
    view: Option<ArmPose>,
    /// Bolts spawned so far, and ribbon vertices handed to the renderer.
    pub shown: u64,
    pub vertices: u64,
    pub capsules: u64,
    // BFE_EFFECT_TRACE: one line for each bolt and for each run of frames
    // that draws ribbons, for telling a bolt that never came from one that
    // was never drawn.
    trace: bool,
    drawing: bool,
}
impl Arcs {
    // `images` are the textures the particle owner loaded, by name; `data`
    // is the first float of the effect data nothing else writes.
    pub fn new(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        images: &BTreeMap<String, usize>,
        data: usize,
    ) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        // Definitions are admitted once, in the library's order; a record
        // then names its effect and the owner draws by the definition's id.
        let mut owner = Box::<Lightning>::default();
        let mut names = Vec::new();
        let mut own = std::collections::BTreeSet::new();
        let mut meshes = Vec::new();
        let mut mesh_images = Vec::new();
        let mut made: Vec<(String, Option<u32>)> = Vec::new();
        for (name, definition, texture) in definitions(content) {
            // An arc whose look an enabled mod changed (its effect or its picture) keeps it: the
            // Enhanced capsule steps aside for it.
            let changed = content.mod_changes.effect(&name) || content.mod_changes.picture(&texture);
            let mesh = match made.iter().find(|(known, _)| *known == texture) {
                Some((_, mesh)) => *mesh,
                None => {
                    // Lightning.material: additive, both sides, vertex
                    // colours over the map. The mesh descriptor carries that
                    // state; the map's transform is the identity.
                    let image = images.get(&texture);
                    let mesh = match image {
                        Some(image) => Some(bridge.effect_mesh(
                            bfe_render::effect_layout::LIGHTNING as u32,
                            shadow_cascades > 0,
                            textures[*image] as i32,
                            lim::VERTICES as u32,
                            (lim::VERTICES * 3) as u32,
                            &[1., 0., 0., 0., 1., 0., 0., 0., 1.],
                        )?),
                        None => None,
                    };
                    if bridge.actors.enabled() {
                        if let (Some(id), Some(&image)) = (mesh, image) {
                            mesh_images.push((id, image));
                        }
                    }
                    made.push((texture, mesh));
                    mesh
                }
            };
            let id = owner.definition(definition);
            if changed {
                own.insert(id);
                super::mod_look("arc", &name);
            }
            names.push((name, id));
            meshes.push(mesh);
        }
        // ArcBatch: one instanced draw of every capsule, faded against the
        // scene's depth when the frame has one.
        let batch = bridge.effect_batch(
            bfe_render::effect_layout::ARC as u32,
            0,
            shadow_cascades > 0,
            -1,
            lim::CAPSULES as u32,
            -1,
            &[],
        )?;
        bridge.fx_reserve((data + FLOATS) as u32);
        Ok(Self {
            owner,
            names,
            own,
            meshes,
            mesh_images,
            shooters: vec![None; lim::BOLTS],
            rng: jsrt::rng::ClassicRandom::new(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |t| t.as_nanos() as u32 as f64),
            ),
            data,
            epoch: f64::NAN,
            enhanced: true,
            batch,
            lens: DrawCamera { output: [0.; cam::STRIDE] },
            identities: vec![None; lim::UNITS],
            actors: vec![None; lim::UNITS],
            view: None,
            shown: 0,
            vertices: 0,
            capsules: 0,
            trace: std::env::var_os("BFE_EFFECT_TRACE").is_some(),
            drawing: false,
        })
    }
    pub(crate) fn published(&self) -> (u32, &[(u32, usize)]) {
        (self.batch, &self.mesh_images)
    }
    pub fn sync_epoch(&mut self, epoch: f64) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.owner.clear();
            self.shooters.fill(None);
            self.identities.fill(None);
            self.owner.frame[f::ORDER_COUNT] = 0.;
            self.owner.units.fill(0.);
        }
    }
    pub fn clear_actor(&mut self, unit: usize) {
        if let Some(slot) = self.actors.get_mut(unit) {
            *slot = None;
        }
    }
    fn listed_slot(&self, identity: (u32, u32)) -> Option<usize> {
        let count = self.owner.frame[f::ORDER_COUNT] as usize;
        self.owner.unit_order[..count].iter().map(|&id| id as usize)
            .find(|&id| self.identities[id] == Some(identity))
    }

    /// A power publication carries the actual participants. Resolve them
    /// against this frame's roster, preserving the supplied endpoints when
    /// a participant has gone or the bolt was blocked or missed.
    pub fn spawn_power_bolt(
        &mut self,
        name: &str,
        shooter: (u32, u32),
        target: Option<(u32, u32)>,
        [from, to]: [[f64; 3]; 2],
        charge: f64,
        casts: &mut dyn Collision,
    ) -> bool {
        let Some((_, definition)) = self
            .names
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
        else {
            return false;
        };
        let endpoints = PowerEndpoints {
            shooter: self.listed_slot(shooter),
            target: target.and_then(|id| self.listed_slot(id)),
        };
        let spawn = &mut self.owner.spawn;
        spawn.fill(0.);
        spawn[sp::START..sp::START + 3].copy_from_slice(&from);
        spawn[sp::END..sp::END + 3].copy_from_slice(&to);
        spawn[sp::CHARGE] = charge;
        spawn[sp::FOLLOW] = 1.;
        spawn[sp::FOLLOW_UNIT] = -1.;
        let rng = &mut self.rng;
        let enhanced = self.enhanced && !self.own.contains(definition);
        if !enhanced && self.meshes[*definition].is_none() {
            return false;
        }
        let bolt = self.owner.add_power(*definition, enhanced, endpoints, &mut || rng.uniform(), casts);
        if let Some(slot) = self.shooters.get_mut(bolt) {
            *slot = Some(shooter);
            self.shown += 1;
            true
        } else {
            false
        }
    }
    /// presentEntityEvent "lightning": the bolt is drawn at once, as the
    /// world placed it. One naming its weapon's channel is held to the
    /// shooter when `known` says this client draws him (his id and
    /// generation; it answers his gun origin as drawn, if he has one): its
    /// start then follows his gun. A record naming an effect without a
    /// LightningBolt, or lacking an end, draws nothing. The Enhanced look
    /// finds its shooter and the soldier it strikes among the units listed
    /// last frame, and tests the bolt's end against `casts`.
    pub fn receive(&mut self, receiver: &Receiver, mut known: impl FnMut(u32, u32) -> Option<Option<[f64; 3]>>, casts: &mut dyn Collision) {
        // Another battle's bolts never cross into this one.
        self.sync_epoch(receiver.epoch);
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::COMBAT as f64 || field.row[r::SCHEMA] != 8. {
                continue;
            }
            let Ok(source) = serde_json::from_slice::<Input>(&field.bytes[..field.length]) else {
                continue;
            };
            if source.kind != "lightning" {
                continue;
            }
            let definition = source.name.and_then(|name| self.names.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)));
            let (Some((_, definition)), Some(from), Some(to)) = (definition, source.from, source.to) else {
                continue;
            };
            let held = (source.channel.is_some() && source.owner_id != 0).then(|| known(source.owner_id, source.owner_generation)).flatten();
            let shooter = held.map(|_| (source.owner_id, source.owner_generation));
            // Lightning.spawn's arguments, as the owner reads them. The owner
            // never looks the shooter up (FOLLOW_UNIT -1): this client keeps
            // him by the bolt's slot and supplies his gun origin each frame.
            let spawn = &mut self.owner.spawn;
            spawn.fill(0.);
            spawn[sp::START..sp::START + 3].copy_from_slice(&from);
            spawn[sp::END..sp::END + 3].copy_from_slice(&to);
            spawn[sp::CHARGE] = source.charge.unwrap_or(0.);
            spawn[sp::FOLLOW] = shooter.is_some() as u8 as f64;
            spawn[sp::FOLLOW_UNIT] = -1.;
            // `follow(this.position) || start`: where the shooter's gun is
            // drawn, which the Enhanced look finds him by.
            spawn[sp::FOLLOW_AT..sp::FOLLOW_AT + 3].copy_from_slice(&held.flatten().unwrap_or(from));
            let rng = &mut self.rng;
            let enhanced = self.enhanced && !self.own.contains(definition);
            if !enhanced && self.meshes[*definition].is_none() {
                continue;
            }
            let bolt = self.owner.add(*definition, true, enhanced, &mut || rng.uniform(), casts);
            if let Some(slot) = self.shooters.get_mut(bolt) {
                *slot = shooter;
                self.shown += 1;
            }
            if self.trace {
                let at = bolt.min(lim::BOLTS - 1) * bo::STRIDE;
                eprintln!(
                    "effect trace: lightning bolt from={from:?} to={to:?} held={} slot={bolt} charge={:?} air={} shooter={} target={}",
                    shooter.is_some(),
                    source.charge,
                    self.owner.output[at + bo::AIR],
                    self.owner.output[at + bo::SHOOTER],
                    self.owner.output[at + bo::TARGET]
                );
            }
        }
    }
    /// ArcLightning.update's first step: the frame's facts. Every unit is
    /// unlisted until `list` names it. `camera` is the view's quaternion.
    pub(crate) fn begin(&mut self, dt: f64, eye: [f64; 3], camera: [f64; 4], view: Option<ArmPose>) {
        let owner = &mut *self.owner;
        owner.frame[f::DT] = dt;
        owner.frame[f::ENHANCED] = self.enhanced as u8 as f64;
        // With the first person arms shown, the gun's crackle and a strike
        // on the player are the arms' own arcs, drawn with them.
        self.view = view;
        owner.frame[f::HAS_VIEW] = view.is_some() as u8 as f64;
        owner.frame[f::EYE..f::EYE + 3].copy_from_slice(&eye);
        owner.frame[f::CAMERA..f::CAMERA + 4].copy_from_slice(&camera);
        owner.frame[f::LAYERS] = 1.;
        for unit in 0..lim::UNITS {
            owner.units[unit * u::STRIDE + u::LISTED] = 0.;
        }
        owner.frame[f::ORDER_COUNT] = 0.;
    }
    /// Whether the owner reads units this frame: the Enhanced look, or the
    /// frame that clears it after the setting changed.
    pub fn reads_units(&self) -> bool {
        self.enhanced || self.owner.counts[h::ENHANCED_ACTIVE] != 0
    }
    /// ArcLightning.publishUnits and publishDetails for one drawn body.
    /// `unit` is its stable number, below `lim::UNITS`.
    pub fn list(&mut self, unit: usize, facts: &Unit) {
        let listed = self.owner.frame[f::ORDER_COUNT] as usize;
        if unit >= lim::UNITS || listed >= lim::UNITS {
            return;
        }
        let owner = &mut *self.owner;
        let x = &mut owner.units[unit * u::STRIDE..][..u::STRIDE];
        let flag = |on: bool| on as u8 as f64;
        if self.identities[unit] != Some(facts.identity) || x[u::REMOVED] != 0. {
            self.identities[unit] = Some(facts.identity);
            x[u::GENERATION] += 1.;
        }
        x[u::LISTED] = 1.;
        x[u::ALIVE] = 1.;
        x[u::SOLDIER] = 1.;
        x[u::REMOVED] = 0.;
        x[u::COMBAT] = 1.;
        let view = self.view.filter(|_| facts.own && facts.first_person && !facts.shown && !facts.dead && !facts.mounted);
        x[u::OWN] = flag(view.is_some());
        x[u::DEAD] = flag(facts.dead);
        x[u::MOUNTED] = flag(facts.mounted);
        x[u::SEAT] = flag(facts.mounted);
        x[u::WALKER] = flag(facts.walker);
        x[u::HELD] = flag(facts.held);
        x[u::FIRST_PERSON] = flag(facts.first_person || view.is_some());
        x[u::BODY_VISIBLE] = flag(facts.shown);
        x[u::SHOWN] = flag(facts.shown);
        x[u::CHARGING] = flag(facts.charging);
        x[u::PRESSED] = facts.pressed;
        x[u::MAX_PRESSED] = facts.max_pressed;
        x[u::ROOT..u::ROOT + 3].copy_from_slice(&facts.root);
        x[u::HAS_WEAPON] = flag(facts.cone.is_some());
        x[u::CONE] = facts.cone.unwrap_or(30.);
        // `bolt?.Color || WHITE`.
        x[u::COLOR..u::COLOR + 4].copy_from_slice(&facts.color.unwrap_or([130., 170., 255., 255.]));
        let current = if facts.first_person || view.is_some() {
            view.and_then(|pose| pose.muzzle)
        } else {
            facts.current_muzzle
        };
        x[u::GRIP..u::GRIP + 3].copy_from_slice(&view.map_or([0.; 3], |pose| pose.grip));
        for (has, at, point) in [
            (u::HAS_ORIGIN, u::ORIGIN, facts.origin),
            (u::HAS_MUZZLE, u::MUZZLE, facts.muzzle),
            (u::HAS_CURRENT_MUZZLE, u::CURRENT_MUZZLE, current),
            (u::HAS_HAND, u::HAND, view.map(|pose| pose.grip)),
            (u::HAS_WRIST, u::WRIST, view.and_then(|pose| pose.wrist)),
        ] {
            x[has] = flag(point.is_some());
            if let Some(point) = point {
                x[at..at + 3].copy_from_slice(&point);
            }
        }
        x[u::SHIELD] = flag(facts.shield.is_some());
        if let Some((center, radius)) = facts.shield {
            x[u::CENTER..u::CENTER + 3].copy_from_slice(&center);
            x[u::RADIUS..u::RADIUS + 3].copy_from_slice(&radius);
        }
        // Bone matrices are published in the world's frame.
        x[u::PARENT..u::PARENT + 16].copy_from_slice(&[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]);
        // Power events drain after list and before prepare.
        owner.unit_order[listed] = unit as u32;
        owner.frame[f::ORDER_COUNT] = (listed + 1) as f64;
    }
    /// The owner's prepare phase: it picks the bodies whose poses it will
    /// read, and every live bolt held to a shooter gets its start for this
    /// frame (`bolt.follow(bolt.start)`). `origin` answers a shooter's gun
    /// origin as he is drawn now, None while he is dead, mounted or not
    /// drawn, which leaves the bolt's start where it was.
    pub fn prepare(&mut self, mut origin: impl FnMut((u32, u32)) -> Option<[f64; 3]>) {
        let owner = &mut *self.owner;
        // A body no longer drawn is removed; its row is free once no bolt
        // or shock names it.
        for unit in 0..lim::UNITS {
            let x = &mut owner.units[unit * u::STRIDE..][..u::STRIDE];
            if x[u::LISTED] == 0. && x[u::ALIVE] != 0. {
                x[u::REMOVED] = 1.;
                if owner.used[unit] == 0 {
                    x[u::ALIVE] = 0.;
                }
            }
        }
        owner.frame[f::UNITS] = lim::UNITS as f64;
        owner.prepare();
        for at in 0..owner.counts[h::FOLLOW] as usize {
            let bolt = owner.follows[at] as usize;
            let start = bolt * bo::STRIDE + bo::START;
            let held = self.shooters[bolt].and_then(&mut origin).unwrap_or_else(|| std::array::from_fn(|axis| owner.output[start + axis]));
            owner.held[bolt * 3..bolt * 3 + 3].copy_from_slice(&held);
        }
    }
    /// Whether the owner will read this unit's bones this frame.
    pub fn wants_pose(&self, unit: usize) -> bool {
        self.owner.readers.get(unit).is_some_and(|flags| flags & rd::POSE as u32 != 0)
    }
    /// ArcLightning.actor and publishPose: the body's bones, by their names
    /// in lower case, each at its world matrix (`world` answers bone i's).
    /// The topology is admitted the first time a body is struck: which
    /// bones arcs may crawl over (not hard points or roots), which are
    /// extremities, and the chest a bolt lands on.
    pub fn pose(
        &mut self,
        unit: usize,
        bones: &[String],
        parent: impl Fn(usize) -> Option<usize>,
        world: impl Fn(usize) -> [f64; 16],
    ) {
        let count = bones.len().min(lim::NODES_PER_UNIT);
        if unit >= lim::UNITS {
            return;
        }
        if self.actors[unit].is_none() {
            let listed = |name: &str| !(name.starts_with("hp_") || name.contains("dummyroot") || name == "bone_root");
            let chest = bones[..count]
                .iter()
                .position(|name| name == "bone_ribcage")
                .or_else(|| bones[..count].iter().position(|name| name.contains("ribcage") || name.contains("spine")));
            let twitch = TWITCH.into_iter().filter_map(|(name, amount)| {
                bones[..count].iter().position(|bone| bone == name).map(|bone| (bone, amount))
            }).collect();
            let start = self.owner.world_actor(
                unit,
                Actor {
                    // Every bone hangs straight off the world: its matrix
                    // below is already its world matrix.
                    parents: vec![-1; count],
                    bones: (0..count).filter(|i| listed(&bones[*i])).collect(),
                    low: (0..count)
                        .filter(|i| listed(&bones[*i]) && ["foot", "toe", "calf", "hand"].iter().any(|part| bones[*i].contains(part)))
                        .collect(),
                    chest,
                    twitch,
                    ..Default::default()
                },
                parent,
            );
            self.actors[unit] = Some(start);
        }
        let Some(start) = self.actors[unit] else {
            return;
        };
        for bone in 0..count {
            let at = start + bone * no::STRIDE;
            self.owner.nodes[at + no::MATRIX_AUTO_UPDATE] = 0.;
            self.owner.nodes[at + no::MATRIX..at + no::MATRIX + 16].copy_from_slice(&world(bone));
        }
    }
    fn same_body(&self, unit: usize, identity: (u32, u32)) -> bool {
        self.enhanced && self.identities.get(unit) == Some(&Some(identity)) && self.actors[unit].is_some()
    }

    /// Query only for a visible skinned body after finish. A rig can have
    /// an overlay even when it has no matching upper-body twitch joints.
    pub fn overlay(&self, unit: usize, identity: (u32, u32)) -> Option<ShockOverlay> {
        if !self.same_body(unit, identity) {
            return None;
        }
        let row = self.owner.visible_shock(unit)?;
        let overlay = ShockOverlay {
            time: row[so::TIME],
            intensity: row[so::OVERLAY_INTENSITY],
            seed: row[so::SEED],
            color: std::array::from_fn(|i| row[so::COLOR + i]),
        };
        (overlay.intensity > 0. && overlay.values().iter().all(|&v| (v as f32).is_finite())).then_some(overlay)
    }

    /// A slot may have been rebound since the last pose. Apply the offset
    /// only to this same visible life and never to an animation cache.
    pub(crate) fn reaction(&self, unit: usize, identity: (u32, u32)) -> Option<&Reaction> {
        if !self.same_body(unit, identity) {
            return None;
        }
        self.owner.reaction(unit)
    }

    /// Publish lights once per step, before either eye draws. The world and
    /// arm batches have separate budgets from the Classic meshes.
    pub fn finish(
        &mut self,
        casts: &mut Casts,
        projection: &[f64],
        height: f64,
        lights: &mut super::lights::SceneLights,
        bridge: &mut Bridge,
    ) {
        let owner = &mut *self.owner;
        let rng = &mut self.rng;
        owner.step(&mut || rng.uniform(), casts);
        arc_lights(owner, lights);
        let vertices = owner.counts[h::VERTICES] as usize;
        let indices = owner.counts[h::INDICES] as usize;
        let capsules = owner.counts[h::CAPSULES] as usize;
        if self.trace && self.drawing != (indices > 0 || capsules > 0) {
            self.drawing = indices > 0 || capsules > 0;
            eprintln!(
                "effect trace: lightning draws vertices={vertices} indices={indices} capsules={capsules} texture={} first={:?}",
                owner.counts[h::TEXTURE] as i32,
                &owner.capsules[..if capsules > 0 { ca::STRIDE } else { 0 }]
            );
        }
        if indices > 0 {
            let vertices = write_ribbons(owner, &self.meshes, self.data, &mut bridge.r.effects.input, &mut bridge.r.effects.data);
            self.vertices += vertices as u64;
        }
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        if capsules > 0 && draws < render::MAX_DRAWS {
            // ArcBatch: the capsules as the owner wrote them, then the
            // batch's values. The glow narrows within 2.5 m of the eye and
            // fades out between 0.12 and 0.5 m; a thin arc is never drawn
            // under a pixel wide, which needs the lens (three's fov from
            // the projection, its near plane) and the frame's height.
            let at = self.data + RIBBONS;
            let floats = capsules * ca::STRIDE;
            bridge.r.effects.data[at..at + floats].copy_from_slice(&owner.capsules[..floats]);
            let fov = 2. * (1. / projection[5]).atan().to_degrees();
            let near = projection[14] / (projection[10] - 1.);
            self.lens.step(fov, 1., near, height);
            let values = [0.12, 0.5, 2.5, self.lens.output[cam::PIXEL_ANGLE] as f32, self.lens.output[cam::NEAR_DEPTH] as f32];
            bridge.r.effects.data[at + floats..at + floats + values.len()].copy_from_slice(&values);
            // Drawn after the particles: render order 12.
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.batch as f64, capsules as f64, 0., at as f64, lim::CAPSULES as f64]);
            row[render::DRAW_KEY + 1] = 12.;
            row[render::DRAW_KEY + 5] = self.batch as f64;
            draws += 1;
            self.capsules += capsules as u64;
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
        // The arms' own capsules: the same batch, drawn again in the view
        // pass after the arms, from its own stretch of the effect data.
        let arms = (owner.counts[h::VIEW_CAPSULES] as usize).min(VIEW_CAPSULES);
        let view_draws = bridge.r.view.input[bfe_render::view::IN_DRAWS] as usize;
        if arms > 0 && view_draws < bfe_render::view::MAX_DRAWS {
            use bfe_render::view;
            let at = self.data + RIBBONS + lim::CAPSULES * ca::STRIDE + 8;
            let floats = arms * ca::STRIDE;
            bridge.r.effects.data[at..at + floats].copy_from_slice(&owner.view_capsules[..floats]);
            let fov = 2. * (1. / projection[5]).atan().to_degrees();
            let near = projection[14] / (projection[10] - 1.);
            self.lens.step(fov, 1., near, height);
            let values = [0.12, 0.5, 2.5, self.lens.output[cam::PIXEL_ANGLE] as f32, self.lens.output[cam::NEAR_DEPTH] as f32];
            bridge.r.effects.data[at + floats..at + floats + values.len()].copy_from_slice(&values);
            let row = &mut bridge.r.view.input[view::IN_FIRST_DRAW + view_draws * view::DRAW..][..view::DRAW];
            row.fill(0.);
            row[view::D_PROGRAM] = view::VIEW_BATCH;
            row[view::D_BATCH] = self.batch as f64;
            row[view::D_BATCH_AT] = at as f64;
            row[view::D_BATCH_COUNT] = arms as f64;
            row[view::D_BATCH_CAPACITY] = lim::CAPSULES as f64;
            bridge.r.view.input[view::IN_DRAWS] = (view_draws + 1) as f64;
            self.capsules += arms as u64;
        }
    }
}
// The original event rows use either a frame scale or a flash duration.
// Reject malformed data before it can displace valid requests in the pool.
// Bright flashes legitimately exceed one and must retain their full color.
pub(super) fn effect_light(
    lights: &mut super::lights::SceneLights,
    position: [f64; 3],
    color: [f64; 3],
    radius: f64,
    amount: f64,
    flash: bool,
) {
    let finite = |v: f64| (v as f32).is_finite();
    if !position.into_iter().all(finite) || !finite(radius) || radius <= 0. || !finite(amount) || amount <= 0.
        || !color.into_iter().all(|v| v >= 0. && finite(v) && (flash || finite(v * amount)))
        || color == [0.; 3]
    {
        return;
    }
    if flash {
        lights.flash(position, color, radius, amount);
    } else {
        lights.add(position, color, radius, amount);
    }
}

fn arc_lights(owner: &Lightning, lights: &mut super::lights::SceneLights) {
    for row in owner.lights.as_chunks::<{ li::STRIDE }>().0.iter().take(owner.counts[h::LIGHTS] as usize) {
        if !matches!(row[li::KIND], 0. | 1.) {
            continue;
        }
        effect_light(
            lights,
            std::array::from_fn(|axis| row[li::POSITION + axis]),
            std::array::from_fn(|axis| row[li::COLOR + axis]),
            row[li::RADIUS],
            row[li::SCALE],
            row[li::KIND] == 1.,
        );
    }
}

// Each mesh receives its own planar attributes and locally numbered indices.
// Sort only the spans, after shape generation, preserving the birth order
// within a texture. The combined payload still fits the original reservation.
fn write_ribbons(owner: &mut Lightning, meshes: &[Option<u32>], base: usize, input: &mut [f64], data: &mut [f32]) -> usize {
    let mesh = |r: &Ribbon| meshes.get(r.definition).copied().flatten();
    owner.ribbons.sort_unstable_by_key(|r| (mesh(r), r.vertices.start));
    let mut draws = input[render::IN_DRAWS] as usize;
    let mut at = base;
    let mut written = 0;
    for group in owner.ribbons.chunk_by(|a, b| mesh(a) == mesh(b)) {
        if draws >= render::MAX_DRAWS {
            break;
        }
        let Some(id) = mesh(&group[0]) else { continue };
        let start = at;
        for (source, size) in [(&owner.positions, 3), (&owner.uvs, 2), (&owner.colors, 4)] {
            for part in group {
                let span = &source[part.vertices.start * size..part.vertices.end * size];
                data[at..at + span.len()].copy_from_slice(span);
                at += span.len();
            }
        }
        let mut vertices = 0;
        let first_index = at;
        for part in group {
            for &index in &owner.indices[part.indices.clone()] {
                data[at] = f32::from_bits(index - part.vertices.start as u32 + vertices as u32);
                at += 1;
            }
            vertices += part.vertices.len();
        }
        let indices = at - first_index;
        let row = &mut input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
        row.fill(0.);
        row[..6].copy_from_slice(&[render::KIND_MESH as f64, id as f64, vertices as f64, indices as f64, start as f64, 0.]);
        row[render::DRAW_KEY + 1] = 5.;
        row[render::DRAW_KEY + 5] = id as f64;
        draws += 1;
        written += vertices;
    }
    debug_assert!(at - base <= RIBBONS);
    input[render::IN_DRAWS] = draws as f64;
    written
}

#[cfg(test)]
mod tests;
