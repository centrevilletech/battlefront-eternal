//! presentEntityEvent's unit branches:
//! a soldier's weapon action over his upper body, a droid's death blast and
//! a droid blown apart. The server decides each; this owner only shows it on
//! the body the client already draws.
use super::{command, f, kind, o, Replicas};
use crate::online::{combat::swbf2::LauncherShot, receiver::Receiver};
use bfe_content::Value;
use bfe_presentation::{
    layout::unit_node as node,
    network_layout::{net_kind as k, net_record as r},
};

// presentEntityEvent accepts exactly these actions and postures; the action's
// place in the list is its identity for endWeaponAction.
const ACTIONS: [&str; 7] = ["reload", "charge", "shoot", "shoot2", "shoot3", "shoot4", "shoot5"];
const POSTURES: [&str; 3] = ["stand", "crouch", "prone"];
// droidBlasts: one of these goes off at a bone of the dying droid.
const BLASTS: [&str; 3] = ["explosion", "med_explosion", "small_explosion"];
// decodePresentation: a record nobody could show yet is kept for 120 ticks.
const EXPIRY: f64 = 120.;
const PENDING: usize = 256;

/// What each `Presented::shown` count is, for a battle's summary.
pub const SHOWN: [&str; 15] = [
    "weaponActions",
    "weaponActionEnds",
    "deathBlasts",
    "blownApart",
    "soldierShots",
    "lightningBolts",
    "shieldHits",
    "lightningPrimitives",
    "shieldBubbleDraws",
    "effectDrawsRefused",
    "muzzleFlashDraws",
    "enhancedBoltCapsules",
    "sniperTraceDraws",
    "jetpackDraws",
    "hologramDraws",
];

/// One clip per posture and action for a weapon bank, -1 where none plays.
pub(super) type BankClips = [[f64; ACTIONS.len()]; POSTURES.len()];

// What a record asks of the body it names, with every name it carried
// already resolved to a number, so one kept for later holds no text.
#[derive(Clone, Copy)]
enum Act {
    Weapon { action: usize, bank: usize, posture: usize },
    EndWeapon { action: Option<usize> },
    Shot { weapon: usize, repair: bool, melee: bool },
    DeathBlast,
    BlowApart { health: f64 },
    ShieldHit { amount: f64, source: Option<[f64; 3]>, explosion: bool },
}
// One record: the unit's id and generation, the tick it stops being worth
// showing, the record's id (a seed for its effect) and what to show.
#[derive(Clone, Copy)]
struct Event {
    owner: (u32, u32),
    expiry: f64,
    // The record's own tick (the current tick for a predicted copy).
    tick: f64,
    seed: u32,
    act: Act,
}
// A unit-state record kept until its unit is drawn: the unit's id and
// generation, the record's tick, and the two facts read from it.
#[derive(Clone, Copy)]
struct State {
    owner: (u32, u32),
    tick: f64,
    blown: bool,
    throwing: Option<(usize, bool)>,
}
// Another body's repair tool in the hand, from his repair shot records:
// the registry weapon and the tick it stays up to (its ShotDelay past the
// last record, plus a network margin). Records, not the repair lock: a
// dedicated server hides the lock from everyone but its owner, and the
// lock also stands while he simply aims his gun past something broken.
#[derive(Clone, Copy, Default)]
pub(crate) struct RepairHand {
    weapon: usize,
    until: f64,
    // The record tick that raised it: an older shot shown late (kept
    // records are retried after new ones) must not put it away.
    tick: f64,
}
impl RepairHand {
    // Note one record by its own tick: counted from the record, not from
    // when it happened to be shown. A record already past its time, or
    // older than his last other shot, raises nothing.
    fn note_at(&mut self, weapon: usize, record_tick: f64, delay: f64, now: f64, last_other_shot: f64) -> bool {
        let until = record_tick + delay * 60. + 15.;
        if until < now || record_tick < last_other_shot {
            return false;
        }
        *self = RepairHand { weapon, until, tick: record_tick };
        true
    }
    pub(super) fn clear(&mut self) {
        self.weapon = 0;
    }
    // Put the tool away for a shot that is not older than the repair
    // record holding it up.
    fn clear_unless_newer(&mut self, tick: f64) {
        if tick >= self.tick {
            self.clear();
        }
    }
    // The tool now, while the body is usable: alive and on foot.
    pub(crate) fn current(&self, tick: f64, usable: bool) -> Option<usize> {
        (usable && self.weapon != 0 && tick <= self.until).then_some(self.weapon)
    }
}
// One body's repair state from its shot records: the tool in his hand,
// his last repair tick whose sparks are still to play, and the record
// tick of his last ordinary shot shown.
#[derive(Clone, Copy)]
pub(crate) struct RepairShots {
    pub(crate) hand: RepairHand,
    pub(crate) fx: (usize, f64, u32),
    last_shot: f64,
}
impl Default for RepairShots {
    fn default() -> Self {
        RepairShots { hand: RepairHand::default(), fx: (0, -1., 0), last_shot: -1. }
    }
}
impl RepairShots {
    pub(super) fn reset(&mut self) {
        *self = RepairShots::default();
    }
    // One shown shot record on his body. A repair tick on a repair
    // weapon (its ShotDelay given) raises the tool and arms its sparks,
    // unless the record is already past its time or older than his last
    // other shot. Any ordinary shot not older than the repair holding
    // the tool up puts it away at once.
    pub(crate) fn on_shot(&mut self, weapon: usize, tick: f64, now: f64, seed: u32, repair_delay: Option<f64>, ordinary: bool) {
        if let Some(delay) = repair_delay {
            if self.hand.note_at(weapon, tick, delay, now, self.last_shot) {
                self.fx = (weapon, tick.floor(), seed);
            }
        } else if ordinary {
            self.hand.clear_unless_newer(tick);
            self.last_shot = self.last_shot.max(tick);
        }
    }
}
// Whether one repair tick's sparks play this frame: its effect group is
// in the battle's library, the holding hand is known, the body is alive
// and drawn, and in first person the arms actually hold the tool. A tick
// waits only a few ticks for its tool, then is forgotten.
fn repair_fx_due(fired: f64, tick: f64, group: Option<usize>, hand: bool, dead: bool, gone: bool, eyes_model: bool) -> bool {
    fired >= 0. && tick - fired <= 6. && group.is_some() && hand && !dead && !gone && eyes_model
}
// Whether the first-person arms hold this registry weapon: compare
// registry ids, not per-class indexes: classes sharing one cutter
// share its id but not its index.
fn eyes_holds_tool(ids: &[usize], model: f64, weapon: usize) -> bool {
    model >= 0. && ids.get(model as usize) == Some(&weapon)
}
// The payload's own names, borrowed. A field a kind doesn't carry is absent
// or null; both read as None.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input<'a> {
    kind: &'a str,
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    action: Option<&'a str>,
    #[serde(default)]
    bank: Option<&'a str>,
    #[serde(default)]
    posture: Option<&'a str>,
    #[serde(default)]
    amount: Option<f64>,
    #[serde(default)]
    weapon_id: usize,
    #[serde(default)]
    mount_id: u32,
    #[serde(default)]
    mount_generation: u32,
    #[serde(default)]
    seat: usize,
    #[serde(default)]
    channel: usize,
    #[serde(default)]
    position: Option<[f64; 3]>,
    #[serde(default)]
    repair: bool,
    #[serde(default)]
    melee: bool,
    #[serde(default)]
    prepare: bool,
    #[serde(default)]
    source: Option<[f64; 3]>,
    #[serde(default)]
    hit_kind: Option<&'a str>,
}
// The animation banks a charge or a zoom doesn't put on alert.
const UNALERTED_BANKS: [&str; 4] = ["tool", "lightsabre", "sabre", "gam"];
/// A 2005 droid the Enhanced destruction tracks while it shorts out: its bones as posed this
/// frame (the characters presenter draws it, not the replica bodies).
pub(crate) struct Swbf2Bones {
    pub unit: (u32, u32),
    pub class: usize,
    pub position: [f64; 3],
    pub names: Vec<String>,
    pub parents: Vec<i32>,
    pub world: Vec<f64>,
}
/// A 2004 vehicle or turret shot's muzzle flash and light waiting to draw.
#[derive(Clone, Copy)]
pub(super) struct MountedShotFlash {
    pub(super) position: [f64; 3],
    pub(super) direction: [f64; 3],
    pub(super) fired: f64,
    pub(super) weapon: usize,
    pub(super) lit: bool,
    pub(super) recon: bool,
}

const MOUNTED_FLASHES: usize = 64;

pub struct Presented {
    // Every bank name a record can carry, with the animator's bank for it
    // (SoldierAnimator.setBank: an unknown bank is the rifle's, 0).
    banks: Vec<(String, usize)>,
    // Each registry weapon's bank (an index into `banks`) and whether it is
    // thrown (a grenade, dispenser or remote).
    weapons: Vec<Option<(usize, bool)>>,
    // The same two facts for each weapon definition, with its registry id,
    // in the definitions' own order, which the local player's predicted
    // arsenal names.
    pub(super) definitions: Vec<(usize, bool, usize)>,
    // Whether each definition in `definitions` has base `"dispenser"`.
    dispensers: Vec<bool>,
    // Whether each registry weapon, and each definition, is a repair tool
    // (base `"repair"`): the one secondary that is in the hand while it
    // works rather than while it is thrown.
    repair_weapons: Vec<bool>,
    // Each repair weapon's ShotDelay in seconds, by registry id: how long
    // one of its shot records keeps it in a remote hand (RepairHand).
    repair_delays: Vec<f64>,
    // Each registry weapon's `MuzzleFlashEffect` group, where the battle's
    // effect library has it (the fusion cutter's `repairkit` sparks).
    muzzle_effects: Vec<Option<usize>>,
    // Last predicted own throw `(epoch, id, generation, weapon_def_idx, throw_time)`.
    own_throw: Option<(f64, u32, u32, usize, f64)>,
    // The death blasts' effect groups, None where the library lacks one.
    blasts: [Option<usize>; BLASTS.len()],
    // Records whose unit was not drawn yet, oldest first.
    pending: Vec<Event>,
    // Unit-state records waiting for their unit, the newest of each unit.
    states: Vec<State>,
    // 2005 lives seen dead: how long ago, and whether their coming apart was decided.
    swbf2_deaths: Vec<((u32, u32), f64, bool)>,
    // 2005 droids shorting out (Enhanced): their bones as posed this frame, for the destruction.
    pub(super) swbf2_bones: Vec<Swbf2Bones>,
    // 2004 vehicle/turret muzzle flashes & flash lights, plus prediction claim table.
    pub(super) mounted_flashes: Vec<MountedShotFlash>,
    mounted_feedback: super::super::mounted_feedback::MountedFeedback,
    // Decodes the launches of droid guns, reused by every one of them.
    bolt: bfe_sim::wire::cosmetics::Compact,
    // The server epoch the kept records belong to.
    epoch: f64,
    // `Math.random()` for the blast and its bone; it decides nothing shared.
    rng: jsrt::rng::ClassicRandom,
    /// Events shown so far, counted under the names in `SHOWN`.
    pub shown: [u64; SHOWN.len()],
}
impl Presented {
    // The bank names come from the animation sets and from every weapon's
    // AnimationBank (`def.AnimationBank || "rifle"`), which
    // is all a record can name. `weapons` lists each weapon definition's
    // registry id (0 when the registry lacks it), bank and base.
    pub(super) fn new<'a>(
        sets: Option<&Value>,
        weapons: impl Iterator<Item = (usize, &'a str, &'a str, Option<&'a str>, f64)>,
        registered: usize,
        effects: &[(String, usize)],
    ) -> Self {
        let mut banks = vec![("rifle".to_string(), 0)];
        let named = sets.and_then(|s| s.get("banks")).and_then(Value::as_object);
        for (name, _) in named.iter().flat_map(|b| b.entries()).filter(|(name, _)| *name != "rifle") {
            banks.push((name.to_string(), banks.len()));
        }
        let mut table = vec![None; registered + 1];
        let mut repair_weapons = vec![false; registered + 1];
        let mut repair_delays = vec![0.; registered + 1];
        let mut muzzle_effects = vec![None; registered + 1];
        let mut definitions = Vec::new();
        let mut dispensers = Vec::new();
        for (id, bank, base, muzzle_effect, shot_delay) in weapons {
            let known = banks.iter().position(|(name, _)| name == bank).unwrap_or_else(|| {
                banks.push((bank.to_string(), 0));
                banks.len() - 1
            });
            let facts = (known, ["grenade", "dispenser", "remote"].contains(&base));
            definitions.push((facts.0, facts.1, id));
            dispensers.push(base == "dispenser");
            if let Some(entry) = table.get_mut(id).filter(|entry| id != 0 && entry.is_none()) {
                *entry = Some(facts);
                repair_weapons[id] = base == "repair";
                repair_delays[id] = if shot_delay.is_finite() && shot_delay > 0. { shot_delay } else { 0. };
                muzzle_effects[id] = muzzle_effect.and_then(|name| effects.iter().find(|(n, _)| n == name).map(|(_, group)| *group));
            }
        }
        Self {
            banks,
            weapons: table,
            definitions,
            dispensers,
            repair_weapons,
            repair_delays,
            muzzle_effects,
            own_throw: None,
            blasts: BLASTS.map(|name| effects.iter().find(|(n, _)| n == name).map(|(_, id)| *id)),
            pending: Vec::with_capacity(PENDING),
            states: Vec::with_capacity(PENDING),
            swbf2_deaths: Vec::with_capacity(PENDING),
            swbf2_bones: Vec::new(),
            mounted_flashes: Vec::with_capacity(MOUNTED_FLASHES),
            mounted_feedback: Default::default(),
            bolt: bfe_sim::wire::cosmetics::Compact { offset: Vec::with_capacity(3), ..Default::default() },
            epoch: f64::NAN,
            rng: jsrt::rng::ClassicRandom::new(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |t| t.as_nanos() as u32 as f64),
            ),
            shown: [0; SHOWN.len()],
        }
    }
    /// Whether a charge or a zoom with this weapon keeps the soldier's aim up.
    fn holds_alert(&self, weapon: usize) -> bool {
        self.weapons.get(weapon).copied().flatten().is_some_and(|(bank, thrown)| {
            !thrown && !UNALERTED_BANKS.contains(&self.banks[bank].0.as_str())
        })
    }
    // SoldierAnimator.weaponAction's clip for every bank, posture and action
    // of one body: the bank's named clip (else the rifle's name for it), else
    // `human_<bank>_<posture>_<action>`, else the grenade bank's standing
    // clip, else the rifle's.
    pub(super) fn clips(&self, sets: Option<&Value>, clips: &[(String, f64)]) -> Vec<BankClips> {
        let id = |name: &str| clips.iter().position(|(clip, _)| clip == name);
        let named = |bank: &str, posture: &str, action: &str| {
            sets.and_then(|s| s.get("banks"))
                .and_then(|b| b.get(bank))
                .and_then(|b| b.get("weapon"))
                .and_then(|w| w.get(posture))
                .and_then(|p| p.get(action))
                .and_then(Value::as_str)
        };
        self.banks
            .iter()
            .map(|(bank, _)| {
                POSTURES.map(|posture| {
                    ACTIONS.map(|action| {
                        let pick = |b: &str, p: &str| id(&format!("human_{b}_{p}_{action}"));
                        named(bank, posture, action)
                            .or_else(|| named("rifle", posture, action))
                            .and_then(id)
                            .or_else(|| pick(bank, posture))
                            .or_else(|| (bank == "grenade").then(|| pick(bank, "stand")).flatten())
                            .or_else(|| pick("rifle", posture))
                            .map_or(-1., |clip| clip as f64)
                    })
                })
            })
            .collect()
    }
    // presentEntityEvent's validation: a weapon action outside the lists is
    // an invalid record and shows nothing.
    fn decode(&self, source: &Input) -> Option<Act> {
        let place = |list: &[&str], name: Option<&str>| name.and_then(|name| list.iter().position(|known| *known == name));
        match source.kind {
            "weaponAction" => Some(Act::Weapon {
                action: place(&ACTIONS, source.action)?,
                bank: self.banks.iter().position(|(name, _)| Some(name.as_str()) == source.bank).unwrap_or(0),
                posture: place(&POSTURES, source.posture)?,
            }),
            // `event.action ?? undefined`: no action ends whichever plays.
            "endWeaponAction" => Some(Act::EndWeapon { action: place(&ACTIONS, source.action) }),
            // A soldier's own shot; a hull's or a turret's (a mount) moves no
            // body. A weapon the registry doesn't name is nobody's.
            "shot" if source.mount_id == 0 => self
                .weapons
                .get(source.weapon_id)
                .copied()
                .flatten()
                .map(|_| Act::Shot { weapon: source.weapon_id, repair: source.repair, melee: source.melee }),
            "deathBlast" => Some(Act::DeathBlast),
            // `event.amount || 0` from `event.source`; a blast flares its own way.
            "shieldHit" => Some(Act::ShieldHit {
                amount: source.amount.unwrap_or(0.),
                source: source.source,
                explosion: source.hit_kind == Some("explosion"),
            }),
            // `event.amount || 0`: the health the droid died at.
            "blowApart" => Some(Act::BlowApart { health: source.amount.unwrap_or(0.) }),
            _ => None,
        }
    }
}
/// A malformed unit record cannot change a soldier's appearance.
pub(in crate::online) fn disguised(slot: u32, payload: &[u8]) -> bool {
    payload.get(4).is_some_and(|flags| flags & bfe_sim::wire::presentation::UNIT_DISGUISED != 0)
        && unit_state(payload).is_some_and(|(id, _, _)| id == slot)
}

// decodeUnitState, as far as a drawn body
// needs it: whose state it is, whether a dead droid was blown apart, and
// the selected secondary weapon while a throw is under way (`throwTime >=
// 0`, the replicated part of Weapon.busy). The header's repair-lock key
// only skips its bytes: a lock stands while he aims his gun past
// something broken, and a dedicated server hides it from everyone but
// its owner, so it never puts a tool in a drawn hand (RepairHand does,
// from repair shot records). None for a malformed payload.
fn unit_state(payload: &[u8]) -> Option<(u32, bool, Option<(usize, bool)>)> {
    let u8_at = |at: usize| payload.get(at).copied();
    let u16_at = |at: usize| Some(u16::from_le_bytes(payload.get(at..at + 2)?.try_into().ok()?));
    let id = u32::from_le_bytes(payload.get(..4)?.try_into().ok()?);
    let flags = u8_at(4)?;
    let secondary = u16_at(17)? as usize;
    let count = u8_at(19)?;
    let mut at = 21 + u8_at(20)? as usize;
    let mut throwing = None;
    for _ in 0..count {
        let weapon = u16_at(at)? as usize;
        // FLAGS' third bit: the thrown thing has left the hand (`hidden`).
        let hidden = u8_at(at + 3)? & 4 != 0;
        let mask = u8_at(at + 4)?;
        at += 5;
        // Seven optional numbers follow in NUMBERS' order; throwTime is the
        // fourth, and absent it is its default, -1.
        for number in 0..7 {
            if mask & (1 << number) != 0 {
                let value = f32::from_le_bytes(payload.get(at..at + 4)?.try_into().ok()?);
                if number == 3 && value >= 0. && weapon == secondary {
                    throwing = Some((weapon, hidden));
                }
                at += 4;
            }
        }
        if mask & 128 != 0 {
            at += 6;
        }
    }
    (at == payload.len() && flags & !bfe_sim::wire::presentation::UNIT_DISGUISED <= 15).then_some((id, flags & 8 != 0, throwing))
}
impl Replicas {
    // applyUnitState and PlayerCombat.updateHeld for the bodies drawn. A
    // dead droid whose state says it was blown apart is gone even if its
    // blow-apart record never came. The animator's bank is the bank of the
    // weapon in the hand: the secondary for the whole of a throw, otherwise
    // the primary; the local player's throw is read from his own predicted
    // arsenal, everyone else's from their replicated state. A state whose
    // body is not drawn yet is dropped, where the client keeps it for 120
    // ticks.
    // NetworkEntityGame.apply keeps each unit's newest state record
    // (`pendingState`) and asks applyUnitState again with every packet until
    // the unit is known or the record is more than 120 ticks old.
    /// A 2005 battle's droids coming apart (its soldiers are drawn by the
    /// characters, not by these bodies). A life the world blew apart throws its
    /// class's pieces from where its bones are now and is drawn no more
    /// (Debris.blowApart, Unit.goUp); one that only died plays its death clip.
    /// With Enhanced destruction a droid that comes apart goes up the Enhanced
    /// way: one blown apart at once, one killed on its feet shorts out first
    /// (arcs crawl over its joints) and then bursts, as a 2004 droid does. The
    /// world's unit state says whether it was blown apart; a death waits for it
    /// a fifth of a second. A class whose pieces are not prepared keeps its
    /// body and plays its death clip.
    pub(crate) fn present_swbf2_deaths(&mut self, characters: &mut crate::characters::Characters, dt: f64) {
        const WAIT: f64 = 0.2;
        // The droids the destruction burst last frame are drawn no more.
        for unit in &self.combat.destruction.hidden {
            characters.blow_away(*unit);
        }
        let dead = characters.dead();
        self.presented.swbf2_deaths.retain(|(id, _, _)| dead.iter().any(|(d, _, _)| d == id));
        for &(id, class, at) in &dead {
            let entry = match self.presented.swbf2_deaths.iter().position(|(d, _, _)| *d == id) {
                Some(entry) => entry,
                None => {
                    self.presented.swbf2_deaths.push((id, 0., false));
                    self.presented.swbf2_deaths.len() - 1
                }
            };
            let (_, age, decided) = &mut self.presented.swbf2_deaths[entry];
            *age += dt;
            if *decided {
                continue;
            }
            // The blowApart record (with the health it died at), or the unit state's flag.
            let event = self.presented.pending.iter().find_map(|e| match e.act { Act::BlowApart { health } if e.owner == id => Some(health), _ => None });
            let blown = event.is_some() || self.presented.states.iter().any(|s| s.owner == id && s.blown);
            let health = event.unwrap_or(-50.);
            if !blown && *age < WAIT {
                continue;
            }
            *decided = true;
            let enhanced = self.combat.destruction.chunked(class);
            if !blown && !enhanced {
                continue;
            }
            let Some((crcs, parents, world)) = characters.skeleton(id) else {
                continue;
            };
            let nodes: Vec<String> = self.combat.debris.parts(class).iter().map(|p| p.node.clone()).collect();
            let names = bone_names(&nodes, &crcs, &parents);
            if enhanced {
                let body = crate::online::destruction::Body {
                    unit: id,
                    class,
                    walker: false,
                    dead: true,
                    visible: true,
                    position: at,
                    velocity: [0.; 3],
                    names: &names,
                    parents: &parents,
                    nodes: &world,
                    stride: 16,
                    at: 0,
                    weapon: None,
                };
                if blown {
                    if self.combat.destruction.blow_apart(&body) {
                        characters.blow_away(id);
                        self.presented.shown[3] += 1;
                        continue;
                    }
                } else {
                    // Shorting out: drawn until the destruction bursts it (or at once
                    // when it has no slot left, hidden then).
                    self.combat.destruction.died(&body);
                    if self.combat.destruction.hidden.contains(&id) {
                        characters.blow_away(id);
                    }
                    self.presented.shown[3] += 1;
                    continue;
                }
            }
            // No pieces drawn for this class (a copy whose pieces are not built yet): it keeps
            // its body and plays its death clip rather than vanish.
            if nodes.is_empty() {
                continue;
            }
            for (part, node) in nodes.iter().enumerate() {
                let Some(bone) = names.iter().position(|n| n == node && !n.is_empty()) else { continue };
                let mut matrix = three::Matrix4::default();
                matrix.elements.copy_from_slice(&world[bone * 16..bone * 16 + 16]);
                if !self.combat.debris.blow_apart(class, part, matrix, at, [0.; 3], health) {
                    self.refused += 1;
                }
            }
            characters.blow_away(id);
            self.presented.shown[3] += 1;
        }
        // The droids shorting out, posed now, for this frame's destruction.
        self.presented.swbf2_bones.clear();
        let tracked: Vec<(u32, u32)> = self.combat.destruction.tracked_bodies().collect();
        for (id, class, position) in dead {
            if !tracked.contains(&id) {
                continue;
            }
            let Some((crcs, parents, world)) = characters.skeleton(id) else { continue };
            let nodes: Vec<String> = self.combat.debris.parts(class).iter().map(|p| p.node.clone()).collect();
            let names = bone_names(&nodes, &crcs, &parents);
            self.presented.swbf2_bones.push(Swbf2Bones { unit: id, class, position, names, parents, world });
        }
    }
    pub(super) fn present_states(&mut self, receiver: &Receiver, prediction: &crate::online::replay::Replay, tick: f64) {
        // A new epoch renumbers ticks and bodies: nothing kept still applies.
        if self.presented.epoch != receiver.epoch {
            self.presented.epoch = receiver.epoch;
            self.presented.pending.clear();
            self.presented.states.clear();
            self.presented.own_throw = None;
            self.presented.mounted_flashes.clear();
            self.presented.mounted_feedback = Default::default();
        }
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::SUMMARY as f64 || field.row[r::SCHEMA] != 6. {
                continue;
            }
            let Some((id, blown, throwing)) = unit_state(&field.bytes[..field.length]) else {
                continue;
            };
            if field.row[r::ID] != 100000. + id as f64 {
                continue;
            }
            let state = State { owner: (id, field.row[r::GENERATION] as u32), tick: field.row[r::TICK], blown, throwing };
            let states = &mut self.presented.states;
            if let Some(held) = states.iter_mut().find(|held| held.owner.0 == id) {
                *held = state;
            } else {
                if states.len() == PENDING {
                    states.remove(0);
                    self.refused += 1;
                }
                states.push(state);
            }
        }
        let mut at = 0;
        while at < self.presented.states.len() {
            let state = self.presented.states[at];
            if let Some(&slot) = self.bound.get(&state.owner) {
                self.slots[slot].blown = state.blown;
                self.slots[slot].throwing = state
                    .throwing
                    .and_then(|(weapon, hidden)| Some((self.presented.weapons.get(weapon).copied().flatten()?.0, weapon, hidden)));
            } else if tick - state.tick <= EXPIRY {
                at += 1;
                continue;
            }
            self.presented.states.remove(at);
        }
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let own_throw = prediction
            .weapons()
            .filter(|weapon| weapon.busy())
            .filter_map(|weapon| Some((self.presented.definitions.get((weapon.def.0 as usize).checked_sub(1)?).copied()?, weapon.hand_empty())))
            .find(|((_, thrown, _), _)| *thrown)
            .map(|((bank, _, id), hidden)| (bank, id, hidden));
        // The player's own repair tool at work: his restored arsenal, not
        // the replayed one (which has no repair target and so stops
        // firing at its next ShotDelay boundary).
        let own_repair = prediction
            .restored_repair(&receiver.own)
            .and_then(|index| self.presented.definitions.get(index).copied())
            .map(|(bank, _, id)| (bank, id));
        let own_zoomed = prediction.zoomed_on_foot(&receiver.own);
        for at in 0..self.slots.len() {
            let slot = &mut self.slots[at];
            if !slot.active {
                continue;
            }
            if slot.dead && slot.blown {
                slot.gone.get_or_insert(0.);
            }
            slot.held = slot.weapon;
            if slot.walker {
                continue;
            }
            let throwing = if slot.identity == Some(own) { own_throw } else { slot.throwing };
            // updateHeld: the grenade is the model in the hand for the
            // whole throw, gone once it has left the hand; the gun waits.
            if let Some((_, weapon, hidden)) = throwing {
                slot.held = if hidden { None } else { self.weapon_classes.get(weapon).copied().flatten() };
            }
            // A repair tool at work is the model in the hand while it
            // works, in its own bank; the gun waits as for a throw. The
            // player's own comes from his restored arsenal, so it leaves
            // the hand the frame he lets go; anyone else's from his
            // repair shot records, kept a ShotDelay past the last one.
            if slot.dead || slot.mount.is_some() || throwing.is_some() {
                slot.repair.hand.clear();
            }
            let repairing = if throwing.is_some() {
                None
            } else if slot.identity == Some(own) {
                own_repair
            } else {
                slot.repair
                    .hand
                    .current(tick, !slot.dead && slot.mount.is_none())
                    .and_then(|weapon| Some((self.presented.weapons.get(weapon).copied().flatten()?.0, weapon)))
            };
            if let Some((_, weapon)) = repairing {
                slot.held = self.weapon_classes.get(weapon).copied().flatten();
            }
            let actor = slot.actor;
            // A toss still playing after its throw: its bank, nothing in hand.
            let banks = &self.presented.banks;
            let toss = slot.toss.filter(|&bank| {
                throwing.is_none()
                    && repairing.is_none()
                    && self.units.actor_animation(actor).is_some_and(|a| a.bank == banks[bank].1 && a.acting().is_some_and(|act| act >= 2))
            });
            slot.toss = toss.or(throwing.and(slot.toss));
            if toss.is_some() {
                slot.held = None;
            }
            let primary = self.presented.weapons.get(slot.primary).copied().flatten().map_or(0, |(bank, _)| bank);
            let bank = self.presented.banks[throwing.map(|(bank, _, _)| bank).or_else(|| repairing.map(|(bank, _)| bank)).or(toss).unwrap_or(primary)].1;
            if self.units.actor_animation(actor).is_some_and(|animator| animator.bank != bank) {
                if let Some(row) = self.command(actor, kind::BANK) {
                    row[command::BANK] = bank as f64;
                }
            }
            // PlayerCombat.presentCharge: a gun held at a charge keeps the
            // soldier in the alert stance, aim up, every frame it is held
            // (but for the banks a charge doesn't put on alert). So does
            // looking through a zoomed weapon; only the player's own zoom is known.
            let slot = &self.slots[at];
            let zoomed = (own_zoomed && slot.identity == Some(own) && !slot.dead && slot.mount.is_none()).then_some(slot.primary);
            if let Some(weapon) = self.charge(at, own, prediction).map(|(weapon, _, _)| weapon).or(zoomed) {
                if self.presented.holds_alert(weapon) {
                    self.command(actor, kind::HOLD_ALERT);
                }
            }
        }
    }
    /// The weapon a drawn body holds at a charge, with the seconds it has
    /// been held and the longest it can be: the player's own from his
    /// predicted arsenal's weapon in hand, anyone else's from his record's
    /// charge step (applyChargeStep: 63 steps of the weapon's longest hold).
    pub(super) fn charge(&self, at: usize, own: (u32, u32), prediction: &crate::online::replay::Replay) -> Option<(usize, f64, f64)> {
        let slot = &self.slots[at];
        if slot.dead || slot.walker || slot.mount.is_some() {
            return None;
        }
        if slot.identity == Some(own) {
            let weapon = prediction.weapons().nth(prediction.selected()[0] as usize).filter(|weapon| weapon.charging)?;
            let id = self.presented.definitions.get((weapon.def.0 as usize).checked_sub(1)?)?.2;
            Some((id, weapon.held, self.guns.holds.get(id).copied().unwrap_or(0.)))
        } else {
            let most = self.guns.holds.get(slot.primary).copied().unwrap_or(0.);
            (slot.charge > 0. && most > 0.).then(|| (slot.primary, slot.charge / 63. * most, most))
        }
    }
    // CombatPresentation.receive shows a record as it arrives and
    // CombatPresentation.present asks again, each frame, for the ones whose
    // unit this client did not know yet, until they expire.
    pub(super) fn present_events(&mut self, receiver: &Receiver, prediction: &super::super::replay::Replay, tick: f64) {
        // PredictedShots.fire: the player's own round shows its shoot clip,
        // raised stance and muzzle flash on the tick his weapon fires in the
        // client's replay; the world's record of that shot, about a tenth of
        // a second later, is then not shown again (presentEntityEvent's
        // `predictedShots.claim`).
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let ahead = prediction.shots_ahead();
        let body_ahead = prediction.ahead();
        let own_throwing = prediction
            .weapons()
            .filter(|weapon| weapon.busy())
            .filter_map(|weapon| {
                let idx = (weapon.def.0 as usize).checked_sub(1)?;
                let (bank, thrown, _) = *self.presented.definitions.get(idx)?;
                thrown.then_some((idx, bank, weapon.throw_time, weapon.charge))
            })
            .next();
        if let Some(idx) = note_own_throw(
            &mut self.presented.own_throw,
            body_ahead,
            receiver.epoch,
            own,
            own_throwing.map(|(idx, _, throw_time, _)| (idx, throw_time)),
        ) {
            let (_, bank, _, charge) = own_throwing.unwrap();
            let dispenser = self.presented.dispensers.get(idx).copied().unwrap_or(false);
            let action = throw_action_index(dispenser, charge);
            let posture = prediction
                .displayed
                .as_ref()
                .map_or(receiver.own.posture, |body| body.posture as usize)
                .min(POSTURES.len() - 1);
            self.present_event(&Event {
                owner: own,
                expiry: tick + EXPIRY,
                tick,
                seed: 0,
                act: Act::Weapon { action, bank, posture },
            });
        }
        let classic_mounted_flashes = self.combat.mission_effects.is_none();
        for shot in &prediction.shots {
            if let Some(recon) = shot.recon {
                if classic_mounted_flashes
                    && !shot.suppressed.get()
                    && self.guns.recon_flashes.get(recon.round).copied().flatten().is_some()
                {
                    if self.presented.mounted_flashes.len() == MOUNTED_FLASHES {
                        self.presented.mounted_flashes.remove(0);
                    }
                    self.presented.mounted_flashes.push(MountedShotFlash {
                        position: recon.origin,
                        direction: recon.direction,
                        fired: tick,
                        weapon: recon.round,
                        lit: false,
                        recon: true,
                    });
                }
                continue;
            }
            if let (Some(mission), Some(position), Some(direction)) =
                (&mut self.combat.mission_effects, shot.origin.get(), shot.direction.get())
            {
                let weapon = self.guns.ids.get(shot.weapon).copied().unwrap_or(0);
                if !shot.suppressed.get() && mission.launcher(weapon) {
                    mission.launch(LauncherShot {
                        id: 0, owner: own, mount: shot.mount_key().unwrap_or_default(), weapon,
                        channel: shot.button as usize, tick: shot.tick, position, direction,
                    }, &mut self.presented.mounted_feedback, own, true, tick);
                }
            }
            if let Some(seat) = shot.mount_key() {
                if classic_mounted_flashes && !shot.suppressed.get() {
                    let weapon = self.guns.ids.get(shot.weapon).copied().unwrap_or(0);
                    if self.guns.ahead.get(weapon) == Some(&true)
                        && self.guns.mounted_flashes.get(weapon).copied().flatten().is_some()
                    {
                        self.presented.mounted_feedback.remember(
                            own.1,
                            seat,
                            weapon,
                            shot.button as usize,
                            shot.tick,
                        );
                        if self.presented.mounted_flashes.len() == MOUNTED_FLASHES {
                            self.presented.mounted_flashes.remove(0);
                        }
                        self.presented.mounted_flashes.push(MountedShotFlash {
                            position: shot.origin.get().unwrap_or(shot.position),
                            direction: shot.direction.get().unwrap_or([0., 0., 1.]),
                            fired: tick,
                            weapon,
                            lit: false,
                            recon: false,
                        });
                    }
                }
                continue;
            }
            let weapon = self.guns.ids.get(shot.weapon).copied().unwrap_or(0);
            if self.guns.ahead.get(weapon) == Some(&true) {
                self.present_event(&Event { owner: own, expiry: tick + EXPIRY, tick, seed: 0, act: Act::Shot { weapon, repair: false, melee: false } });
            }
        }
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::COMBAT as f64 {
                continue;
            }
            if field.row[r::SCHEMA] == 1. {
                let bytes = &field.bytes[..field.length];
                let round = bytes.get(4..8).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
                let key = (field.row[r::ID] as u32, field.row[r::GENERATION] as u32);
                // His own droid's flash showed at his trigger press.
                if classic_mounted_flashes
                    && self.guns.recon_flashes.get(round).copied().flatten().is_some()
                    && !prediction.recon_shots.answers(key)
                    && bfe_sim::wire::cosmetics::decode_bolt_into(1., field.row[r::TICK], bytes, &mut self.presented.bolt).is_ok()
                {
                    let bolt = &self.presented.bolt;
                    if let (Some(position), Some(direction)) = (bolt.view.position, bolt.view.direction) {
                        let flash = MountedShotFlash { position, direction, fired: bolt.launch_tick, weapon: round, lit: false, recon: true };
                        if self.presented.mounted_flashes.len() == MOUNTED_FLASHES {
                            self.presented.mounted_flashes.remove(0);
                        }
                        self.presented.mounted_flashes.push(flash);
                    }
                }
                continue;
            }
            if field.row[r::SCHEMA] != 8. {
                continue;
            }
            let Ok(source) = serde_json::from_slice::<Input>(&field.bytes[..field.length]) else {
                continue;
            };
            if let (Some(mission), Some(position)) = (&mut self.combat.mission_effects, source.position) {
                if source.kind == "shot" && !source.repair && !source.melee && mission.launcher(source.weapon_id) {
                    let mount = (source.mount_id, source.mount_generation);
                    // The event has no direction. A posed gun gives it, else its shooter's aim.
                    let direction = self.hulls.barrel_direction(mount, source.seat, source.channel)
                        .or_else(|| self.turrets.barrel_direction(mount))
                        .or_else(|| {
                            let row = receiver.record(k::SOLDIER, source.owner_id.into(), source.owner_generation.into())?;
                            let (yaw, pitch) = (row[r::YAW], row[r::PITCH]);
                            Some([yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()])
                        })
                        .unwrap_or([0., 0., 1.]);
                    mission.launch(LauncherShot {
                        id: field.row[r::ID] as u32, owner: (source.owner_id, source.owner_generation),
                        mount: (mount.0, mount.1, source.seat), weapon: source.weapon_id,
                        channel: source.channel, tick: field.row[r::TICK], position, direction,
                    }, &mut self.presented.mounted_feedback, own, false, tick);
                }
            }
            if classic_mounted_flashes
                && source.kind == "shot"
                && source.mount_id != 0
                && !source.repair
            {
                if let (Some(position), Some(_)) = (
                    source.position,
                    self.guns.mounted_flashes.get(source.weapon_id).copied().flatten(),
                ) {
                    let claimed = (source.owner_id, source.owner_generation) == own
                        && self.presented.mounted_feedback.claim(
                            source.owner_generation,
                            (source.mount_id, source.mount_generation, source.seat),
                            source.weapon_id,
                            source.channel,
                            field.row[r::TICK],
                        );
                    if !claimed {
                        let round_def = self.guns.mounted_rounds.get(source.weapon_id).copied().unwrap_or(0);
                        let direction = self
                            .combat
                            .launch_direction_for(
                                (source.owner_id, source.owner_generation),
                                round_def,
                                field.row[r::TICK],
                            )
                            .or_else(|| {
                                let mount = (source.mount_id, source.mount_generation);
                                if receiver
                                    .record(k::VEHICLE, source.mount_id as f64, source.mount_generation as f64)
                                    .is_some()
                                {
                                    self.hulls.barrel_direction(mount, source.seat, source.channel)
                                } else if receiver
                                    .record(k::TURRET, source.mount_id as f64, source.mount_generation as f64)
                                    .is_some()
                                {
                                    self.turrets
                                        .gun_pose(super::super::replay::MountedGun {
                                            kind: k::TURRET,
                                            identity: mount,
                                            seat: 0,
                                            slot: 0,
                                            barrel: 0,
                                        }, |_, _, _| false)
                                        .map(|(_, d)| d)
                                } else {
                                    None
                                }
                            })
                            .unwrap_or([0., 0., 1.]);
                        if self.presented.mounted_flashes.len() == MOUNTED_FLASHES {
                            self.presented.mounted_flashes.remove(0);
                        }
                        self.presented.mounted_flashes.push(MountedShotFlash {
                            position,
                            direction,
                            fired: field.row[r::TICK],
                            weapon: source.weapon_id,
                            lit: false,
                            recon: false,
                        });
                    }
                }
                continue;
            }
            let Some(act) = self.presented.decode(&source) else {
                continue;
            };
            if body_ahead
                && (source.owner_id, source.owner_generation) == own
                && source.kind == "weaponAction"
                && source.prepare
            {
                continue;
            }
            if let Act::Shot { weapon, repair: false, melee: false } = act {
                if ahead && (source.owner_id, source.owner_generation) == own && self.guns.ahead.get(weapon) == Some(&true) {
                    continue;
                }
            }
            // presentEvent: a blast or a blow-apart naming nobody shows
            // nothing, and is not asked for again.
            if source.owner_id == 0 && matches!(act, Act::DeathBlast | Act::BlowApart { .. } | Act::ShieldHit { .. }) {
                continue;
            }
            let event = Event {
                owner: (source.owner_id, source.owner_generation),
                expiry: field.row[r::TICK] + EXPIRY,
                tick: field.row[r::TICK],
                seed: field.row[r::ID] as u32,
                act,
            };
            if !self.present_event(&event) {
                if self.presented.pending.len() == PENDING {
                    self.presented.pending.remove(0);
                    self.refused += 1;
                }
                self.presented.pending.push(event);
            }
        }
        // The kept ones are asked again after the new ones, oldest first,
        // and dropped once shown or expired.
        let mut at = 0;
        while at < self.presented.pending.len() {
            let event = self.presented.pending[at];
            if event.expiry < tick || self.present_event(&event) {
                self.presented.pending.remove(at);
            } else {
                at += 1;
            }
        }
    }
    // False while the record's unit is not one of the bodies drawn: the
    // browser's `!u || u.generation !== event.ownerGeneration` and its
    // `!combat` (a hull has no animator).
    fn present_event(&mut self, event: &Event) -> bool {
        let Some(&slot) = self.bound.get(&event.owner) else {
            return false;
        };
        let actor = self.slots[slot].actor;
        let model = self.slots[slot].model;
        match event.act {
            // A droideka's animator ignores weapon actions.
            Act::Weapon { .. } | Act::EndWeapon { .. } | Act::Shot { .. } if self.slots[slot].walker => {}
            Act::Weapon { action, bank, posture } => {
                // A thrown weapon's toss keeps its bank until its clip ends,
                // even when the throw itself is already over.
                let toss = ACTIONS[action].starts_with("shoot")
                    && self.presented.weapons.iter().flatten().any(|&(b, thrown)| b == bank && thrown);
                self.slots[slot].toss = toss.then_some(bank);
                // setBank first: changing the bank drops the action under way.
                let animator_bank = self.presented.banks[bank].1;
                if let Some(row) = self.command(actor, kind::BANK) {
                    row[command::BANK] = animator_bank as f64;
                }
                let clips = &self.models[model].weapon_clips[bank];
                let clip = clips[posture][action];
                // A crouched toss plays the bank's standing clip (it has no
                // crouched one), and the original plays it on the whole body:
                // the thrower rises for the throw and crouches again after it.
                let whole = toss && POSTURES[posture] == "crouch" && clip >= 0. && clip == clips[0][action];
                if let Some(row) = self.command(actor, kind::WEAPON) {
                    row[command::ACTION] = action as f64;
                    row[command::CLIP] = clip;
                    row[command::SHOOTING] = ACTIONS[action].starts_with("shoot") as u8 as f64;
                    row[bfe_presentation::units::WEAPON_WHOLE_BODY] = whole as u8 as f64;
                }
                self.presented.shown[0] += 1;
            }
            Act::EndWeapon { action } => {
                if let Some(row) = self.command(actor, kind::END_WEAPON) {
                    row[command::ACTION] = action.map_or(-1., |action| action as f64);
                }
                self.presented.shown[1] += 1;
            }
            // presentEntityEvent "shot" on foot. A repair tick holds the alert
            // stance (presentRepairTick); a round leaving a gun plays the
            // bank's shoot clip at the body's posture and raises the stance
            // (presentProjectileShot; a thrown weapon's clip came with its
            // own weaponAction); a melee swing raises the stance.
            Act::Shot { weapon, repair, melee } => {
                let (bank, thrown) = self.presented.weapons[weapon].unwrap_or_default();
                // A shot of a weapon that is not thrown ends a toss still
                // playing: the body takes that weapon's bank back first, so
                // its shoot clip plays there and the hand holds the gun.
                if !thrown && self.slots[slot].toss.take().is_some() {
                    let animator_bank = self.presented.banks[bank].1;
                    if self.units.actor_animation(actor).is_some_and(|animator| animator.bank != animator_bank) {
                        if let Some(row) = self.command(actor, kind::BANK) {
                            row[command::BANK] = animator_bank as f64;
                        }
                    }
                }
                if !repair && !melee && !thrown {
                    let posture = (self.units.output[actor * o::STRIDE + o::POSTURE] as usize).min(POSTURES.len() - 1);
                    let clip = self.models[model].weapon_clips[bank][posture][2];
                    if let Some(row) = self.command(actor, kind::WEAPON) {
                        row[command::ACTION] = 2.;
                        row[command::CLIP] = clip;
                        row[command::SHOOTING] = 1.;
                    }
                }
                if repair || melee || !thrown {
                    self.command(actor, kind::FIRE);
                }
                // Each repair tick plays the tool's MuzzleFlashEffect at
                // its fire point as drawn; the frame's flash pass has the
                // posed hand for it (present_repair_effects). The tick is
                // also what keeps the tool in another body's hand: it
                // names the weapon on every client, where his lock does
                // not. Any other shot of his puts the tool away at once.
                let repair_delay = (repair && self.presented.repair_weapons.get(weapon).copied().unwrap_or(false))
                    .then(|| self.presented.repair_delays.get(weapon).copied().unwrap_or(0.));
                self.slots[slot].repair.on_shot(weapon, event.tick, self.tick, event.seed, repair_delay, !repair);
                // flash: each round restarts its gun's flash.
                if !repair && !melee {
                    let (length, color) = self.guns.flashes.get(weapon).copied().unwrap_or((0.1, [1.; 4]));
                    self.slots[slot].flash = (weapon, self.tick.floor(), length, color);
                }
                self.presented.shown[4] += 1;
            }
            // presentEvent "deathBlast": one of the three blasts at
            // a bone of the body, both picked at random. The bone is where
            // the last frame posed it, and the effect starts with the next
            // frame's batch, one frame after the client's.
            Act::DeathBlast => {
                self.units.refresh_actor(actor);
                // Destruction.deathBlast: Enhanced draws a blast of its own.
                if let Some(body) = super::body_of(&self.slots, &self.models, &self.units, &self.held_names, slot) {
                    if self.combat.destruction.death_blast(&body) {
                        self.presented.shown[2] += 1;
                        return true;
                    }
                }
                let bones = self.models[model].inverses.len();
                let bone = (self.presented.rng.uniform() * bones as f64) as usize;
                let blast = self.presented.blasts[(self.presented.rng.uniform() * BLASTS.len() as f64) as usize];
                let world = (self.units.actor_node_start(actor) + bone + 2) * node::STRIDE + node::WORLD;
                let position = [self.units.nodes[world + 12], self.units.nodes[world + 13], self.units.nodes[world + 14]];
                self.combat.present_effect(blast, position, event.seed);
                self.presented.shown[2] += 1;
            }
            // presentEvent "shieldHit": the droideka's bubble flares
            // where the hit landed. A unit without a bubble shows nothing.
            Act::ShieldHit { amount, source, explosion } => {
                if let Some(bubble) = self.slots[slot].bubble {
                    let facts = self.shield_facts(slot);
                    self.shields.hit(bubble, &facts, amount, source, explosion);
                    self.presented.shown[6] += 1;
                }
            }
            // presentEvent "blowApart": Debris.blowApart sends each
            // of the class's chunks flying from its bone, away from the
            // body's origin, then Unit.goUp: nothing more of this life is
            // drawn. Origin and velocity are the drawn body's, the same pose
            // the bones are read from.
            Act::BlowApart { health } => {
                self.units.refresh_actor(actor);
                let class = self.slots[slot].class;
                // Destruction.blowApart: Enhanced draws it and its pieces.
                if self.combat.destruction.chunked(class) {
                    if let Some(body) = super::body_of(&self.slots, &self.models, &self.units, &self.held_names, slot) {
                        if self.combat.destruction.blow_apart(&body) {
                            self.slots[slot].gone.get_or_insert(0.);
                            self.presented.shown[3] += 1;
                            return true;
                        }
                    }
                }
                let out = &self.units.output[actor * o::STRIDE..];
                let origin: [f64; 3] = std::array::from_fn(|axis| out[o::POSITION + axis]);
                let velocity: [f64; 3] = std::array::from_fn(|axis| out[o::VELOCITY + axis]);
                let start = self.units.actor_node_start(actor);
                for part in 0..self.combat.debris.parts(class).len() {
                    let name = &self.combat.debris.parts(class)[part].node;
                    let Some(bone) = self.models[model].bones.iter().rposition(|bone| bone == name) else {
                        continue;
                    };
                    let world = (start + bone + 2) * node::STRIDE + node::WORLD;
                    let mut matrix = three::Matrix4::default();
                    matrix.elements.copy_from_slice(&self.units.nodes[world..world + 16]);
                    if !self.combat.debris.blow_apart(class, part, matrix, origin, velocity, health) {
                        self.refused += 1;
                    }
                }
                self.slots[slot].gone.get_or_insert(0.);
                self.presented.shown[3] += 1;
            }
        }
        true
    }
    // presentRepairTick's sparks: a repair tick's MuzzleFlashEffect at the
    // tool's fire point as drawn (the hand that holds it this frame, the
    // arms' hand in first person), once for each tick. A tick whose tool
    // is not drawn yet waits a few ticks, then is forgotten.
    pub(super) fn present_repair_effects(&mut self, receiver: &Receiver) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        for at in 0..self.slots.len() {
            let (active, dead, actor, model, identity, held, weapon, fired, seed) = {
                let slot = &self.slots[at];
                (slot.active, slot.dead, slot.actor, slot.model, slot.identity, slot.held, slot.repair.fx.0, slot.repair.fx.1, slot.repair.fx.2)
            };
            if !active || fired < 0. {
                continue;
            }
            // A soldier killed mid-repair drops the tick with the tool,
            // and a tick that waited past its few ticks is forgotten.
            if dead || self.tick.floor() - fired > 6. {
                self.slots[at].repair.fx.1 = -1.;
                continue;
            }
            let group = self.presented.muzzle_effects.get(weapon).copied().flatten();
            if group.is_none() {
                self.slots[at].repair.fx.1 = -1.;
                continue;
            }
            let eyes = identity == Some(own) && self.first_person.enabled && !dead;
            // In first person the sparks sit on the arms' tool only while
            // the arms hold that tool, never at the gun during a swap.
            let eyes_model = !eyes
                || eyes_holds_tool(&self.guns.ids, self.units.header[bfe_presentation::layout::unit_header::FIRST_PERSON_MODEL], weapon);
            let hand = if eyes {
                self.first_person
                    .hand_node(&self.units)
                    .filter(|_| self.units.header[bfe_presentation::layout::unit_header::FIRST_PERSON_VISIBLE] != 0.)
            } else if held.is_some() && held == self.weapon_classes.get(weapon).copied().flatten() {
                self.models[model].hand.map(|hand| self.units.actor_node_start(actor) + hand)
            } else {
                None
            };
            // As the flash pass: no sparks on a body not drawn this frame.
            let gone = !eyes && self.units.output[actor * o::STRIDE + o::GONE] == -1.;
            if !repair_fx_due(fired, self.tick.floor(), group, hand.is_some(), dead, gone, eyes_model) {
                continue;
            }
            let hand = hand.unwrap();
            self.units.refresh_actor(actor);
            let node_at = hand * node::STRIDE + node::WORLD;
            let mut matrix = three::Matrix4::default();
            matrix.elements.copy_from_slice(&self.units.nodes[node_at..node_at + 16]);
            let local = self.guns.muzzles.get(weapon).copied().flatten().unwrap_or([0.; 3]);
            let mut point = three::Vector3::new(local[0], local[1], local[2]);
            point.apply_matrix4(&matrix);
            self.combat.present_effect(group, [point.x, point.y, point.z], seed);
            self.slots[at].repair.fx.1 = -1.;
        }
    }
    // One unit command for an actor, or None when this frame's batch is full.
    pub(super) fn command(&mut self, actor: usize, operation: u32) -> Option<&mut [f64]> {
        let at = self.units.input[f::COMMANDS] as usize * command::STRIDE;
        if at + command::STRIDE > self.units.commands.len() {
            self.refused += 1;
            return None;
        }
        self.units.input[f::COMMANDS] += 1.;
        let row = &mut self.units.commands[at..at + command::STRIDE];
        row.fill(0.);
        row[command::ACTOR] = actor as f64;
        row[command::KIND] = operation as f64;
        Some(row)
    }
}
/// Matches `sim/src/combat/combat.rs::throw_action` for 2004 battles:
/// `ACTIONS[2] = "shoot"`, `ACTIONS[3] = "shoot2"`, `ACTIONS[4] = "shoot3"`.
fn throw_action_index(dispenser: bool, charge: f64) -> usize {
    if dispenser {
        2
    } else if charge > 0.7 {
        4
    } else if charge > 0.4 {
        3
    } else {
        2
    }
}

fn note_own_throw(
    state: &mut Option<(f64, u32, u32, usize, f64)>,
    active: bool,
    epoch: f64,
    own: (u32, u32),
    throwing: Option<(usize, f64)>,
) -> Option<usize> {
    if !active {
        *state = None;
        return None;
    }
    let Some((idx, throw_time)) = throwing else {
        *state = None;
        return None;
    };
    let started = match *state {
        Some((e, id, generation, prev_idx, prev_time))
            if e == epoch && id == own.0 && generation == own.1 && prev_idx == idx =>
        {
            prev_time - throw_time > 0.05
        }
        _ => true,
    };
    *state = Some((epoch, own.0, own.1, idx, throw_time));
    started.then_some(idx)
}

/// A 2005 skeleton's bone names as the destruction reads them: the class's chunk bones by their
/// names, the root as `dummyroot` (no arcs end there), every other bone a plain joint.
fn bone_names(nodes: &[String], crcs: &[u32], parents: &[i32]) -> Vec<String> {
    crcs.iter()
        .zip(parents)
        .map(|(crc, parent)| match nodes.iter().find(|n| bfe_content::zero_hash::crc(n) == *crc) {
            Some(name) => name.clone(),
            None if *parent < 0 => "dummyroot".into(),
            None => "joint".into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sets() -> Value {
        bfe_content::json::parse_bytes(
            br#"{"banks":{"rifle":{"weapon":{"stand":{"reload":"human_rifle_stand_reload"}}},
            "pistol":{"weapon":{"crouch":{"shoot":"human_pistol_crouch_fire"}}},"grenade":{}}}"#,
        )
        .unwrap()
    }
    fn clips() -> Vec<(String, f64)> {
        ["human_rifle_stand_reload", "human_rifle_stand_shoot", "human_pistol_crouch_fire", "human_pistol_stand_shoot", "human_grenade_stand_shoot2"]
            .map(|name| (name.to_string(), 30.))
            .to_vec()
    }
    #[test]
    fn banks_list_the_sets_then_other_weapon_banks_as_the_rifle() {
        let sets = sets();
        let presented = Presented::new(
            Some(&sets),
            [(1, "pistol", "cannon", None, 0.), (2, "bazooka", "launcher", None, 0.), (3, "grenade", "grenade", None, 0.), (4, "tool", "repair", Some("repairkit"), 0.5)].into_iter(),
            4,
            &[("repairkit".to_string(), 7)],
        );
        let names: Vec<_> = presented.banks.iter().map(|(name, bank)| (name.as_str(), *bank)).collect();
        assert_eq!(names, [("rifle", 0), ("pistol", 1), ("grenade", 2), ("bazooka", 0), ("tool", 0)]);
        assert_eq!(presented.weapons, [None, Some((1, false)), Some((3, false)), Some((2, true)), Some((4, false))]);
        // A repair weapon is neither thrown nor a dispenser, and its muzzle
        // effect resolves against the battle's effect library.
        assert_eq!(presented.repair_weapons, [false, false, false, false, true]);
        assert_eq!(presented.repair_delays, [0., 0., 0., 0., 0.5]);
        assert_eq!(presented.muzzle_effects, [None, None, None, None, Some(7)]);
    }
    #[test]
    fn a_charge_or_zoom_raises_guns_but_not_tools_sabers_or_thrown_weapons() {
        let weapons = [(1, "rifle", "cannon", None, 0.), (2, "bazooka", "launcher", None, 0.), (3, "grenade", "grenade", None, 0.),
            (4, "tool", "repair", None, 0.), (5, "sabre", "melee", None, 0.)];
        let presented = Presented::new(None, weapons.into_iter(), 5, &[]);
        assert_eq!([0, 1, 2, 3, 4, 5, 6].map(|weapon| presented.holds_alert(weapon)), [false, true, true, false, false, false, false]);
    }
    #[test]
    fn weapon_clips_follow_the_animator_fallbacks() {
        let sets = sets();
        let presented = Presented::new(Some(&sets), [(1, "rifle", "cannon", None, 0.)].into_iter(), 1, &[]);
        let table = presented.clips(Some(&sets), &clips());
        // The bank's named clip, then the rifle's name for the same action.
        assert_eq!(table[1][1][2], 2.);
        assert_eq!(table[1][0][0], 0.);
        // `human_<bank>_<posture>_<action>`, then the rifle's clip.
        assert_eq!(table[1][0][2], 3.);
        assert_eq!(table[2][0][2], 1.);
        // The grenade bank throws from any posture with its standing clip.
        assert_eq!(table[2][2][3], 4.);
        assert_eq!(table[0][2][3], -1.);
    }
    #[test]
    fn unit_states_name_the_throw_and_the_blown_apart_flag() {
        // id 7, flags blowApart|targetable, no roster slot, primary 2 and
        // secondary 3 selected, two weapons, no repair lock.
        let mut payload = vec![7, 0, 0, 0, 8 | 2];
        payload.extend([0u8; 8]);
        payload.extend([255, 255, 2, 0, 3, 0, 2, 0]);
        // Weapon 2 idle with heat; weapon 3 0.25 s into its throw, locked.
        payload.extend([2, 0, 0, 0, 1]);
        payload.extend(0.5f32.to_le_bytes());
        payload.extend([3, 0, 0, 0, 8 | 128]);
        payload.extend(0.25f32.to_le_bytes());
        payload.extend([9, 0, 0, 0, 1, 0]);
        assert_eq!(unit_state(&payload), Some((7, true, Some((3, false)))));
        payload[4] |= bfe_sim::wire::presentation::UNIT_DISGUISED;
        assert_eq!(unit_state(&payload), Some((7, true, Some((3, false)))));
        assert!(disguised(7, &payload));
        assert!(!disguised(8, &payload));
        assert!(!disguised(7, &payload[..21]));
        payload[4] |= 32;
        assert!(!disguised(7, &payload));
        assert_eq!(unit_state(&payload), None);
        payload[4] &= 15;
        // Its `hidden` flag says the grenade has left the hand.
        let bits = payload.len() - 12;
        payload[bits] = 4;
        assert_eq!(unit_state(&payload), Some((7, true, Some((3, true)))));
        // A throw of a weapon that is not the selected secondary shows nothing.
        payload[17] = 4;
        assert_eq!(unit_state(&payload), Some((7, true, None)));
        assert_eq!(unit_state(&payload[..payload.len() - 1]), None);
    }
    #[test]
    fn a_repair_lock_alone_puts_nothing_in_the_hand() {
        // The same header with a repair lock on building 3 ("l3") and no
        // weapon in a throw. A lock alone puts nothing in the hand: it
        // stands while he aims his gun past something broken, and a
        // dedicated server hides it from everyone but its owner anyway.
        // Repair shot records raise the tool instead (RepairHand).
        let mut payload = vec![7, 0, 0, 0, 0];
        payload.extend([0u8; 8]);
        payload.extend([255, 255, 2, 0, 3, 0, 2, 2]);
        payload.extend(b"l3");
        payload.extend([2, 0, 0, 0, 1]);
        payload.extend(0.5f32.to_le_bytes());
        payload.extend([3, 0, 0, 0, 0]);
        assert_eq!(unit_state(&payload), Some((7, false, None)));
        // No lock (the empty key, as other clients see it): the same.
        payload[20] = 0;
        payload.drain(21..23);
        assert_eq!(unit_state(&payload), Some((7, false, None)));
    }
    #[test]
    fn a_remote_repair_record_raises_the_tool_until_it_lapses() {
        let mut hand = RepairHand::default();
        assert_eq!(hand.current(100., true), None);
        // One record at tick 100, ShotDelay 0.5 s: up at once (an empty
        // lock key, as a server sends others, is never consulted)...
        assert!(hand.note_at(4, 100., 0.5, 100., -1.));
        assert_eq!(hand.current(100., true), Some(4));
        assert_eq!(hand.current(144., true), Some(4));
        // ...and gone once its delay plus margin since the last record pass.
        assert_eq!(hand.current(146., true), None);
        // A dead or mounted body shows no tool, and clearing drops it.
        assert!(hand.note_at(4, 200., 0.5, 200., -1.));
        assert_eq!(hand.current(200., false), None);
        hand.clear();
        assert_eq!(hand.current(200., true), None);
        // Counted from the record's own tick: one shown 100 ticks late
        // (kept for a body not drawn yet) is already past its time...
        assert!(!hand.note_at(4, 100., 0.5, 200., -1.));
        assert_eq!(hand.current(200., true), None);
        // ...and one older than his last gun shot does not put the tool
        // back over that shot. A fresh one after it still counts.
        assert!(!hand.note_at(4, 140., 0.5, 150., 145.));
        assert_eq!(hand.current(150., true), None);
        assert!(hand.note_at(4, 148., 0.5, 150., 145.));
        assert_eq!(hand.current(150., true), Some(4));
    }
    #[test]
    fn eyes_hold_the_tool_by_registry_id_not_by_class_index() {
        // Two classes share cutter registry id 5 at indexes 1 and 3; the
        // arms hold the second sharer's entry (model 3).
        let ids = [1, 5, 2, 5];
        assert!(eyes_holds_tool(&ids, 3., 5));
        assert!(eyes_holds_tool(&ids, 1., 5));
        assert!(!eyes_holds_tool(&ids, 0., 5));
        assert!(!eyes_holds_tool(&ids, -1., 5));
    }
    #[test]
    fn a_shown_shot_record_moves_the_remote_tool_and_its_sparks() {
        let mut shots = RepairShots::default();
        // A repair tick (weapon 4, tick 130, ShotDelay 0.5 s) raises the
        // tool and arms exactly its sparks.
        shots.on_shot(4, 130., 130., 9, Some(0.5), false);
        assert_eq!(shots.hand.current(130., true), Some(4));
        assert_eq!(shots.fx, (4, 130., 9));
        // An older gun shot shown late (kept while his body was not
        // drawn, retried after the new repair record) must not put the
        // newer repair tool away.
        shots.on_shot(2, 100., 131., 4, None, true);
        assert_eq!(shots.hand.current(131., true), Some(4));
        // A gun shot from after the repair puts it away at once, and a
        // repair record older than that shot raises nothing.
        shots.on_shot(2, 140., 140., 5, None, true);
        assert_eq!(shots.hand.current(140., true), None);
        shots.fx.1 = -1.;
        shots.on_shot(4, 135., 141., 9, Some(0.5), false);
        assert_eq!(shots.hand.current(141., true), None);
        assert_eq!(shots.fx.1, -1.);
        // A repair record already past its time arms nothing either.
        shots.on_shot(4, 150., 400., 9, Some(0.5), false);
        assert_eq!(shots.hand.current(400., true), None);
        assert_eq!(shots.fx.1, -1.);
        // A new life starts empty.
        shots.reset();
        assert_eq!(shots.hand.current(400., true), None);
        assert_eq!(shots.fx.1, -1.);
        shots.on_shot(4, 410., 410., 9, Some(0.5), false);
        assert_eq!(shots.hand.current(410., true), Some(4));
    }
    #[test]
    fn one_repair_record_gives_exactly_one_spark_effect() {
        // The caller's loop over frames, hand arriving two ticks late:
        // one record is consumed once (fired cleared) and never again,
        // however often the same record is presented.
        let (mut fired, mut effects) = (10., 0);
        for tick in 10..40 {
            let tick = tick as f64;
            if repair_fx_due(fired, tick, Some(7), tick >= 12., false, false, true) {
                effects += 1;
                fired = -1.;
            }
        }
        assert_eq!(effects, 1);
        // Due with its group, a known hand, a living drawn body and (in
        // first person) the tool on the arms; consumed by the caller
        // clearing `fired`, after which it is never due again.
        assert!(repair_fx_due(10., 10., Some(7), true, false, false, true));
        assert!(!repair_fx_due(-1., 10., Some(7), true, false, false, true));
        // A few ticks of grace for the hand to come up, no more.
        assert!(repair_fx_due(10., 16., Some(7), true, false, false, true));
        assert!(!repair_fx_due(10., 17., Some(7), true, false, false, true));
        // Never on a dead or undrawn body, never at the gun in a swap,
        // never without its group or hand.
        assert!(!repair_fx_due(10., 10., Some(7), true, true, false, true));
        assert!(!repair_fx_due(10., 10., Some(7), true, false, true, true));
        assert!(!repair_fx_due(10., 10., Some(7), true, false, false, false));
        assert!(!repair_fx_due(10., 10., None, true, false, false, true));
        assert!(!repair_fx_due(10., 10., Some(7), false, false, false, true));
    }
    #[test]
    fn records_decode_to_validated_actions() {
        let sets = sets();
        let presented = Presented::new(Some(&sets), [(1, "rifle", "cannon", None, 0.)].into_iter(), 1, &[]);
        let read = |json: &str| presented.decode(&serde_json::from_str::<Input>(json).unwrap());
        assert!(matches!(
            read(r#"{"kind":"weaponAction","action":"shoot2","bank":"grenade","posture":"prone","prepare":true,"ownerId":4,"ownerGeneration":2}"#),
            Some(Act::Weapon { action: 3, bank: 2, posture: 2 })
        ));
        assert!(matches!(read(r#"{"kind":"weaponAction","action":"shoot","bank":"sword","posture":"stand"}"#), Some(Act::Weapon { bank: 0, .. })));
        assert!(read(r#"{"kind":"weaponAction","action":"wave","bank":"rifle","posture":"stand"}"#).is_none());
        assert!(read(r#"{"kind":"weaponAction","action":"shoot","bank":"rifle"}"#).is_none());
        assert!(matches!(read(r#"{"kind":"endWeaponAction","action":null,"ownerId":4}"#), Some(Act::EndWeapon { action: None })));
        assert!(matches!(read(r#"{"kind":"endWeaponAction","action":"reload"}"#), Some(Act::EndWeapon { action: Some(0) })));
        assert!(matches!(
            read(r#"{"kind":"shieldHit","ownerId":5,"ownerGeneration":1,"amount":40,"source":[1,2,3],"hitKind":"explosion"}"#),
            Some(Act::ShieldHit { amount, source: Some([1., 2., 3.]), explosion: true }) if amount == 40.
        ));
        assert!(matches!(
            read(r#"{"kind":"shieldHit","ownerId":5,"amount":12,"source":null,"hitKind":null}"#),
            Some(Act::ShieldHit { source: None, explosion: false, .. })
        ));
        assert!(matches!(read(r#"{"kind":"blowApart","amount":-50,"ownerId":9,"ownerGeneration":1,"source":null,"hitKind":null}"#), Some(Act::BlowApart { health }) if health == -50.));
        assert!(matches!(
            read(r#"{"kind":"shot","ownerId":9,"ownerGeneration":1,"mountId":0,"weaponId":1,"repair":false,"melee":true,"position":null}"#),
            Some(Act::Shot { weapon: 1, repair: false, melee: true })
        ));
        assert!(read(r#"{"kind":"shot","ownerId":9,"mountId":4,"weaponId":1}"#).is_none());
        assert!(read(r#"{"kind":"shot","ownerId":9,"weaponId":7}"#).is_none());
    }

    #[test]
    fn predicted_third_person_throw_selects_action_and_triggers_once_per_throw() {
        assert_eq!(throw_action_index(true, 1.0), 2);
        assert_eq!(throw_action_index(false, 1.0), 4);
        assert_eq!(throw_action_index(false, 0.5), 3);
        assert_eq!(throw_action_index(false, 0.2), 2);
        let mut state = None;
        assert_eq!(note_own_throw(&mut state, false, 1., (4, 2), Some((1, 0.))), None);
        assert_eq!(note_own_throw(&mut state, true, 1., (4, 2), Some((1, 0.))), Some(1));
        assert_eq!(note_own_throw(&mut state, true, 1., (4, 2), Some((1, 0.04))), None);
        assert_eq!(note_own_throw(&mut state, true, 1., (4, 2), Some((1, 0.02))), None);
        assert_eq!(note_own_throw(&mut state, true, 1., (4, 2), None), None);
        assert_eq!(note_own_throw(&mut state, true, 1., (4, 2), Some((1, 0.))), Some(1));
    }
}

