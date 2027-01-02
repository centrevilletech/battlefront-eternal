//! Synthetic vehicle-phase fixtures run without the retail game files.
use bfe_sim::vehicles::f2_seats as phase;

use bfe_sim::gen::*;
use bfe_sim::seats::bodies::soldier_mut;
use bfe_sim::seats::hulls::{HullSide, Vacate};
use bfe_sim::seats::lease::{SeatControl, SeatIntent};
use bfe_sim::seats::network::{SeatCommand, SeatKeys};
use bfe_sim::seats::turrets::{CrewWorld, Let, Shot, TurretRig, TurretSide};
use bfe_sim::seats::{Attacker as By, Hit, Holder, Reason, SeatWorld, Seating};
use bfe_sim::store::Ref;
use phase::{HullLife, Seats as Phase, UnitLife};
use three::{Matrix4, Vector3};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event { Board(u32), Move(u32, usize), Leave(u32, Reason), Kill(u32), Drop(u32) }
#[derive(Default)]
struct World {
    events: Vec<Event>,
    casts: usize,
    sights: Vec<(Option<Ref<Body>>, f64)>,
    overlaps: usize,
    // 0 clear floor, 1 no floor, 2 floor but every path out is blocked.
    collision: u8,
    controls: u32,
    reject_control: bool,
    kill_entries: usize,
    nested_destroy: Option<usize>,
    expected_empty: Option<Ref<Vehicle>>,
    // A wall across +z at this distance, the shots a held trigger gives, and those fired.
    wall: Option<f64>,
    crossing: bool,
    trigger: usize,
    fired: Vec<([f64; 3], [f64; 3])>,
}
impl World {
    fn wall(&self, p: &Vector3, d: &Vector3, far: f64) -> Option<Hit> {
        let distance = (self.wall? - p.z) / d.z;
        (0.0..=far).contains(&distance).then_some(Hit { point: *p, normal: Vector3::new(0.0, 0.0, -1.0), distance, body: None })
    }
}
impl SeatWorld for World {
    fn publish_hulls(&mut self, st: &mut Store, hulls: &mut bfe_sim::seats::hulls::Hulls) {
        for side in &hulls.hulls {
            let hull = st.vehicle.get(side.vehicle).unwrap();
            for (seat, view) in hull.seats.iter().zip(&hull.seat_leases) {
                if let Some(r) = seat.lease {
                    assert_eq!(view.forward, Some(st.seat_lease.get(r).unwrap().input.forward));
                }
            }
        }
    }
    fn cast(&mut self, p: &Vector3, d: &Vector3, far: f64, _: Option<Ref<Body>>) -> Option<Hit> {
        self.casts += 1;
        if self.wall.is_some() { return self.wall(p, d, far); }
        if self.collision == 1 { return None; }
        if d.y < -0.99 {
            return Some(Hit { point: Vector3::new(p.x, 0.0, p.z), normal: Vector3::new(0.0, 1.0, 0.0), distance: p.y, body: None });
        }
        (self.collision == 2).then_some(Hit { point: *p, normal: Vector3::new(0.0, 1.0, 0.0), distance: far * 0.5, body: None })
    }
    fn cast_sight(&mut self, p: &Vector3, d: &Vector3, far: f64, mount: Option<Ref<Body>>) -> Option<Hit> {
        self.sights.push((mount, far));
        self.wall(p, d, far)
    }
    fn overlaps_sphere(&mut self, _: &Vector3, _: f64, _: Option<Ref<Body>>) -> bool { self.overlaps += 1; false }
    fn raycast_units(&mut self, from: &Vector3, _: &Vector3, reach: f64, exclude: Option<u32>) -> Option<f64> {
        // A soldier in front of just the left barrel, outside the gunner's sight line.
        (self.crossing && from.x < -0.4 && reach >= 1. && exclude == Some(1)).then_some(1.)
    }
    fn relation(&mut self, a: f64, b: f64) -> f64 { if a == b { 1.0 } else { -1.0 } }
    fn stand_up(&mut self, u: &mut Unit, x: f64, y: f64, z: f64, yaw: f64) {
        let s = soldier_mut(u).unwrap();
        s.position = [x, y, z]; s.previous = s.position; s.settled = s.position;
        s.aim_yaw = yaw; s.grounded = true; s.air = None;
    }
    fn kill(&mut self, st: &mut Store, seating: Seating<'_>, id: u32, _: By) {
        self.kill_entries += 1;
        // This is the synchronous kill-entry contract, before death hooks can
        // reenter. Mutating the seat link here must be detected by the test.
        assert!(st.unit.get(Ref::new(id, 0)).unwrap().seat.is_none());
        if let Some(v) = self.expected_empty {
            assert!(st.vehicle.get(v).unwrap().seats.iter().all(|s| s.lease.is_none()));
        }
        if let Seating::Hulls(h) = seating {
            if let Some(other) = self.nested_destroy.take() { h.destroyed_crew(st, self, other); }
        }
        let u = st.unit.get_mut(Ref::new(id, 0)).unwrap();
        u.alive = false; u.dead = true; u.combat.dead = true;
        self.events.push(Event::Kill(id));
    }
    fn rider_drop(&mut self, _: Holder, _: usize, _: u32) -> Option<Vector3> { Some(Vector3::new(3.0, 4.0, 5.0)) }
    fn sync_rider(&mut self, _: Ref<SeatLease>, u: &mut Unit) { u.tick_count += 1.0; }
    fn controller_state(&mut self, _: Option<u32>) -> Option<f64> { None }
    fn controllable(&mut self, _: Ref<SeatLease>, _: usize, _: SeatRole) -> Option<Ref<SeatUnit>> {
        if self.reject_control {return None;}
        self.controls += 1; Some(Ref::new(self.controls, 1))
    }
    fn boarded(&mut self, id: u32, _: Holder, _: usize) { self.events.push(Event::Board(id)); }
    fn unboarded(&mut self, id: Option<u32>, _: Holder, _: usize, _: Option<Ref<Post>>, reason: Reason) {
        self.events.push(Event::Leave(id.unwrap(), reason));
    }
    fn moved(&mut self, id: Option<u32>, _: Holder, index: usize) { self.events.push(Event::Move(id.unwrap(), index)); }
    fn dropped(&mut self, id: u32, _: &Vector3) { self.events.push(Event::Drop(id)); }
}
impl CrewWorld for World {
    fn update_lock(&mut self, _: usize, _: f64, _: &Vector3, _: &Vector3, _: Ref<SeatLease>) {}
    fn weapon_update(&mut self, _: usize, _: f64, _: bool, _: bool, _: bool, out: &mut Vec<Shot>) {
        out.extend((0..self.trigger).map(|_| Shot { yaw: 0.0, pitch: 0.0 }));
    }
    fn fire(&mut self, _: usize, at: &Vector3, along: &Vector3, _: Option<u32>, _: Ref<SeatLease>, _: usize) -> usize {
        assert!(self.trigger > 0);
        self.fired.push(([at.x, at.y, at.z], [along.x, along.y, along.z]));
        0
    }
    fn bind_round(&mut self, _: usize, _: usize, _: f64) {}
    fn sound(&mut self, _: usize, _: usize) {}
    fn fired(&mut self, _: usize, _: usize, _: Option<u32>, _: &Vector3, _: &Vector3) {}
}

fn unit(st: &mut Store, id: u32, network: bool) -> UnitLife {
    let r = Ref::new(id, 0);
    let mut u = Unit { generation: 7.0, alive: true, team: 1.0, network_human: Some(network), ..Unit::default() };
    let s = Soldier { pitch_limits: [-1.0, 1.0], ..Soldier::default() };
    u.soldier = UnitBody::Soldier(s);
    *st.unit.ensure(r) = u;
    UnitLife { unit: r, life: 7.0 }
}
fn hull(st: &mut Store, p: &mut Phase, n: usize) -> HullLife {
    let mut v = Vehicle { alive: true, target_generation: 2.0, team: Some(1.0), bound_radius: 2.0, size: [4.0, 2.0, 4.0], ..Vehicle::default() };
    v.matrix = Matrix4::default().elements;
    for _ in 0..n {
        v.seats.push(VehicleSeat::default());
        v.seat_views.push(SeatView { pitch_limits: [-1.0, 1.0], ..SeatView::default() });
        v.seat_leases.push(SeatLeaseView::default());
    }
    let r = st.vehicle.insert(v);
    st.vehicles.vehicles.push(r);
    p.add_hull(st, HullSide { vehicle: r, index: p.hulls.hulls.len(), hover: true, turret_nodes: vec![false; n], weapons: vec![0; n], ..HullSide::default() });
    HullLife { vehicle: r, life: 2.0 }
}
fn seat(st: &Store, u: UnitLife) -> Ref<SeatLease> { st.unit.get(u.unit).unwrap().seat.unwrap() }
fn setup(n: usize) -> (Store, Phase, World, HullLife) {
    let mut st = Store::default(); let mut p = Phase::default();
    let h = hull(&mut st, &mut p, n);
    (st, p, World::default(), h)
}

#[test]
fn takeover_promotes_and_refreshes_the_derived_controls() {
    let (mut st, mut p, mut w, h) = setup(3);
    let a = unit(&mut st, 1, false); let b = unit(&mut st, 2, false); let c = unit(&mut st, 3, true);
    assert!(p.board(&mut st, &mut w, a, h, 0));
    assert!(p.board(&mut st, &mut w, b, h, 2));
    let ar = seat(&st, a); let br = seat(&st, b);
    assert!(p.board(&mut st, &mut w, c, h, 0));
    assert_eq!(st.seat_lease.get(ar).unwrap().index, 1.0);
    assert_eq!(st.seat_lease.get(br).unwrap().index, 2.0);
    assert!(p.unboard(&mut st, &mut w, c, Vacate { placement: false, ..Vacate::default() }));
    assert_eq!(st.seat_lease.get(br).unwrap().index, 0.0, "last bot in a later seat is promoted");
    assert_eq!(st.vehicle.get(h.vehicle).unwrap().seat_leases[0].unit, bfe_sim::store::Nullable::Value(b.unit));
}

#[test]
fn boarding_and_released_leases_keep_slab_generation_separate_from_life() {
    let (mut st, mut p, mut w, h) = setup(1);
    let old = unit(&mut st, 1, true);
    st.unit.remove(old.unit).unwrap();
    let replacement = st.unit.insert(Unit {
        generation:old.life, alive:true, team:1.0, network_human:Some(true),
        soldier:UnitBody::Soldier(Soldier { pitch_limits:[-1.0,1.0], ..Default::default() }),
        ..Default::default()
    });
    assert_eq!(replacement.slot, old.unit.slot);
    assert_ne!(replacement.gen, old.unit.gen);
    let current = UnitLife { unit:replacement, life:old.life };
    assert!(!p.board(&mut st, &mut w, old, h, 0));
    assert!(p.board(&mut st, &mut w, current, h, 0));
    let lease = seat(&st, current);
    assert_eq!(st.seat_lease.get(lease).unwrap().unit, Some(replacement));
    assert!(p.unboard(&mut st, &mut w, current, Vacate { placement:false, ..Default::default() }));
    assert_eq!(st.seat_lease.get(lease).unwrap().unit, Some(replacement));
    assert!(st.seat_lease.get(lease).unwrap().released);
}

#[test]
fn latch_freezes_once_takes_edges_and_honors_requested_exits() {
    let (mut st, mut p, mut w, h) = setup(2);
    let a = unit(&mut st, 1, false);
    assert!(p.board(&mut st, &mut w, a, h, 0));
    let r = seat(&st, a); let c = st.seat_lease.get(r).unwrap().controllable.unwrap();
    p.control(c, SeatControl { driven: true, intent: SeatIntent { forward: 0.75, buttons: [1.0, 0.0], reload: true, ..SeatIntent::default() } }, false);
    p.latch(&mut st, &mut w, 1.0);
    assert_eq!(st.seat_lease.get(r).unwrap().input.forward, 0.75);
    assert!(st.seat_lease.get(r).unwrap().input.pressed[0]);
    assert!(st.seat_lease.get(r).unwrap().input.reload);
    assert_eq!(st.vehicle.get(h.vehicle).unwrap().seat_leases[0].forward, Some(0.75));
    p.latch(&mut st, &mut w, 2.0);
    assert!(!st.seat_lease.get(r).unwrap().input.pressed[0]);
    assert!(!st.seat_lease.get(r).unwrap().input.reload);
    assert!(p.request_exit(&mut st, a, None, None, false));
    p.latch(&mut st, &mut w, 3.0);
    assert!(st.unit.get(a.unit).unwrap().seat.is_none());
    assert!(st.seat_lease.get(r).unwrap().released);
}

#[test]
fn stale_generations_and_retired_slots_do_not_retarget() {
    let (mut st, mut p, mut w, h) = setup(1);
    let a = unit(&mut st, 1, false);
    assert!(p.board(&mut st, &mut w, a, h, 0)); let old = seat(&st, a);
    st.unit.get_mut(a.unit).unwrap().generation += 1.0;
    assert!(!p.killed(&mut st, &mut w, old), "an old rider life cannot drop the new body");
    p.latch(&mut st, &mut w, 1.0);
    assert!(st.seat_lease.get(old).unwrap().released);
    p.published(&mut st);
    let b = unit(&mut st, 2, true);
    assert!(p.board(&mut st, &mut w, b, h, 0)); let next = seat(&st, b);
    assert_eq!(old.slot, next.slot); assert_ne!(old.gen, next.gen);
    assert!(!p.killed(&mut st, &mut w, old));
    assert!(!p.move_seat(&mut st, &mut w, old, 0));
    assert!(!p.request_exit(&mut st, a, None, None, false));
    assert_eq!(seat(&st, b), next);
    st.vehicle.get_mut(h.vehicle).unwrap().target_generation += 1.0;
    let c = unit(&mut st, 3, true);
    assert!(!p.board(&mut st, &mut w, c, h, 0));
}

#[test]
fn blocked_human_exit_uses_all_twenty_four_casts_and_keeps_the_lease() {
    let (mut st, mut p, mut w, h) = setup(1);
    let a = unit(&mut st, 1, true);
    assert!(p.board(&mut st, &mut w, a, h, 0)); let r = seat(&st, a);
    w.collision = 2;
    assert!(!p.unboard(&mut st, &mut w, a, Vacate::default()));
    assert_eq!(w.casts, 24); assert_eq!(w.overlaps, 12);
    assert_eq!(seat(&st, a), r);
    assert!(p.unboard(&mut st, &mut w, a, Vacate { force: true, ..Vacate::default() }));
    assert!(st.seat_lease.get(r).unwrap().released);
}

#[test]
fn classic_exit_checks_ninety_eight_rays_before_its_fallback() {
    let (mut st, mut p, mut w, h) = setup(1);
    let a = unit(&mut st, 1, false);
    assert!(p.board(&mut st, &mut w, a, h, 0));
    w.collision = 1;
    assert!(p.unboard(&mut st, &mut w, a, Vacate::default()));
    // Nine candidates each ask ten support casts; the first eight also test
    // their line out. The documented 99-point search uses 98 casts here.
    assert_eq!(w.casts, 98);
    assert_eq!(soldier_mut(st.unit.get_mut(a.unit).unwrap()).unwrap().position, [0.0; 3]);
}

#[test]
fn killed_rider_uses_the_drop_point_and_promotes() {
    let (mut st, mut p, mut w, h) = setup(2);
    let a = unit(&mut st, 1, false); let b = unit(&mut st, 2, false);
    assert!(p.board(&mut st, &mut w, a, h, 0)); assert!(p.board(&mut st, &mut w, b, h, 1));
    let r = seat(&st, a);
    assert!(p.killed(&mut st, &mut w, r));
    let u = st.unit.get_mut(a.unit).unwrap();
    assert_eq!(soldier_mut(u).unwrap().position, [3.0, 4.0, 5.0]);
    assert_eq!(st.seat_lease.get(seat(&st, b)).unwrap().index, 0.0);
    assert!(w.events.contains(&Event::Drop(1)));
}

#[test]
fn destroyed_crews_are_all_released_at_each_kill_entry() {
    let (mut st, mut p, mut w, h) = setup(2);
    let a = unit(&mut st, 1, false); let b = unit(&mut st, 2, false);
    assert!(p.board(&mut st, &mut w, a, h, 0)); assert!(p.board(&mut st, &mut w, b, h, 1));
    w.expected_empty = Some(h.vehicle);
    assert!(p.destroyed(&mut st, &mut w, h));
    assert_eq!(w.kill_entries, 2);
    assert!(!st.unit.get(a.unit).unwrap().alive); assert!(!st.unit.get(b.unit).unwrap().alive);
    assert!(st.vehicle.get(h.vehicle).unwrap().seat_leases.iter().all(|l| l.unit == bfe_sim::store::Nullable::Undefined));
}

#[test]
fn network_cycle_swaps_identities_and_look_is_immediate() {
    let (mut st, mut p, mut w, h) = setup(2);
    let a = unit(&mut st, 1, true); let b = unit(&mut st, 2, false);
    assert!(p.board(&mut st, &mut w, a, h, 0)); assert!(p.board(&mut st, &mut w, b, h, 1));
    let ar = seat(&st, a); let br = seat(&st, b);
    assert!(p.cycle(&mut st, &mut w, a, 1));
    assert_eq!(seat(&st, a), ar); assert_eq!(seat(&st, b), br);
    assert_eq!(st.seat_lease.get(ar).unwrap().index, 1.0); assert_eq!(st.seat_lease.get(br).unwrap().index, 0.0);
    let before = st.vehicle.get(h.vehicle).unwrap().seats[1].aim_yaw;
    p.network_input(&mut st, ar, &SeatKeys::default(), &SeatCommand { look: vec![(10.0, 5.0), (-3.0, -2.0)], ..SeatCommand::default() }).unwrap();
    let s = &st.vehicle.get(h.vehicle).unwrap().seats[1];
    assert_ne!(s.aim_yaw, before); assert_eq!(s.look_yaw, Some(s.aim_yaw));
}

#[test]
fn a_ground_driver_taking_over_or_leaving_releases_the_previous_controls() {
    let (mut st, mut p, mut w, h) = setup(2);
    p.hulls.level_seat_pitch = true;
    let player = unit(&mut st, 1, true);
    let bot = unit(&mut st, 2, false);
    assert!(p.board(&mut st, &mut w, bot, h, 0));
    let v = st.vehicle.get_mut(h.vehicle).unwrap();
    v.yaw = 1.0;
    v.forward_input = -1.0;
    v.right_input = 0.75;
    v.yaw_rate = 0.5;
    v.velocity = [1.0, 0.0, 2.0];
    assert!(p.board(&mut st, &mut w, player, h, -1));
    let v = st.vehicle.get(h.vehicle).unwrap();
    assert_eq!((v.forward_input, v.right_input, v.yaw_rate), (0.0, 0.0, 0.0));
    assert_eq!(v.velocity, [1.0, 0.0, 2.0]);
    let driver = seat(&st, player);
    let gunner = seat(&st, bot);
    let look = SeatCommand { look: vec![(512.0, 256.0)], mouse_scale: Some(1.0), ..Default::default() };
    p.network_input(&mut st, driver, &SeatKeys::default(), &look).unwrap();
    assert!(p.cycle(&mut st, &mut w, player, 1));
    let v = st.vehicle.get(h.vehicle).unwrap();
    assert_eq!((v.seats[1].lease, v.seats[1].look_yaw), (Some(driver), Some(0.75)));
    assert_eq!((v.seats[0].lease, v.seats[0].look_yaw, v.seats[0].look_pitch), (Some(gunner), None, None));
    assert_eq!(v.seats[0].aim_yaw, v.yaw);
    assert!(p.cycle(&mut st, &mut w, player, -1));
    p.network_input(&mut st, driver, &SeatKeys::default(), &look).unwrap();
    st.unit.get_mut(player.unit).unwrap().intent.r#use = true;
    p.latch(&mut st, &mut w, 1.0);
    let v = st.vehicle.get(h.vehicle).unwrap();
    assert_eq!((v.seats[0].lease, v.seats[0].look_yaw, v.seats[0].aim_yaw), (Some(gunner), None, v.yaw));
    assert!(st.unit.get(player.unit).unwrap().seat.is_none());
}

#[test]
fn a_ground_driver_can_board_when_the_bot_cannot_move_and_reboard_after_respawn() {
    let (mut st, mut p, mut w, h) = setup(2);
    p.hulls.level_seat_pitch = true;
    let mut player = unit(&mut st, 1, true);
    let bot = unit(&mut st, 2, false);
    assert!(p.board(&mut st, &mut w, bot, h, 0));
    w.reject_control = true;
    assert!(p.board(&mut st, &mut w, player, h, -1));
    assert!(st.unit.get(bot.unit).unwrap().seat.is_none());
    let old = seat(&st, player);
    st.unit.get_mut(player.unit).unwrap().generation += 1.0;
    p.latch(&mut st, &mut w, 1.0);
    p.published(&mut st);
    player.life += 1.0;
    assert!(p.board(&mut st, &mut w, player, h, -1));
    let new = seat(&st, player);
    assert_ne!(old, new);
    assert!(p.network_input(&mut st, old, &SeatKeys::default(), &SeatCommand::default()).is_none());
    st.unit.get_mut(player.unit).unwrap().intent.forward = -1.0;
    p.latch(&mut st, &mut w, 2.0);
    assert_eq!(st.seat_lease.get(new).unwrap().input.forward, -1.0);
    assert_eq!(st.vehicle.get(h.vehicle).unwrap().seats[0].lease, Some(new));
}

#[test]
fn a_rejected_bot_swap_cannot_orphan_the_players_controls_or_exit() {
    for start in [0, 1] {
        let (mut st, mut p, mut w, h) = setup(2);
        p.hulls.level_seat_pitch = true;
        let player = unit(&mut st, 1, true);
        let bot = unit(&mut st, 2, false);
        assert!(p.board(&mut st, &mut w, player, h, start));
        assert!(p.board(&mut st, &mut w, bot, h, 1 - start));
        let rider = seat(&st, player);
        w.reject_control = true;
        assert!(p.cycle(&mut st, &mut w, player, 1));
        assert_eq!(st.vehicle.get(h.vehicle).unwrap().seats[(1 - start) as usize].lease, Some(rider));
        assert!(st.unit.get(bot.unit).unwrap().seat.is_none());
        st.unit.get_mut(player.unit).unwrap().intent.buttons[0] = 1.0;
        p.latch(&mut st, &mut w, 1.0);
        assert!(st.seat_lease.get(rider).unwrap().input.pressed[0]);
        st.unit.get_mut(player.unit).unwrap().intent.r#use = true;
        p.latch(&mut st, &mut w, 2.0);
        assert!(st.unit.get(player.unit).unwrap().seat.is_none());
    }
}

#[test]
fn a_command_marks_only_its_hull_for_publication() {
    let (mut st, mut p, mut w, h) = setup(2);
    let other = hull(&mut st, &mut p, 2);
    let a = unit(&mut st, 1, false);
    assert!(p.board(&mut st, &mut w, a, h, 0));
    assert_eq!(p.changed.hulls, [h.vehicle]);
    assert!(!p.changed.hulls.contains(&other.vehicle));
    assert_eq!(p.changed.units, [a.unit]);
}

#[test]
fn only_a_player_at_a_turret_uses_the_projectile_sight() {
    for person in [false, true] {
        let mut st = Store::default();
        let mut p = Phase::default();
        let mut w = World::default();
        let turret = Ref::new(4, 1);
        let mount = Some(Ref::new(8, 2));
        let rig = TurretRig::new(&Matrix4::default().elements, &[], None);
        let desc = bfe_sim::seats::turrets::TurretDesc { body: mount, up: Vector3::new(0., 1., 0.), ..Default::default() };
        p.add_turret(TurretSide { turret, alive: true, rig, desc, ..Default::default() });
        p.crews.collide = true;
        let gunner = unit(&mut st, 1, person);
        assert!(p.man(&mut st, &mut w, gunner, turret));
        p.turret_tick(&mut st, &mut w, 1. / 60.);
        if person {
            assert_eq!(w.sights, [(mount, 512.)]);
            assert_eq!(w.casts, 0);
        } else {
            assert!(w.sights.is_empty());
            assert_eq!(w.casts, 1);
        }
    }
}

/// A bolt leaves the end of each barrel the gun's class gives a length, in turn, for bots and
/// people alike. With a wall across the barrel it starts at the barrel's base, so it meets the wall.
#[test]
fn a_gun_fires_from_the_end_of_its_barrels_and_never_from_past_a_wall() {
    let place = |x: f64, y: f64, z: f64| (Vector3::new(x, y, z), three::Quaternion::default(), Vector3::new(1., 1., 1.));
    let bone = |parent: Option<usize>, (p, q, s)| (parent, p, q, s);
    let bones = [bone(None, place(0., 2., 0.)), bone(Some(0), place(-0.5, 0., 1.)), bone(Some(0), place(0.5, 0., 1.))];
    for person in [false, true] {
        for (wall, crossing, z) in [(None, false, [3., 1.5]), (Some(40.), false, [3., 1.5]),
            (Some(2.), false, [1., 1.5]), (None, true, [1., 1.5])] {
            let (mut st, mut p) = (Store::default(), Phase::default());
            let mut w = World { wall, crossing, trigger: 2, ..World::default() };
            let turret = Ref::new(4, 1);
            let mut rig = TurretRig::new(&Matrix4::default().elements, &bones, None);
            rig.gun = Some(rig.bones[0]);
            rig.fire_points = vec![rig.bones[1], rig.bones[2]];
            rig.fire_lengths = vec![2., 0.5];
            let desc = bfe_sim::seats::turrets::TurretDesc { up: Vector3::new(0., 1., 0.), camera_eye: Vector3::new(0., 2., 0.), camera_center: Vector3::new(0., 2., 0.),
                gun_bind: Some(three::Quaternion::default()), gun_yaw_limits: [-1., 1.], gun_pitch_limits: [-1., 1.], ..Default::default() };
            p.add_turret(TurretSide { turret, alive: true, rig, desc, weapon: true, ..Default::default() });
            p.crews.collide = true;
            let gunner = unit(&mut st, 1, person);
            assert!(p.man(&mut st, &mut w, gunner, turret));
            p.turret_tick(&mut st, &mut w, 1. / 60.);
            let starts: Vec<_> = w.fired.iter().map(|(at, _)| *at).collect();
            assert_eq!(starts, [[-0.5, 2., z[0]], [0.5, 2., z[1]]], "person {person}, wall {wall:?}");
            assert!(w.fired.iter().all(|(_, along)| along[2] > 0.), "{:?}", w.fired);
            // Each still goes where the gun aims.
            let far = wall.unwrap_or(512.);
            for (at, along) in &w.fired {
                let reach = (far - at[2]) / along[2];
                let off = [at[0] + along[0] * reach, at[1] + along[1] * reach - 2.];
                if person {
                    assert!(off[0].abs() < 1e-8 && off[1].abs() < 1e-8, "{off:?}");
                } else {
                    assert!(off[0].abs() < 0.51 && off[1].abs() < 0.01, "{off:?}");
                }
            }
        }
    }
}

#[test]
fn turret_rebuild_keeps_its_rig_and_aim_but_not_its_dead_crew() {
    let mut st = Store::default(); let mut p = Phase::default(); let mut w = World::default();
    let matrix = Matrix4::default().elements;
    let rig = TurretRig::new(&matrix, &[], None);
    let t = Ref::new(4, 1);
    p.add_turret(TurretSide { index: 0, turret: t, alive: true, yaw: 0.25, rig, ..TurretSide::default() });
    let a = unit(&mut st, 1, false);
    assert!(p.man(&mut st, &mut w, a, t)); let r = seat(&st, a);
    assert!(p.turret_life(&mut st, &mut w, t, false));
    assert_eq!(w.kill_entries, 1); assert!(st.seat_lease.get(r).unwrap().released);
    assert!(p.turret_life(&mut st, &mut w, t, true));
    assert_eq!(p.crews.turrets[0].yaw, 0.25);
    assert!(p.crews.turrets[0].lease.is_none());
    let b = unit(&mut st, 2, true);
    assert!(p.man(&mut st, &mut w, b, t));
    assert!(!p.leave_turret(&mut st, &mut w, r, Let::default()));
    let br = seat(&st, b);
    assert!(p.leave_turret(&mut st, &mut w, br, Let { placement: false, ..Let::default() }));
    p.turret_tick(&mut st, &mut w, 1.0 / 60.0);
    assert_eq!(st.turret_seats.ticks, 1.0);
}



#[test]
fn a_nested_crew_death_preserves_the_outer_pending_deaths() {
    let (mut st, mut p, mut w, h) = setup(2);
    let other = hull(&mut st, &mut p, 1);
    let a = unit(&mut st, 1, false); let b = unit(&mut st, 2, false); let c = unit(&mut st, 3, false);
    assert!(p.board(&mut st, &mut w, a, h, 0));
    assert!(p.board(&mut st, &mut w, b, h, 1));
    assert!(p.board(&mut st, &mut w, c, other, 0));
    w.nested_destroy = Some(1);
    assert!(p.destroyed(&mut st, &mut w, h));
    assert_eq!(w.kill_entries, 3);
    assert!(!st.unit.get(a.unit).unwrap().alive);
    assert!(!st.unit.get(b.unit).unwrap().alive);
    assert!(!st.unit.get(c.unit).unwrap().alive);
    assert_eq!(w.events[w.events.len() - 3..], [Event::Kill(3), Event::Kill(1), Event::Kill(2)]);
}

#[test]
fn another_hull_birth_keeps_existing_crew_look_and_pending_ai_input() {
    let (mut st, mut p, mut w, h) = setup(2);
    let human = unit(&mut st, 1, true); let bot = unit(&mut st, 2, false);
    assert!(p.board(&mut st, &mut w, human, h, 0));
    assert!(p.board(&mut st, &mut w, bot, h, 1));
    let human_lease = seat(&st, human); let bot_lease = seat(&st, bot);
    let control = st.seat_lease.get(bot_lease).unwrap().controllable.unwrap();
    p.control(control, SeatControl { driven: true, intent: SeatIntent { forward: 0.75, ..SeatIntent::default() } }, false);
    p.network_input(&mut st, human_lease, &SeatKeys::default(), &SeatCommand { look: vec![(10.0, 5.0)], ..SeatCommand::default() }).unwrap();
    let yaw = st.vehicle.get(h.vehicle).unwrap().seats[0].aim_yaw;
    let pitch = st.vehicle.get(h.vehicle).unwrap().seats[0].pitch;
    let other = hull(&mut st, &mut p, 1);
    assert_ne!(other.vehicle, h.vehicle);
    p.latch(&mut st, &mut w, 1.0);
    assert_eq!(st.vehicle.get(h.vehicle).unwrap().seats[0].aim_yaw, yaw);
    assert_eq!(st.vehicle.get(h.vehicle).unwrap().seats[0].pitch, pitch);
    assert_eq!(st.seat_lease.get(bot_lease).unwrap().input.forward, 0.75);
}

#[test]
fn rejected_seat_controls_leave_no_half_boarding_and_failed_promotions_restore_the_lease() {
    let (mut st, mut phase, mut world, hull)=setup(2);
    let body=unit(&mut st,1,false);
    world.reject_control=true;
    assert!(!phase.board(&mut st,&mut world,body,hull,0));
    assert!(st.unit.get(body.unit).unwrap().seat.is_none());
    assert!(st.vehicle.get(hull.vehicle).unwrap().seats[0].lease.is_none());
    phase.published(&mut st);
    world.reject_control=false;
    assert!(phase.board(&mut st,&mut world,body,hull,0));
    let lease=seat(&st,body);let control=st.seat_lease.get(lease).unwrap().controllable;
    st.seat_lease.get_mut(lease).unwrap().input.pressed=vec![true,true];
    world.reject_control=true;
    assert!(!phase.move_seat(&mut st,&mut world,lease,1));
    assert_eq!(st.seat_lease.get(lease).unwrap().index,0.);
    assert_eq!(st.seat_lease.get(lease).unwrap().controllable,control);
    assert_eq!(st.seat_lease.get(lease).unwrap().input.pressed,[true,true]);
    assert_eq!(st.vehicle.get(hull.vehicle).unwrap().seats[0].lease,Some(lease));
    assert!(st.vehicle.get(hull.vehicle).unwrap().seats[1].lease.is_none());
    assert!(phase.hulls.move_seat(&mut st,&mut world,lease,usize::MAX).is_none());
    st.seat_lease.get_mut(lease).unwrap().index=f64::NAN;
    assert!(phase.hulls.move_seat(&mut st,&mut world,lease,1).is_none());
}

// A 2005 turret's turn by its class speeds, through the world's own calls: the mouse asks for an
// angle once per command, a stick or the turn keys ask for a speed, and the tick turns.
mod class_speed_turn {
    use super::*;
    use bfe_sim::seats::turrets::{Slew, TurretDesc};
    const DT: f64 = 1.0 / 60.0;
    const DEG: f64 = std::f64::consts::PI / 180.0;
    fn gun() -> TurretSide {
        let desc = TurretDesc { turn_rate: 3.8, filter: 10.0, pitch_limits: [-(20.0 * DEG), 30.0 * DEG],
            slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1.0, yaw_ramp: 10.0, pitch_ramp: 10.0 }), ..Default::default() };
        TurretSide { desc, alive: true, ..Default::default() }
    }
    // Mouse counts in the servo's input units, at most 16 a command, then ticks with no input.
    fn flick(t: &mut TurretSide, mut look: f64, rest: usize) {
        while look.abs() > 1e-12 {
            let n = look.clamp(-16.0, 16.0);
            assert!(t.ask_by([n, 0.0], 1.0, DT));
            t.steer(DT, 0.0, 0.0, 1.0);
            look -= n;
        }
        for _ in 0..rest {
            t.steer(DT, 0.0, 0.0, 1.0);
        }
    }
    fn counts(angle: f64) -> f64 {
        angle / (3.8 * DT)
    }
    // An arc wider than half a turn: a flick across it from near one stop ends where it was
    // aimed, the long way round inside the arc, never across the closed back.
    #[test]
    fn a_wide_arc_flick_reaches_the_asked_yaw() {
        let mut t = gun();
        t.desc.yaw_limits = Some([-120.0 * DEG, 120.0 * DEG]);
        t.yaw = -110.0 * DEG;
        flick(&mut t, counts(200.0 * DEG), 600);
        assert!((t.yaw - 90.0 * DEG).abs() < 1e-6, "at {} degrees", t.yaw / DEG);
    }
    // A narrow arc pushed past its stop, by small moves and by one large one: the turret ends on
    // that stop, not the other.
    #[test]
    fn a_narrow_arc_pushed_past_its_stop_stays_on_it() {
        for push in [counts(60.0 * DEG), counts(200.0 * DEG)] {
            let mut t = gun();
            t.desc.yaw_limits = Some([-90.0 * DEG, 90.0 * DEG]);
            t.yaw = 86.0 * DEG;
            flick(&mut t, push, 120);
            assert!((t.yaw - 90.0 * DEG).abs() < 1e-6, "at {} degrees", t.yaw / DEG);
            assert_eq!(t.yaw_vel, 0.0);
        }
    }
    // An arc behind the turret's front (its line passes the half turn): both stops are reached
    // from inside, and a push past either stays on it.
    #[test]
    fn a_back_facing_arc_reaches_both_stops() {
        let mut t = gun();
        t.desc.yaw_limits = Some([120.0 * DEG, 240.0 * DEG]);
        t.desc.wrap_yaw = true;
        t.yaw = 170.0 * DEG;
        flick(&mut t, counts(150.0 * DEG), 600);
        let stop = |a: f64| {
            let (d1, d2) = ((a - 240.0 * DEG).abs(), (a + 120.0 * DEG).abs());
            if d1 < d2 { d1 } else { d2 }
        };
        assert!(stop(t.yaw) < 1e-6, "at {} degrees", t.yaw / DEG);
        flick(&mut t, counts(-200.0 * DEG), 600);
        assert!((t.yaw - 120.0 * DEG).abs() < 1e-6, "at {} degrees", t.yaw / DEG);
    }
    // A stick held into a stop holds there, and turns back off it at once when pushed the other way.
    #[test]
    fn a_stick_on_an_arc_stops_at_the_stop() {
        let mut t = gun();
        t.desc.yaw_limits = Some([-30.0 * DEG, 30.0 * DEG]);
        for _ in 0..240 {
            t.steer(DT, 1.0, 0.0, 1.0);
        }
        assert!((t.yaw - 30.0 * DEG).abs() < 1e-9 && t.yaw_vel == 0.0, "{} {}", t.yaw / DEG, t.yaw_vel);
        t.steer(DT, -1.0, 0.0, 1.0);
        assert!(t.yaw < 30.0 * DEG);
    }
    // What one gunner asked is not left for the next: cleared on leaving, entering, death,
    // destruction and rebuild.
    #[test]
    fn a_new_gunner_starts_with_nothing_asked() {
        let mut st = Store::default();
        let mut p = Phase::default();
        let mut w = World::default();
        let rig = TurretRig::new(&Matrix4::default().elements, &[], None);
        let t = Ref::new(4, 1);
        let mut side = gun();
        side.turret = t;
        side.rig = rig;
        p.add_turret(side);
        let a = unit(&mut st, 1, true);
        assert!(p.man(&mut st, &mut w, a, t));
        p.crews.turrets[0].ask_yaw = 3.0;
        p.crews.turrets[0].ask_pitch = 0.4;
        let ar = seat(&st, a);
        assert!(p.leave_turret(&mut st, &mut w, ar, Let { placement: false, ..Let::default() }));
        assert_eq!((p.crews.turrets[0].ask_yaw, p.crews.turrets[0].ask_pitch), (0.0, 0.0), "a gunner gone leaves his asked turn behind");
        // Entering clears any asked aim left on the hull.
        p.crews.turrets[0].ask_yaw = 3.0;
        p.crews.turrets[0].ask_pitch = -0.3;
        let b = unit(&mut st, 2, true);
        assert!(p.man(&mut st, &mut w, b, t));
        assert_eq!((p.crews.turrets[0].ask_yaw, p.crews.turrets[0].ask_pitch), (0.0, 0.0), "a new gunner inherits what the gunner before him asked");
        // Gunner death clears asked aim.
        p.crews.turrets[0].ask_yaw = 2.0;
        p.crews.turrets[0].ask_pitch = 0.2;
        assert!(bfe_sim::seats::boarding::leave_killed(&mut p.hulls, &mut p.crews, &mut st, &mut w, b.unit.slot));
        assert_eq!((p.crews.turrets[0].ask_yaw, p.crews.turrets[0].ask_pitch), (0.0, 0.0), "a dead gunner leaves his asked turn behind");
        // Turret destruction and rebuild clear asked aim.
        let c = unit(&mut st, 3, true);
        assert!(p.man(&mut st, &mut w, c, t));
        p.crews.turrets[0].ask_yaw = -2.5;
        p.crews.turrets[0].ask_pitch = 0.25;
        assert!(p.turret_life(&mut st, &mut w, t, false));
        assert_eq!((p.crews.turrets[0].ask_yaw, p.crews.turrets[0].ask_pitch), (0.0, 0.0), "destruction leaves asked aim behind");
        p.crews.turrets[0].ask_yaw = 1.5;
        assert!(p.turret_life(&mut st, &mut w, t, true));
        assert_eq!((p.crews.turrets[0].ask_yaw, p.crews.turrets[0].ask_pitch), (0.0, 0.0), "rebuild leaves asked aim behind");
    }
    // A stick held two seconds then let go: the turret stops within its ramp (a few ticks).
    #[test]
    fn a_stick_let_go_stops_within_the_ramp() {
        let mut t = gun();
        for _ in 0..120 {
            t.steer(DT, 1.0, 0.0, 1.0);
        }
        assert!((t.yaw_vel.abs() - 1.5).abs() < 1e-9, "{}", t.yaw_vel);
        let mut ticks = 0;
        while t.yaw_vel.abs() > 1e-9 && ticks < 2000 {
            t.steer(DT, 0.0, 0.0, 1.0);
            ticks += 1;
        }
        assert!(ticks <= 10, "it went on turning {ticks} ticks after the stick was let go");
    }
    // Class numbers no game data should carry still leave every angle finite.
    #[test]
    fn hostile_class_numbers_leave_the_turret_finite() {
        for slew in [
            Slew { yaw_speed: 1.5, pitch_speed: 1.0, yaw_ramp: -10.0, pitch_ramp: 0.0 },
            Slew { yaw_speed: f64::NAN, pitch_speed: f64::INFINITY, yaw_ramp: f64::NAN, pitch_ramp: 1e308 },
            Slew { yaw_speed: -1.0, pitch_speed: 0.0, yaw_ramp: f64::INFINITY, pitch_ramp: f64::NEG_INFINITY },
        ] {
            let mut t = gun();
            t.desc.slew = Some(slew);
            t.desc.turn_rate = f64::NAN;
            t.ask_by([16.0, -16.0], 1.0, DT);
            t.ask_by([f64::NAN, f64::INFINITY], f64::NAN, DT);
            t.steer(DT, 1.0, -1.0, 1.0);
            t.steer(DT, 0.0, 0.0, 0.0);
            t.steer(0.0, 0.0, 0.0, 1.0);
            t.steer(f64::NAN, f64::NAN, 0.0, f64::NAN);
            for v in [t.yaw, t.pitch, t.yaw_vel, t.pitch_vel, t.ask_yaw, t.ask_pitch] {
                assert!(v.is_finite(), "{slew:?}: {} {} {} {} {} {}", t.yaw, t.pitch, t.yaw_vel, t.pitch_vel, t.ask_yaw, t.ask_pitch);
            }
        }
    }
    // A client sending the most mouse a command can carry, forever: the turret is never asked
    // more than half a turn ahead, and stops within half a turn of when it stops.
    #[test]
    fn a_hostile_client_cannot_bank_turns() {
        let mut t = gun();
        for _ in 0..600 {
            t.ask_by([16.0, 0.0], 1.0, DT);
            t.ask_by([16.0, 0.0], 1.0, DT);
            t.steer(DT, 0.0, 0.0, 1.0);
            assert!(t.ask_yaw.abs() <= std::f64::consts::PI, "asked {} rad ahead", t.ask_yaw);
        }
    }
}

#[test]
fn changing_seats_keeps_each_ground_gun_but_releases_the_drivers_controls() {
    for (second_game, flying) in [(true, false), (false, false), (true, true)] {
        let (mut st, mut p, mut w, h) = setup(2);
        p.hulls.level_seat_pitch = second_game;
        p.hulls.hulls[0].weapons.fill(1);
        let player = unit(&mut st, 1, true);
        st.vehicle.get_mut(h.vehicle).unwrap().flying = flying;
        assert!(p.board(&mut st, &mut w, player, h, 0));
        let v = st.vehicle.get_mut(h.vehicle).unwrap();
        v.seats[0].aim_yaw = 0.25;
        v.seats[0].pitch = -0.1;
        v.seats[0].look_yaw = Some(0.4);
        v.seats[0].look_pitch = Some(-0.1);
        v.seats[1].aim_yaw = -0.7;
        v.seats[1].pitch = 0.2;
        let aim = |st: &Store, i: usize| {
            let s = &st.vehicle.get(h.vehicle).unwrap().seats[i];
            [s.aim_yaw, s.pitch]
        };
        assert!(p.cycle(&mut st, &mut w, player, 1));
        if !second_game || flying {
            assert_eq!(aim(&st, 1), [0.25, -0.1]);
            continue;
        }
        assert_eq!(aim(&st, 1), [-0.7, 0.2]);
        assert_eq!(aim(&st, 0), [0.25, -0.1]);
        assert_eq!(st.vehicle.get(h.vehicle).unwrap().seats[0].look_yaw, None);
        // The guns keep their elevation. The hull steers to its driver's
        // heading, so whoever takes the controls starts along it.
        assert!(p.cycle(&mut st, &mut w, player, -1));
        let yaw = st.vehicle.get(h.vehicle).unwrap().yaw;
        assert_eq!(aim(&st, 0), [yaw, -0.1]);
        let left = &mut st.vehicle.get_mut(h.vehicle).unwrap().seats[0];
        (left.aim_yaw, left.look_yaw) = (2.5, Some(2.5));
        assert!(p.unboard(&mut st, &mut w, player, Vacate { placement: false, ..Vacate::default() }));
        let other = unit(&mut st, 2, true);
        assert_eq!(aim(&st, 0), [2.5, -0.1]);
        assert!(p.board(&mut st, &mut w, other, h, 0));
        assert_eq!(aim(&st, 0), [yaw, -0.1]);
        assert!(p.cycle(&mut st, &mut w, other, 1));
        assert_eq!(aim(&st, 1), [-0.7, 0.2]);
    }
}
