//! Game.los: collision first, then the ordered unit registry. Prepared body
//! identities belong to authored props; a rider's current holder is resolved
//! from the seat slab at the query, rather than cached with the controller.

use super::{entities::{Entities,Entity},registry::Queries,seats::{Controls,Source}};
use crate::{gen::{Body,Member,SeatLease,Store},store::Ref};
use crate::ai::combat::world::Obj;
use three::Vector3;

macro_rules! sight_store {($w:expr,$s:expr)=>{&($w).sim.store};}

macro_rules! sight_seats {($w:expr,$s:expr)=>{crate::vehicles::module::f2::live_seats::seats_ref(&($w).fleet)};}

macro_rules! sight_call {($o:expr,$method:ident,$w:expr,$store:expr,$seats:expr,$($a:expr),* $(,)?)=>{($o).$method($w,$($a),*)};}

pub struct Sight {bodies:Vec<Option<(Obj,Ref<Body>)>>}
impl Sight {
    pub fn new(capacity:usize)->Self {Self {bodies:vec![None;capacity]}}
    /// Built-body identity is retained even while a prop shows its wreck.
    /// Collision enablement remains with F4 and is never copied here.
    pub fn prepare(&mut self,obj:Obj,body:Ref<Body>) {
        let slot=obj as u32 as usize;
        if self.bodies.len()<=slot {self.bodies.resize(slot+1,None);}
        self.bodies[slot]=Some((obj,body));
    }
    fn authored(&self,entities:&Entities,entity:Entity)->Option<Ref<Body>> {
        let obj=entities.find(entity)?;let (current,body)=self.bodies.get(obj as u32 as usize).copied().flatten()?;
        (current==obj).then_some(body)
    }
    fn lease(&self,store:&Store,entities:&Entities,lease:Ref<SeatLease>)->Option<Ref<Body>> {
        let l=store.seat_lease.get(lease)?;
        if let Some(hull)=l.vehicle {return Some(store.vehicle.get(hull)?.body);}
        self.authored(entities,Entity::Turret(l.turret?))
    }
    pub fn body(&self,store:&Store,entities:&Entities,controls:&Controls,obj:Obj)->Option<Ref<Body>> {
        match entities.get(obj)? {
            Entity::Unit(r)=>self.lease(store,entities,store.unit.get(r)?.seat?),
            Entity::Control(r)=>match controls.read(r)?.source {
                Source::Hull(r,_)=>Some(store.vehicle.get(r)?.body),
                Source::Turret(r,_)=>self.authored(entities,Entity::Turret(r)),
            },
            Entity::Hull(r)|Entity::HullEntry(r)=>Some(store.vehicle.get(r)?.body),
            Entity::Turret(r)|Entity::TurretEntry(r)|Entity::TurretService(r)=>self.authored(entities,Entity::Turret(r)),
            Entity::Building(r)|Entity::BuildingService(r)|Entity::ObjectiveEntry(r)=>self.authored(entities,Entity::Building(r)),
            _=>None,
        }
    }
    pub fn los(&self, w:&mut crate::world::owner::World,entities:&Entities,controls:&Controls,queries:&Queries,
        world:&mut impl World,from:&Vector3,to:&Vector3,a:Option<Obj>,b:Option<Obj>)->bool {
        let mut direction=Vector3::default();direction.sub_vectors(to,from);let span=direction.length();
        if span<1e-6 {return true;}
        direction.divide_scalar(span);
        let first=a.and_then(|o|self.body(sight_store!(w,store),entities,controls,o).or_else(||craft(w,entities,o)));
        if let Some(hit)=sight_call!(world,cast,w,store,seats,from,&direction,span,first) {
            let second=b.and_then(|o|self.body(sight_store!(w,store),entities,controls,o).or_else(||craft(w,entities,o)));
            if second.is_none()||hit!=second {return false;}
        }
        let mut excluded=[Member::Unit(Ref::new(0,0));2];let mut count=0;
        for obj in [a,b].into_iter().flatten() {
            if let Some(member)=queries.member(entities,obj) {excluded[count]=member;count+=1;}
        }
        !sight_call!(world,raycast,w,store,seats,from,&direction,span,&excluded[..count])
    }
}
/// 2005 space battles only: the body of the craft a unit is aboard.
fn craft(w:&crate::world::owner::World,entities:&Entities,obj:Obj)->Option<Ref<Body>> {
    w.space.as_ref()?;
    let Entity::Unit(r)=entities.get(obj)? else {return None};
    crate::space::craft_body_in(w,r)
}
pub trait World {
    /// Some(None) is a terrain hit; None is a clear collision segment.
    fn cast(&mut self, w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,ignore:Option<Ref<Body>>)->Option<Option<Ref<Body>>>;
    fn raycast(&mut self, w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,exclude:&[Member])->bool;
}
/// clearAbove uses the game's LOS service: ignore the rider's hull
/// collision body and its own registry member, then test the full 40 m span.
/// Owners are lent explicitly so lazy F3 shape reads cannot reacquire them.
pub fn clear_above(w: &mut crate::world::owner::World, world: &mut impl World, from: &Vector3, unit: &crate::gen::AiLifeHandle) -> bool {
    if unit.unit(sight_store!(w, store)).is_none() {
        return false;
    }
    clear_above_unit(w, world, from, Ref::new(unit.slot, unit.generation))
}

/// The collision body of the hull, gun or craft a unit is aboard.
pub(crate) fn ridden_body(w: &crate::world::owner::World, reference: Ref<crate::gen::Unit>) -> Option<Ref<Body>> {
    let lease = sight_store!(w, store).unit.get(reference)?.seat.and_then(|r| sight_store!(w, store).seat_lease.get(r));
    lease
        .and_then(|l| {
            if let Some(hull) = l.vehicle {
                sight_store!(w, store).vehicle.get(hull).map(|h| h.body)
            } else {
                l.turret
                    .and_then(|r| sight_seats!(w, seats).crews.turrets.iter().find(|t| t.turret == r))
                    .and_then(|t| t.desc.body)
            }
        })
        .or_else(|| w.space.as_ref().and_then(|_| crate::space::craft_body_in(w, reference)))
}

pub fn clear_above_unit(w: &mut crate::world::owner::World, world: &mut impl World, from: &Vector3, reference: Ref<crate::gen::Unit>) -> bool {
    if sight_store!(w, store).unit.get(reference).is_none() {
        return false;
    }
    let ignore = ridden_body(w, reference);
    let direction = Vector3::new(0., 1., 0.);
    if sight_call!(world, cast, w, store, seats, from, &direction, 40., ignore).is_some() {
        return false;
    }
    !sight_call!(world, raycast, w, store, seats, from, &direction, 40., &[Member::Unit(reference)])
}

pub struct F3;

/// Use the cast that clears the shot. Sight rejects other bodies and terrain.
/// With no body hit the aim point stands.
pub struct Impact(pub Vector3);
impl World for Impact {
    fn cast(&mut self,w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,ignore:Option<Ref<Body>>)->Option<Option<Ref<Body>>> {
        let hit=cast_hit(w,from,direction,span,ignore)?;
        // Match ordnance::impact_at: the blast starts just outside the surface.
        let [x,y,z]=crate::ordnance::math::add_scaled(hit.point,hit.normal,0.2);
        self.0=Vector3::new(x,y,z);
        Some(hit.body)
    }
    fn raycast(&mut self,w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,exclude:&[Member])->bool {
        F3.raycast(w,from,direction,span,exclude)
    }
}
fn cast_hit(w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,ignore:Option<Ref<Body>>)->Option<crate::ordnance::world::Hit> {
    crate::units::native::ordnance_cast_in(w,crate::units::f3::collision_world_in(&w.units),
        [from.x,from.y,from.z],[direction.x,direction.y,direction.z],span,ignore,false,false)
}

impl World for F3 {
    fn cast(&mut self,w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,ignore:Option<Ref<Body>>)->Option<Option<Ref<Body>>> {
        cast_hit(w,from,direction,span,ignore).map(|hit|hit.body)
    }
    fn raycast(&mut self,w:&mut crate::world::owner::World,from:&Vector3,direction:&Vector3,span:f64,exclude:&[Member])->bool {
        crate::units::f3::raycast_in(w,[from.x,from.y,from.z],[direction.x,direction.y,direction.z],span,
                crate::units::registry::Exclude::Many(exclude),false,false).is_some()
    }
}
