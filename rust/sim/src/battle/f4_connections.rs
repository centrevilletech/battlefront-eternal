//! MultiplayerWorld's retained connection spawn state. Mailboxes remain at
//! the input boundary; eligibility, body realization and dead-body clocks
//! read canonical Characters and Units before Game.step begins.
pub(crate) mod mission;
use crate::world::owner::World as Root;
use super::owner::BattleOwner;
use crate::{gen::*,store::{block::Block,Ref},units::f3};

// `mission`: the player whose deployments a scripted battle decides.
struct Entry {handle:F4Handle,ordinal:f64,view:F4ConnectionView,mission:Option<u32>}
pub(super) struct State {local_mission:Option<Ref<Character>>,rows:Vec<Option<Entry>>,output:Block,result:F4ConnectionView}
impl State {
    fn publish(&mut self)->&[f64] {
        self.output.begin(1,F4ConnectionView::WORDS);
        let (row,heap)=self.output.row(0);self.result.put(row,heap);
        self.output.finish();&self.output.words
    }
}
pub(crate) fn reset(battle: &mut BattleOwner){{battle.connections=None;}}
fn state(battle: &mut BattleOwner)->&mut State {battle.connections.as_mut().expect("connection owner prepared")}
pub fn f4_connections_init_in(w: &mut Root, capacity:u32) {
    let outer=f3::external_in(w);
    let human=&mut w.sim.store.human_spawn;human.auto=None;human.pending=None;human.spawned_once=true;
    super::f4_core::mark_tail_in(&mut w.battle, &w.sim.store);
    let mut output=Block::default();output.words.reserve(crate::store::block::HEADER+F4ConnectionView::WORDS);
    {w.battle.connections=Some(State{local_mission:None,rows:(0..capacity).map(|_|None).collect(),output,result:F4ConnectionView::default()});}
    outer.finish(w, true);
}
/// attachedPlayers qualifies the connection, not merely a recycled roster
/// index. A released Character's old link facts cannot mark its bot reuse as
/// a human while the next transport publication is still queued.
pub(crate) fn wire_character_in(battle: &BattleOwner, store: &Store, handle: &F4Handle) -> Option<crate::store::Ref<Character>> {
    let reference = super::f4_core::resolve_character_ref(battle, store, handle)?;
    let rows = battle.connections.as_ref().expect("prepared connections"); let entry = rows.rows.get(reference.slot as usize)?.as_ref()?;
    (entry.handle == *handle).then_some(reference)
}
/// The connection owns its retained dead/unspawned body and spawn phase.
/// A Character's current bot body is not a substitute after disconnection.
pub(crate) fn wire_view_in<'w>(battle: &'w BattleOwner, store: &Store, handle: &F4Handle) -> Option<&'w F4ConnectionView> {
    let reference = wire_character_in(battle, store, handle)?;
    battle.connections.as_ref().expect("prepared connections").view(reference)
}

/// A successful team trade keeps the same player's connection and dead body.
/// Only its owned command life advances; retired external handles stay stale.
pub(crate) fn reassign_in(
    battle: &mut BattleOwner,
    store: &Store,
    previous: &F4Handle,
    next: &F4Handle,
) {
    let reference = super::f4_core::resolve_character_ref(battle, store, next)
        .expect("accepted roster team transfer");
    assert_eq!(
        (previous.slot, previous.generation),
        (next.slot, next.generation)
    );
    let entry = state(battle).rows[reference.slot as usize]
        .as_mut()
        .expect("connected player team transfer");
    assert_eq!(entry.handle, *previous);
    entry.handle = next.clone();
}

fn spawn(w: &mut Root, entry:&mut Entry,character:Ref<Character>,class:Option<crate::store::StrId>,post:Option<crate::store::StrId>,services:f3::WorldServices<'_>)->bool {
    spawn_placed(w, entry, character, class, post, None, services)
}
fn spawn_placed(w: &mut Root, entry:&mut Entry,character:Ref<Character>,class:Option<crate::store::StrId>,post:Option<crate::store::StrId>,placed:Option<[f64;4]>,services:f3::WorldServices<'_>)->bool {
    if entry.mission.is_some() {
        let asked = mission::request(w, entry, character, class, post);
        if asked { w.battle.held_choice.retain(|&c| c != character); }
        return asked;
    }
    if w.sim.store.battle.game_over {return false;}
    if w.has_mission() && entry.view.spawned_once {
        let exhausted = w.sim.store.character.get(character)
            .is_some_and(|c| w.sim.store.battle.reinforcements.at(c.team) == Some(0.0));
        if w.sim.store.battle.over || exhausted { return false; }
    }
    if entry.view.unit.and_then(|r|w.sim.store.unit.get(r)).is_some_and(|u|!u.alive && u.dead_time+1e-6<4.) {return false;}
    let Some(class)=class.or(entry.view.class_name) else{return false};
    let Some((unit,post))=super::f4_tail::connection_spawn(w, character,entry.view.unit,class,post,entry.ordinal,placed,services) else{return false};
    w.battle.held_choice.retain(|&c| c != character);
    entry.view.unit=Some(unit);entry.view.class_name=Some(class);entry.view.post=Some(post);
    entry.view.phase=HumanPhase::Alive;entry.view.spawned_once=true;true
}
pub fn f4_connection_command_in(w: &mut Root)-> Option<&[f64]> {
    let (row,heap)=w.sim.calls.args();let input=F4ConnectionCommand::take(row,heap);
    super::f4_live::count_external(&mut w.battle, F4ConnectionCommand::WORDS);
    let character=super::f4_core::resolve(&mut w.battle, &w.sim.store,&input.target);
    let prepared = {
        let owner=state(&mut w.battle);owner.result.accepted=false;
        character.and_then(|character| {
            // Refuse rows beyond the retained connection capacity.
            let index=character.slot as usize;
            if index>=owner.rows.len() { return None; }
            if input.op==F4ConnectionOp::Admit {
                owner.rows[index]=Some(Entry{handle:input.target.clone(),ordinal:input.ordinal,view:F4ConnectionView{class_name:input.class_name,..Default::default()},mission:None});
            }
            if !owner.rows[index].as_ref().is_some_and(|entry|entry.handle==input.target) { return None; }
            Some((character,index,owner.rows[index].take().unwrap()))
        })
    };
    let Some((character,index,mut entry))=prepared else {return Some(state(&mut w.battle).publish())};
    let outer=f3::external_in(w);
    f3::with_services_in(w, |w, services| {
        let mut services=services.expect("canonical connection body services");
        entry.view.accepted=match input.op {
            F4ConnectionOp::Admit=>true,
            F4ConnectionOp::Spawn=>spawn(w, &mut entry,character,input.class_name,input.post,services.reborrow()),
            F4ConnectionOp::Unspawn=>{
                if let Some(unit)=entry.view.unit {
                    f3::unspawn_native_in(w, unit);
                    let team=w.sim.store.character.get(character).unwrap().team;
                    if let Some(team)=w.sim.store.spawning.teams.iter_mut().find(|row|row.index==team) {team.living-=1.;}
                    entry.view.phase=HumanPhase::Unspawned;entry.view.spawned_once=false;entry.view.post=None;entry.view.dead_time=4.;
                }true
            },
            F4ConnectionOp::Team=>{
                if entry.mission.is_some() { mission::withdraw(w, character); }
                if let Some(unit)=entry.view.unit {
                    let team=w.sim.store.character.get(character).unwrap().team;
                    f3::with_owner_rows(w,|store,owner| {
                        let key=F3UnitKey::of(unit,store.unit.get(unit).unwrap());owner.team(store,&key,team).expect("current connection body");
                    });
                }true
            },
            F4ConnectionOp::State=>{
                if let Some(unit)=entry.view.unit {
                    f3::advance_removed_clock_in(w, unit,1./60.);
                    let u=w.sim.store.unit.get(unit).unwrap();
                    if !u.alive && input.auto_respawn && u.dead_time+1e-6>=4. && !w.battle.held_choice.contains(&character) {let post=entry.view.post;spawn(w, &mut entry,character,None,post,services.reborrow());}
                    let u=w.sim.store.unit.get(entry.view.unit.unwrap()).unwrap();
                    if !u.alive {
                        entry.view.phase=if !entry.view.spawned_once {HumanPhase::Unspawned} else if u.dead_time+1e-6>=4. {HumanPhase::Awaiting} else {HumanPhase::Dying};
                        entry.view.dead_time=u.dead_time;
                    }
                }true
            },
        };
        entry.view.ended=w.sim.store.battle.game_over;
        super::f4_core::mark_tail_in(&mut w.battle, &w.sim.store);
    });
    let result=entry.view.clone();
    state(&mut w.battle).rows[index]=Some(entry);
    outer.finish(w, true);
    let owner=state(&mut w.battle);owner.result=result;Some(owner.publish())
}

impl State {
    fn view(&self, reference: Ref<Character>) -> Option<&F4ConnectionView> {
        Some(&self.rows.get(reference.slot as usize)?.as_ref()?.view)
    }
}

#[cfg(test)]
pub(crate) fn set_test_unit(w: &mut Root, handle: &F4Handle, unit: Ref<Unit>) {
    let character = super::f4_core::resolve_character_ref(&w.battle, &w.sim.store, handle)
        .expect("resolved test character");
    let entry = state(&mut w.battle).rows[character.slot as usize]
        .as_mut()
        .expect("admitted test connection");
    entry.view.unit = Some(unit);
}


/// The body a connection (a network player, or a mission's own local player) holds for `character`.
pub(crate) fn body_of(battle: &super::owner::BattleOwner, character: Ref<Character>) -> Option<Ref<Unit>> {
    battle.connections.as_ref()?.view(character)?.unit
}

/// The character a 2005 Instant Action player plays through the mission's own connection.
pub(crate) fn local_mission(battle: &super::owner::BattleOwner) -> Option<Ref<Character>> {
    battle.connections.as_ref()?.local_mission
}

/// Whether `character` plays through a connection whose deployments a scripted (2005) battle decides.
pub(crate) fn plays_mission(battle: &BattleOwner, character: Ref<Character>) -> bool {
    battle.connections.as_ref().and_then(|s| s.rows.get(character.slot as usize)?.as_ref()).is_some_and(|e| e.mission.is_some())
}

/// A change of unit's new soldier for a 2005 connection player, made now as the battle's spawn makes one:
/// `class` at `post`, standing at `at` facing `yaw`. The spawn's own bookkeeping (the connection's view, the
/// spawn notice) is the native lifecycle's.
pub(crate) fn realize_now(w: &mut Root, character: Ref<Character>, class: crate::store::StrId, post: Ref<Post>, at: [f64; 3], yaw: f64,
    exact: bool) -> Option<Ref<Unit>> {
    use super::native_actions::Lifecycle;
    let local = super::f4_tail::local_body(&w.battle).map(|(unit, _)| unit);
    f3::with_services_in(w, |w, services| {
        let services = services?;
        // As the host's tail runs a server's players: by their connection, never as the local viewpoint.
        // `exact`: his feet at `at` itself; else set down from `at` as a spawn at the post is.
        let mut native = super::native_lifecycle::Native { local, character: None, exact: exact.then_some(at) };
        native.spawn(w, character, Some(class), SpawnPost::Post(post), at, Some(yaw), services)
    })
}

/// A change of unit's new soldier for a 2004 connection player, made now with `class` naming `post`, AT the old
/// soldier's place `at` (feet and facing): the connection's own spawn, so its view, the spawn notice and the hit
/// shapes are there from the start.
pub(crate) fn spawn_at(w: &mut Root, character: Ref<Character>, class: crate::store::StrId, post: crate::store::StrId, at: [f64; 4])
    -> Option<Ref<Unit>> {
    let index = character.slot as usize;
    let mut entry = state(&mut w.battle).rows.get_mut(index)?.take()?;
    let ours = super::f4_core::resolve(&mut w.battle, &w.sim.store, &entry.handle) == Some(character);
    let made = ours.then(|| f3::with_services_in(w, |w, services| {
        let services = services?;
        spawn_placed(w, &mut entry, character, Some(class), Some(post), Some(at), services).then_some(entry.view.unit).flatten()
    })).flatten();
    state(&mut w.battle).rows[index] = Some(entry);
    super::f4_core::mark_tail_in(&mut w.battle, &w.sim.store);
    made
}
