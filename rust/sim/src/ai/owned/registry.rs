//! AI registry queries use F3's ordered broadphase and lazy native spheres.
//! Scratch buffers are reserved at construction and returned across reentry.
use crate::{gen::{Member,Store,Unit},store::DefId,units::world::UnitsWorld};
use super::{scratch::{Pool,List},population::Recruitment};
use crate::ai::{nav::math::Vec3,control::world::TeamTable};

pub trait TargetTeams {fn team(&self,member:Member)->f64;}
pub struct Queries {
    members:Pool<Member>,
    objects:Pool<crate::ai::combat::world::Obj>,
    targets:Vec<Option<(Member,crate::ai::combat::world::Obj)>>,
    masks:Vec<Option<f64>>,
    reverse:Vec<Option<(crate::ai::combat::world::Obj,Member)>>,
    /// Observation only (cost): live registry queries and the members they returned, this tick, the most in one
    /// tick, and all (calls, members for each).
    pub work:std::cell::Cell<[u32;6]>,
    /// Observation only: all live queries by filter kind (hostile, not neutral, ally or neutral, ally, except, except two).
    pub by_kind:std::cell::Cell<[u32;6]>,
    /// Observation only: the most queries a tick made before the Enhanced 2005 check pass (the scans' peak).
    pub scans_peak:std::cell::Cell<u32>,
}
impl Queries {
    pub fn new(capacity:usize,depth:usize)->Self {Self {members:Pool::new(depth,capacity),objects:Pool::new(depth,capacity),targets:vec![None;capacity],masks:Vec::new(),reverse:vec![None;capacity],work:std::cell::Cell::new([0;6]),by_kind:std::cell::Cell::new([0;6]),scans_peak:std::cell::Cell::new(0)}}
    /// Starts a tick of the cost counters.
    pub fn roll_work(&self) {
        let mut k=self.work.get();
        k[2]=k[2].max(k[0]);k[3]=k[3].max(k[1]);k[0]=0;k[1]=0;
        self.work.set(k);
    }
    /// Bind F2/F4 target identities at construction. Registry ids and hull
    /// slab slots are independent; retaining the full member rejects reuse.
    pub fn target(&mut self,member:Member,obj:crate::ai::combat::world::Obj) {
        assert!(!matches!(member,Member::Unit(_)),"unit identities resolve directly");
        let id=crate::units::registry::target_id(member) as usize;
        if self.targets.len()<=id {self.targets.resize(id+1,None);}
        self.targets[id]=Some((member,obj));
        let slot=obj as u32 as usize;
        if self.reverse.len()<=slot {self.reverse.resize(slot+1,None);}
        self.reverse[slot]=Some((obj,member));
    }
    pub fn object(&self,entities:&super::entities::Entities,member:Member)->Option<crate::ai::combat::world::Obj> {
        match member {
            Member::Unit(r)=>entities.find(super::entities::Entity::Unit(r)),
            _=>self.targets.get(crate::units::registry::target_id(member) as usize).copied().flatten()
                .filter(|(current,obj)|*current==member&&entities.get(*obj).is_some()).map(|(_,obj)|obj),
        }
    }
    /// Reverse the prepared registry binding for native LOS and target locks.
    /// The full object token and current member both reject replacement, even
    /// when a stale holder still has the registry id's earlier object token.
    pub fn member(&self,entities:&super::entities::Entities,obj:crate::ai::combat::world::Obj)->Option<Member> {
        if let super::entities::Entity::Unit(r)=entities.get(obj)? {return Some(Member::Unit(r));}
        let (current,member)=self.reverse.get(obj as u32 as usize).copied().flatten()?;
        let id=crate::units::registry::target_id(member) as usize;
        (current==obj&&self.targets.get(id).copied().flatten()==Some((member,obj))).then_some(member)
    }
    pub fn objects(&self)->List<crate::ai::combat::world::Obj> {self.objects.take()}
    /// Combat and danger scans share the registry's original lazy sphere
    /// point and ordering. Relation filtering happens after the sphere query.
    pub fn query(&self,store:&mut Store,world:&mut dyn UnitsWorld,targets:&dyn TargetTeams,
        entities:&super::entities::Entities,center:&three::Vector3,radius:f64,
        filter:&mut dyn FnMut(crate::ai::combat::world::Obj,f64)->bool)->List<crate::ai::combat::world::Obj> {
        self.query_world(&mut Borrowed {store,world,targets},entities,center,radius,filter)
    }
    pub fn query_world(&self,world:&mut impl World,entities:&super::entities::Entities,
        center:&three::Vector3,radius:f64,filter:&mut dyn FnMut(crate::ai::combat::world::Obj,f64)->bool)->List<crate::ai::combat::world::Obj> {
        self.query_with_context(world,entities,center,radius,&mut |_,obj,team|filter(obj,team))
    }
    fn query_with_context<W:World>(&self,world:&mut W,entities:&super::entities::Entities,
        center:&three::Vector3,radius:f64,filter:&mut dyn FnMut(&W,crate::ai::combat::world::Obj,f64)->bool)->List<crate::ai::combat::world::Obj> {
        let mut out=self.objects();let mut at=0;
        while at<world.len() {
            let member=world.member(at);at+=1;
            if !world.alive(member) {continue;}
            let sphere=world.sphere(member);let reach=radius+sphere.radius;
            if crate::units::shapes::v3(sphere.center).distance_to_squared(center)>reach*reach {continue;}
            let obj=self.object(entities,member).expect("prepared native AI registry identity");
            let team=world.team(member);
            if filter(world,obj,team) {out.push_reserved(obj);}
        }
        out
    }
    pub fn living(&self,store:&Store,world:&mut dyn UnitsWorld,entities:&super::entities::Entities)->List<crate::ai::combat::world::Obj> {
        let mut out=self.objects();
        for &member in &store.units.list {
            let alive=match member {Member::Unit(r)=>store.unit.get(r).is_some_and(|u|u.alive),_=>world.target_alive(crate::units::registry::target_id(member))};
            if alive {out.push_reserved(self.object(entities,member).expect("prepared living AI identity"));}
        }
        out
    }
    pub fn living_world(&self,world:&mut impl World,entities:&super::entities::Entities)->List<crate::ai::combat::world::Obj> {
        let mut out=self.objects();let mut at=0;
        while at<world.len() {
            let member=world.member(at);at+=1;
            if world.alive(member) {out.push_reserved(self.object(entities,member).expect("prepared living AI identity"));}
        }
        out
    }

    pub fn class(&mut self,class:DefId,mask:f64) {
        let i=class.0 as usize;if self.masks.len()<=i {self.masks.resize(i+1,None);}
        self.masks[i]=Some(mask);
    }
    pub fn bind<'a>(&'a self,world:&'a mut dyn UnitsWorld,targets:&'a dyn TargetTeams)->Registry<'a> {Registry {queries:self,world,targets}}
}
pub struct Registry<'a> {queries:&'a Queries,world:&'a mut dyn UnitsWorld,targets:&'a dyn TargetTeams}
impl Recruitment for Registry<'_> {
    fn query(&mut self,store:&mut Store,center:Vec3,radius:f64,team:f64,teams:&TeamTable)->List<Member> {
        let mut out=self.queries.members.take();
        assert!(out.capacity()>=store.units.list.len(),"registry growth must reserve AI query capacity");
        let targets=self.targets;
        store.units.query_with(&mut store.unit,&three::Vector3::new(center.x,center.y,center.z),radius,&mut out,
            &mut |member,unit,_|teams.relation(team,unit.map(|u|u.team).unwrap_or_else(||targets.team(member)))>0.,self.world);
        out
    }
    fn mask(&self,unit:&Unit)->f64 {self.queries.masks[unit.class_def.0 as usize].expect("prepared AI unit traversal")}
}
/// Short observations permit native pose/target readers to loan their owners
/// without retaining a mutable Store reference across the geometry call.
pub trait World {
    fn len(&self)->usize;
    fn member(&self,index:usize)->Member;
    fn alive(&mut self,member:Member)->bool;
    fn sphere(&mut self,member:Member)->crate::gen::Bounds;
    fn team(&self,member:Member)->f64;
}
struct Borrowed<'a> {store:&'a mut Store,world:&'a mut dyn UnitsWorld,targets:&'a dyn TargetTeams}
impl World for Borrowed<'_> {
    fn len(&self)->usize {self.store.units.list.len()}
    fn member(&self,index:usize)->Member {self.store.units.list[index]}
    fn alive(&mut self,member:Member)->bool {match member {
        Member::Unit(r)=>self.store.unit.get(r).is_some_and(|u|u.alive),
        _=>self.world.target_alive(crate::units::registry::target_id(member)),
    }}
    fn sphere(&mut self,member:Member)->crate::gen::Bounds {match member {
        Member::Unit(r)=>self.store.unit.get_mut(r).unwrap().sphere(r.slot,self.world),
        _=>self.world.target_sphere(crate::units::registry::target_id(member)),
    }}
    fn team(&self,member:Member)->f64 {match member {Member::Unit(r)=>self.store.unit.get(r).unwrap().team,_=>self.targets.team(member)}}
}

pub struct F3<'a> {w:&'a mut crate::world::owner::World}

impl World for F3<'_> {
    fn len(&self)->usize {self.w.sim.store.units.list.len()}
    fn member(&self,index:usize)->Member {self.w.sim.store.units.list[index]}
    fn alive(&mut self,member:Member)->bool {match member {
        Member::Unit(r)=>self.w.sim.store.unit.get(r).is_some_and(|u|u.alive),
        _=>crate::units::f3::target_in(self.w,crate::units::registry::target_id(member)).is_some_and(|t|t.alive),
    }}
    fn sphere(&mut self,member:Member)->crate::gen::Bounds {match member {
        Member::Unit(r)=>{let (center,radius)=crate::units::f3_sensors::unit_sphere_in(self.w,r);crate::gen::Bounds {center,radius}},
        _=>{let t=crate::units::f3::target_in(self.w,crate::units::registry::target_id(member)).expect("current native registry target");crate::gen::Bounds {center:t.bounds.center,radius:t.bounds.radius}},
    }}
    fn team(&self,member:Member)->f64 {match member {
        Member::Unit(r)=>self.w.sim.store.unit.get(r).unwrap().team,
        _=>crate::units::f3::prepared_target_in(&self.w.units,crate::units::registry::target_id(member)).expect("current native registry target").team,
    }}
}

impl Queries {
    pub fn query_live(&self,w:&mut crate::world::owner::World,entities:&super::entities::Entities,center:&three::Vector3,radius:f64,
        filter:crate::ai::combat::world::QueryFilter)->List<crate::ai::combat::world::Obj> {
        let found=self.query_with_context(&mut F3 {w},entities,center,radius,
            &mut |world,obj,team|filter.keeps(obj,team,&mut |a,b|crate::units::f3::relation_in(&world.w.units,a,b)));
        let mut k=self.work.get();
        let n=u32::try_from(found.len()).unwrap_or(u32::MAX);
        k[0]=k[0].saturating_add(1);k[1]=k[1].saturating_add(n);k[4]=k[4].saturating_add(1);k[5]=k[5].saturating_add(n);
        self.work.set(k);
        use crate::ai::combat::world::QueryFilter as Q;
        let kind=match filter {Q::Hostile {..}=>0,Q::NotNeutral {..}=>1,Q::AllyOrNeutral {..}=>2,Q::Ally {..}=>3,Q::Except {..}=>4,Q::ExceptTwo {..}=>5};
        let mut by=self.by_kind.get();
        by[kind]=by[kind].saturating_add(1);
        self.by_kind.set(by);
        found
    }
    pub fn living_live(&self,w:&mut crate::world::owner::World,entities:&super::entities::Entities)->List<crate::ai::combat::world::Obj> {
        self.living_world(&mut F3 {w},entities)
    }
}
