//! The simulation instance owns one native AI battle. Content is prepared
//! before activation; phase scopes borrow this retained state and canonical
//! entity owners, rather than constructing another per-method AI service.

use super::rows::row_context;
use super::{frame::Settings,process::Process,runtime::Runtime,state::{Capacity,State},vehicles::{Authority,Binding}};
use crate::{ai::{combat::{binding::CombatAi,enhanced::EnhancedCombat,weapons_ai::Registered},
    control::{self,difficulty::{Difficulty,DifficultyOptions,MissionCall},goals::mission_controls,world::{Bind,TeamTable}},
    nav::Nav,phase::RandomState},combat::defs::WeaponClass,gen::{AiColdSettings,AiPhaseCounters},store::{DefId,Strings}};

#[derive(Default)]
pub struct Owner {
    process:Process,
    battle:Option<Box<Battle>>,
    /// Shared by space pilots and vehicle agents, including during AI callbacks.
    pub(crate) flyer_paths: crate::ai::nav::swbf2::flyer::FlyerPaths,
    pub(super) ground_probe: Option<Box<super::walk::GroundProbe>>,
    /// The ground probe's rays cast this tick by the work that can wait (`walk::cast`; the movement's own floor and
    /// wall rays are not counted, `walk::unbudgeted`), and the tick they count for: one budget the probe's checks and
    /// the short-walk drop check share (`walk::TICK_RAY_ROOM`).
    pub(super) rays: u32,
    ray_tick: Option<u32>,
    /// The rays of this tick's room (and of its drop-check allowance) held for the oldest walk waiting for its drop
    /// check (`walk::DROP_HOLD`), and the tick they were held in.
    pub(super) drop_held: u32,
    hold_tick: Option<u32>,
    /// A 2005 ground battle's planning hubs (`[x, z, radius]`), read at its admission for the spawn search
    /// (`walk::spawn_shut_in`), which runs while the battle may be on loan; and the spawn points searched so far,
    /// each with whether it is shut in (a point is searched once a battle).
    pub(super) spawn_hubs: Vec<[f64; 3]>,
    pub(super) shut_in: Vec<([f64; 3], bool)>,
    /// Whether a straight walk with no route is checked for a floor's edge (`walk::edge_between`):
    /// enabled for Classic and Enhanced 2005 battles.
    pub(super) edge_walks: bool,
    /// Named 2005 navigation calls a mission made while the battle was on
    /// loan, applied in order when it comes back (`EnableBarriers` /
    /// `DisableBarriers`, `BlockPlanningGraphArcs` / `UnblockPlanningGraphArcs`).
    pending_barriers: Vec<(String, NavCall)>,
}

/// A mission's call on the bots' navigation by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavCall {
    /// Authored barriers on (`true`) or off.
    Barriers(bool),
    /// Planning-graph arcs blocked (`true`) or unblocked.
    Arcs(bool),
}

fn apply_nav_call(nav: &mut crate::ai::nav::route::MapNavigation, name: &str, call: NavCall) -> bool {
    match call {
        NavCall::Barriers(enabled) => nav.set_barriers_enabled(name, enabled),
        NavCall::Arcs(true) => nav.block_planning_arcs(name),
        NavCall::Arcs(false) => nav.unblock_planning_arcs(name),
    }
}
impl Owner {
    /// The boundary exchange of the admitted battle, for a host writing its banks by name.
    pub(crate) fn exchange_mut(&mut self)->Option<&mut super::exchange::Exchange> { self.battle.as_deref_mut().map(|b|&mut b.exchange) }
}
/// Apply named barrier changes in the order a mission made them, and forget them.
fn apply_pending_barriers(pending: &mut Vec<(String, NavCall)>, nav: &mut crate::ai::nav::route::MapNavigation) {
    for (name, call) in pending.drain(..) {
        apply_nav_call(nav, &name, call);
    }
}

#[cfg(test)]
mod pending_barrier_tests {
    use crate::ai::nav::{math::Vec3, route::MapNavigation, PlannerOptions};

    // An invented gate a mission opens while the bots' battle is on loan and
    // closes again: the changes wait, then apply in order, once.
    #[test]
    fn a_barrier_change_made_while_the_battle_is_away_applies_when_it_returns() {
        let payload = br#"{"schema":2,"map":"invented_gate","barriers":[
            {"sourceIndex":0,"enabled":true,"name":"Wicket","xfrm":[1,0,0, 0,1,0, 0,0,1, 10,0,0],"size":[1,4,10],"flags":31}],
            "hints":[],"paths":[]}"#;
        let mut nav = MapNavigation::new_swbf2(&bfe_content::json::parse_bytes(payload).unwrap(), None, None, PlannerOptions::default()).unwrap();
        let blocked = |nav: &mut MapNavigation| nav.barriers.segment_blocked(Vec3::new(0., 0., 0.), Vec3::new(20., 0., 0.), 0.5, 1, None);
        assert!(blocked(&mut nav));
        use super::NavCall::Barriers;
        let mut pending = vec![("wicket".to_string(), Barriers(false))];
        super::apply_pending_barriers(&mut pending, &mut nav);
        assert!(!blocked(&mut nav) && pending.is_empty());
        let mut pending = vec![("WICKET".to_string(), Barriers(false)), ("wicket".to_string(), Barriers(true)), ("nowhere".to_string(), Barriers(false))];
        super::apply_pending_barriers(&mut pending, &mut nav);
        assert!(blocked(&mut nav) && pending.is_empty());
    }

    // An invented bridge arc a mission blocks while the bots' battle is on
    // loan and opens again: the route between its hubs goes and comes back.
    #[test]
    fn an_arc_block_made_while_the_battle_is_away_applies_when_it_returns() {
        let payload = br#"{"schema":2,"map":"invented_bridge","plan":{"branchCount":5,"hubs":[
            {"name":"near","position":[0,0,0],"radius":4,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]},
            {"name":"far","position":[30,0,0],"radius":4,"slots":[0,255,255,255,255,255,255,255],"weightCounts":[0,0,0,0,0],"weights":[]}],
            "arcs":[{"name":"Bridge","start":0,"end":1,"filterFlags":1,"typeFlags":0}]}}"#;
        let mut nav = MapNavigation::new_swbf2(&bfe_content::json::parse_bytes(payload).unwrap(), None, None, PlannerOptions::default()).unwrap();
        let open = |nav: &MapNavigation| nav.swbf2.as_ref().unwrap().graph.as_ref().unwrap().hub_route_distance(0, 1, 1, false).reachable;
        assert!(open(&nav));
        use super::NavCall::Arcs;
        let mut pending = vec![("bridge".to_string(), Arcs(true))];
        super::apply_pending_barriers(&mut pending, &mut nav);
        assert!(!open(&nav) && pending.is_empty());
        let mut pending = vec![("BRIDGE".to_string(), Arcs(false))];
        super::apply_pending_barriers(&mut pending, &mut nav);
        assert!(open(&nav) && pending.is_empty());
    }
}

pub struct Battle {
    pub(super) scopes_for_map: &'static super::scopes::Entries,
    pub state:State,
    pub runtime:Runtime,
    pub combat:CombatAi,
    pub settings:Settings,
    pub vehicles:Binding,
    pub counters:AiPhaseCounters,
    pub voices:super::publication::Voices,
    pub item_owners:super::publication::ItemOwners,
    pub facts:super::world::Facts,
    pub stream_a:u32,
    pub stream_b:u32,
    pub exchange:super::exchange::Exchange,
    pub navigation_posts:Vec<crate::gen::SpawnPost>,
    pub initial_naming:Option<crate::battle::spawning::Naming>,
    pub initial_character:[f64;crate::gen::AiCharacterBirth::WORDS],
    pub initial_prop:[f64;crate::gen::F4Handle::WORDS],
    ready:bool,
    registry:usize,characters:usize,support_keys:usize,hulls:usize,scopes:usize,
}
impl Owner {
    pub(crate) fn has_ground_probe(&self) -> bool { self.ground_probe.is_some() }
    pub(crate) fn has_probe_work(&self, kind: crate::ai::nav::swbf2::ProbeKind) -> bool {
        self.ground_probe.as_ref().is_some_and(|p| p.has_work(kind))
    }
    pub(crate) fn begin_probe_tick(&mut self, tick: u32) {
        self.begin_rays(tick);
        if let Some(probe) = &mut self.ground_probe {
            probe.begin_tick(tick);
        }
    }
    /// A new tick's ray budget (once a tick, however often it is asked).
    pub(super) fn begin_rays(&mut self, tick: u32) {
        if self.ray_tick != Some(tick) {
            self.ray_tick = Some(tick);
            self.rays = 0;
        }
    }
    /// The ray budget follows the ground probe's tick (while the probe is lent to a check, its tick stands).
    pub(super) fn sync_rays(&mut self) {
        if let Some(tick) = self.ground_probe.as_ref().and_then(|p| p.tick()) {
            self.begin_rays(tick);
        }
    }
    pub(crate) fn begin_nav_tick(&mut self, tick: u32) {
        if let Some(swbf2) = self
            .battle
            .as_deref_mut()
            .and_then(|b| b.state.navigation.nav.swbf2.as_mut())
        {
            swbf2.begin_tick(tick);
            let hold = swbf2.drop_holder().is_some();
            if self.ray_tick != Some(tick) {
                self.ray_tick = Some(tick);
                self.rays = 0;
            }
            if let Some(probe) = &mut self.ground_probe {
                probe.begin_tick(tick);
            }
            self.hold_drop_rays(tick, hold);
        }
    }
    pub const fn new() -> Self { Self { process: Process::new(), battle: None, flyer_paths: crate::ai::nav::swbf2::flyer::FlyerPaths::new(), ground_probe: None, rays: 0, ray_tick: None, drop_held: 0, hold_tick: None, spawn_hubs: Vec::new(), shut_in: Vec::new(), edge_walks: false, pending_barriers: Vec::new() } }

    /// At a tick's start (once a tick): hold `walk::DROP_HOLD` rays of the tick's room and drop allowance for the
    /// oldest walk waiting for its drop check, if one does (`hold`). Every other ray user sees the room less what is
    /// held, so the walk's check is cast within the tick's room, never past it.
    pub(crate) fn hold_drop_rays(&mut self, tick: u32, hold: bool) {
        if self.hold_tick != Some(tick) {
            self.hold_tick = Some(tick);
            self.drop_held = if hold { super::walk::DROP_HOLD } else { 0 };
        }
    }

    /// createClassicAI/createEnhancedAI starts after the previous battle's
    /// last callback. Process caches move across that boundary exactly once.
    pub fn begin(&mut self,nav:Nav,input:&AiColdSettings,strings:&mut Strings,teams:TeamTable)->&mut Battle {
        self.begin_with_family(nav, input, strings, teams, false)
    }

    pub(crate) fn begin_swbf2(&mut self,nav:Nav,input:&AiColdSettings,strings:&mut Strings,teams:TeamTable)->&mut Battle {
        self.begin_with_family(nav, input, strings, teams, true)
    }

    fn begin_with_family(&mut self,nav:Nav,input:&AiColdSettings,strings:&mut Strings,teams:TeamTable,swbf2:bool)->&mut Battle {
        assert!(self.battle.is_none(),"finish the current native AI battle before loading another");
        let capacity=&input.capacity;
        assert!(capacity.scopes>0,"native AI needs a reserved service scope");
        let c=Capacity {registry:capacity.registry as usize,characters:capacity.characters as usize,posts:capacity.posts as usize,
            hulls:capacity.hulls as usize,buildings:capacity.buildings as usize,controls:capacity.controls as usize,
            scopes:capacity.scopes as usize,cameras:capacity.cameras as usize};
        let calls:Vec<MissionCall>=input.mission.iter().map(|call|MissionCall {
            name:String::from_utf16_lossy(strings.units(call.name)),args:call.args.clone(),
            str_args:call.strings.iter().map(|id|String::from_utf16_lossy(strings.units(*id))).collect(),
        }).collect();
        let controls=mission_controls(&calls);
        let mut difficulty=if input.enhanced {Difficulty::enhanced(input.tier,input.player_team,input.network)}else{
            Difficulty::classic(DifficultyOptions {tier:input.tier,profile_tier:input.profile_tier,player_team:input.player_team,
                second_player_team:input.second_player_team,network:input.network,override_:input.skill_override,skills:(input.player_skill,input.enemy_skill),swbf2})
        };
        if input.enhanced&&swbf2 {
            // Enhanced in a 2005 battle: the same skill for both sides, read through the 2005 game's skill curves,
            // and the 2005 game's own auto balance (entry.rs) where a human side is set.
            difficulty.swbf2=true;
            difficulty.refresh();
        }
        difficulty.apply(&calls);
        let b=&input.capabilities;
        let bind=Bind {nav:b.navigation,combat:b.combat,combat_agent:b.combat_agent,population:b.population,vehicles:b.vehicles,
            classes:b.classes,random_b:b.random_b,enhanced:input.enhanced,mine_ground:b.mine_ground,vehicle_adapter:b.vehicle_adapter};
        let dense=if controls.dense_explicit {controls.dense_value}else{input.dense};
        let vehicle_settings=crate::ai::vehicles::world::Settings {
            min_fly_height:controls.fly_min.unwrap_or(-200.),max_fly_height:controls.fly_max.unwrap_or(200.),
            notify_radius:controls.vehicle_notify_radius,dense,stay_in_turrets:controls.stay_in_turrets,cycle:input.hard.map_or_else(||difficulty.cycle(),|hard|if hard {3.}else{15.}),
        };
        let settings=Settings {difficulty:std::cell::RefCell::new(difficulty.clone()),mission_stay_in_turrets:input.mission_stay_in_turrets,
            mission_no_jet_obstacle_test:input.no_jet_obstacle_test,ai_stay_in_turrets:controls.stay_in_turrets,
            vehicles:bind.vehicles,dense,navigation:bind.nav};
        let options=control::Options {bind,fallback_sensor_range:input.sensor_range,controls:Some(controls),
            follow_near:input.follow_near,follow_far:input.follow_far,hard:input.hard,lod_disabled:input.lod_disabled,swbf2};
        let mut core=control::Core::new(options,teams,difficulty,c.characters);
        core.prepare(c.posts,c.registry,capacity.repair_jobs as usize);
        let (mut shared,vehicles)=self.process.begin();
        shared.enhanced_swbf1=input.enhanced&&!swbf2;
        shared.enhanced_swbf2=input.enhanced&&swbf2;
        self.edge_walks=swbf2;
        let random=match input.streams.as_ref() {Some(states)=>RandomState::from_stream_states(input.seed,[states.a,states.b,states.c],b.random_b),None=>RandomState::with_random_b(input.seed,b.random_b)};
        // classicBinding.consumeFire samples the spawn direction until the
        // first post-movement aim hook runs. Starting hooked skips that first
        // sample and changes the filter's direction on the very first body.
        let combat=CombatAi {shared,enhanced:input.enhanced.then(||EnhancedCombat::new(input.tier)),..Default::default()};
        let mut state=State::new(nav,input.enhanced,c);
        state.population.swbf2=swbf2;
        state.navigation.nav.by_floor=input.enhanced&&!swbf2;
        // The 2005 graph arrives after this (`ai_world_begin_swbf2`).
        if input.enhanced&&!swbf2 {state.navigation.nav.prepare_lanes();}
        state.dangers.reserve(capacity.grenades as usize);
        let item_owners=super::publication::ItemOwners::new(state.identity_capacity());
        let voices=super::publication::Voices::new(strings);
        // Owner loans cross every physical/publication barrier. Keep the
        // retained battle at one cold address rather than moving its large
        // inline state through each empty module shell on every loan.
        self.battle=Some(Box::new(Battle {
            scopes_for_map: &super::scopes::Entries::CLASSIC,
            voices,item_owners,facts:Default::default(),stream_a:input.stream_a,stream_b:input.stream_b,
            exchange:super::exchange::Exchange::new(c.cameras,4096),navigation_posts:Vec::new(),initial_naming:None,initial_character:[0.;crate::gen::AiCharacterBirth::WORDS],initial_prop:[0.;crate::gen::F4Handle::WORDS],
            state,runtime:Runtime::new(core,random),combat,settings,
            vehicles:Binding {authority:Authority::new(vehicles),settings:vehicle_settings,navigation:bind.nav,population:bind.population},
            counters:Default::default(),ready:false,registry:c.registry,characters:c.characters,support_keys:capacity.support_keys as usize,hulls:c.hulls,scopes:c.scopes,
        }));
        self.battle.as_mut().unwrap()
    }
    /// Only the battle scope leaves its owner during recursive physical work.
    /// Process caches stay in place for the next battle's cold admission.
    pub(crate) fn take_battle(&mut self)->Option<Box<Battle>> {self.battle.take()}
    pub(crate) fn return_battle(&mut self,mut battle:Box<Battle>) {
        apply_pending_barriers(&mut self.pending_barriers, &mut battle.state.navigation.nav);
        self.battle=Some(battle);
    }
    /// Enable or disable the battle's named 2005 planning barriers now, or,
    /// while the battle is on loan, as soon as it comes back. False without a
    /// battle or (when it is here) a barrier of that name.
    pub(crate) fn set_barriers_enabled(&mut self, name: &str, enabled: bool) -> bool {
        self.nav_call(name, NavCall::Barriers(enabled))
    }
    /// Make a named navigation call now, or, while the battle is on loan, as
    /// soon as it comes back. False without a battle or (when it is here)
    /// nothing of that name.
    pub(crate) fn nav_call(&mut self, name: &str, call: NavCall) -> bool {
        if let Some(battle) = self.battle.as_deref_mut() {
            return apply_nav_call(&mut battle.state.navigation.nav, name, call);
        }
        if !self.battle_on_loan() {
            return false;
        }
        self.pending_barriers.push((name.to_string(), call));
        true
    }
    pub(crate) fn battle_on_loan(&self) -> bool { self.battle.is_none() && self.process.active }
    pub fn battle(&self)->Option<&Battle> {self.battle.as_deref()}
    pub fn battle_mut(&mut self)->Option<&mut Battle> {self.battle.as_deref_mut()}
    /// The current 2005 aim-error sphere radius for a live soldier (bot controller or human),
    /// or 0 when no battle is active or the soldier carries no sphere.
    pub(crate) fn soldier_aim_miss_radius(
        &self,
        unit_ref: crate::store::Ref<crate::gen::Unit>,
        generation: f64,
        controller: Option<crate::store::Ref<crate::gen::Controller>>,
    ) -> f64 {
        let Some(battle) = self.battle.as_deref() else { return 0.0; };
        if let Some(ctl_ref) = controller {
            return battle
                .state
                .controllers
                .read_reference(ctl_ref)
                .and_then(|row| row.perception.as_ref())
                .map_or(0.0, |p| p.miss.radius);
        }
        if battle.state.navigation.nav.swbf2.is_none() {
            return 0.0;
        }
        let Some(u_obj) = battle.state.entities.find(super::entities::Entity::Unit(unit_ref)) else {
            return 0.0;
        };
        battle
            .state
            .human_miss
            .get((u_obj as u32) as usize)
            .filter(|(obj, g, _)| *obj == u_obj && g.to_bits() == generation.to_bits())
            .map_or(0.0, |(_, _, miss)| miss.radius)
    }
    /// Call only after the last active frame has returned. Dropping local
    /// agents first releases their shared weapon and vehicle references.
    pub fn finish(&mut self) {
        self.pending_barriers.clear();
        self.flyer_paths = Default::default();
        // The next battle's ticks count from zero again: its ray room starts empty.
        self.rays = 0;
        self.ray_tick = None;
        // Nor are rays held for a walk that was waiting when it ended.
        self.drop_held = 0;
        self.hold_tick = None;
        // Nor are its hubs and searched spawn points the next battle's.
        self.spawn_hubs.clear();
        self.shut_in.clear();
        self.edge_walks = false;
        let Some(battle)=self.battle.take() else{return};
        self.ground_probe = None;
        let Battle {combat,vehicles,..}=*battle;
        self.process.end(combat.shared,vehicles.authority.finish());
    }
}
impl Battle {
    /// registerAIData retains insertion order across battles. A later class
    /// preparation uses the resulting policy rather than looking up names hot.
    pub fn weapon_records(&mut self,records:&[(String,Registered)]) {
        assert!(!self.ready,"register AI weapon records before phase activation");self.combat.shared.register(records);
    }
    pub fn weapon_json(&mut self,bytes:&[u8])->Result<(),String> {
        let records=super::load::weapon_records(bytes)?;self.weapon_records(&records);Ok(())
    }
    pub fn weapon_class(&mut self,id:DefId,class:&WeaponClass) {
        assert!(!self.ready,"prepare AI weapon classes before phase activation");
        self.state.weapons.register(id,class);self.state.classes.weapon(id,class);self.combat.shared.prepare_class(class);
    }
    /// Reserve all policy/query caches, including the first Enhanced skill
    /// observation. This must not draw C or create a Character's aimer early.
    pub fn activate(&mut self) {
        assert!(!self.ready,"activate native AI once per battle");
        // Reserved Character capacity can exceed the current roster. Sync
        // visits real rows only; future admissions extend this count cold.
        self.runtime.core.character_count=self.state.roster.handles().len();
        let hints=self.state.navigation.nav.hints.list.len();
        self.combat.shared.begin(self.registry+self.characters);
        self.combat.reservations.prepare(hints);
        if let Some(enhanced)=self.combat.enhanced.as_mut() {enhanced.skills.reserve(self.characters);}
        use crate::ai::vehicles::service::VehicleStorage;
        let posts=self.state.population.len();let hulls=self.hulls;
        // supportHubs scans authored navigation hubs, independently of the
        // mixed registry. Large maps must not grow this scratch on first use.
        let support_hubs=self.state.navigation.nav.graph.as_ref().map_or(0,|graph|graph.hubs.len());
        self.vehicles.authority.write(|vehicles| {
            vehicles.prepare_pads(hulls);
            // Reservations have two kinds per candidate/owner pair. Their
            // native weak-reference reads are scalar and cannot invoke Core;
            // two snapshots cover the retained result and its next refresh.
            vehicles.prepare_reservations(self.registry.saturating_mul(self.characters).saturating_mul(2),2);
            vehicles.prepare_support(posts,self.support_keys,support_hubs,self.scopes);
        });
        self.ready=true;
    }
    /// Scheduler work is gameplay-visible LOD, so report its real counters
    /// beside boundary traffic instead of inferring work from phase calls.
    fn phase_counters(&mut self,dt:f64) {
        self.state.queries.roll_work();
        self.counters.phases=self.counters.phases.wrapping_add(1);
        self.counters.live_controllers=self.runtime.core.live.len() as u32;
        // Whole-phase diagnostics prove that the owned perception/target/fire
        // stages performed work without exporting per-controller snapshots.
        self.counters.targets=0;self.counters.combat_targets=0;self.counters.fire_requests=0;
        self.counters.candidates=0;self.counters.trackers=0;self.counters.scanned=0.;
        for &index in &self.runtime.core.live {
            let core=&self.runtime.core.controllers[index];
            self.counters.targets+=u32::from(core.target.is_some());
            self.counters.fire_requests+=u32::from(core.fire_a||core.fire_b);
            if let Some(row)=self.state.controllers.read_core(index) {
                self.counters.combat_targets+=u32::from(row.target.is_some());
                if let Some(perception)=&row.perception {
                    self.counters.candidates+=u32::from(perception.candidate.is_some());self.counters.scanned+=perception.last_scan_count;
                }
            }
            if let Some(agent)=self.state.agents.get_core(index) {self.counters.trackers+=u32::from(agent.tracker().target.is_some());}
        }
        self.counters.considered+=self.runtime.core.scheduler.stats.considered;
        self.counters.serviced+=self.runtime.core.scheduler.stats.serviced;
        self.counters.skipped+=self.runtime.core.scheduler.stats.skipped;
        self.counters.scheduler_ticks=self.runtime.core.scheduler.counter;
        self.counters.step_dt=dt;self.counters.time=self.facts.time;
    }

    pub(crate) fn character_capacity(&self) -> usize { self.characters }
    pub fn ready(&self)->bool {self.ready}
}

/// The phase borrows each canonical owner once. Geometry and lifecycle
/// services may loan them onward only after the current row read ends.
pub struct Owners<'a,C:super::weapons::Changes+?Sized,M:super::arsenals::Mounted> {

    pub w:&'a mut crate::world::owner::World,

    pub buildings:&'a dyn super::rows::BuildingOwner,
    pub characters:&'a mut dyn super::roster::CharacterOwner,
    pub changes:&'a mut C,
    pub mounted:&'a mut M,
    pub definitions:&'a crate::combat::defs::WeaponDefs,
}
impl Battle {
    pub fn with_world<C:super::weapons::Changes+?Sized,M:super::arsenals::Mounted,S:super::world::Services<C,M>,R>(
        &mut self,owners:Owners<'_,C,M>,services:&mut S,facts:&super::world::Facts,
        run:impl FnOnce(&mut Runtime,&mut super::world::World<'_,'_,C,M,S>)->R)->R {
        assert!(self.ready,"activate native AI content before entering a world scope");
        let mut random=self.runtime.random.share();
        let mut rows=super::rows::Rows { w:owners.w,buildings:owners.buildings,
            characters:owners.characters,state:&mut self.state,changes:owners.changes,mounted:owners.mounted,definitions:owners.definitions};
        let mut world=super::world::World {rows:&mut rows,random:&mut random,combat:&mut self.combat,
            services,settings:&self.settings,facts};
        run(&mut self.runtime,&mut world)
    }
    /// The single AI phase boundary observes cameras once, then runs the
    /// original decide/execute, mounted aim, decay and Enhanced tail order.
    pub fn phase<C:super::weapons::Changes+?Sized,M:super::arsenals::Mounted,S:super::world::Services<C,M>>(
        &mut self,owners:Owners<'_,C,M>,services:&mut S,facts:&super::world::Facts,
        input:&crate::gen::AiPhaseFacts,cameras:&[crate::gen::AiPhaseCamera]) {
        self.state.phase_facts(input,cameras);
        // LOD and controller input observe one boundary. Other callers may
        // retain a Facts value across phases; its old camera flags must not
        // override the freshly captured scheduler input.
        let facts=super::world::Facts {time:facts.time,paused:facts.paused,network_views:input.network_views,
            lod_disabled:input.lod_disabled,network_secondary:facts.network_secondary};
        self.facts=facts;
        self.with_world(owners,services,&facts,|runtime,world|runtime.phase(world,input.dt));
        self.phase_counters(input.dt);
        self.counters.input_words=self.counters.input_words.wrapping_add((crate::gen::AiPhaseFacts::WORDS+cameras.len()*crate::gen::AiPhaseCamera::WORDS) as u32);
        let draws=self.runtime.random.draw_counts();
        self.counters.draws_a=draws[0] as u32;self.counters.draws_b=draws[1] as u32;self.counters.draws_c=draws[2] as u32;
    }
}

// The services type specializes helper commands, inputs and item ownership for
// the whole scope, including nested callbacks on the same Core.
macro_rules! with_map_services {
    ($battle:ident, $swbf2:expr, |$context:ident| $body:block) => {{
        let context = super::host::Context { time: $battle.facts.time,
            follow_far: $battle.runtime.core.follow_radii().1, stream_a: $battle.stream_a,
            vehicles: $battle.vehicles.clone(), voice: &$battle.voices, items: &$battle.item_owners };
        if $swbf2 {
            let $context = super::host::Context { items: super::publication::Swbf2Items(context.items),
                time: context.time, follow_far: context.follow_far, stream_a: context.stream_a,
                vehicles: context.vehicles, voice: context.voice };
            $body
        } else {
            let $context = context;
            $body
        }
    }};
}

impl Battle {
    /// One native scope spans the enclosing unit, seat or battle operation.
    /// Every recursive callback receives this same Core, memory and generators.
    pub(super) fn scoped_callbacks<const SWBF2: bool>(&mut self, w: &mut crate::world::owner::World,
        recon: &mut crate::recon::Authority, queries: &mut crate::battle::live::Queries,
        run: &mut super::scopes::Callback<'_>) {
        assert!(self.ready,"prepare native AI before its lifecycle callbacks");
        with_map_services!(self, SWBF2, |context| {
        let mut scope=super::callbacks::Scope {core:&mut self.runtime.core,state:&mut self.state,
            random:&mut self.runtime.random,combat:&mut self.combat,settings:&self.settings,facts:&self.facts,factory:&context};
        run(w,crate::units::f3::WorldServices {ai:Some(&mut scope),recon,queries})
        })
    }
    /// createAI attaches the completed initial roster in insertion order,
    /// after spawning.begin and service binding. Early spawn hooks must not
    /// consume those draws while the initial roster is still being built.
    pub(super) fn scoped_attach<const SWBF2: bool>(&mut self,w:&mut crate::world::owner::World,recon:&mut crate::recon::Authority,queries:&mut crate::battle::live::Queries) {
        assert!(self.ready,"activate native AI before attaching its roster");
        use super::callbacks::Factory;
        with_map_services!(self, SWBF2, |context| {
        let mut services=context.services(recon,queries);let mut random=self.runtime.random.share();
        super::live::with_rows(w,&mut self.state,|rows| {
            let mut world=super::world::World {rows,random:&mut random,combat:&mut self.combat,services:&mut services,settings:&self.settings,facts:&self.facts};
            for index in 0..self.runtime.core.character_count {self.runtime.attach(&mut world,index);}
        });

        })
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn scoped_phase<const SWBF2: bool, const GOALS: bool>(&mut self,w:&mut crate::world::owner::World,recon:&mut crate::recon::Authority,queries:&mut crate::battle::live::Queries,
        facts:&super::world::Facts,input:&crate::gen::AiPhaseFacts,cameras:&[crate::gen::AiPhaseCamera],journal:&crate::gen::AiJournalInput)->Result<(),super::events::Invalid> {
        assert!(self.ready,"prepare native AI before its phase");
        self.state.import_journal(journal)?;
        if SWBF2 {
            let swbf2 = self.state.navigation.nav.swbf2.as_mut().unwrap();
            swbf2.begin_tick(input.tick as u32);
            let hold = swbf2.drop_holder().is_some();
            w.ai.begin_rays(input.tick);
            if let Some(probe) = &mut w.ai.ground_probe { probe.begin_tick(input.tick as u32); }
            w.ai.hold_drop_rays(input.tick, hold);
        }
        self.state.phase_facts(input,cameras);
        self.facts=super::world::Facts {time:facts.time,paused:facts.paused,network_views:input.network_views,lod_disabled:input.lod_disabled,network_secondary:facts.network_secondary};
        with_map_services!(self, SWBF2, |context| {
        let mut services=super::host::Scope::<_,_,GOALS> {context:&context,recon,queries};let mut random=self.runtime.random.share();
        super::live::with_rows(w,&mut self.state,|rows| {
            if SWBF2 {
                let state = &mut *rows.state;
                state.navigation.resume_walks(rows.w, &state.nav_classes, &mut random, &mut services);
            }
            let mut world=super::world::World {rows,random:&mut random,combat:&mut self.combat,services:&mut services,settings:&self.settings,facts:&self.facts};
            if SWBF2 && !self.facts.paused { world.notice_disguises(); }
            self.runtime.phase(&mut world,input.dt);
            if world.rows.state.navigation.nav.swbf2.is_some() && self.runtime.core.options.bind.combat && !self.facts.paused {
                world.step_human_aim_miss(input.dt);
                // Whether the tick's own work (scans, heard steps, orders) already made the room of the checks that
                // wait for it: only then may a check that waited go past it.
                let full = world.rows.state.queries.work.get()[0] >= crate::ai::combat::enhanced::QUERY_ROOM;
                world.settle_end_of_tick(full);
            }
        });

        });
        self.phase_counters(input.dt);
        self.counters.input_words=self.counters.input_words.wrapping_add((crate::gen::AiPhaseHeader::WORDS+cameras.len()*crate::gen::AiPhaseCamera::WORDS
            +journal.records.len()*crate::gen::AiJournalEvent::WORDS) as u32);
        let draws=self.runtime.random.draw_counts();
        self.counters.draws_a=draws[0] as u32;self.counters.draws_b=draws[1] as u32;self.counters.draws_c=draws[2] as u32;
        Ok(())
    }
}

impl Battle {
    /// Danger warnings stay after battle and targeting, rather than joining
    /// the earlier decide/execute boundary or the projectile flight callback.
    pub(super) fn scoped_dangers<const SWBF2: bool>(&mut self,w:&mut crate::world::owner::World,recon:&mut crate::recon::Authority,queries:&mut crate::battle::live::Queries) {
        if !self.runtime.core.options.bind.combat {return;}
        use super::callbacks::Factory;
        with_map_services!(self, SWBF2, |context| {
        let mut services=context.services(recon,queries);let mut random=self.runtime.random.share();
        super::live::with_rows(w,&mut self.state,|rows| {
            let viewpoint=crate::units::f3::viewpoint_in(&rows.w.units);
            let mut world=super::world::World {rows,random:&mut random,combat:&mut self.combat,services:&mut services,settings:&self.settings,facts:&self.facts};
            world.grenade_dangers(&mut self.runtime.core,||Some(viewpoint));
        });

        });
        self.record_danger_phase();
    }
    pub fn record_danger_phase(&mut self) {
        if !self.runtime.core.options.bind.combat {return;}
        self.counters.danger_phases=self.counters.danger_phases.wrapping_add(1);
        let draws=self.runtime.random.draw_counts();
        self.counters.draws_a=draws[0] as u32;self.counters.draws_b=draws[1] as u32;self.counters.draws_c=draws[2] as u32;
    }
}

impl Battle {
    /// playerCommand observes the current Character and sends one ordered
    /// command through the same squad, voice and shared-generator services.
    pub(super) fn scoped_command<const SWBF2: bool>(&mut self,w:&mut crate::world::owner::World,recon:&mut crate::recon::Authority,queries:&mut crate::battle::live::Queries,input:&crate::gen::AiPlayerCommand)->bool {
        use super::callbacks::Factory;
        if crate::battle::f4_core::resolve_character_in(&mut w.battle,&w.sim.store,&input.character).is_none() {return false;}
        self.facts.time=input.time;
        with_map_services!(self, SWBF2, |context| {
        let mut services=context.services(recon,queries);let mut random=self.runtime.random.share();
        let result=super::live::with_rows(w,&mut self.state,|rows| {
            let Some(reference)=rows.characters.resolve(row_context!(rows),&input.character) else{return false};
            let Some(character)=rows.state.roster.index(row_context!(rows),rows.characters,reference) else{return false};
            let mut world=super::world::World {rows,random:&mut random,combat:&mut self.combat,services:&mut services,settings:&self.settings,facts:&self.facts};
            self.runtime.core.player_command(&mut world,character,input.kind);true
        });
        result
        })
    }
}
