//! The battle phase (updateBattle) on a server world: who
//! counts toward the posts, the posts' tick, each post event (a capture's
//! points for the first 64 registry members in its region, a destructible
//! post's kill region), the command vehicles' posts, then the spawn
//! manager's clock, the battle's rules and each Character's respawn. The
//! local player's spawn screen, his corpse and the HUD are a client's.

use super::mobile::{self, MobileEvent};
use super::objectives::{kill_region_built, KillRegionHost};
use super::regions::build_region;
use super::posts::{self, Capturer, Change};
use super::rules::{self, events::Event, RuleSet, RulesWorld};
use super::stats::ContextText;
use super::spawning::{self, ContextDraws};
use super::world::{BattleWorld, Member, SpawningWorld, Victim};
use crate::gen::{Building, Character, Post, PostChange, PostEvent, Store, Vehicle};
use crate::store::{Nullable, Ref};
use three::Vector3;

/// Services outside the battle phase. Its rules, Characters, posts and
/// spawning state stay together while a callback temporarily publishes
/// them for another native command or a foreign body service.
pub trait PhaseWorld: SpawningWorld + RulesWorld {
    fn visit_members(&mut self, s: &mut Store, visit: &mut dyn FnMut(&mut Store, Member));
    /// The space battle's flying craft: each pilot's Character with his craft's
    /// bounding sphere (centre, radius). None outside a space battle.
    fn flying(&mut self, _s: &Store, out: &mut Vec<(Ref<Character>, [f64; 3], f64)>) { out.clear(); }
    /// Whether the craft a Character flies, or else the point `at` where he is,
    /// lies in a landing region of the space battle. Never outside one.
    fn in_landing_region(&self, _s: &Store, _who: Ref<Character>, _at: [f64; 3]) -> bool { false }
    /// The Characters carrying a flag after this tick's flag step, for the
    /// soldiers' movement (a carrier may not jet).
    fn flag_carriers(&mut self, _s: &Store, _carriers: &[Ref<Character>]) {}
    fn award_capture(&mut self, s: &mut Store, post: Ref<Post>) {
        let mut seen = 0;
        self.visit_members(s, &mut |s, m| {
            if seen >= 64 || m.removed || !posts::contains(s.post.get(post).expect("a post"), &v3(m.position)) { return; }
            seen += 1;
            if m.alive { rules::point(s, m.character); }
        });
    }
    fn building_attacker(&mut self, s: &Store, building: Ref<Building>) -> Option<Ref<Character>>;
    fn vehicle_attacker(&mut self, s: &Store, vehicle: Ref<Vehicle>) -> Option<Ref<Character>>;
    fn victims_into(&mut self, s: &Store, into: &mut Vec<Victim>);
    fn victim_position(&mut self, _s: &Store, victim: Victim) -> [f64; 3] {
        match victim { Victim::Unit { position, .. } | Victim::Hull { position, .. } => position }
    }
    fn kill_victim(&mut self, s: &mut Store, victim: Victim);
    fn post_destroyed(&mut self, s: &mut Store, r: Option<Ref<Character>>, relation: f64) { rules::post_destroyed(s, r, relation); }
    fn effect(&mut self, s: &mut Store, name: &str, at: [f64; 3]);
    fn post_event(&mut self, s: &mut Store, event: &PostEvent);
    fn mobile_event(&mut self, s: &mut Store, event: &MobileEvent);
}

impl<T: BattleWorld + ?Sized> PhaseWorld for T {
    fn visit_members(&mut self, s: &mut Store, visit: &mut dyn FnMut(&mut Store, Member)) {
        for member in BattleWorld::members(self) { visit(s, member); }
    }
    fn building_attacker(&mut self, _s: &Store, building: Ref<Building>) -> Option<Ref<Character>> { BattleWorld::building_attacker(self, building) }
    fn vehicle_attacker(&mut self, _s: &Store, vehicle: Ref<Vehicle>) -> Option<Ref<Character>> { BattleWorld::vehicle_attacker(self, vehicle) }
    fn victims_into(&mut self, _: &Store, into: &mut Vec<Victim>) { into.clear(); into.extend(BattleWorld::kill_region_victims(self)); }
    fn kill_victim(&mut self, s: &mut Store, victim: Victim) { BattleWorld::kill_victim(self, s, victim); }
    fn effect(&mut self, _: &mut Store, name: &str, at: [f64; 3]) { BattleWorld::effect(self, name, at); }
    fn post_event(&mut self, s: &mut Store, event: &PostEvent) { BattleWorld::post_event(self, s, event); }
    fn mobile_event(&mut self, s: &mut Store, event: &MobileEvent) { BattleWorld::mobile_event(self, s, event); }
}

fn v3(p: [f64; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

/// Reused phase work, reserved at construction from the registry and post
/// capacities. Neither publication nor a nested callback owns these buffers.
#[derive(Default)]
pub struct Scratch {
    capturers: Vec<Capturer>,
    events: Vec<PostEvent>,
    mobile: Vec<MobileEvent>,
    victims: Vec<Victim>,
    points: Vec<Vector3>,
    spawning: spawning::Scratch,
    walkers: Vec<super::ctf::Walker>,
    flag_events: Vec<Event>,
    flying: Vec<(Ref<Character>, [f64; 3], f64)>,
    carriers: Vec<Ref<Character>>,
}
impl Scratch {
    pub fn reserve_spawn_points(&mut self,points:usize){self.spawning.reserve_points(points);}
    pub fn new(members: usize, posts: usize, mobile: usize, victims: usize) -> Self {
        Self { capturers: Vec::with_capacity(members), events: Vec::with_capacity(posts),
            mobile: Vec::with_capacity(mobile), victims: Vec::with_capacity(victims), points: Vec::with_capacity(victims), spawning: spawning::Scratch::new(posts + mobile, 0),
            walkers: Vec::new(), flag_events: Vec::new(), flying: Vec::new(), carriers: Vec::new() }
    }
}

/// updateBattle(dt). `ai`: whether the Classic AI runs (its
/// spawn manager is the store's `spawning`); `random`: its generator A;
/// `gameplay`: the gameplay stream (a kill region's draws).
#[allow(clippy::too_many_arguments)]
pub fn update_battle<W: PhaseWorld + ?Sized>(
    dt: f64, s: &mut Store, strings: &dyn ContextText<W>, ai: bool,
    stats_active: impl Fn(Ref<Character>, &Character) -> bool, world: &mut W,
    random: &mut dyn ContextDraws<W>, gameplay: &mut dyn ContextDraws<W>, rules: &mut RuleSet,
) {
    update_battle_with_scratch(dt, s, strings, ai, stats_active, world, random, gameplay, &mut Scratch::default(), rules);
}

/// Run the admitted rules in the battle phase with caller-owned work buffers.
#[allow(clippy::too_many_arguments)]
pub fn update_battle_with_scratch<W: PhaseWorld + ?Sized>(
    dt: f64, s: &mut Store, strings: &dyn ContextText<W>, ai: bool,
    stats_active: impl Fn(Ref<Character>, &Character) -> bool, world: &mut W,
    random: &mut dyn ContextDraws<W>, gameplay: &mut dyn ContextDraws<W>, scratch: &mut Scratch,
    rules: &mut RuleSet,
) {
    // Who counts toward a post: living soldiers on foot whose class captures;
    // never anyone seated, held, or the player in a hull or at a gun.
    scratch.capturers.clear();
    let campaign = match rules {
        RuleSet::EventDriven(mode) => mode.mission().map(|(script, _)| &script.host().campaign),
        RuleSet::Conquest => None,
    };
    world.visit_members(s, &mut |s, m| {
        if m.soldier && m.alive && !m.seated && !m.held && !m.player_mounted {
            let member = m.character.and_then(|r| s.character.get(r));
            let captures = campaign.and_then(|rules| {
                let (key, allowed) = rules.unit_capture.get(&m.character?.slot)?;
                (member?.unit == Some(key.reference()) && key.validate(s).is_ok()).then_some(*allowed)
            }).unwrap_or(m.captures);
            if captures {
                let bot = member.is_some_and(|c| !c.human);
                scratch.capturers.push(Capturer { team: m.team, position: v3(m.position), bot });
            }
        }
    });
    let capture = campaign.map(|rules| rules.capture.as_slice()).unwrap_or_default();
    posts::update_filtered(s, dt, &scratch.capturers, world, capture);
    std::mem::swap(&mut s.command_posts.events, &mut scratch.events);
    for i in 0..scratch.events.len() {
        let event = &scratch.events[i];
        let post = event.post;
        // The native award pass revisits the capture region's first 64
        // objects, crediting the living Characters among them.
        if let Some(queue) = world.rule_events() {
            let change = match change_of(event) {
                Change::Captured { by } => Event::PostCaptured { post, team: by },
                Change::Neutralized { from } => Event::PostNeutralized { post, from },
                Change::Destroyed { from } => Event::PostLost { post, from },
            };
            queue.push(change);
        }
        if event.kind == PostChange::Captured {
            world.award_capture(s, post);
        }
        if event.destroyed == Some(true) {
            objective_destroyed(post, event.from.unwrap_or(f64::NAN), s, world, gameplay, &mut scratch.victims, &mut scratch.points);
        }
        world.post_event(s, event);
    }
    // The command vehicles' posts: one whose vehicle died is lost, a point
    // for whoever hurt it last unless he is its owner's friend.
    scratch.events.clear();
    mobile::events_into(s, world, &mut scratch.mobile);
    for i in 0..scratch.mobile.len() {
        let event = scratch.mobile[i];
        if let Some(queue) = world.rule_events() {
            queue.push(match event {
                MobileEvent::Lost { post, from, .. } => Event::MobilePostLost { post, from },
                MobileEvent::Owner { post, from, to } => Event::MobilePostOwner { post, from, to },
            });
        }
        if let MobileEvent::Lost { vehicle, from, .. } = event {
            let destroyer = vehicle.and_then(|v| world.vehicle_attacker(s, v));
            if let Some(d) = destroyer {
                let team = s.character.get(d).expect("a Character").team;
                let relation = world.relation(team, from);
                world.post_destroyed(s, Some(d), relation);
            }
        }
        world.mobile_event(s, &event);
    }
    if ai {
        if let Some((waves, _)) = rules.mission_waves() { if dt > 0.0 { waves.advance(s); } }
        else { spawning::clock(s, dt, world); }
    }
    // The roster has already queued its first wave when ScriptPostLoad
    // gives out the opening posts. Reuse the wave's scratch for this tick.
    let opening = s.spawning.wave == 0. && !s.spawning.characters.is_empty() && rules.awaiting_post_load();
    if opening { spawning::mission::opening_posts(s, &mut scratch.spawning); }
    rules.tick(s, dt, strings, &stats_active, world);
    if opening { spawning::mission::opening_handover(s, &scratch.spawning); }
    step_flags(dt, s, world, scratch, rules);
    if ai {
        if let Some((waves, scores)) = rules.mission_waves() { if dt > 0.0 { waves.update(s, strings, world, random, &mut scratch.spawning, scores); } }
        else { spawning::update_characters_with_scratch(s, dt, strings, world, random, &mut scratch.spawning); }
    }
    if let RuleSet::EventDriven(mode) = rules {
        if let Some(script) = mode.mission_mut() {
            script.host_mut().observe_deployments(s, |who| world.rule_objects()?.pilot_craft(s, who));
        }
    }
}

/// Capture the Flag: carriers carry or fall, lying flags count down or are
/// taken, watched regions report who came in; the mode script hears it all in
/// the next rules delivery. It follows the rules tick, so a mission's setup
/// (run on its first tick) settles its flags before any soldier can reach one.
fn step_flags<W: PhaseWorld + ?Sized>(dt: f64, s: &mut Store, world: &mut W, scratch: &mut Scratch, rules: &mut RuleSet) {
    let RuleSet::EventDriven(mode) = rules else { return };
    let campaign = mode.mission().is_some_and(|(script, _)| script.host().config.is_campaign);
    let Some(ctf) = mode.ctf_mut() else { return };
    scratch.walkers.clear();
    let walkers = &mut scratch.walkers;
    world.visit_members(s, &mut |s, m| {
        let Some(character) = m.character.filter(|_| !m.removed && m.soldier) else { return };
        use super::ctf::{Seat, PICKUP_REACH};
        // A seated soldier is at his craft (its place and bound radius) or at a gun that is no craft.
        let craft = m.seated.then(|| {
            let seat = s.character.get(character)?.unit.and_then(|u| s.unit.get(u))?.seat?;
            let vehicle = s.seat_lease.get(seat).filter(|l| !l.released)?.vehicle?;
            s.vehicle.get(vehicle).map(|v| (v.position, v.bound_radius))
        });
        let (seat, position, reach) = match craft {
            None => (Seat::Foot, m.position, PICKUP_REACH),
            Some(None) => (Seat::Turret, m.position, PICKUP_REACH),
            Some(Some((at, radius))) => (Seat::Craft, at, PICKUP_REACH + radius),
        };
        walkers.push(super::ctf::Walker { character, team: m.team, position, alive: m.alive, held: m.held, seat, landing: false, reach });
    });
    // A pilot in space is where his craft is, and touches with its bounding sphere.
    world.flying(s, &mut scratch.flying);
    for &(character, at, radius) in &scratch.flying {
        let craft = |team| super::ctf::Walker { character, team, position: at, alive: true, held: false,
            seat: super::ctf::Seat::Craft, landing: false, reach: super::ctf::PICKUP_REACH + radius };
        match scratch.walkers.iter_mut().find(|w| w.character == character) {
            Some(w) => *w = craft(w.team),
            None => if let Some(c) = s.character.get(character) { scratch.walkers.push(craft(c.team)) },
        }
    }
    // A flag brought into a hangar goes home, as in the game, whose campaign missions do not have this rule.
    if !campaign {
        for walker in &mut scratch.walkers {
            walker.landing = ctf.carried_by(walker.character).is_some() && world.in_landing_region(s, walker.character, walker.position);
        }
    }
    scratch.flag_events.clear();
    ctf.step(dt, &scratch.walkers, &mut scratch.flag_events);
    scratch.carriers.clear();
    scratch.carriers.extend(ctf.flags.iter().filter_map(|f| f.carrier));
    world.flag_carriers(s, &scratch.carriers);
    if let Some(queue) = world.rule_events() {
        for event in scratch.flag_events.drain(..) { queue.push(event); }
    }
}

/// A destructible post's kill region as the battle runs it: the gameplay
/// stream's draws, the client's effects, the living soldiers and hulls.
struct Region<'w, W: PhaseWorld + ?Sized> {
    world: &'w mut W,
    gameplay: &'w mut dyn ContextDraws<W>,
    store: &'w mut Store,
    victims: &'w mut Vec<Victim>,
}

impl<W: PhaseWorld + ?Sized> KillRegionHost for Region<'_, W> {
    fn random(&mut self) -> f64 {
        self.gameplay.uniform_in(self.world)
    }

    fn play(&mut self, name: &str, point: Vector3) {
        self.world.effect(self.store, name, [point.x, point.y, point.z]);
    }

    fn victims(&mut self) -> Vec<Vector3> {
        let mut out = Vec::new(); self.victims_into(&mut out); out
    }
    fn victims_into(&mut self, into: &mut Vec<Vector3>) {
        self.world.victims_into(self.store, self.victims);
        into.clear();
        for victim in self.victims.iter() {
            let at = match victim { Victim::Unit { position, .. } | Victim::Hull { position, .. } => *position };
            into.push(v3(at));
        }
    }

    fn position(&mut self, victim: usize, _: Vector3) -> Vector3 {
        v3(self.world.victim_position(self.store, self.victims[victim]))
    }
    fn kill(&mut self, victim: usize) {
        self.world.kill_victim(self.store, self.victims[victim]);
    }
}

/// objectiveDestroyed(event): a post point for whoever hurt
/// the building last unless he is its owner's friend, then its kill region.
fn objective_destroyed<W: PhaseWorld + ?Sized>(post: Ref<Post>, from: f64, s: &mut Store, world: &mut W, gameplay: &mut dyn ContextDraws<W>, victims: &mut Vec<Victim>, points: &mut Vec<Vector3>) {
    let building = s.post.get(post).expect("a post").building;
    let destroyer = building.and_then(|b| world.building_attacker(s, b));
    if let Some(d) = destroyer {
        let team = s.character.get(d).expect("a Character").team;
        let relation = world.relation(team, from);
        world.post_destroyed(s, Some(d), relation);
    }
    let region = match &s.post.get(post).expect("a post").kill_region {
        Nullable::Value(r) => Some(build_region(r)),
        Nullable::Null | Nullable::Undefined => None,
    };
    if let Some(region) = region {
        let mut host = Region { world, gameplay, store: s, victims };
        kill_region_built(&region, &mut host, points);
    }
}

/// The event's change, as Post.update and destroy() made it.
pub fn change_of(event: &crate::gen::PostEvent) -> Change {
    match event.kind {
        PostChange::Captured => Change::Captured { by: event.by.unwrap_or(f64::NAN) },
        PostChange::Neutralized => Change::Neutralized { from: event.from.unwrap_or(f64::NAN) },
        PostChange::Lost => Change::Destroyed { from: event.from.unwrap_or(f64::NAN) },
    }
}
