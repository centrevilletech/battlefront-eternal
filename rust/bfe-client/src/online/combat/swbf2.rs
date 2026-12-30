//! Resolve authored names at admission. Display frames consume numeric bindings and observed poses.
use super::{Bolt, Combat, Receiver};
use crate::online::effects::Spawner;
use bfe_content::Value;
use bfe_content_native::{loader::authored_json, BattleContent};
use bfe_presentation::network_layout::{net_kind as kind, net_limits, net_record as r};
use std::collections::BTreeMap;
use three::{Matrix4, Quaternion, Vector3};

mod beams;
mod blast_lights;
pub(super) mod contacts;
mod dust;
mod events;
pub(super) mod fade;
pub use events::{BlastCause, EffectBody, EffectClass, EffectPoint, PowerEffect};
mod mounts;
mod launchers;
pub(in crate::online) use launchers::LauncherShot;
pub(in crate::online) mod powers;
mod rounds;
pub mod space;
use mounts::Mounts;
pub use mounts::{MountClass, MountObservation};
pub(in crate::online) use mounts::RemoteEngine;
pub(in crate::online) use rounds::{beam_glow_width, load_round_textures};
pub(super) use rounds::{prepare_rounds, BeamDraw};
pub use rounds::{Contact, RoundClass, Shot, Surface};

pub(super) fn particle_limit(pack: &Value) -> usize {
    const LIMIT: usize = 4096;
    pack.get("particleBudget")
        .and_then(Value::as_f64)
        .map_or(LIMIT, |n| n.clamp(1., LIMIT as f64) as usize)
}

type Groups = BTreeMap<String, BTreeMap<String, Vec<Option<usize>>>>;

#[derive(Clone, Copy)]
pub struct Burst {
    /// Stable across retransmissions, scoped to the battle epoch.
    pub serial: u64,
    pub tick: f64,
    pub group: usize,
    pub position: [f64; 3],
    pub normal: Option<[f64; 3]>,
}

#[derive(Clone, Default, PartialEq)]
struct Flash {
    deployed: bool,
    groups: Vec<usize>,
    muzzle: rounds::Muzzle,
}

#[derive(Clone, Copy)]
enum FlashSource {
    Weapon(usize),
    Round(usize),
}

#[derive(Clone, Copy)]
enum LaunchPoint {
    Bolt(usize),
    Launcher { definition: usize, position: [f64; 3], direction: [f64; 3] },
}

#[derive(Clone, Copy)]
struct PendingLaunch {
    point: LaunchPoint,
    id: u32,
    generation: u32,
    owner: (u32, u32),
    weapon: usize,
    start: f64,
    end: f64,
    source: FlashSource,
}

/// A burst to stop: the round that owns it (none for a gun's flash), its handle and its end tick.
type Stopping = (Option<u64>, u32, f64);
#[derive(Clone, Copy, PartialEq)]
enum Salvo {
    Bolt(usize),
    Predicted(usize),
    Shot(usize),
}
type SalvoFlash = ((u32, u32), f64, Salvo, [f64; 3]);

/// A deployed gun flashes where the round starts, independently of the
/// soldier who placed it. Other guns can follow a posed weapon.
#[derive(Clone, Copy)]
pub(in crate::online) enum FlashAnchor {
    Actor((u32, u32), usize),
    Turret(crate::online::turrets::FlashGun, bool),
    Vehicle(bool),
}
pub(in crate::online) type BarrelFlash = (Option<FlashAnchor>, rounds::MeshFlash);

pub struct MissionEffects {
    groups: Groups,
    events: events::EventBindings,
    pub(super) contacts: contacts::Contacts,
    weapon_flash: Vec<(Flash, Vec<usize>)>,
    round_flash: Vec<Flash>,
    launcher_rounds: Vec<Option<usize>>,
    launches: Vec<Option<(u32, u32)>>,
    pending_launches: Vec<PendingLaunch>,
    owners: Vec<SalvoFlash>,
    barrel_flashes: Vec<BarrelFlash>,
    waiting: Vec<(Burst, Option<f64>)>,
    stopping: Vec<Stopping>,
    group_count: usize,
    recent: Vec<(u64, usize, f64)>,
    recent_at: usize,
    epoch: Option<f64>,
    mounts: Mounts,
    pub(super) rounds: rounds::Rounds,
    /// Bolt classes whose glow changes in flight, with their prepared styles.
    pub(super) fades: Vec<fade::GlowFade>,
    blast_lights: blast_lights::BlastLights,
    pub(in crate::online) powers: powers::PowerEffects,
    beams: Option<beams::Beams>,
    dust: Option<dust::SpaceDust>,
    /// Client-only player choice for drawing medal buff aura particle effects
    /// (`BuffHealthEffect`/`BuffOffenseEffect`/`BuffDefenseEffect`,
    /// `com_sfx_buffed_{regen,offense,defense}`). Combat buff values stay in simulation.
    award_effects: bool,
    award_aura_groups: Vec<usize>,
    pub(super) display_dt: f64,
    pub bursts: u32,
    pub refused: u32,
}

fn group(handles: &[(String, usize)], name: &str) -> Option<usize> {
    handles
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|pair| pair.1)
}
fn resolve_group(
    handles: &[(String, usize)],
    name: &str,
    owner: &str,
    field: &str,
    logged: &mut std::collections::BTreeSet<String>,
) -> Option<usize> {
    let found = group(handles, name);
    if found.is_none() && !name.is_empty() && logged.insert(name.to_ascii_lowercase()) {
        eprintln!(
            "Missing mission effect '{name}' in loaded effect pack (referenced by {owner}.{field})"
        );
    }
    found
}
fn binding_in(
    groups: &Groups,
    award_effects: bool,
    award_aura_groups: &[usize],
    owner: &str,
    property: &str,
    variant: usize,
) -> Option<usize> {
    if !award_effects && MissionEffects::is_award_aura_field(property) {
        return None;
    }
    let group = groups
        .get(owner)
        .and_then(|s| s.get(property))
        .and_then(|list| list.get(variant))
        .copied()
        .flatten()?;
    if !award_effects && award_aura_groups.contains(&group) {
        return None;
    }
    Some(group)
}

fn values<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    value
        .get(key)
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(Value::as_str)
}
fn flash(groups: &Groups, owner: &str) -> Vec<usize> {
    let mut result = Vec::new();
    if let Some(fields) = groups.get(owner) {
        for &g in fields.get("MuzzleFlashEffect").into_iter().flatten().flatten() {
            if !result.contains(&g) {
                result.push(g);
            }
        }
    }
    result
}
/// The flash each round leaves its gun with, by wire definition id. A round
/// that guns with different flashes share has none of its own. Deployables
/// name their guns, whatever else fires a round of the same class.
fn round_flashes(pack: &Value, definitions: &[&Value], make_flash: impl Fn(&str) -> Flash) -> Vec<Flash> {
    let mut by_round: BTreeMap<String, Option<Flash>> = BTreeMap::new();
    if let Some(links) = pack.get("links").and_then(Value::as_object) {
        for (weapon, fields) in links.entries().filter(|(k, _)| k.starts_with("wpnc/")) {
            let found = make_flash(weapon);
            for round in values(fields, "OrdnanceName") {
                let slot = by_round.entry(round.to_owned()).or_insert_with(|| Some(found.clone()));
                if slot.as_ref() != Some(&found) {
                    *slot = None;
                }
            }
        }
    }
    let name = |def: &Value| def.get("class").or_else(|| def.get("name")).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut flashes: Vec<Flash> = std::iter::once(Flash::default())
        .chain(definitions.iter().map(|def| {
            by_round.get(&format!("ordc/{}", name(def))).and_then(Option::as_ref).cloned().unwrap_or_default()
        }))
        .collect();
    for def in definitions {
        let guns = match def.get("base").and_then(Value::as_str) {
            Some("droid") => bfe_sim::world::admit::rows::recon::droid_guns(def).and_then(Value::as_array),
            Some("portableturret") => def.get(bfe_content::battle::DEPLOYED_KEY)
                .and_then(|d| d.get("weapon")).map(std::slice::from_ref),
            _ => None,
        };
        for gun in guns.unwrap_or_default() {
            let round = gun.get("ordnance").and_then(|round| definitions.iter().position(|def| def.same(round)));
            if let Some(at) = round {
                if let Some(class) = gun.get("class").and_then(Value::as_str) {
                    flashes[at + 1] = make_flash(&format!("wpnc/{class}"));
                }
                flashes[at + 1].deployed = true;
            }
        }
    }
    flashes
}
pub(in crate::online) fn hit_groups(def: &Value, names: &[(String, usize)]) -> [Option<usize>; 6] {
    let field = |key| {
        def.get(key)
            .and_then(Value::as_str)
            .and_then(|n| group(names, n))
    };
    let any = field("ImpactEffect");
    let terrain = field("ImpactEffectTerrain").or(any);
    let solid = field("ImpactEffectStatic").or(terrain);
    [
        terrain,
        solid,
        field("ImpactEffectSoft").or(solid),
        field("ImpactEffectRigid").or(solid),
        field("ImpactEffectWater")
            .or(any)
            .or_else(|| group(names, "watersplash_ord")),
        None,
    ]
}

impl MissionEffects {
    pub(super) fn new(
        battle: &BattleContent,
        combat: &mut Combat,
        bridge: &mut crate::render_bridge::Bridge,
        textures: &[u32],
        prepared_rounds: Vec<rounds::PreparedRound>,
    ) -> Result<Self, String> {
        let beams = beams::Beams::new(battle, bridge, textures, &mut combat.particles.words)?;
        let dust = dust::SpaceDust::new(battle, bridge, textures, &mut combat.particles.words)?;
        let defs = battle.defs()?;
        let pack = battle.visual_effects();
        let names = &combat.effect_names;
        let mut missing_logged = std::collections::BTreeSet::new();
        let mut groups = Groups::new();
        if let Some(owners) = pack.get("bindings").and_then(Value::as_object) {
            for (owner, props) in owners.entries() {
                let Some(props) = props.as_object() else {
                    eprintln!("Skipping invalid mission effect bindings for {owner}");
                    continue;
                };
                let fields = props
                    .entries()
                    .map(|(key, v)| {
                        let resolved = v
                            .as_array()
                            .unwrap_or(&[])
                            .iter()
                            .map(|v| {
                                v.as_str()
                                    .and_then(|n| resolve_group(names, n, owner, key, &mut missing_logged))
                            })
                            .collect();
                        (key.to_owned(), resolved)
                    })
                    .collect();
                groups.insert(owner.to_owned(), fields);
            }
        }
        let make_flash = |weapon: &str| Flash {
            deployed: false,
            groups: flash(&groups, weapon),
            muzzle: rounds::Muzzle::read(pack, weapon),
        };
        let mut weapon_flash = vec![(Flash::default(), Vec::new())];
        for name in &defs.registry.weapons {
            let owner = format!("wpnc/{name}");
            let mut ids = Vec::new();
            if let Some(fields) = pack.get("links").and_then(|links| links.get(&owner)) {
                for round in values(fields, "OrdnanceName") {
                    if let Some(id) = defs.registry.combat.iter().position(|(_, def)| {
                        def.get("class")
                            .and_then(Value::as_str)
                            .is_some_and(|c| round.strip_prefix("ordc/") == Some(c))
                    }) {
                        ids.push(id + 1);
                    }
                }
            }
            weapon_flash.push((make_flash(&owner), ids));
        }
        // The deployed rounds (an auto turret's, a recon droid's) follow the
        // combat ones, as their wire ids do.
        let definitions: Vec<&Value> = defs.registry.definitions().map(|(_, def)| def).collect();
        let round_flash = round_flashes(pack, &definitions, make_flash);
        let mut launcher_rounds = vec![None; weapon_flash.len()];
        for gun in defs.weapons.iter().map(|w| &w.record).chain(super::super::checkpoint::mounted_weapon_defs(&defs)) {
            if let Some(round) = launchers::ordnance(gun) {
                let Some(name) = gun.get("class").and_then(Value::as_str) else { continue };
                if let Some(i) = defs.registry.weapons.iter().position(|w| w == name) {
                    launcher_rounds[i + 1] = Some(defs.combat_id(round).map_or(0, usize::from));
                }
            }
        }
        for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
            let name = def
                .get("class")
                .or_else(|| def.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let owner = format!("ordc/{name}");
            if let Some(style) = combat.definitions[i + 1] {
                for key in [
                    "ImpactEffect",
                    "ImpactEffectTerrain",
                    "ImpactEffectStatic",
                    "ImpactEffectSoft",
                    "ImpactEffectRigid",
                    "ImpactEffectWater",
                ] {
                    if let Some(n) = def.get(key).and_then(Value::as_str) {
                        resolve_group(names, n, &owner, key, &mut missing_logged);
                    }
                }
                combat.styles[style].impact = hit_groups(def, names);
                // A unit's death explosion keeps its keys in its class properties.
                let mut get = |key| {
                    super::def_str(def, key).and_then(|n| resolve_group(names, n, &owner, key, &mut missing_logged))
                };
                combat.styles[style].trail = get("TrailEffect").or_else(|| get("OrdnanceEffect"));
                let dry = get("Effect");
                combat.styles[style].explosion = [dry, get("WaterEffect").or(dry)];
            }
        }
        let mounts = Mounts::new(pack, &defs.registry.classes, names, battle, combat.effects.owner.content())?;
        combat.effects.enable_mounts();
        let rounds = rounds::Rounds::new(
            pack,
            &defs.registry.combat,
            combat,
            prepared_rounds,
            &groups,
        );
        let fades = fade::install(combat, &defs.registry.combat);
        if !fades.is_empty() {
            eprintln!("Mission bolts that change colour in flight: {}", fades.len());
        }
        let powers = powers::PowerEffects::new(battle, &combat.effect_names)?;
        let events = events::EventBindings::new(pack, &groups);
        let contacts = contacts::Contacts::new(&groups, defs.classes.iter().map(|c| &c.record), &combat.effect_names);
        let award_aura_groups: Vec<usize> = combat
            .effect_names
            .iter()
            .filter_map(|(name, id)| Self::is_award_aura_effect(name).then_some(*id))
            .collect();
        Ok(Self {
            groups,
            events,
            contacts,
            weapon_flash,
            round_flash,
            launcher_rounds,
            launches: vec![None; combat.bolts.len()],
            pending_launches: Vec::with_capacity(net_limits::RECORDS),
            owners: Vec::with_capacity(net_limits::RECORDS),
            barrel_flashes: Vec::with_capacity(net_limits::RECORDS),
            waiting: Vec::with_capacity(net_limits::RECORDS),
            recent: Vec::with_capacity(net_limits::RECORDS),
            recent_at: 0,
            group_count: battle
                .effects
                .iter()
                .find(|(n, _)| n == "battle")
                .and_then(|(_, lib)| lib.descriptor["groups"].as_array())
                .map_or(0, Vec::len),
            stopping: Vec::with_capacity(crate::online::effects::SLOTS),
            epoch: None,
            mounts,
            rounds,
            fades,
            blast_lights: {
                let mut lights = blast_lights::BlastLights::new(&defs.registry.combat);
                lights.set_enhanced_blasts(combat.definitions.iter().enumerate().filter_map(|(definition, style)| {
                    style.and_then(|style| combat.styles[style].enhanced_blast).map(|_| definition)
                }));
                lights
            },
            powers,
            beams,
            dust,
            award_effects: battle.award_effects,
            award_aura_groups,
            display_dt: 0.,
            bursts: 0,
            refused: 0,
        })
    }

    pub(super) fn draw_environment(
        &mut self,
        bridge: &mut crate::render_bridge::Bridge,
        camera: &[f64],
    ) {
        self.mounts.camera(camera);
        if let Some(dust) = &mut self.dust {
            dust.frame(bridge, camera, self.display_dt);
        }
        if let Some(beams) = &self.beams {
            beams.draw(bridge, camera);
        }
    }

    /// Flash the light of every explosion due on the display clock `tick`.
    pub(in crate::online) fn flash_blast_lights(&mut self, tick: f64, mut flash: impl FnMut([f64; 3], [f64; 3], f64, f64)) {
        self.blast_lights.flash_due(tick, &mut flash);
        self.powers.take_lights(|position, light| light.flash(position, &mut flash));
    }

    pub(in crate::online) fn weapon_muzzle(&self, id: usize) -> Option<rounds::Muzzle> {
        self.weapon_flash.get(id).map(|(flash, _)| flash.muzzle)
    }

    pub(in crate::online) fn barrel_flashes_mut(
        &mut self,
    ) -> &mut [BarrelFlash] {
        &mut self.barrel_flashes
    }

    /// Emit muzzle meshes and bursts for due shots once the frame has posed its guns.
    /// When `suppress_own_flash` names the local scoped shooter, skip spawning a flash
    /// at the fallback camera eye.
    pub(in crate::online::combat) fn flush_launches(
        &mut self,
        tick: f64,
        bolts: &[Bolt],
        suppress_own_flash: Option<(u32, u32)>,
        effects: &mut Spawner,
        muzzle: impl FnMut((u32, u32), usize) -> Option<[f64; 3]>,
    ) {
        let mut out = LaunchOut {
            weapon_flash: &self.weapon_flash,
            round_flash: &self.round_flash,
            barrel_flashes: &mut self.barrel_flashes,
            stopping: &mut self.stopping,
            bursts: &mut self.bursts,
            refused: &mut self.refused,
        };
        flush_launches_in(&mut self.pending_launches, &mut out, tick, bolts, suppress_own_flash, effects, muzzle);
    }

    /// Class properties cleared by `award-effects = off` (`ff_CommandRemoveAwardEffects`).
    pub fn is_award_aura_field(property: &str) -> bool {
        property.eq_ignore_ascii_case("BuffHealthEffect")
            || property.eq_ignore_ascii_case("BuffOffenseEffect")
            || property.eq_ignore_ascii_case("BuffDefenseEffect")
    }
    /// Aura particle effect names cleared by `award-effects = off`.
    pub fn is_award_aura_effect(name: &str) -> bool {
        powers::BUFF_DEFAULTS[..powers::POISON].iter().any(|effect| name.eq_ignore_ascii_case(effect))
    }
    /// Whether this client draws medal buff aura particles.
    pub fn award_effects_enabled(&self) -> bool {
        self.award_effects
    }
    /// Toggle medal buff aura particle drawing on this client (presentation-only).
    pub fn set_award_effects(&mut self, enabled: bool) {
        self.award_effects = enabled;
        self.powers.set_buff_glows(enabled);
    }

    /// Resolve once for a contact, deflection or force-power source. Repeated fields retain their order.
    pub fn binding(&self, owner: &str, property: &str, variant: usize) -> Option<usize> {
        binding_in(&self.groups, self.award_effects, &self.award_aura_groups, owner, property, variant)
    }
    /// Submit a contact plane or activation at its observed simulation tick.
    pub fn observe(&mut self, event: Burst) {
        self.enqueue(event, None);
    }
    /// Sustained activations stop emitting on the observed release tick. Existing particles finish their tracks.
    pub fn observe_until(&mut self, event: Burst, release: f64) {
        if release.is_finite() && release > event.tick {
            self.enqueue(event, Some(release));
        }
    }
    fn enqueue(&mut self, event: Burst, release: Option<f64>) -> bool {
        if !self.award_effects && self.award_aura_groups.contains(&event.group) {
            return false;
        }
        if event.group >= self.group_count {
            return false;
        }
        if !event.tick.is_finite()
            || !event.position.iter().all(|x| x.is_finite())
            || event
                .normal
                .is_some_and(|n| !n.iter().all(|x| x.is_finite()))
        {
            return false;
        }
        if self.waiting.len() == self.waiting.capacity() {
            self.refused = self.refused.saturating_add(1);
            return false;
        }
        if !self.remember((event.serial, event.group, event.tick)) {
            return false;
        }
        self.waiting.push((event, release));
        true
    }
    fn remember(&mut self, key: (u64, usize, f64)) -> bool {
        if self.recent.contains(&key) {
            return false;
        }
        if self.recent.len() == self.recent.capacity() {
            self.recent[self.recent_at] = key;
            self.recent_at = (self.recent_at + 1) % self.recent.capacity();
        } else {
            self.recent.push(key);
        }
        true
    }
    pub fn mount_class(&self, name: &str) -> Option<MountClass> {
        self.mounts.class(name)
    }
    /// Samples from owners without a published vehicle row use the same mounting points and display clock.
    pub fn observe_mount(&mut self, sample: MountObservation) {
        self.mounts.observe(sample);
    }
    pub fn retire_mount(&mut self, owner: u64, generation: u32) {
        self.mounts.retire(owner, generation);
    }

    /// The exhaustEffects setting: Enhanced craft exhaust or the craft's own alone.
    pub(crate) fn set_enhanced_exhaust(&mut self, enhanced: bool) {
        self.mounts.enhanced = enhanced;
    }
    /// The rocketEffects setting: with Enhanced rockets an explosion with an Enhanced blast
    /// and no light of its own flashes a brief one.
    pub(crate) fn set_enhanced_rockets(&mut self, enhanced: bool) {
        self.blast_lights.enhanced = enhanced;
    }
    /// Emit an immediate barrel muzzle flash and `MuzzleFlashEffect` burst for a
    /// locally predicted mounted round (online vehicle/turret shots), so network
    /// latency cannot expire short muzzle flashes before the server bolt arrives.
    pub(in crate::online::combat) fn observe_predicted_mounted(
        &mut self,
        owner: (u32, u32),
        definition: usize,
        position: [f64; 3],
        direction: [f64; 3],
        tick: f64,
        effects: &mut Spawner,
    ) -> bool {
        let mut out = LaunchOut {
            weapon_flash: &self.weapon_flash,
            round_flash: &self.round_flash,
            barrel_flashes: &mut self.barrel_flashes,
            stopping: &mut self.stopping,
            bursts: &mut self.bursts,
            refused: &mut self.refused,
        };
        observe_predicted_mounted_in(
            &mut self.owners,
            &mut out,
            owner,
            definition,
            position,
            direction,
            tick,
            effects,
        )
    }

    pub(super) fn frame(
        &mut self,
        receiver: &Receiver,
        tick: f64,
        bolts: &[Bolt],
        predicted_flashed: impl Fn(u32) -> bool,
        watched: Option<Option<(usize, u32)>>,
        effects: &mut Spawner,
    ) {
        effects.begin_mount_frame();
        if self
            .epoch
            .replace(receiver.epoch)
            .is_some_and(|e| e != receiver.epoch)
        {
            self.launches.fill(None);
            self.pending_launches.clear();
            self.waiting.clear();
            for (_, handle, _) in self.stopping.drain(..) {
                effects.stop(handle);
            }
            self.recent.clear();
            self.recent_at = 0;
            self.owners.clear();
            self.barrel_flashes.clear();
            if let Some(mounts) = effects.mount_player() { self.mounts.reset(mounts); }
            self.rounds.clear();
            self.blast_lights.clear();
            if let Some(dust) = &mut self.dust {
                dust.reset();
            }
        }
        if let Some(dust) = &mut self.dust {
            dust.ride(receiver.space.as_ref().and_then(|space| space.latest()), watched);
        }
        self.blast_lights.read(receiver);
        // A salvo can publish several pellets from one barrel, or retransmit a
        // launch after the muzzle has gone; simultaneous twin vehicle barrels
        // leave from separate points and each keeps its own flash.
        self.owners.retain(|(_, stamp, _, _)| *stamp >= tick - 60.);
        self.barrel_flashes.retain(|(_, flash)| tick < flash.ends());
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let mut out = LaunchOut {
            weapon_flash: &self.weapon_flash,
            round_flash: &self.round_flash,
            barrel_flashes: &mut self.barrel_flashes,
            stopping: &mut self.stopping,
            bursts: &mut self.bursts,
            refused: &mut self.refused,
        };
        for (i, b) in bolts.iter().enumerate() {
            if !b.active || b.flight > tick || self.launches[i] == Some((b.id, b.generation)) {
                continue;
            }
            self.launches[i] = Some((b.id, b.generation));
            if b.predicted.is_some_and(&predicted_flashed) {
                continue;
            }
            let owner = b.owner;
            if duplicate_salvo_origin(&self.owners, owner, b.flight, Salvo::Bolt(b.definition), b.position) {
                continue;
            }
            if self.owners.len() == self.owners.capacity() {
                *out.refused = out.refused.saturating_add(1);
                continue;
            }
            self.owners.push((owner, b.flight, Salvo::Bolt(b.definition), b.position));
            let held_weapon = [kind::SOLDIER, kind::DROIDEKA, kind::TURRET]
                .into_iter()
                .find_map(|k| receiver.record(k, owner.0 as f64, owner.1 as f64))
                .map(|row| row[r::WEAPON] as usize)
                .filter(|&w| {
                    self.weapon_flash
                        .get(w)
                        .is_some_and(|(_, ids)| ids.contains(&b.definition))
                });
            let (weapon, source) = if let Some(w) = held_weapon {
                (w, FlashSource::Weapon(w))
            } else if b.definition < self.round_flash.len() {
                (0, FlashSource::Round(b.definition))
            } else {
                continue;
            };
            let end = b.flight + out.flash(source).muzzle.ticks;
            if end <= tick {
                continue;
            }
            let launch = PendingLaunch {
                point: LaunchPoint::Bolt(i),
                id: b.id,
                generation: b.generation,
                owner,
                weapon,
                start: tick,
                end,
                source,
            };
            stage_launch_in(&mut self.pending_launches, &mut out, launch, b, own, effects);
        }
        self.stopping.retain(|&(_, handle, release)| {
            if release <= tick {
                return !effects.try_stop(handle);
            }
            effects.playing(handle)
        });
        self.waiting.retain(|(event, release)| {
            if event.tick > tick {
                return true;
            }
            if release.is_some_and(|end| end <= tick) {
                return false;
            }
            if release.is_some() && self.stopping.len() == self.stopping.capacity() {
                self.refused = self.refused.saturating_add(1);
                return false;
            }
            if let Some(handle) = effects.start(
                event.group,
                event.position,
                [0.; 3],
                event.normal,
                event.serial as u32,
            ) {
                if let Some(end) = release {
                    self.stopping.push((Some(event.serial), handle, *end));
                }
                self.bursts = self.bursts.saturating_add(1);
            } else {
                self.refused = self.refused.saturating_add(1);
            }
            false
        });
        if let Some(mounts) = effects.mount_player() {
            self.mounts.frame(receiver, tick, mounts);
        }
        self.refused = self.refused.saturating_add(std::mem::take(&mut self.mounts.refused));
    }
}

#[cfg(test)]
mod missing_effect_tests {
    use super::*;
    #[test]
    fn resolve_group_records_missing_effect_once_and_skips_present_ones() {
        let handles = vec![("fx_present_glow".into(), 3)];
        let mut logged = std::collections::BTreeSet::new();
        assert_eq!(
            resolve_group(&handles, "FX_PRESENT_GLOW", "ordc/test_bolt", "TrailEffect", &mut logged),
            Some(3)
        );
        assert!(logged.is_empty());
        assert_eq!(
            resolve_group(&handles, "fx_missing_trail", "ordc/test_rocket", "TrailEffect", &mut logged),
            None
        );
        assert_eq!(logged.len(), 1);
        assert!(logged.contains("fx_missing_trail"));
        assert_eq!(
            resolve_group(&handles, "FX_MISSING_TRAIL", "ordc/test_rocket2", "TrailEffect", &mut logged),
            None
        );
        assert_eq!(logged.len(), 1);
    }
}

/// Shotgun pellets share one barrel origin on the same flight tick, whereas
/// twin-barrel vehicle salvos (e.g. AT-TE recoilless, Snowspeeder cannons)
/// launch simultaneously from distinct barrels a metre or more apart.
fn duplicate_salvo_origin(
    owners: &[SalvoFlash],
    owner: (u32, u32),
    flight: f64,
    salvo: Salvo,
    position: [f64; 3],
) -> bool {
    const SAME_BARREL_SQ: f64 = 0.25;
    owners.iter().any(|&(o, f, d, p)| {
        o == owner
            && f == flight
            && d == salvo
            && (0..3).map(|i| (p[i] - position[i]).powi(2)).sum::<f64>() < SAME_BARREL_SQ
    })
}

struct LaunchOut<'a> {
    weapon_flash: &'a [(Flash, Vec<usize>)],
    round_flash: &'a [Flash],
    barrel_flashes: &'a mut Vec<BarrelFlash>,
    stopping: &'a mut Vec<Stopping>,
    bursts: &'a mut u32,
    refused: &'a mut u32,
}

impl<'a> LaunchOut<'a> {
    fn flash(&self, source: FlashSource) -> &'a Flash {
        match source {
            FlashSource::Weapon(w) => &self.weapon_flash[w].0,
            FlashSource::Round(r) => &self.round_flash[r],
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn observe_predicted_mounted_in(
    owners: &mut Vec<SalvoFlash>,
    out: &mut LaunchOut<'_>,
    owner: (u32, u32),
    definition: usize,
    position: [f64; 3],
    direction: [f64; 3],
    tick: f64,
    effects: &mut Spawner,
) -> bool {
    let Some(flash) = out.round_flash.get(definition) else {
        return false;
    };
    if flash.muzzle.radius <= 0. && flash.groups.is_empty() {
        return false;
    }
    // Deduplicate same-barrel multi-pellet salvos (e.g. modded mounted shotguns)
    // while still flashing separated twin barrels fired on the same tick.
    if duplicate_salvo_origin(owners, owner, tick, Salvo::Bolt(definition), position) {
        return true;
    }
    if owners.len() < owners.capacity() {
        owners.push((owner, tick, Salvo::Bolt(definition), position));
    }
    let end = tick + flash.muzzle.ticks;
    let launch = PendingLaunch {
        point: LaunchPoint::Bolt(0),
        id: 0,
        generation: 0,
        owner,
        weapon: 0,
        start: tick,
        end,
        source: FlashSource::Round(definition),
    };
    let before = out.barrel_flashes.len() + out.stopping.len();
    emit_launch_in(out, launch, position, direction, effects);
    out.barrel_flashes.len() + out.stopping.len() > before
}

fn stage_launch_in(
    pending: &mut Vec<PendingLaunch>,
    out: &mut LaunchOut<'_>,
    mut launch: PendingLaunch,
    bolt: &Bolt,
    own: (u32, u32),
    effects: &mut Spawner,
) {
    // A round received ahead of the display clock can already have a
    // muzzle offset when it comes due. The local gun must still wait for
    // this frame's camera to decide whether the scope hides its flash.
    if bolt.aimed {
        // Save the flash age before the first draw adjusts the flight tick.
        launch.start = bolt.flight;
        if launch.owner != own || out.flash(launch.source).deployed {
            let at = std::array::from_fn(|j| bolt.position[j] + bolt.offset[j]);
            emit_launch_in(out, launch, at, bolt.direction, effects);
            return;
        }
    }
    if pending.len() < pending.capacity() {
        pending.push(launch);
    } else {
        *out.refused = out.refused.saturating_add(1);
    }
}

fn emit_launch_in(
    out: &mut LaunchOut<'_>,
    launch: PendingLaunch,
    at: [f64; 3],
    direction: [f64; 3],
    effects: &mut Spawner,
) {
    let flash = out.flash(launch.source);
    if let Some(mesh) = rounds::MeshFlash::at_point(at, direction, launch.start, flash.muzzle) {
        if out.barrel_flashes.len() < out.barrel_flashes.capacity() {
            let actor = (!flash.deployed).then_some(FlashAnchor::Actor(launch.owner, launch.weapon));
            out.barrel_flashes.push((actor, mesh));
        } else {
            *out.refused = out.refused.saturating_add(1);
        }
    }
    for &g in &flash.groups {
        if out.stopping.len() == out.stopping.capacity() {
            *out.refused = out.refused.saturating_add(1);
            continue;
        }
        if let Some(handle) = effects.start(g, at, [0.; 3], Some(direction), launch.id) {
            out.stopping.push((None, handle, launch.end));
            *out.bursts = out.bursts.saturating_add(1);
        } else {
            *out.refused = out.refused.saturating_add(1);
        }
    }
}

fn flush_launches_in(
    pending_launches: &mut Vec<PendingLaunch>,
    out: &mut LaunchOut<'_>,
    tick: f64,
    bolts: &[Bolt],
    suppress_own_flash: Option<(u32, u32)>,
    effects: &mut Spawner,
    mut muzzle: impl FnMut((u32, u32), usize) -> Option<[f64; 3]>,
) {
    pending_launches.retain(|&launch| {
        if launch.start > tick {
            return true;
        }
        let launch = launch.first_drawn(tick);
        let deployed = out.flash(launch.source).deployed;
        if launch.end <= tick || (!deployed && suppress_own_flash == Some(launch.owner)) {
            return false;
        }
        let (position, direction, definition) = match launch.point {
            LaunchPoint::Launcher { position, direction, definition } => (position, direction, definition),
            LaunchPoint::Bolt(slot) => {
                let Some(b) = bolts.get(slot)
                    .filter(|b| b.active && b.id == launch.id && b.generation == launch.generation)
                else { return false };
                if b.aimed || deployed {
                    let at = if b.aimed { std::array::from_fn(|j| b.position[j] + b.offset[j]) } else { b.position };
                    emit_launch_in(out, launch, at, b.direction, effects);
                    return false;
                }
                (b.position, b.direction, b.definition)
            }
        };
        let at = muzzle(launch.owner, definition)
            .filter(|m| (0..3).map(|j| (m[j] - position[j]).powi(2)).sum::<f64>() <= 400.)
            .unwrap_or(position);
        emit_launch_in(out, launch, at, direction, effects);
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generic_contact_fills_unassigned_surfaces_and_air_has_no_contact() {
        let v = bfe_content::json::parse(r#"{"ImpactEffect":"Mote","ImpactEffectRigid":"Pebble"}"#)
            .unwrap();
        let hits = hit_groups(&v, &[("mote".into(), 2), ("pebble".into(), 9)]);
        assert_eq!(hits, [Some(2), Some(2), Some(2), Some(9), Some(2), None]);
        let dry = bfe_content::json::parse(r#"{"ImpactEffectTerrain":"Dust"}"#).unwrap();
        let hits = hit_groups(&dry, &[("dust".into(), 4), ("watersplash_ord".into(), 7)]);
        assert_eq!(hits, [Some(4), Some(4), Some(4), Some(4), Some(7), None]);
    }
    #[test]
    fn weapon_fire_effect_reads_muzzle_flash_effect_only() {
        let mut fields = BTreeMap::new();
        fields.insert("MuzzleFlash".to_owned(), vec![Some(1)]);
        fields.insert("Discharge".to_owned(), vec![Some(2)]);
        fields.insert("MuzzleFlashEffect".to_owned(), vec![Some(3), Some(3), Some(4)]);
        let mut groups = Groups::new();
        groups.insert("wpnc/lance".to_owned(), fields);
        assert_eq!(flash(&groups, "wpnc/lance"), vec![3, 4]);
    }

    #[test]
    fn award_effects_predicate_matches_only_the_three_medal_aura_fields_and_effects() {
        for field in ["BuffHealthEffect", "BuffOffenseEffect", "BuffDefenseEffect", "buffhealtheffect"] {
            assert!(MissionEffects::is_award_aura_field(field));
        }
        assert!(!MissionEffects::is_award_aura_field("PlayEffectOnOwner"));
        assert!(!MissionEffects::is_award_aura_field("ImpactEffect"));

        for fx in ["com_sfx_buffed_regen", "com_sfx_buffed_offense", "com_sfx_buffed_defense", "COM_SFX_BUFFED_OFFENSE"] {
            assert!(MissionEffects::is_award_aura_effect(fx));
        }
        // Officer power buff auras are distinct from medal award auras and stay unaffected.
        assert!(!MissionEffects::is_award_aura_effect("com_sfx_buff_defense"));
        assert!(!MissionEffects::is_award_aura_effect("com_sfx_buff_poison"));
        assert!(!MissionEffects::is_award_aura_effect("com_sfx_buffed_poison"));

        let mut fields = BTreeMap::new();
        fields.insert("BuffOffenseEffect".to_owned(), vec![Some(1)]);
        fields.insert("BuffDefenseEffect".to_owned(), vec![Some(2)]);
        fields.insert("BuffHealthEffect".to_owned(), vec![Some(3)]);
        fields.insert("PlayEffectOnOwner".to_owned(), vec![Some(4)]);
        fields.insert("ImpactEffect".to_owned(), vec![Some(5)]);
        let mut groups = Groups::new();
        groups.insert("entc/trooper".to_owned(), fields);
        let auras = [1, 2, 3];

        // Award effects off: the three medal aura bindings return None while non-award effects draw.
        assert_eq!(binding_in(&groups, false, &auras, "entc/trooper", "BuffOffenseEffect", 0), None);
        assert_eq!(binding_in(&groups, false, &auras, "entc/trooper", "BuffDefenseEffect", 0), None);
        assert_eq!(binding_in(&groups, false, &auras, "entc/trooper", "BuffHealthEffect", 0), None);
        assert_eq!(binding_in(&groups, false, &auras, "entc/trooper", "PlayEffectOnOwner", 0), Some(4));
        assert_eq!(binding_in(&groups, false, &auras, "entc/trooper", "ImpactEffect", 0), Some(5));

        // Award effects on: all three medal aura bindings resolve normally.
        assert_eq!(binding_in(&groups, true, &auras, "entc/trooper", "BuffOffenseEffect", 0), Some(1));
        assert_eq!(binding_in(&groups, true, &auras, "entc/trooper", "BuffDefenseEffect", 0), Some(2));
        assert_eq!(binding_in(&groups, true, &auras, "entc/trooper", "BuffHealthEffect", 0), Some(3));
    }

    #[test]
    fn scoped_own_launch_suppresses_muzzle_flash_instead_of_flashing_at_eye() {
        let weapon_flash = vec![(Flash { groups: vec![0], ..Default::default() }, Vec::new())];
        let round_flash = Vec::new();
        let mut barrel_flashes = Vec::with_capacity(8);
        let mut stopping = Vec::with_capacity(8);
        let mut bursts = 0u32;
        let mut refused = 0u32;
        let mut pending = Vec::new();
        let own = (7u32, 1u32);
        let remote = (8u32, 1u32);
        let bolts = [
            Bolt { active: true, id: 100, generation: 1, owner: own, position: [0., 1.6, 0.], direction: [0., 0., 1.], flight: 10., ..Default::default() },
            Bolt { active: true, id: 101, generation: 1, owner: remote, position: [5., 1.6, 0.], direction: [0., 0., 1.], flight: 10., ..Default::default() },
        ];
        let content: bfe_presentation::Content =
            serde_json::from_value(serde_json::json!({"definitions": [], "groups": [[]]})).unwrap();
        let mut effects = Spawner::new(bfe_presentation::Presentation::new(
            content,
            bfe_presentation::Limits { effects: 16, emitters: 16, particles: 32, commands: 64, events: 64 },
        ));

        // Scoped own launch: suppressed, zero bursts/refused emitted even though muzzle returns None.
        pending.push(PendingLaunch {
            point: LaunchPoint::Bolt(0), id: 100, generation: 1, owner: own, weapon: 0, start: 10., end: 20., source: FlashSource::Weapon(0),
        });
        {
            let mut out = LaunchOut {
                weapon_flash: &weapon_flash,
                round_flash: &round_flash,
                barrel_flashes: &mut barrel_flashes,
                stopping: &mut stopping,
                bursts: &mut bursts,
                refused: &mut refused,
            };
            flush_launches_in(&mut pending, &mut out, 10., &bolts, Some(own), &mut effects, |_, _| None);
        }
        assert_eq!(bursts + refused, 0, "scoped own launch must not spawn a muzzle flash at the eye");

        // Remote launch while local player is scoped: still emitted normally.
        pending.push(PendingLaunch {
            point: LaunchPoint::Bolt(1), id: 101, generation: 1, owner: remote, weapon: 0, start: 10., end: 20., source: FlashSource::Weapon(0),
        });
        {
            let mut out = LaunchOut {
                weapon_flash: &weapon_flash,
                round_flash: &round_flash,
                barrel_flashes: &mut barrel_flashes,
                stopping: &mut stopping,
                bursts: &mut bursts,
                refused: &mut refused,
            };
            flush_launches_in(&mut pending, &mut out, 10., &bolts, Some(own), &mut effects, |_, _| None);
        }
        assert_eq!(bursts + refused, 1, "remote shooter launch must still trigger its muzzle flash");
    }

    #[test]
    fn a_barrel_resolved_before_launch_still_obeys_the_current_scope() {
        let own = (7, 1);
        let remote = (7, 2);
        let muzzle = rounds::Muzzle { radius: 0.2, ticks: 6., color: [1.; 4], light: None };
        let flash = Flash { groups: vec![0], muzzle, deployed: false };
        let weapons = [(flash.clone(), Vec::new())];
        let rounds = [flash.clone(), Flash { deployed: true, ..flash }];
        let content = serde_json::from_value(serde_json::json!({"definitions": [], "groups": [[]]})).unwrap();
        let mut effects = Spawner::new(bfe_presentation::Presentation::new(
            content,
            bfe_presentation::Limits { effects: 16, emitters: 16, particles: 32, commands: 64, events: 64 },
        ));
        let mut pending = Vec::with_capacity(1);
        // The weapon lookup may fall back to the round. A deployed gun
        // still flashes at its own barrel while its owner looks down a sight.
        for (owner, source, scoped, expected) in [
            (own, FlashSource::Weapon(0), true, 0),
            (own, FlashSource::Round(0), true, 0),
            (own, FlashSource::Weapon(0), false, 1),
            (remote, FlashSource::Weapon(0), true, 1),
            (own, FlashSource::Round(1), true, 1),
        ] {
            let mut bolts = [Bolt {
                active: true, id: 4, generation: 1, owner, aimed: true, flight: 10.,
                position: [0., 1., 0.], offset: [0.25, 0., 0.5], direction: [0., 0., 1.],
                ..Default::default()
            }];
            let launch = PendingLaunch {
                point: LaunchPoint::Bolt(0), id: 4, generation: 1, owner, weapon: 0, start: 10.5, end: 16., source,
            };
            let mut out = LaunchOut {
                weapon_flash: &weapons, round_flash: &rounds, barrel_flashes: &mut Vec::with_capacity(1),
                stopping: &mut Vec::with_capacity(1), bursts: &mut 0, refused: &mut 0,
            };
            let (_, allocations) = bfe_test_alloc::measure_thread(|| {
                stage_launch_in(&mut pending, &mut out, launch, &bolts[0], own, &mut effects);
                // The first draw advances the displayed bolt. Its flash must
                // retain the original time and resolved position if visible.
                bolts[0].flight = 9.5;
                flush_launches_in(
                    &mut pending, &mut out, 10.5, &bolts, scoped.then_some(own), &mut effects,
                    |_, _| panic!("the barrel was already resolved"),
                );
            });
            assert_eq!(allocations, 0);
            assert!(pending.is_empty());
            assert_eq!(*out.refused, 0);
            assert_eq!(*out.bursts as usize, expected);
            assert_eq!(out.stopping.len(), expected);
            assert_eq!(out.barrel_flashes.len(), expected);
            if let Some((_, mesh)) = out.barrel_flashes.first() {
                assert_eq!(mesh.tick(), 10.);
                assert_eq!(mesh.position(), [0.25, 1., 0.5]);
            }
        }
    }

    #[test]
    fn simultaneous_twin_barrel_salvo_flashes_both_barrels_while_shotgun_pellets_deduplicate() {
        let shooter = (41u32, 1u32);
        let left_barrel = [8.53, -59.39, 316.17];
        let right_barrel = [10.50, -59.39, 316.25];
        let mut owners = vec![(shooter, 63.0, Salvo::Bolt(131), left_barrel)];
        // Shotgun pellet from the exact same barrel on the same tick is suppressed.
        assert!(duplicate_salvo_origin(&owners, shooter, 63.0, Salvo::Bolt(131), left_barrel));
        // Second barrel 2 m away on the same tick is NOT suppressed.
        assert!(!duplicate_salvo_origin(&owners, shooter, 63.0, Salvo::Bolt(131), right_barrel));
        owners.push((shooter, 63.0, Salvo::Bolt(131), right_barrel));
        // Retransmission of either barrel on the same tick is suppressed.
        assert!(duplicate_salvo_origin(&owners, shooter, 63.0, Salvo::Bolt(131), right_barrel));
    }

    #[test]
    fn recon_and_auto_turret_rounds_flash_at_their_own_barrels() {
        // Definition 1 is a rifle's bolt, 2 the droid and 3 the droid's bolt,
        // which registers with the deployed definitions after the combat ones.
        let read = |text: &str| bfe_content::json::parse(text).unwrap();
        let pack = read(r#"{"links":{"wpnc/rifle":{"OrdnanceName":["ordc/rifle_bolt"]},
            "wpnc/pistol":{"OrdnanceName":["ordc/droid_bolt"]},"wpnc/droid_gun":{"OrdnanceName":["ordc/droid_bolt"]}},
            "flashes":{"wpnc/rifle":{"FlashRadius":1},"wpnc/droid_gun":{"FlashRadius":2},
                "wpnc/auto":{"FlashRadius":3,"FlashLightRadius":4,"FlashLightDuration":0.1}}}"#);
        let droid = read(r#"{"base":"droid","class":"scout","weapons":[
            {"class":"droid_gun","ordnance":{"base":"bolt","class":"droid_bolt"}}]}"#);
        let guns = bfe_sim::world::admit::rows::recon::droid_guns(&droid).and_then(Value::as_array).unwrap();
        let bolt = guns[0].get("ordnance").unwrap().clone();
        let rifle = read(r#"{"base":"bolt","class":"rifle_bolt"}"#);
        let turret = read(r#"{"base":"portableturret","deployedDefinitions":{"weapon":{
            "class":"auto","ordnance":{"base":"bolt","class":"rifle_bolt"}}}}"#);
        let auto = turret.get("deployedDefinitions").unwrap().get("weapon").unwrap().get("ordnance").unwrap();
        let flashes = round_flashes(&pack, &[&rifle, &droid, &bolt, &turret, auto], |weapon| Flash {
            muzzle: rounds::Muzzle::read(&pack, weapon),
            ..Default::default()
        });
        assert_eq!(flashes.iter().map(|f| f.muzzle.radius).collect::<Vec<_>>(), [0., 1., 0., 2., 0., 3.]);
        assert!(!flashes[1].deployed);
        let content = serde_json::from_value(serde_json::json!({"definitions": [], "groups": [[]]})).unwrap();
        let mut effects = Spawner::new(bfe_presentation::Presentation::new(
            content,
            bfe_presentation::Limits { effects: 16, emitters: 16, particles: 32, commands: 64, events: 64 },
        ));
        let mut out = LaunchOut {
            weapon_flash: &[], round_flash: &flashes, barrel_flashes: &mut Vec::with_capacity(4),
            stopping: &mut Vec::new(), bursts: &mut 0, refused: &mut 0,
        };
        let owner = (7, 1);
        let direction = [0., 0., 1.];
        let at = [2., 3., 4.];
        assert!(observe_predicted_mounted_in(&mut Vec::with_capacity(4), &mut out, owner, 3, at, direction, 10., &mut effects));
        // The placer is scoped. His turret still flashes, well away from his gun.
        let position = [8., 1., 6.];
        let bolts = [Bolt { active: true, id: 1, generation: 1, owner, definition: 5, position, direction, flight: 10., ..Default::default() }];
        let mut pending = vec![PendingLaunch {
            point: LaunchPoint::Bolt(0), id: 1, generation: 1, owner, weapon: 0, start: 10., end: 16., source: FlashSource::Round(5),
        }];
        flush_launches_in(&mut pending, &mut out, 10., &bolts, Some(owner), &mut effects, |_, _| panic!("held gun"));
        assert_eq!(out.barrel_flashes.len(), 2);
        assert!(out.barrel_flashes[1].1.muzzle().light.is_some());
        for ((actor, mesh), point) in out.barrel_flashes.iter().zip([at, position]) {
            assert!(actor.is_none());
            assert_eq!(mesh.position(), point);
        }
    }

    #[test]
    fn observe_predicted_mounted_deduplicates_shotgun_pellets_and_flashes_twin_barrels() {
        let content: bfe_presentation::Content =
            serde_json::from_value(serde_json::json!({"definitions": [], "groups": [[]]})).unwrap();
        let mut effects = Spawner::new(bfe_presentation::Presentation::new(
            content,
            bfe_presentation::Limits { effects: 16, emitters: 16, particles: 32, commands: 64, events: 64 },
        ));
        let round_flash = [Flash {
            deployed: false,
            groups: Vec::new(),
            muzzle: rounds::Muzzle {
                radius: 0.45,
                ticks: 9.,
                color: [1.; 4],
                light: None,
            },
        }];
        let mut owners = Vec::with_capacity(16);
        let mut barrel_flashes = Vec::with_capacity(16);
        let mut stopping = Vec::new();
        let (mut bursts, mut refused) = (0u32, 0u32);
        let mut out = LaunchOut {
            weapon_flash: &[],
            round_flash: &round_flash,
            barrel_flashes: &mut barrel_flashes,
            stopping: &mut stopping,
            bursts: &mut bursts,
            refused: &mut refused,
        };
        let shooter = (7u32, 1u32);
        let barrel_a = [1.0, 2.0, 3.0];
        let barrel_b = [3.0, 2.0, 3.0];
        // Five shotgun pellets from one barrel emit only one barrel flash.
        for _ in 0..5 {
            assert!(observe_predicted_mounted_in(
                &mut owners,
                &mut out,
                shooter,
                0,
                barrel_a,
                [0., 0., 1.],
                40.,
                &mut effects,
            ));
        }
        assert_eq!(out.barrel_flashes.len(), 1);
        // A second barrel 2 m away on the same tick emits a second barrel flash.
        assert!(observe_predicted_mounted_in(
            &mut owners,
            &mut out,
            shooter,
            0,
            barrel_b,
            [0., 0., 1.],
            40.,
            &mut effects,
        ));
        assert_eq!(out.barrel_flashes.len(), 2);
    }
}
