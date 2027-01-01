//! predictRemote runs the authoritative recon core over a private store.
//! Collision and water are borrowed native resources; shots and explosions
//! advance clocks and RNG without emitting authority gameplay or effects.
use super::{append_record, axis, span, BACKWARD, FORWARD, INVALID, LEFT, PRIMARY, RIGHT, TURN_LEFT, TURN_RIGHT};
use crate::collision::{self, State};
use crate::combat::{
    defs::{Js, WeaponClass, K},
    weapons::Shot,
};
use crate::gen::{
    ClientAction, ClientArsenalTail, ClientCommand, ClientFrame, ClientLook, ClientReconClass, ClientReconState, ClientResult,
    ClientWeapons, F3UnitKey, OwnerSnapshot, ReconContext, ReconDroid, Store, Unit, Weapon,
};
use crate::recon::{Authority, Definitions, DroidDef, Hit, Input, StrikeDef, WeaponLevel, World};
use crate::store::{DefId, Ref};
use crate::vehicles::native::{MapRules, Water};
use three::{Triangle, Vector3};

const STEP: f64 = 1.0 / 60.0;
const WEAPONS: usize = 32;
const MAX_SHOTS: usize = 16;

/// A shot fired during client-side recon droid prediction: tick, weapon slot,
/// charge level, trigger channel, muzzle world origin and fired direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReconShot {
    pub tick: f64,
    pub weapon: u32,
    pub level: u32,
    pub channel: u32,
    /// The newest command the replay had taken when it fired. Once a
    /// correction covers that command, the world has decided this shot.
    pub sequence: f64,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
}

/// The rounds of one weapon already handed to the display. A correction can
/// replay a pending press at a later tick, so a round is known by its press
/// and its place in that press's fire, as a mounted gun's is, never by the
/// tick it fell on in one replay.
#[derive(Clone, Copy, Default)]
struct Presented {
    press: Option<(f64, f64)>,
    rounds: u32,
    tick: f64,
}
/// The press this replay is firing from. None while the weapon still fires
/// from a press the checkpoint had already taken.
#[derive(Clone, Copy, Default)]
struct Run {
    press: Option<(f64, f64)>,
    rounds: u32,
    /// The least time to the next round of a press the replay cannot see.
    gap: f64,
}
/// One physical droid of one player life in one battle.
type Life = [f64; 4];
// F3 reserves these gather bounds before launch as well. Overflow keeps the
// bounded prefix rather than growing a paused or malformed display frame.
// Gather caps match the authoritative recon solver's scratch reservation.
// The client reads the same contacts without delegating a triangle operation
// to JavaScript or changing the global collision world's ownership.
const TRIANGLES: usize = 4096;
fn v(a: [f64; 3]) -> Vector3 {
    Vector3::new(a[0], a[1], a[2])
}
fn bit(bits: u32, action: ClientAction) -> bool {
    bits & (1 << action as u8) != 0
}

// This store belongs to one flown resource, never to the authoritative F3
// world. It keeps the same generation-qualified native ownership links so
// the shared core can apply its usual launch, exit and retirement rules.
// The client only borrows the final mutable state until its next correction.
pub(super) struct Session {
    authority: Authority,
    store: Store,
    context: Ref<ReconContext>,
    droid: Ref<ReconDroid>,
    gathered: collision::spheres::Gathered,
    candidates: Vec<u32>,
    flags: Vec<u8>,
    enabled: Vec<u8>,
    map: MapRules,
    channels: [u32; WEAPONS],
    shots: Vec<ReconShot>,
    life: Option<Life>,
    presented: [Presented; WEAPONS],
}
impl Session {
    pub(super) fn set_water(&mut self, water: Option<Water>) {
        self.map.water = water;
    }
    pub(super) fn shots(&self) -> &[ReconShot] {
        &self.shots
    }
    pub(super) fn initial_weapon(&self, id: DefId) -> Option<Weapon> {
        if !self.authority.defs.weapons.has(id) {
            return None;
        }
        Some(Weapon::create(id, &self.authority.defs.weapons, true))
    }
    // RemotePredictionContext resolves loadout and geometry only when the
    // physical droid or definition changes. No authored object enters replay.
    pub(super) fn new(words: &[f64], family: bfe_family::GameFamily) -> Result<Self, &'static str> {
        // The generated configuration separates authored definition words
        // from the bridge's weapon ids. Both spans are checked before any
        // store is created, so a partial class cannot become a live session.
        // Resource construction and this configuration share one droid life.
        let row = ClientReconClass::take(span(words, 0, 1, ClientReconClass::WORDS)?, &[]);
        let ids = span(words, row.ids_at, row.count.min(WEAPONS as u32), 1)?;
        let def = crate::prediction::weapons::read_definition(words.get(row.definition_at as usize..).ok_or(INVALID)?)?;
        let authored = def.get("droid");
        if authored.get("weapons").len() != ids.len() {
            return Err(INVALID);
        }
        // Weapon classes resolve once at admission. Charge levels share their
        // wire definition id while their strike definitions have dense native
        // indices. Keeping that distinction preserves restored salvo cursors.
        // No frame traverses or serializes the authored property tree.
        let mut defs = Definitions::default();
        let mut loadout = Vec::with_capacity(ids.len());
        let mut channels = [0u32; WEAPONS];
        for (i, &id) in ids.iter().enumerate() {
            let id = DefId(id as u32);
            if id.0 > 65535 {
                return Err(INVALID);
            }
            let Js::Obj(value) = authored.get("weapons").at(i) else {
                return Err(INVALID);
            };
            let class = WeaponClass::new_for_family(family, value.clone());
            channels[i] = if authored.get("weapons").at(i).get("channel").num() == 1.0 { 1 } else { 0 };
            let count = class.levels.len();
            let index = id.0 as usize;
            if defs.levels.len() <= index {
                defs.levels.resize_with(index + 1, Vec::new);
            }
            for n in 0..count {
                let mut source = (**value).clone();
                if n > 0 {
                    if let Js::Obj(charge) = value.get("charges").at(n - 1) {
                        source = source.spread(charge);
                    }
                }
                let source = Js::Obj(std::rc::Rc::new(source));
                // Strike definitions are needed even in a quiet prediction:
                // their delays, scatter and salvo basis affect future state.
                // Suppressing a fire callback must not suppress those draws.
                let strike = if source.get("strike").truthy() {
                    let at = defs.strikes.len() as u32;
                    defs.strikes.push(StrikeDef::read(&source, 0));
                    Some(at)
                } else {
                    None
                };
                defs.levels[index].push(WeaponLevel::read(&source, source.get("ordnance").truthy().then_some(0), strike));
            }
            defs.weapons.set(id, class);
            loadout.push(id);
        }
        defs.droids.push(DroidDef::read(authored, loadout, None, row.muzzle));
        // Reuse F3's full controller rather than composing small WASM methods.
        // Its private order, change notices, shots and collision scratch all
        // reserve before replay. Calls below never borrow a JS service object.
        let mut authority = Authority::new(defs, 1, 1);
        authority.reserve_scratch(TRIANGLES, 128);
        let mut store = Store::default();
        let unit = store.unit.insert(Unit { generation: 1., alive: true, ..Default::default() });
        let owner = F3UnitKey { slot: unit.slot, generation: unit.gen, life: 1. };
        let context = authority.attach(&mut store, 0, owner.clone(), 1).map_err(|_| INVALID)?;
        // The existing launch snapshot is inert identity in this private
        // store. Quiet fire and explosion methods below never publish it to
        // authoritative ordnance or create a gameplay owner on the host.
        let launch_owner = store.owner_snapshot.insert(OwnerSnapshot::default());
        // Allocate the one physical row and its largest mutable arsenal now.
        // A dead replay can remove it from context order without freeing it.
        let droid = store.recon_droid.insert(ReconDroid {
            context,
            owner,
            launch_owner,
            weapons: Vec::with_capacity(WEAPONS),
            ..Default::default()
        });
        store.recon_context.get_mut(context).unwrap().droids.push(droid);
        let mut gathered = collision::spheres::Gathered::new();
        gathered.reserve(256, 16);
        // `set_water` admits the battlefield's immutable water cells once.
        // Only the oscillating level changes during play; it comes with each
        // checkpoint rather than rebuilding a water object per tick.
        let map = MapRules {
            water: None,
            level: f64::NAN,
            kill_y: -500.,
            regions: Vec::new(),
            damage: Vec::new(),
            damage_bounds: None,
            damage_unbounded: false,
            named: Vec::new(),
            scripted_names: Vec::new(),
            scripted: Vec::new(),
        };
        Ok(Self {
            authority,
            store,
            context,
            droid,
            gathered,
            map,
            candidates: vec![0; collision::MAX_BODIES],
            flags: Vec::with_capacity(collision::MAX_BODIES),
            enabled: vec![0; collision::MAX_BODIES],
            channels,
            shots: Vec::with_capacity(MAX_SHOTS),
            life: None,
            presented: [Presented::default(); WEAPONS],
        })
    }

    // restoreRemoteReplay replaces mutable rows only. Keep weapon and context
    // capacities even after a prior replay exited, crashed or drained a salvo.
    fn restore(&mut self, row: &ClientReconState, words: &[f64], frame: &ClientFrame) -> Result<(), &'static str> {
        let header = ClientWeapons::take(span(words, frame.weapons_at, 1, ClientWeapons::WORDS)?, &[]);
        let count = (header.count as usize).min(WEAPONS);
        let at = frame.weapons_at as usize + ClientWeapons::WORDS;
        let rows = span(words, at as u32, count as u32, Weapon::WORDS)?;
        let tail = ClientArsenalTail::take(span(words, (at + rows.len()) as u32, 1, ClientArsenalTail::WORDS)?, &[]);
        // A prediction may have exited or killed its private droid last frame.
        // Restore the same reserved row, arsenal and context membership before
        // replaying again. Authoritative packets remain the sole checkpoint.
        // Clearing these vectors keeps their admission-time reservations.
        let d = self.store.recon_droid.get_mut(self.droid).unwrap();
        d.position = row.position;
        d.velocity = row.velocity;
        d.eye = row.eye;
        d.aim = row.aim;
        d.target = row.target;
        d.yaw = row.yaw;
        d.pitch = row.pitch;
        d.health = row.health;
        d.dead = row.dead;
        d.countdown = row.countdown;
        d.team = row.team;
        // Salvo and camera clones contain fixed numerical records only.
        // The arsenal vector retains its reservation while each weapon row
        // restores full mutable state, including its random cursor and level.
        d.salvo = row.salvo.clone();
        d.weapons.clear();
        for words in rows.chunks_exact(Weapon::WORDS) {
            d.weapons.push(Weapon::take(words, &[]));
        }
        d.selected = [tail.primary, tail.secondary];
        // The computational camera is controller state: reconstructing it from
        // the displayed camera changes target rays after a short replay gap.
        // Preserve its easing history and optional first-person packet value.
        let c = self.store.recon_context.get_mut(self.context).unwrap();
        c.last_tick = frame.authority_tick;
        c.look_x = row.look_x;
        c.look_y = row.look_y;
        c.zoom = row.zoom;
        c.first_person = row.first_person.unwrap_or(false);
        c.seed = row.seed;
        c.piloted = (row.piloted && !row.dead).then_some(self.droid);
        c.camera = row.camera.clone();
        if !row.has_camera {
            c.camera = crate::gen::ReconCamera {
                rotation: [0., 0., 0., 1.],
                reach: 1.,
                fresh: true,
                fov: self.authority.defs.droids[0].third_fov,
                ..Default::default()
            };
        }
        c.droids.clear();
        c.droids.push(self.droid);
        c.strikes.clear();
        if row.salvo.is_some() {
            c.strikes.push(self.droid);
        }
        Ok(())
    }

    // replayTicks keeps source command order, unsent action edges and held
    // fallback. The 120-tick endpoint is frozen before consuming the stream.
    pub(super) fn predict(
        &mut self,
        frame: &ClientFrame,
        words: &[f64],
        commands: &[f64],
        collision: &mut State,
        output: &mut Vec<f64>,
    ) -> Result<(), &'static str> {
        // Replay always starts at the received checkpoint. Infantry and hull
        // continuation eligibility does not apply to the recon controller:
        // its camera, countdown and exit state were restored on every frame.
        // This also keeps a rewind independent of the prior predicted view.
        let mut row = ClientReconState::take(span(words, frame.recon_at, 1, ClientReconState::WORDS)?, &[]);
        self.restore(&row, words, frame)?;
        self.map.level = if row.has_water_level { row.water_level } else { f64::NAN };
        let flags = span(words, frame.flags_at, frame.flags_count, 1)?;
        if collision.worlds.get(frame.world as usize).is_none_or(|w| w.order.len() != flags.len()) {
            return Err(INVALID);
        }
        self.flags.clear();
        self.flags.extend(flags.iter().map(|&f| u8::from(f != 0.)));
        // A missing correction must not make the client replay an unbounded
        // blackout. Keep the original two-second horizon and command order.
        // An input stamped before the checkpoint can still carry an action;
        // the core consumes it on the first eligible replay tick below.
        let from = frame.authority_tick;
        let mut last = from;
        let mut mine = false;
        for words in commands.chunks_exact(ClientCommand::WORDS) {
            let c = ClientCommand::take(words, &[]);
            if c.tick <= from + 120. && c.generation == frame.generation {
                mine = true;
                last = last.max(c.tick);
            }
        }
        // replayTicks advanced once for rolled-back commands of this life,
        // even when none could extend the endpoint. Another life's commands
        // alone advance nothing. These are observable weapon-timer semantics.
        if mine && last == from {
            last = from + 1.;
        }
        let mut held = frame.held;
        let mut scale = frame.mouse_scale;
        let mut invert = frame.invert;
        // Missing view facts retain the restored context. Explicit false
        // changes perspective; treating it like an absent value changes aim
        // and camera pullback on the first tick after a correction gap.
        let mut first = row.view_first;
        let mut aspect = row.has_view_aspect.then_some(row.view_aspect);
        let mut at = 0;
        let mut tick = from;
        let mut ticks = 0;
        self.shots.clear();
        let mut check_found = frame.check_tick > 0. && from == frame.check_tick;
        let mut check_position = row.position;
        let mut before: Option<ClientReconState> = None;
        let channels = self.channels;
        // A new droid, or another life, starts its own history of rounds.
        let life = [frame.epoch, frame.identity, frame.generation, frame.source];
        if self.life != Some(life) {
            self.life = Some(life);
            self.presented = [Presented::default(); WEAPONS];
        }
        let mut world = Environment {
            collision,
            world: frame.world as usize,
            flags: &self.flags,
            gathered: &mut self.gathered,
            candidates: &mut self.candidates,
            enabled: &mut self.enabled,
            map: &self.map,
            weapon_faults: 0,
            tick,
            channels,
            last_fire: None,
            shots: &mut self.shots,
            presented: &mut self.presented,
            shown: [0.; WEAPONS],
            runs: [Run::default(); WEAPONS],
            sequence: 0.,
        };
        // The own wire envelope carries position and angles, not eye/target
        // vectors. Restore their derived authority pose before replay, then
        // return that checkpoint separately so host restore never reintroduces
        // the resource's uninitialized vectors on an empty prediction frame.
        if row.needs_aim {
            self.authority.aim(&mut self.store,&mut world,self.droid);
            let d=self.store.recon_droid.get(self.droid).unwrap();
            row.eye=d.eye;row.aim=d.aim;row.target=d.target;row.needs_aim=false;
        }
        let source=row.clone();
        while mine && tick < last && ticks < 120 {
            if tick + 1. >= last || ticks + 1 >= 120 {
                let d = self.store.recon_droid.get(self.droid).unwrap();
                let c = self.store.recon_context.get(self.context).unwrap();
                let mut snap = row.clone();
                snap.position = d.position;
                snap.velocity = d.velocity;
                snap.yaw = d.yaw;
                snap.pitch = d.pitch;
                snap.zoom = c.zoom;
                snap.piloted = c.piloted == Some(self.droid);
                snap.dead = d.dead;
                before = Some(snap);
            }
            tick += 1.;
            ticks += 1;
            world.tick = tick;
            world.last_fire = None;
            let mut actions = 0;
            let (mut press, mut edge) = (None, None);
            while at < commands.len() {
                let c = ClientCommand::take(&commands[at..], &[]);
                if c.tick > from + 120. {
                    at += ClientCommand::WORDS;
                    continue;
                }
                if c.tick > tick {
                    break;
                }
                at += ClientCommand::WORDS;
                if c.generation != frame.generation {
                    continue;
                }
                world.sequence = c.sequence;
                // The first press of a tick names its fire: commands that a
                // slow uplink folds into one tick fire once, for that press.
                let changed = c.sent && (held ^ c.held) & PRIMARY != 0;
                if bit(c.actions, ClientAction::FirePrimary) || changed && c.held & PRIMARY != 0 {
                    press = press.or(Some((c.tick, c.sequence)));
                    edge = Some((c.tick, c.sequence));
                } else if changed {
                    edge = Some((c.tick, c.sequence));
                }
                // Reliable actions survive a failed movement publication.
                // Held state, view settings and look only change when the
                // replaceable command actually reached the world.
                actions |= c.actions;
                if !c.sent {
                    continue;
                }
                held = c.held;
                if c.has_mouse_scale {
                    scale = c.mouse_scale;
                }
                if let Some(value) = c.invert {
                    invert = value;
                }
                if let Some(value) = c.first_person {
                    first = Some(value);
                }
                if c.has_aspect {
                    aspect = Some(c.aspect);
                }
                let looks = span(words, c.look_at, c.look_count, ClientLook::WORDS)?;
                if self.store.recon_context.get(self.context).unwrap().piloted.is_some() {
                    for look in looks.chunks_exact(ClientLook::WORDS) {
                        self.authority.look(
                            &mut self.store,
                            self.context,
                            look[0].clamp(-10000., 10000.),
                            look[1].clamp(-10000., 10000.),
                            scale.min(2.),
                            invert,
                        );
                    }
                }
            }
            let c = self.store.recon_context.get_mut(self.context).unwrap();
            if let Some(value) = first {
                c.first_person = value;
            }
            if let Some(value) = aspect.filter(|a| a.is_finite() && *a > 0.) {
                row.aspect = value;
            }
            // F3 consumes the same action names the client previously handed
            // to its JavaScript controller. Primary held fire remains distinct
            // from a discrete press, and cycling a weapon hands control back.
            // These flags are quiet intent, never calls into the client owner.
            let input = Input {
                forward: axis(held, FORWARD, BACKWARD),
                right: axis(held, RIGHT, LEFT),
                turn: axis(held, TURN_RIGHT, TURN_LEFT),
                exit: bit(actions, ClientAction::Use)
                    || bit(actions, ClientAction::NextPrimary)
                    || bit(actions, ClientAction::PreviousPrimary)
                    || bit(actions, ClientAction::NextSecondary),
                zoom: bit(actions, ClientAction::Zoom),
                primary: bit(actions, ClientAction::FirePrimary),
                held: held & PRIMARY != 0,
                secondary: bit(actions, ClientAction::FireSecondary),
            };
            // F3 runs camera/aim, control, weapons, movement and strike finish
            // in its established order. Quiet World methods suppress side
            // effects while the core still advances clocks and random state.
            self.authority.clear_changes();
            for (slot, w) in self.store.recon_droid.get(self.droid).unwrap().weapons.iter().enumerate().take(WEAPONS) {
                world.shown[slot] = world.presented[slot].tick;
                let class = self.authority.defs.weapons.class(w.def);
                let level = class.levels.get(w.level as usize).unwrap_or_else(|| class.base());
                let run = &mut world.runs[slot];
                let salvo = w.salvos_left > 0.;
                // A charging gun fires on its release. Any other gun fires for
                // the press, and keeps that press until its salvo is out.
                let named = if class.base().get(K::MaxPressedTime).or(0.) > 0. { edge } else { press.filter(|_| !salvo) };
                if named.is_some() {
                    *run = Run { press: named, ..Run::default() };
                }
                run.gap = 60. * if salvo && level.get(K::SalvoCount).or(1.) > 1. {
                    level.get(K::SalvoDelay).or(0.)
                } else {
                    level.get(K::ShotDelay).or(0.) + level.get(K::InitialSalvoDelay).or(0.)
                };
            }
            self.authority.step(&mut self.store, &mut world, 0, tick, STEP, input).map_err(|_| INVALID)?;
            // A droid weapon input the core refused makes the whole replay invalid, never a quiet zero.
            if world.weapon_faults > 0 {
                return Err(INVALID);
            }
            if frame.check_tick > 0. && tick == frame.check_tick {
                check_found = true;
                check_position = self.store.recon_droid.get(self.droid).unwrap().position;
            }
        }
        let d = self.store.recon_droid.get(self.droid).unwrap();
        let c = self.store.recon_context.get(self.context).unwrap();
        // Publication is a single stable block. Preserve every value the client
        // still reads, including the camera, ammo and pending strike basis.
        // The host copies into retained resources and restores its saved block
        // before applying another correction; no physics callback escapes here.
        row.position = d.position;
        row.velocity = d.velocity;
        row.eye = d.eye;
        row.aim = d.aim;
        row.target = d.target;
        row.yaw = d.yaw;
        row.pitch = d.pitch;
        row.health = d.health;
        row.dead = d.dead;
        row.countdown = d.countdown;
        row.salvo = d.salvo.clone();
        row.piloted = c.piloted == Some(self.droid);
        row.seed = c.seed;
        row.look_x = c.look_x;
        row.look_y = c.look_y;
        row.zoom = c.zoom;
        row.first_person = if first.is_some() || ticks > 0 && row.piloted { Some(c.first_person) } else { row.first_person };
        row.camera = c.camera.clone();
        row.has_camera = row.piloted;
        output.clear();
        output.resize(ClientResult::WORDS, 0.);
        let mut result = ClientResult { tick, ticks, check_found, check_position, ..Default::default() };
        result.recon_source_at=append_record(output,ClientReconState::WORDS,&source,ClientReconState::put);
        result.recon_at = append_record(output, ClientReconState::WORDS, &row, ClientReconState::put);
        result.recon_words = ClientReconState::WORDS as u32;
        if let Some(before) = &before {
            result.before_at = append_record(output, ClientReconState::WORDS, before, ClientReconState::put);
        }
        result.weapons_at =
            append_record(output, ClientWeapons::WORDS, &ClientWeapons { count: d.weapons.len() as u32 }, ClientWeapons::put);
        for weapon in &d.weapons {
            append_record(output, Weapon::WORDS, weapon, Weapon::put);
        }
        append_record(
            output,
            ClientArsenalTail::WORDS,
            &ClientArsenalTail { primary: d.selected[0], secondary: d.selected[1], zoom_step: 0., barrels_count: 0 },
            ClientArsenalTail::put,
        );
        result.weapons_words = output.len() as u32 - result.weapons_at;
        // The result has no shot notices: F3 already advanced their numerical
        // consequences in this private store. Point the empty notice tail past
        // every state word so one host copy includes the complete publication.
        result.shots_at = output.len() as u32;
        result.put(&mut output[..ClientResult::WORDS], &mut Vec::new());
        Ok(())
    }
}

// F3's World operations borrow the client's collision geometry directly. No
// foreign callback or per-ray WASM crossing occurs inside recon replay.
// Native collision borrows the same immutable world as normal prediction.
// Gathered polygons and ray candidates are private scratch; the environment
// never moves a body or changes its enabled flag while a droid is predicted.
struct Environment<'a> {
    collision: &'a mut State,
    world: usize,
    flags: &'a [u8],
    enabled: &'a mut [u8],
    gathered: &'a mut collision::spheres::Gathered,
    candidates: &'a mut [u32],
    map: &'a MapRules,
    weapon_faults: u32,
    tick: f64,
    channels: [u32; WEAPONS],
    last_fire: Option<Vector3>,
    shots: &'a mut Vec<ReconShot>,
    presented: &'a mut [Presented; WEAPONS],
    // When each gun's last displayed round fell, as this tick began: the
    // rounds of one tick are judged alike.
    shown: [f64; WEAPONS],
    runs: [Run; WEAPONS],
    sequence: f64,
}
impl Environment<'_> {
    /// Whether a round fired now was never displayed, noting it if so.
    fn present(&mut self, slot: usize) -> bool {
        let (Some(run), Some(presented)) = (self.runs.get_mut(slot), self.presented.get_mut(slot)) else {
            return false;
        };
        if run.press.is_some() {
            run.rounds += 1;
            if (run.press, run.rounds) <= (presented.press, presented.rounds) {
                return false;
            }
            (presented.press, presented.rounds) = (run.press, run.rounds);
        } else if self.shown[slot] > 0. && self.tick <= self.shown[slot] + jsrt::js_max(run.gap - 1., 0.) {
            // The checkpoint took the press at a later tick than the display
            // did, so rounds already displayed come round again within one
            // interval of the last of them.
            return false;
        }
        presented.tick = self.tick;
        true
    }
}
impl World for Environment<'_> {
    fn cast(&mut self, origin: Vector3, direction: Vector3, far: f64) -> Option<Hit> {
        let ray = collision::Ray { ox: origin.x, oy: origin.y, oz: origin.z, dx: direction.x, dy: direction.y, dz: direction.z };
        let n = collision::world_candidates_into(self.collision, self.world, &ray, -1, false, false, self.candidates);
        // Ray traversal indexes its candidate list, not the world's body
        // table. Pair each enabled flag with that candidate id explicitly;
        // passing the whole table here silently changes wall/ground contacts.
        for i in 0..n {
            self.enabled[i] = self.flags[self.candidates[i] as usize];
        }
        let (kind, h) = collision::world_cast_ray_masked(
            self.collision,
            self.world,
            &ray,
            far,
            v8math::hypot(direction.x, direction.z),
            &self.candidates[..n],
            &self.enabled[..n],
            bfe_content::collision::mask::SOLDIER,
        );
        (kind != collision::MISS).then(|| Hit {
            distance: h.distance,
            point: Vector3::new(h.px, h.py, h.pz),
            normal: Vector3::new(h.nx, h.ny, h.nz),
        })
    }
    // Blasts reach a droid only in the battle's own world, never in this
    // prediction copy; it answers with one cast of the client collision world.
    fn blast_blocked(&mut self, from: Vector3, to: Vector3) -> bool {
        let mut ray = to;
        ray.sub(&from);
        let length = ray.length();
        if length < 1e-3 {
            return false;
        }
        ray.divide_scalar(length);
        self.cast(from, ray, length).is_some_and(|h| h.distance < length - 0.05)
    }
    fn gather(&mut self, center: Vector3, radius: f64, out: &mut Vec<Triangle>) {
        collision::spheres::gather_masked(
            self.collision,
            self.world,
            [center.x, center.y, center.z],
            radius,
            None,
            None,
            None,
            self.flags,
            bfe_content::collision::mask::SOLDIER,
            self.gathered,
        );
        // Capacity is content-sized before admission. A dense overlap keeps
        // the same bounded prefix instead of reallocating while a frame draws.
        // The core applies its ordinary contact solver to these triangles.
        out.clear();
        for polygon in self.gathered.list() {
            for t in &polygon.tris {
                if out.len() == out.capacity() {
                    return;
                }
                out.push(Triangle::new(v(t.a), v(t.b), v(t.c)));
            }
        }
    }
    fn water(&self, x: f64, z: f64) -> Option<f64> {
        self.map.water.as_ref().filter(|w| w.over(x, z)).map(|_| self.map.level)
    }
    // Prediction observes no authority damage, lights, trails or owner
    // capture. These hooks deliberately carry no host callback, allocation
    // or event lifetime. The shared core still computes the shot and salvo.
    fn capture_owner(&mut self, _: &mut Store, _: &F3UnitKey) -> Ref<OwnerSnapshot> {
        Ref::default()
    }
    fn fire(&mut self, _: &mut Authority, _: &mut Store, _: u32, _: Vector3, direction: Vector3, _: Ref<OwnerSnapshot>) {
        self.last_fire = Some(direction);
    }
    fn fired(&mut self, store: &Store, droid: Ref<ReconDroid>, shot: Shot, at: Vector3) {
        let Some(direction) = self.last_fire.take() else {
            return;
        };
        if self.shots.len() >= MAX_SHOTS {
            return;
        }
        let slot = shot.weapon as usize;
        if !self.present(slot) {
            return;
        }
        let d = store.recon_droid.get(droid).unwrap();
        let level = d.weapons.get(slot).map_or(0, |w| w.level as u32);
        let channel = self.channels.get(slot).copied().unwrap_or(0);
        self.shots.push(ReconShot {
            tick: self.tick,
            weapon: shot.weapon,
            level,
            channel,
            sequence: self.sequence,
            origin: [at.x, at.y, at.z],
            direction: [direction.x, direction.y, direction.z],
        });
    }
    fn explode(&mut self, _: &mut Authority, _: &mut Store, _: u32, _: Vector3, _: Ref<OwnerSnapshot>) {}
    fn weapon_fault(&mut self, _: &'static str) {
        self.weapon_faults = self.weapon_faults.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::ClientValueKind as Tag;

    fn str_words(s: &str, out: &mut Vec<f64>) {
        out.push(s.encode_utf16().count() as f64);
        out.extend(s.encode_utf16().map(|c| c as f64));
    }
    fn json_words(v: &serde_json::Value, out: &mut Vec<f64>) {
        match v {
            serde_json::Value::Null => out.push(Tag::Null as u8 as f64),
            serde_json::Value::Bool(b) => out.push(if *b { Tag::True } else { Tag::False } as u8 as f64),
            serde_json::Value::Number(n) => out.extend([Tag::Number as u8 as f64, n.as_f64().unwrap()]),
            serde_json::Value::String(s) => { out.push(Tag::String as u8 as f64); str_words(s, out); }
            serde_json::Value::Array(a) => {
                out.extend([Tag::Array as u8 as f64, a.len() as f64]);
                for item in a { json_words(item, out); }
            }
            serde_json::Value::Object(m) => {
                out.extend([Tag::Object as u8 as f64, m.len() as f64]);
                for (k, val) in m { str_words(k, out); json_words(val, out); }
            }
        }
    }

    fn session(gun: serde_json::Value) -> Session {
        let mut weapon = crate::test_json(r#"{
            "channel": 0.0,
            "ShotDelay": 0.2,
            "TriggerSingle": 1.0,
            "RoundsPerClip": 0.0,
            "ordnance": { "base": "bolt", "Velocity": 150.0, "LifeSpan": 0.8 }
        }"#);
        weapon.as_object_mut().unwrap().extend(gun.as_object().unwrap().clone());
        let def = serde_json::json!({
            "droid": {
                "Acceleraton": 70.0,
                "MaxSpeed": 9.0,
                "MaxStrafeSpeed": 7.0,
                "MaxTurnSpeed": 2.0,
                "SetAltitude": 1.75,
                "LiftSpring": 10.0,
                "LiftDamp": 3.0,
                "weapons": [weapon]
            }
        });
        let mut cfg = vec![0.; ClientReconClass::WORDS];
        let ids_at = cfg.len() as u32;
        cfg.push(1.0);
        let definition_at = cfg.len() as u32;
        json_words(&def, &mut cfg);
        ClientReconClass { count: 1, ids_at, definition_at, muzzle: [0., 0.2, 0.3] }
            .put(&mut cfg[..ClientReconClass::WORDS], &mut Vec::new());
        Session::new(&cfg, bfe_family::GameFamily::Swbf1).expect("configure recon")
    }

    /// Flat ground at y = 0, and its collision world.
    fn ground() -> (collision::CollisionOwner, u32) {
        use bfe_content::install::CollisionKernel;
        let mut collision = collision::CollisionOwner::new();
        let verts = [-100.0f32, 0., -100., 100., 0., -100., 100., 0., 100., -100., 0., 100.];
        let idx = [0u32, 2, 1, 0, 3, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&verts), &idx);
        let pos_id = collision.positions(&verts);
        let tree = collision.tree(pos_id, &idx, &bvh);
        let world = collision.world(tree, -1, -1);
        let statics = collision.set_new(tree, 2, 0.0);
        collision.world_statics(world, statics);
        (collision, world)
    }

    /// The droid as the world has it after `tick`, with the last command it took.
    #[derive(Clone)]
    struct Checkpoint {
        tick: f64,
        ack: f64,
        held: u32,
        state: ClientReconState,
        weapon: Weapon,
    }
    impl Checkpoint {
        fn new(session: &Session, tick: f64) -> Self {
            let state = ClientReconState {
                position: [0., 1.75, 0.],
                health: 40.,
                countdown: -1.,
                team: 1.,
                piloted: true,
                seed: 42,
                aspect: 16. / 9.,
                needs_aim: true,
                ..Default::default()
            };
            Self { tick, ack: 0., held: 0, state, weapon: session.initial_weapon(DefId(1)).unwrap() }
        }
    }

    fn command(tick: f64, sequence: f64, held: u32, press: bool) -> ClientCommand {
        let actions = u32::from(press) << ClientAction::FirePrimary as u8;
        ClientCommand { tick, generation: 1., sequence, sent: true, held, actions, ..Default::default() }
    }

    /// One replay of `commands` from a checkpoint: its result words.
    fn replay(
        session: &mut Session,
        (collision, world): &mut (collision::CollisionOwner, u32),
        from: &Checkpoint,
        source: f64,
        commands: &[ClientCommand],
        check_tick: f64,
    ) -> Vec<f64> {
        let mut words = vec![0.; ClientFrame::WORDS];
        let recon_at = append_record(&mut words, ClientReconState::WORDS, &from.state, ClientReconState::put);
        let weapons_at = append_record(&mut words, ClientWeapons::WORDS, &ClientWeapons { count: 1 }, ClientWeapons::put);
        append_record(&mut words, Weapon::WORDS, &from.weapon, Weapon::put);
        let tail = ClientArsenalTail { primary: 0., secondary: 0., zoom_step: 0., barrels_count: 0 };
        append_record(&mut words, ClientArsenalTail::WORDS, &tail, ClientArsenalTail::put);
        let weapons_words = words.len() as u32 - weapons_at;
        let flags_at = words.len() as u32;
        let flags_count = collision.state.worlds[*world as usize].order.len() as u32;
        words.resize(words.len() + flags_count as usize, 1.0);
        let mut rows = Vec::new();
        for c in commands {
            append_record(&mut rows, ClientCommand::WORDS, c, ClientCommand::put);
        }
        let frame = ClientFrame {
            mode: crate::gen::ClientMode::Recon,
            generation: 1.,
            source,
            authority_tick: from.tick,
            world: *world,
            recon_at,
            weapons_at,
            weapons_words,
            flags_at,
            flags_count,
            check_tick,
            held: from.held,
            mouse_scale: 1.,
            ..Default::default()
        };
        frame.put(&mut words[..ClientFrame::WORDS], &mut Vec::new());
        let mut output = Vec::new();
        session.predict(&frame, &words, &rows, &mut collision.state, &mut output).unwrap();
        output
    }

    #[test]
    fn recon_replay_records_before_state_check_position_and_fired_shots() {
        let mut session = session(crate::test_json(r#"{}"#));
        let from = Checkpoint::new(&session, 10.);
        // Tick 11 presses forward and fire, tick 12 keeps forward held.
        let commands = [command(11., 11., FORWARD, true), command(12., 12., FORWARD, false)];
        let output = replay(&mut session, &mut ground(), &from, 1., &commands, 11.);
        let res = ClientResult::take(&output, &[]);
        assert_eq!(res.tick, 12.);
        assert_eq!(res.ticks, 2);
        assert!(res.check_found);
        assert_ne!(res.before_at, 0);
        let before = ClientReconState::take(&output[res.before_at as usize..], &[]);
        let current = ClientReconState::take(&output[res.recon_at as usize..], &[]);
        assert_eq!(before.position, res.check_position);
        assert!(before.position[2] > 0.01, "moved on tick 11: {:?}", before.position);
        assert!(current.position[2] > before.position[2] + 0.02, "accelerated on tick 12: {:?}", current.position);
        assert_eq!(session.shots().len(), 1);
        assert_eq!((session.shots()[0].tick, session.shots()[0].channel, session.shots()[0].sequence), (11., 0, 11.));
    }

    /// How far ahead of the world (ticks) the pilot stamps his commands.
    const LEAD: u32 = 6;

    /// Fly one droid through a network: the pilot's commands reach the world
    /// `up(tick)` ticks late, and its checkpoint of each tick reaches him
    /// `down(tick)` ticks later, or never. He draws two frames a tick. Returns
    /// the ticks of the rounds he saw at his trigger and of those the world fired.
    fn flight(
        gun: serde_json::Value,
        trigger: impl Fn(u32) -> bool,
        up: impl Fn(u32) -> u32,
        down: impl Fn(u32) -> Option<u32>,
    ) -> (Vec<f64>, Vec<f64>) {
        let mut client = session(gun.clone());
        let mut server = session(gun);
        let mut ground = ground();
        let mut world = Checkpoint::new(&client, 0.);
        let mut correction = world.clone();
        let mut pending: Vec<ClientCommand> = Vec::new();
        let mut uplink: Vec<(u32, ClientCommand)> = Vec::new();
        let mut downlink: Vec<(u32, Checkpoint)> = Vec::new();
        let (mut seen, mut fired) = (Vec::new(), Vec::new());
        let mut arrives = 0;
        for tick in 1..=260 {
            let held = if trigger(tick) { PRIMARY } else { 0 };
            let press = trigger(tick) && !trigger(tick - 1);
            let c = command(f64::from(tick + LEAD), f64::from(tick), held | FORWARD, press);
            pending.push(c.clone());
            // Commands keep their order, however late one of them is.
            arrives = arrives.max(tick + up(tick));
            uplink.push((arrives, c));

            let now = f64::from(tick);
            let mut due = Vec::new();
            uplink.retain(|(at, c)| {
                let ready = *at <= tick && c.tick <= now;
                if ready {
                    due.push(ClientCommand { tick: now, ..c.clone() });
                }
                !ready
            });
            let ack = due.last().map_or(world.ack, |c| c.sequence);
            if due.is_empty() {
                due.push(ClientCommand { sequence: world.ack, ..command(now, 0., world.held, false) });
            }
            let output = replay(&mut server, &mut ground, &world, 1., &due, 0.);
            let result = ClientResult::take(&output, &[]);
            assert_eq!(result.ticks, 1);
            fired.extend(server.shots().iter().map(|shot| shot.tick));
            world = Checkpoint {
                tick: now,
                ack,
                held: due.last().unwrap().held,
                state: ClientReconState::take(&output[result.recon_at as usize..], &[]),
                weapon: Weapon::take(&output[result.weapons_at as usize + ClientWeapons::WORDS..], &[]),
            };
            if tick % 3 == 0 {
                if let Some(delay) = down(tick) {
                    downlink.push((tick + delay, world.clone()));
                }
            }
            for (at, checkpoint) in &downlink {
                if *at <= tick && checkpoint.tick > correction.tick {
                    correction = checkpoint.clone();
                }
            }
            pending.retain(|c| c.sequence > correction.ack);
            for _ in 0..2 {
                replay(&mut client, &mut ground, &correction, 1., &pending, 0.);
                seen.extend(client.shots().iter().map(|shot| shot.tick));
            }
        }
        (seen, fired)
    }

    #[test]
    fn a_press_shows_one_round_however_its_command_and_the_corrections_travel() {
        // Presses of four ticks, far enough apart for the slowest uplink.
        let presses = |tick: u32| tick > 20 && tick < 220 && tick % 40 < 4;
        type Uplink = fn(u32) -> u32;
        type Downlink = fn(u32) -> Option<u32>;
        let up: [(&str, Uplink); 4] = [
            ("on time", |_| 2),
            ("late", |_| 14),
            ("late from the press on", |tick| if tick >= 40 { 17 } else { 2 }),
            ("jitter", |tick| 2 + tick * 7 % 13),
        ];
        let down: [(&str, Downlink); 4] = [
            ("prompt", |_| Some(0)),
            ("delayed", |_| Some(9)),
            ("two of three lost", |tick| (tick % 9 == 0).then_some(4)),
            ("a long gap", |tick| (!(75..135).contains(&tick)).then_some(4)),
        ];
        for (sent, up) in up {
            for (got, down) in down {
                let (seen, fired) = flight(crate::test_json(r#"{}"#), presses, up, down);
                assert_eq!(fired.len(), 5, "the world, commands {sent}, corrections {got}");
                assert_eq!(seen.len(), 5, "commands {sent}, corrections {got}: shown {seen:?}, fired {fired:?}");
            }
        }
    }

    #[test]
    fn two_taps_with_missing_corrections_respect_the_fire_interval() {
        for (gap, count) in [(4, 1), (12, 2), (13, 2)] {
            let tapped = |tick| tick == 40 || tick == 40 + gap;
            for delay in [2, 14] {
                let (shown, fired) = flight(crate::test_json(r#"{}"#), tapped, |_| delay, |tick| {
                    (!(42..54).contains(&tick)).then_some(3)
                });
                assert_eq!(fired.len(), count, "gap {gap}, delay {delay}, fired {fired:?}");
                assert_eq!(shown.len(), count, "gap {gap}, delay {delay}, shown {shown:?}");
            }
        }
    }

    #[test]
    fn other_droid_guns_show_each_round_once_when_the_world_fires_late() {
        let presses = |tick: u32| tick > 20 && tick < 220 && tick % 50 < 4;
        let held = |tick: u32| (40..110).contains(&tick) || (150..200).contains(&tick);
        for (name, gun, trigger) in [
            ("delayed", crate::test_json(r#"{ "InitialSalvoDelay": 0.1 }"#), &presses as &dyn Fn(u32) -> bool),
            ("salvo", crate::test_json(r#"{ "SalvoCount": 3.0, "SalvoDelay": 0.1 }"#), &presses),
            ("pellets", crate::test_json(r#"{ "ShotsPerSalvo": 3.0 }"#), &presses),
            ("charged", crate::test_json(r#"{ "MaxPressedTime": 0.5 }"#), &presses),
            ("automatic", crate::test_json(r#"{ "TriggerSingle": 0.0 }"#), &held),
        ] {
            for up in [2, 11] {
                let (seen, fired) = flight(gun.clone(), trigger, |_| up, |tick| (tick % 9 != 0).then_some(4));
                assert!(fired.len() >= 4, "{name}: the world fired {fired:?}");
                // An automatic gun fires on until its release arrives: a late
                // release costs a round the pilot had already let go of.
                let let_go = |at: f64| name == "automatic" && !trigger(at as u32 - LEAD);
                let expected = fired.iter().filter(|&&at| !let_go(at)).count();
                assert_eq!(seen.len(), expected, "{name}, commands {up} late: shown {seen:?}, fired {fired:?}");
            }
        }
    }

    #[test]
    fn a_press_belongs_to_one_droid_and_leaving_it_fires_nothing() {
        let mut client = session(crate::test_json(r#"{}"#));
        let mut ground = ground();
        let from = Checkpoint::new(&client, 10.);
        let press = [command(11., 1., PRIMARY, true)];
        for (source, rounds) in [(1., 1), (1., 0), (2., 1), (2., 0)] {
            replay(&mut client, &mut ground, &from, source, &press, 0.);
            assert_eq!(client.shots().len(), rounds, "droid {source}");
        }
        // Leaving on the following tick preserves the press through a repeat.
        let mut last = [command(11., 1., PRIMARY, true), command(12., 2., 0, false)];
        last[1].actions |= 1 << ClientAction::Use as u8;
        for count in [1, 0] {
            replay(&mut client, &mut ground, &from, 4., &last, 0.);
            assert_eq!(client.shots().len(), count);
        }
        // The same tick's return takes the controls before the gun does.
        let mut leave = [command(11., 1., PRIMARY, true)];
        leave[0].actions |= 1 << ClientAction::Use as u8;
        let output = replay(&mut client, &mut ground, &from, 3., &leave, 0.);
        let result = ClientResult::take(&output, &[]);
        assert!(!ClientReconState::take(&output[result.recon_at as usize..], &[]).piloted);
        assert!(client.shots().is_empty());
    }

    #[test]
    fn a_droid_rides_over_the_water_its_checkpoint_gives() {
        // Water covers the half of the ground with x above 0.
        let map = r#"{"water":{"cell":100,"offset":[100,100],"grid":2,"cells":[1,3]}}"#;
        let water = MapRules::from_json(&bfe_content::json::parse(map).unwrap(), -500.).water;
        let height = |x: f64, level: f64| {
            let mut client = session(crate::test_json(r#"{}"#));
            client.set_water(water.clone());
            let mut from = Checkpoint::new(&client, 10.);
            from.state.position = [x, 7., 50.];
            from.state.water_level = level;
            from.state.has_water_level = true;
            let output = replay(&mut client, &mut ground(), &from, 1., &[command(100., 1., 0, false)], 0.);
            let result = ClientResult::take(&output, &[]);
            ClientReconState::take(&output[result.recon_at as usize..], &[]).position[1]
        };
        let dry = height(-50., 5.);
        assert!(height(50., 5.) > dry + 1., "the surface carries it: {} over {dry}", height(50., 5.));
        assert!(height(50., 6.) > height(50., 5.) + 0.5, "and moves with the level");
    }
}
