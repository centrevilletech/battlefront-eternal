//! Vehicle crew squad order rules: on foot, driver/pilot, gunner/passenger,
//! standalone turret, full/single-seat vehicle, and returning to foot.
use crate::{
    ai::{
        control::{
            self as ctl,
            controller::goal,
            squads::{self, command as cmd},
            world::{
                AiUnit, AiWorld, Bind, CameraView, CharacterSnap, Characters, CombatInput,
                CombatWrites, ControlObs, CoreEffect, CrewSnap, Draws, EntRef, ForeignKind,
                ForeignShared, ForeignTick, GotoMode, HelperKind, HelperObs, HintSnap, ItemSnap,
                MountedPatrol, Policy, PostSnap, Response, ResponseState, SharedRows, TeamTable,
                UKey,
            },
        },
        nav::math::Vec3,
        owned::{self, scratch::List},
        vehicles::{
            self,
            service::Decay,
            world::{
                Choice, ControllerView, ExitOptions, HullView, LeaseView, Origin, PilotEnv,
                PostView, QueryFilter, Ref as VehRef, Request, SeatIntent, SeatView, Settings,
                Sphere, Steer, Stick, TurretView, UnitView,
            },
        },
    },
    gen::{Intent, SeatLease},
    store::Ref,
    vehicles::{BodyId, Hit},
};
use std::collections::HashMap;
use three::Vector3;

struct NoDraws;
impl Draws for NoDraws {
    fn a_uniform(&mut self) -> f64 { 0.5 }
    fn b_uniform(&mut self) -> f64 { 0.5 }
    fn a_int(&mut self, low: f64, _high: f64) -> f64 { low }
    fn a_range(&mut self, low: f64, _high: f64) -> f64 { low }
}

/// Minimal vehicle-service world with one 3-seat hull: human driver (seat 0),
/// AI gunner (seat 1), and optional third seat occupant.
struct MockVehicleWorld {
    settings: Settings,
    units: HashMap<UKey, UnitView>,
    leases: HashMap<UKey, LeaseView>,
    hull: HullView,
    seats: Vec<SeatView>,
    characters: HashMap<UKey, Option<UKey>>,
    buffers: owned::buffers::Buffers,
}

impl vehicles::random::Draws for MockVehicleWorld {
    fn next_a(&mut self) -> u32 { 0 }
}

impl vehicles::World for MockVehicleWorld {
    fn now(&self) -> f64 { 10.0 }
    fn settings(&self) -> &Settings { &self.settings }
    fn unit(&self, u: UKey) -> UnitView { self.units[&u].clone() }
    fn hull(&self, _h: UKey) -> HullView { self.hull.clone() }
    fn hull_seat_count(&self, _h: UKey) -> usize { self.seats.len() }
    fn hull_seat(&self, _h: UKey, index: usize) -> Option<SeatView> { self.seats.get(index).cloned() }
    fn turret(&self, _t: UKey) -> TurretView { unreachable!() }
    fn lease(&self, l: UKey) -> LeaseView { self.leases[&l].clone() }
    fn controller(&self, _c: UKey) -> ControllerView { unreachable!() }
    fn post(&self, _p: UKey) -> PostView { unreachable!() }
    fn character_unit(&self, character: UKey) -> Option<UKey> { self.characters.get(&character).copied().flatten() }
    fn character_controller(&self, _character: UKey) -> Option<UKey> { None }
    fn object_buffer(&self) -> List<UKey> { self.buffers.units.take() }
    fn hulls(&self) -> List<UKey> { self.buffers.units.take() }
    fn turrets(&self) -> List<UKey> { self.buffers.units.take() }
    fn tow_weapon(&self, _control: UKey) -> Option<(usize, f64)> { None }
    fn reinforcements(&self, _team: f64) -> Option<f64> { None }
    fn human_units(&mut self) -> List<UKey> { self.buffers.units.take() }
    fn has_planner(&self) -> bool { false }
    fn has_graph(&self) -> bool { false }
    fn nav(&mut self) -> Option<&mut crate::ai::nav::Nav> { None }
    fn support_holds(&self, _agent: UKey) -> Option<f64> { None }
    fn hint_link(&self, _hint: UKey) -> Option<UKey> { None }
    fn edit_steer<R>(&mut self, _control: UKey, _f: impl FnOnce(&mut Option<Steer>) -> R) -> R { unreachable!() }
    fn read_decay(&mut self, _hull: UKey) -> Option<Decay> { None }
    fn write_decay(&mut self, _hull: UKey, _value: Decay) {}
    fn write_vehicle_intent(&mut self, _control: UKey, _value: SeatIntent) {}
    fn cast(&mut self, _origin: &Vector3, _direction: &Vector3, _far: f64, _ignore: Option<BodyId>) -> Option<Hit> { None }
    fn query(&mut self, _center: &Vector3, _radius: f64, _filter: QueryFilter) -> List<UKey> { self.buffers.units.take() }
    fn relation(&mut self, a: f64, b: f64) -> f64 { if a == b { 1.0 } else { -1.0 } }
    fn los(&mut self, _a: &Vector3, _b: &Vector3) -> Option<bool> { None }
    fn sphere(&mut self, _x: UKey) -> Sphere { unreachable!() }
    fn origin(&mut self, _control: UKey) -> Vector3 { Vector3::default() }
    fn forward(&mut self, _control: UKey) -> Vector3 { Vector3::new(0., 0., 1.) }
    fn mount_origin(&mut self, _origin: Origin) -> Option<Vector3> { None }
    fn hold_yaw(&mut self, _turret: UKey, a: f64) -> f64 { a }
    fn eligible_seat(&mut self, _unit: UKey, _hull: UKey) -> f64 { -1.0 }
    fn first_free_seat(&mut self, _hull: UKey) -> f64 { -1.0 }
    fn board(&mut self, _unit: UKey, _hull: UKey) -> bool { false }
    fn man(&mut self, _unit: UKey, _turret: UKey) -> bool { false }
    fn request_exit_vehicle(&mut self, _unit: Option<UKey>, _options: ExitOptions) -> bool { false }
    fn request_exit_turret(&mut self, _unit: Option<UKey>, _options: ExitOptions) -> bool { false }
    fn unboard(&mut self, _unit: Option<UKey>, _options: ExitOptions) -> bool { false }
    fn human_target(&mut self, _hull: UKey) -> Option<UKey> { None }
    fn damage(&mut self, _hull: UKey, _amount: f64) {}
    fn pilot_input(&mut self, _control: UKey, _request: Option<&Request>, _aim: Option<&Vector3>, _dt: f64, _env: &PilotEnv) -> Stick { unreachable!() }
    fn nav_attach(&mut self, _controller: Option<UKey>, _unit: UKey) {}
    fn nav_update(&mut self, _controller: Option<UKey>, _dt: f64) {}
    fn nav_request(&mut self, _controller: Option<UKey>) -> Option<Request> { None }
    fn reserve_hint(&mut self, _hint: UKey, _controller: UKey, _now: f64) {}
    fn set_hint_reserved_at(&mut self, _hint: UKey, _at: f64) {}
    fn set_intent_analogs(&mut self, _control: UKey, _stick: &Stick) {}
    fn request_objective(&mut self, _controller: UKey, _exclude: bool) {}
    fn controller_request_exit(&mut self, _controller: UKey) {}
    fn set_reboard_at(&mut self, _controller: UKey, _t: f64) {}
    fn fire_a(&mut self, _controller: UKey) {}
    fn invalidate_request(&mut self, _controller: UKey) {}
    fn add_vehicle_note(&mut self, _controller: UKey, _note: VehRef) {}
    fn set_objective(&mut self, _character: UKey, _post: UKey) {}
    fn set_support_holds(&mut self, _agent: UKey, _holds: f64) {}
    fn set_patrol_expires(&mut self, _patrol: UKey, _t: f64) {}
    fn patrol_request_state(&mut self, _patrol: UKey, _state: f64) {}
    fn cp_center(&mut self, _post: UKey) -> Vector3 { Vector3::default() }
    fn capture_region(&mut self, _post: UKey) -> Option<(f64, f64)> { None }
    fn helper_traversal(&mut self, _agent: UKey, _radius: bool) -> f64 { 0.0 }
    fn memory_point(&mut self, _agent: UKey) -> Option<Vector3> { None }
    fn select_weapon(&mut self, _controller: UKey, _control: UKey, _target: UKey, _switch_allowed: bool) -> Choice { unreachable!() }
    fn switch_weapon(&mut self, _controller: UKey, _control: UKey, _index: usize) -> bool { false }
    fn face(&mut self, _patterns: UKey, _posture: f64) {}
    fn set_delay(&mut self, _agent: UKey, _seconds: f64, _now: f64) {}
    fn default_delay(&mut self, _agent: UKey, _now: f64) {}
    fn helper_goto(&mut self, _agent: UKey, _point: &Vector3, _direct: bool) {}
    fn helper_stop(&mut self, _agent: UKey) {}
    fn helper_follow_path(&mut self, _agent: UKey, _points: &[[f64; 3]], _over: bool, _altitude: bool) {}
    fn helper_land(&mut self, _agent: UKey, _on: bool) {}
}

#[test]
fn vehicle_services_observe_human_driver_seats_and_crew() {
    let hull_obj = 10;
    let hull_entry = 11;
    let human_char = 20;
    let human_unit = 21;
    let human_lease = 22;
    let bot_char = 30;
    let bot_unit = 31;
    let bot_control = 32;
    let bot_lease = 33;
    let bot_controller = 34;

    let mut units = HashMap::new();
    units.insert(hull_entry, UnitView { obj: hull_entry, vehicle: Some(hull_obj), alive: true, ..Default::default() });
    units.insert(human_unit, UnitView {
        obj: human_unit,
        character: Some(human_char),
        seat: Some(human_lease),
        alive: true,
        ..Default::default()
    });
    units.insert(bot_unit, UnitView {
        obj: bot_unit,
        character: Some(bot_char),
        seat: Some(bot_lease),
        controller: Some(bot_controller),
        alive: true,
        ..Default::default()
    });
    units.insert(bot_control, UnitView {
        obj: bot_control,
        lease: Some(bot_lease),
        controller: Some(bot_controller),
        alive: true,
        ..Default::default()
    });

    let mut leases = HashMap::new();
    leases.insert(human_lease, LeaseView {
        obj: human_lease,
        unit: Some(human_unit),
        vehicle: Some(hull_obj),
        index: 0.0,
        human: true,
        released: false,
        ..Default::default()
    });
    leases.insert(bot_lease, LeaseView {
        obj: bot_lease,
        unit: Some(bot_unit),
        controllable: Some(bot_control),
        vehicle: Some(hull_obj),
        index: 1.0,
        human: false,
        released: false,
        ..Default::default()
    });

    let mut w = MockVehicleWorld {
        settings: Settings::default(),
        units,
        leases,
        hull: HullView { obj: hull_obj, entry: hull_entry, alive: true, occupants: 2.0, driver: true, free_seats: 1.0, ..Default::default() },
        seats: vec![
            SeatView { lease: Some(human_lease), weapons: 1, ..Default::default() },
            SeatView { lease: Some(bot_lease), weapons: 1, ..Default::default() },
            SeatView { lease: None, weapons: 0, ..Default::default() },
        ],
        characters: HashMap::from([(human_char, Some(human_unit)), (bot_char, Some(bot_unit))]),
        buffers: owned::buffers::Buffers::new(16, 4, 8, 4, 8),
    };

    let vehicles = vehicles::VehicleAI::new();
    // Human lease must NEVER become an AI bot control lease.
    assert!(vehicles::VehicleAI::lease_of(&w, Some(human_unit)).is_none());
    // But human boarding queries and empty-seat checks must observe the human driver's hull.
    assert_eq!(vehicles.boarded_vehicle_of(&w, Some(human_unit)), Some(hull_entry));
    assert_eq!(vehicles.boarded_vehicle_of_character(&w, Some(human_char)), Some(hull_entry));
    assert_eq!(vehicles.empty_seats(&w, Some(human_unit)), 1.0);
    // crew_controllers(hull, human_character) finds the AI gunner while skipping the human driver.
    let crew = vehicles.crew_controllers(&w, Some(hull_entry), Some(human_char));
    assert_eq!(&*crew, &[bot_controller]);

    // Filling the last seat drops empty_seats to 0.
    w.hull.free_seats = 0.0;
    assert_eq!(vehicles.empty_seats(&w, Some(human_unit)), 0.0);
    // Releasing the human lease clears boarded_vehicle_of.
    w.leases.get_mut(&human_lease).unwrap().released = true;
    assert_eq!(vehicles.boarded_vehicle_of(&w, Some(human_unit)), None);
}

#[derive(Clone, Debug, PartialEq)]
struct VoRecord {
    unit: UKey,
    property: String,
    command: f64,
    context: Option<f64>,
    positional: Option<bool>,
    notice: Option<bool>,
}

/// Minimal `AiWorld` harness for `Core::player_command` + `Core::distribute_command`
/// + `Core::decide` (`int_command`).
struct SquadWorld {
    now: f64,
    characters: Vec<CharacterSnap>,
    units: HashMap<UKey, AiUnit>,
    boarded: HashMap<usize, UKey>,
    empty_seats: f64,
    crew_of_vehicle: HashMap<UKey, Vec<usize>>,
    vo: Vec<VoRecord>,
    buffers: owned::buffers::Buffers,
}

impl Characters for SquadWorld {
    fn character(&self, index: usize) -> CharacterSnap { self.characters[index].clone() }
    fn character_set_objective(&mut self, _index: usize, _post: Option<usize>) {}
}

#[allow(unused_variables)]
impl AiWorld for SquadWorld {
    fn time(&self) -> f64 { self.now }
    fn paused(&self) -> bool { false }
    fn unit(&self, key: UKey) -> AiUnit { self.units[&key].clone() }
    fn intent_command(&mut self, key: UKey, command: owned::intent::Command) {}
    fn units_len(&self) -> usize { 0 }
    fn unit_key(&self, index: usize) -> UKey { unreachable!() }
    fn unit_sphere_radius(&mut self, key: UKey) -> Option<f64> { Some(0.5) }
    fn unit_forward(&mut self, key: UKey) -> Option<Vec3> { Some(Vec3::new(0., 0., 1.)) }
    fn unit_aim_point(&mut self, key: UKey) -> Option<Vec3> { Some(self.units[&key].position) }
    fn unit_has_origin_forward(&self, key: UKey) -> bool { true }
    fn post(&self, index: usize) -> PostSnap { unreachable!() }
    fn objective_post(&self, index: usize) -> ctl::goals::ObjectivePost<'_> { unreachable!() }
    fn posts_len(&self) -> usize { 0 }
    fn post_name_id(&self, index: usize) -> u32 { 0 }
    fn cameras(&self) -> &[CameraView] { &[] }
    fn network_views(&self) -> bool { false }
    fn lod_disabled_world(&self) -> bool { true }
    fn unit_buffer(&self) -> List<UKey> { self.buffers.units.take() }
    fn predicate_buffer(&self) -> List<(UKey, bool)> { self.buffers.predicates.take() }
    fn index_buffer(&self) -> List<usize> { self.buffers.indices.take() }
    fn weight_buffer(&self) -> List<f64> { self.buffers.weights.take() }
    fn objective_buffer(&self) -> List<Option<usize>> { self.buffers.objectives.take() }
    fn recruit_buffer(&self) -> List<(f64, usize)> { self.buffers.recruits.take() }
    fn sort_recruits(&mut self, rows: &mut Vec<(f64, usize)>) { self.buffers.sort_recruits(rows); }
    fn units_query(&mut self, center: Vec3, radius: f64, filter: &mut dyn FnMut(&AiUnit) -> bool) -> List<UKey> { self.buffers.units.take() }
    fn service_candidates(&mut self, center: Vec3, radius: f64) -> List<UKey> { self.buffers.units.take() }
    fn items_len(&self) -> usize { 0 }
    fn item(&self, index: usize) -> ItemSnap { unreachable!() }
    fn crew(&mut self, character: usize) -> Option<CrewSnap> { None }
    fn crew_occupants(&self, character: usize) -> List<usize> { self.buffers.indices.take() }
    fn tickets(&self, team: f64) -> Option<f64> { None }
    fn reinforcements(&self, team: f64) -> Option<f64> { None }
    fn mine_ground_height(&mut self, point: Vec3) -> f64 { 0.0 }
    fn emit_vo(&mut self, unit: UKey, _event: &str, property: &str, command: f64, context: Option<f64>, positional: Option<bool>, notice: Option<bool>) {
        self.vo.push(VoRecord { unit, property: property.to_string(), command, context, positional, notice });
    }
    fn combat_feed(&mut self, controller: usize, input: &CombatInput) {}
    fn combat_create_perception(&mut self, controller: usize) {}
    fn combat_attach_controller(&mut self, controller: usize) {}
    fn combat_detach_controller(&mut self, controller: usize) {}
    fn combat_rebuild_protected(&mut self) {}
    fn combat_ingest(&mut self) -> List<ctl::world::AlertState> { self.buffers.alerts.take() }
    fn combat_init_agent(&mut self, controller: usize) {}
    fn combat_scan(&mut self, controller: usize) {}
    fn combat_drop_los_requests(&mut self, controller: usize) {}
    fn combat_service_los(&mut self, budget: f64) -> bool { false }
    fn combat_broadcast_acoustic(&mut self, unit: UKey) -> List<(usize, EntRef)> { self.buffers.references.take() }
    fn combat_clear_candidate(&mut self, controller: usize) {}
    fn combat_rank_targets(&mut self, controller: usize) {}
    fn combat_update_target(&mut self, controller: usize) {}
    fn combat_update_target_selection(&mut self, controller: usize) {}
    fn combat_gate_fire(&mut self, controller: usize) {}
    fn combat_current_target(&mut self, controller: usize) -> Option<UKey> { None }
    fn combat_memory_point(&mut self, controller: usize) -> Option<Vec3> { None }
    fn combat_acquired_target(&mut self, controller: usize) -> Option<UKey> { None }
    fn combat_can_engage(&mut self, controller: usize, target: UKey) -> bool { false }
    fn combat_has_weapon(&mut self, controller: usize) -> bool { false }
    fn combat_sensor_range(&mut self, controller: usize, target: UKey) -> f64 { 50.0 }
    fn combat_acoustic_range(&mut self, controller: usize) -> f64 { 30.0 }
    fn combat_consume_fire(&mut self, controller: usize, step: f64) {}
    fn combat_aim_point(&mut self, controller: usize, dt: f64) -> Option<Vec3> { None }
    fn combat_lead_point(&mut self, controller: usize, target: UKey, dt: f64) -> Option<Vec3> { None }
    fn combat_mark_skip(&mut self, controller: usize, skipped: bool) {}
    fn combat_hazard_response(&mut self, controller: usize, state: &mut ResponseState) -> Option<Response> { None }
    fn combat_alert_response(&mut self, controller: usize, state: &mut ResponseState) -> Option<Response> { None }
    fn combat_acoustic_response(&mut self, controller: usize, state: &mut ResponseState) -> Option<Response> { None }
    fn weapons_selected(&mut self, controller: usize) -> Option<usize> { None }
    fn weapons_switch(&mut self, controller: usize, index: usize) {}
    fn weapons_select(&mut self, controller: usize, index: usize) {}
    fn weapons_effective_range(&mut self, controller: usize, weapon: usize) -> f64 { 50.0 }
    fn weapons_firing_cone(&mut self, controller: usize, point: Vec3) -> bool { false }
    fn combat_repair_target(&mut self, unit: UKey) -> Option<UKey> { None }
    fn classes_needs(&self, unit: UKey, ammo: bool) -> bool { false }
    fn classes_dispenser_available(&mut self, unit: UKey, index: usize) -> bool { false }
    fn classes_mine_weapon(&mut self, unit: UKey) -> Option<usize> { None }
    fn vehicles_notify(&mut self) -> List<(usize, EntRef)> { self.buffers.vehicle_notes.take() }
    fn vehicles_request_exit(&mut self, _core: &mut ctl::Core, _controller: usize) {}
    fn vehicles_boarded(&mut self, controller: usize) -> bool {
        controller == 1 && self.boarded.contains_key(&2)
    }
    fn vehicles_boarded_vehicle(&mut self, controller: usize) -> Option<UKey> {
        if controller == 1 { self.boarded.get(&2).copied() } else { None }
    }
    fn vehicles_boarded_vehicle_of(&mut self, unit: UKey) -> Option<UKey> {
        for (&ch, &veh) in &self.boarded {
            if self.characters[ch].unit == Some(unit) {
                return Some(veh);
            }
        }
        None
    }
    fn vehicles_boarded_vehicle_of_character(&mut self, character: usize) -> Option<UKey> {
        self.boarded.get(&character).copied()
    }
    fn vehicles_current_controllable(&mut self, _character: usize) -> Option<UKey> { None }
    fn vehicles_is_mounted_turret(&mut self, _unit: UKey) -> bool { false }
    fn vehicles_empty_seats(&mut self, _vehicle: UKey) -> f64 { self.empty_seats }
    fn vehicles_crew_controllers(&mut self, vehicle: UKey, _source: usize) -> List<usize> {
        let mut out = self.buffers.indices.take();
        if let Some(list) = self.crew_of_vehicle.get(&vehicle) {
            for &ci in list {
                out.push_reserved(ci);
            }
        }
        out
    }
    fn vehicles_seats_full(&mut self, _vehicle: UKey) -> bool { self.empty_seats == 0.0 }
    fn vehicles_pending_reservations(&mut self, _vehicle: UKey, _team: f64) -> bool { false }
    fn vehicles_low_tickets(&mut self, _team: f64) -> bool { false }
    fn vehicles_pilot_keeps_seat(&mut self, _controller: usize) -> bool { false }
    fn vehicles_alerts_blocked(&mut self, _controller: usize) -> bool { false }
    fn vehicles_mount_reach(&mut self, _unit: UKey, _point: Vec3) -> bool { true }
    fn vehicles_refuses_hold(&mut self, _controller: usize) -> bool { false }
    fn vehicles_can_enter(&mut self, _controller: usize, _candidate: UKey) -> Option<bool> { Some(true) }
    fn vehicles_free_seats(&mut self, _candidate: UKey, _team: f64, _want: f64) -> f64 { self.empty_seats }
    fn vehicles_reserve(&mut self, _candidate: UKey, _unit: UKey, _want: f64) {}
    fn vehicles_reserve_seat(&mut self, _controller: usize, _vehicle: UKey) -> bool { self.empty_seats > 0.0 }
    fn vehicles_target_reserved(&mut self, _target: UKey, _team: f64) -> bool { false }
    fn vehicles_reserve_target(&mut self, _target: UKey, _unit: UKey) {}
    fn vehicles_is_at_at(&mut self, _unit: UKey) -> bool { false }
    fn vehicles_support_point(&mut self, _unit: UKey, _post: usize) -> Option<Vec3> { None }
    fn vehicles_board_policy(&mut self, _controller: usize, _candidate: UKey) -> Option<bool> { Some(true) }
    fn vehicles_board_tick(&mut self, _core: &mut ctl::Core, _controller: usize, _dt: f64) {}
    fn vehicles_patrol_mounted(&mut self, _core: &mut ctl::Core, _controller: usize, _patrol: ctl::patrol::Patrol, _shared: &mut ForeignShared, _objectives: &[Option<usize>], _support_holds: Option<f64>) -> Option<MountedPatrol> { None }
    fn vehicles_policy_of(&mut self, _unit: UKey) -> Policy { Policy::None }
    fn vehicles_policy_home_facing(&mut self, _policy: Policy, _unit: UKey) -> Option<bool> { None }
    fn vehicles_policy_agent(&mut self, _policy: Policy, _state: f64) -> bool { false }
    fn foreign_agent_create(&mut self, _core: &mut ctl::Core, controller: usize, kind: ForeignKind, _shared: &ForeignShared) -> (ForeignTick, Option<ControlObs>) {
        // Mirror BoardAgent::on_enter: an already-boarded gunner cannot reserve a new seat
        // and exits Board immediately, while foot bots enter Board and crew enter Unboard.
        let done = kind == ForeignKind::Board && self.vehicles_boarded(controller);
        let state = if done { 100.0 } else { 1.0 };
        (ForeignTick { state, pending: state, ..Default::default() }, None)
    }
    fn foreign_agent_tick(&mut self, core: &mut ctl::Core, controller: usize, _dt: f64, phase: f64, _shared: &ForeignShared) -> ForeignTick {
        if phase == 0.0 {
            let mut draws = NoDraws;
            if core.interrupts_tick(self, &mut draws, controller) {
                return ForeignTick { replaced: true, state: 100.0, pending: 100.0, ..Default::default() };
            }
        }
        ForeignTick { state: 1.0, pending: 1.0, ..Default::default() }
    }
    fn foreign_agent_exit(&mut self, _core: &mut ctl::Core, _controller: usize, _shared: &ForeignShared) -> (Option<ForeignShared>, Vec<CoreEffect>) {
        (None, Vec::new())
    }
    fn helper_create(&mut self, _controller: usize) -> (HelperKind, HelperObs, Option<ControlObs>) { (HelperKind::Ground, HelperObs::default(), None) }
    fn helper_goto(&mut self, _controller: usize, _point: Vec3, _mode: GotoMode) -> HelperObs { HelperObs::default() }
    fn helper_stop(&mut self, _controller: usize) -> HelperObs { HelperObs::default() }
    fn helper_terminate(&mut self, _controller: usize) -> HelperObs { HelperObs::default() }
    fn helper_tick(&mut self, _controller: usize, _dt: f64) -> HelperObs { HelperObs::default() }
    fn helper_destination(&mut self, _controller: usize) -> Vec3 { Vec3::default() }
    fn helper_install_path(&mut self, _controller: usize, _points: &[Vec3]) -> HelperObs { HelperObs::default() }
    fn helper_follow(&mut self, _controller: usize, _target: EntRef) -> HelperObs { HelperObs::default() }
    fn helper_follow_trail(&mut self, _controller: usize, _on: bool) -> HelperObs { HelperObs::default() }
    fn helper_hold_path(&mut self, _controller: usize, _on: bool) -> HelperObs { HelperObs::default() }
    fn helper_set_leader(&mut self, _controller: usize, _leader: Option<EntRef>) -> HelperObs { HelperObs::default() }
    fn helper_dispose(&mut self, _controller: usize) {}
    fn nav_control_ensure(&mut self, _controller: usize) -> ControlObs { ControlObs::default() }
    fn nav_control_reset(&mut self, _controller: usize) {}
    fn nav_control_obs(&mut self, _controller: usize) -> ControlObs { ControlObs::default() }
    fn nav_planner_idle(&mut self) -> bool { true }
    fn nav_service(&mut self, _budget: f64) {}
    fn nav_point_clear(&mut self, _point: Vec3, _radius: f64, _mask: f64) -> bool { true }
    fn nav_clip_segment(&mut self, _from: Vec3, to: Vec3, _radius: f64, _mask: f64) -> (bool, Vec3) { (true, to) }
    fn nav_in_danger_region(&mut self, _point: Vec3, _pad: f64) -> bool { false }
    fn nav_query_hints(&mut self, _mask: f64, _center: Vec3, _half_extent: f64, _cap: f64, _requester: Option<UKey>) -> List<usize> { self.buffers.indices.take() }
    fn nav_hints_len(&self) -> usize { 0 }
    fn nav_hint(&self, _hint: usize) -> HintSnap { unreachable!() }
    fn nav_hint_available(&mut self, _hint: usize) -> bool { false }
    fn nav_mark_hint(&mut self, _hint: usize, _unit: Option<UKey>, _prefer_world: bool) {}
    fn nav_hint_set_reserved(&mut self, _hint: usize, _at: f64) {}
    fn perception_flags(&mut self, _controller: usize) -> (bool, bool) { (false, false) }
    fn combat_writes(&mut self, _controller: usize) -> CombatWrites {
        CombatWrites {
            fire_a: false,
            fire_b: false,
            target: None,
            aim_state: 0.0,
            aim_point: Vec3::default(),
            stance: 0.0,
            facing: false,
            wanted_mode: 0.0,
            dodge: None,
            alert_anim: None,
        }
    }
    fn network_secondary_active(&self) -> bool { false }
    fn nav_navigation_input(&mut self, _core: &mut ctl::Core, _controller: usize, _step: f64, _aim: Option<Vec3>, _facing: bool) -> (Option<HelperObs>, Vec<CoreEffect>) { (None, Vec::new()) }
    fn nav_analogs(&mut self, _core: &mut ctl::Core, _controller: usize, _aim: Option<Vec3>, _step: f64, _facing: bool) -> ([f64; 4], Vec<CoreEffect>) { ([0.0; 4], Vec::new()) }
}

fn make_unit(key: UKey, team: f64, kind: f64, hero: bool, position: Vec3) -> AiUnit {
    AiUnit {
        key,
        id: key as f64,
        generation: 1.0,
        kind,
        team,
        alive: true,
        removed: false,
        human: false,
        hero,
        targetable: Some(true),
        position,
        velocity: None,
        soldier: None,
        class_def: None,
        class_name: None,
        health_type_num: None,
        health_type_name: None,
        weapons: SharedRows::default(),
        combat_health: Some(100.0),
        health: Some(100.0),
        combat_max_health: Some(100.0),
        max_health: Some(100.0),
        sphere_radius: Some(0.5),
        radius: Some(0.5),
        nav_radius: Some(0.5),
        nav_mask: Some(1.0),
        seat: false,
        seat_vehicle_pos: None,
        has_lease: false,
        lease_is_self: false,
        is_seat_unit: false,
        has_turret: false,
        mine: false,
        character: None,
        human_piloted: false,
        intent: Intent::default(),
        forward: Some(Vec3::new(0., 0., 1.)),
        origin: Some(position),
        aim_point: Some(position),
        building_alive: None,
        repair_aliases: SharedRows::default(),
    }
}

#[test]
fn core_player_command_handles_foot_driver_empty_and_crew_orders() {
    let human_unit = 1;
    let foot_bot_unit = 2;
    let gunner_bot_unit = 3;
    let droideka_unit = 4;
    let hero_unit = 5;
    let vehicle_unit = 10;

    let mut units = HashMap::new();
    // Place the seated human soldier at (0,0,0) and the vehicle at (100,0,0) so
    // `BOARD` also proves the 30 m radius uses the vehicle's live position.
    units.insert(human_unit, make_unit(human_unit, 1.0, 0.0, false, Vec3::new(0., 0., 0.)));
    units.insert(foot_bot_unit, make_unit(foot_bot_unit, 1.0, 0.0, false, Vec3::new(10., 0., 0.)));
    units.insert(gunner_bot_unit, make_unit(gunner_bot_unit, 1.0, 0.0, false, Vec3::new(100., 0., 0.)));
    units.insert(droideka_unit, make_unit(droideka_unit, 1.0, 3.0, false, Vec3::new(105., 0., 0.)));
    units.insert(hero_unit, make_unit(hero_unit, 1.0, 0.0, true, Vec3::new(105., 0., 0.)));
    units.insert(vehicle_unit, make_unit(vehicle_unit, 1.0, 4.0, false, Vec3::new(100., 0., 0.)));

    let mut world = SquadWorld {
        now: 12.0,
        characters: vec![
            CharacterSnap { index: 0, human: true, team: 1.0, unit: Some(human_unit), objective: None },
            CharacterSnap { index: 1, human: false, team: 1.0, unit: Some(foot_bot_unit), objective: None },
            CharacterSnap { index: 2, human: false, team: 1.0, unit: Some(gunner_bot_unit), objective: None },
            CharacterSnap { index: 3, human: false, team: 1.0, unit: Some(droideka_unit), objective: None },
            CharacterSnap { index: 4, human: false, team: 1.0, unit: Some(hero_unit), objective: None },
        ],
        units,
        boarded: HashMap::new(),
        empty_seats: 1.0,
        crew_of_vehicle: HashMap::from([(vehicle_unit, vec![1])]),
        vo: Vec::new(),
        buffers: owned::buffers::Buffers::new(16, 4, 8, 4, 8),
    };

    let options = ctl::Options {
        bind: Bind { vehicles: true, ..Bind::default() },
        lod_disabled: true,
        ..ctl::Options::default()
    };
    let teams = TeamTable {
        relations: vec![None, Some(vec![0.0, 1.0, -1.0]), Some(vec![0.0, -1.0, 1.0])],
        factions: vec![0.0, 1.0, 2.0],
        alliances: Vec::new(),
    };
    let mut core = ctl::Core::new(options, teams, ctl::difficulty::Difficulty::classic(Default::default()), 5);
    let mut draws = NoDraws;
    for ch in 0..5 {
        core.attach(&mut world, &mut draws, ch);
    }
    core.sync(&mut world, &mut draws);
    // Human (character 0) has no AI controller; bots 1..=4 map to controllers 0..=3.
    assert_eq!(core.controller_of_character(0), None);
    let foot_ci = core.controller_of_character(1).expect("foot bot controller");
    let gunner_ci = core.controller_of_character(2).expect("gunner bot controller");
    let droideka_ci = core.controller_of_character(3).expect("droideka controller");
    let hero_ci = core.controller_of_character(4).expect("hero controller");
    assert_eq!(gunner_ci, 1);
    // Give the foot bot and AI gunner an active Wait agent (as live bots have
    // between objectives) so `decide` runs `interrupts_tick` -> `int_command`.
    for ci in [foot_ci, gunner_ci] {
        core.controllers[ci].commands.prepend_one(ctl::controller::SourceGoal::new(goal::WAIT));
    }
    for _ in 0..20 {
        world.now += 1.0 / 60.0;
        core.decide(&mut world, &mut draws, 1.0 / 60.0);
    }

    // 1) On foot: all four infantry orders speak SCField*, set HUD labels 0..3,
    // and deliver to nearby on-foot friendly bot.
    for (kind, expected_prop, expected_label) in [
        (cmd::MOVE_OUT, "SCFieldMoveOutSound", 0),
        (cmd::HOLD, "SCFieldHoldSound", 1),
        (cmd::FOLLOW, "SCFieldFollowSound", 2),
        (cmd::AT_EASE, "SCFieldMoveOutSound", 3),
    ] {
        world.vo.clear();
        let delivered = core.player_command(&mut world, 0, kind);
        assert_eq!(core.last_hud_label, Some(expected_label), "foot kind {kind}");
        assert_eq!(world.vo.len(), 1);
        assert_eq!(world.vo[0].property, expected_prop);
        assert_eq!(world.vo[0].context, Some(0.0));
        assert_eq!(world.vo[0].positional, Some(false));
        assert!(delivered.contains(&foot_ci), "foot bot receives kind {kind}");
    }

    // 2) Human boards multi-seat vehicle as driver (seat 0); AI gunner is in seat 1;
    // move foot bot near the vehicle (110,0,0) while human soldier stays at (0,0,0).
    world.boarded.insert(0, vehicle_unit);
    world.boarded.insert(2, vehicle_unit);
    world.units.get_mut(&foot_bot_unit).unwrap().position = Vec3::new(110., 0., 0.);
    world.empty_seats = 1.0;

    // 2a) Driver BOARD ("PILE IN") with empty seat: speaks SCDriverGetInSound,
    // sets HUD label 4 ("board"), populates target = vehicle, reaches nearby foot bot,
    // skips droideka and hero.
    world.vo.clear();
    let delivered = core.player_command(&mut world, 0, cmd::BOARD);
    assert_eq!(core.last_hud_label, Some(4));
    assert_eq!(world.vo.len(), 1);
    assert_eq!(world.vo[0].property, "SCDriverGetInSound");
    assert_eq!(world.vo[0].context, Some(1.0));
    assert_eq!(world.vo[0].positional, Some(false));
    assert!(delivered.contains(&foot_ci));
    assert!(!delivered.contains(&droideka_ci), "droidekas cannot board");
    assert!(!delivered.contains(&hero_ci), "heroes ignore squad orders");
    let rec = core.controllers[foot_ci].command_record.expect("foot bot board command");
    assert_eq!(rec.kind, cmd::BOARD);
    assert_eq!(rec.target, Some(EntRef { unit: vehicle_unit, generation: 1.0 }));

    // Tick AI scheduler so the foot bot processes BOARD: acknowledges and starts Board agent.
    world.vo.clear();
    for _ in 0..20 {
        world.now += 1.0 / 60.0;
        core.decide(&mut world, &mut draws, 1.0 / 60.0);
    }
    assert!(world.vo.iter().any(|v| v.unit == foot_bot_unit && v.property == "AISCResponseYessirSound"));
    assert_eq!(core.controllers[foot_ci].commands.current.kind, goal::BOARD);

    // 2b) Driver UNBOARD ("EVERYONE OUT"): speaks SCDriverGetOutSound, sets HUD label 5 ("unboard"),
    // delivers to AI gunner aboard the same vehicle even though human has no AI controller.
    world.vo.clear();
    let unboard_time = world.now;
    let delivered = core.player_command(&mut world, 0, cmd::UNBOARD);
    assert_eq!(core.last_hud_label, Some(5));
    assert_eq!(world.vo.len(), 1);
    assert_eq!(world.vo[0].property, "SCDriverGetOutSound");
    assert_eq!(world.vo[0].context, Some(1.0));
    assert_eq!(&*delivered, &[gunner_ci]);
    assert!(!delivered.contains(&foot_ci), "UNBOARD targets crew aboard, not infantry outside");

    // Tick AI scheduler so the AI gunner processes UNBOARD: acknowledges, sets 20 s reboard cooldown,
    // and starts Unboard goal.
    world.vo.clear();
    for _ in 0..20 {
        world.now += 1.0 / 60.0;
        core.decide(&mut world, &mut draws, 1.0 / 60.0);
    }
    assert!(world.vo.iter().any(|v| v.unit == gunner_bot_unit && v.property == "AISCResponseYessirSound"));
    assert!(
        core.controllers[gunner_ci].reboard_at >= unboard_time + 20.0
            && core.controllers[gunner_ci].reboard_at <= world.now + 20.0
    );
    assert_eq!(core.controllers[gunner_ci].commands.current.kind, goal::UNBOARD);

    // 2c) Driver MOVE_OUT and HOLD: no driver VO, no HUD label, and never broadcast outside.
    for silent_kind in [cmd::MOVE_OUT, cmd::HOLD] {
        world.vo.clear();
        let delivered = core.player_command(&mut world, 0, silent_kind);
        assert_eq!(core.last_hud_label, None, "driver kind {silent_kind} has no HUD label");
        assert!(world.vo.is_empty(), "driver kind {silent_kind} has no driver VO");
        assert!(!delivered.contains(&foot_ci), "driver kind {silent_kind} must not order infantry outside");
    }

    // 3) Single-seat / full vehicle (empty_seats == 0): BOARD does nothing (no VO, no HUD, no bots).
    world.empty_seats = 0.0;
    world.vo.clear();
    let delivered = core.player_command(&mut world, 0, cmd::BOARD);
    assert_eq!(core.last_hud_label, None);
    assert!(world.vo.is_empty());
    assert!(delivered.is_empty());
    // UNBOARD still speaks and shows HUD even when full.
    let _ = core.player_command(&mut world, 0, cmd::UNBOARD);
    assert_eq!(core.last_hud_label, Some(5));
    assert_eq!(world.vo.len(), 1);
    assert_eq!(world.vo[0].property, "SCDriverGetOutSound");

    // 4) Leaving the vehicle restores all four infantry orders immediately.
    world.boarded.remove(&0);
    world.units.get_mut(&foot_bot_unit).unwrap().position = Vec3::new(5., 0., 0.);
    world.vo.clear();
    let delivered = core.player_command(&mut world, 0, cmd::FOLLOW);
    assert_eq!(core.last_hud_label, Some(2));
    assert_eq!(world.vo.len(), 1);
    assert_eq!(world.vo[0].property, "SCFieldFollowSound");
    assert_eq!(world.vo[0].context, Some(0.0));
    assert!(delivered.contains(&foot_ci));
}

#[test]
fn squads_hud_label_table_matches_infantry_and_driver_contexts() {
    assert_eq!(squads::hud_label(cmd::MOVE_OUT, 0.0), Some(0));
    assert_eq!(squads::hud_label(cmd::HOLD, 0.0), Some(1));
    assert_eq!(squads::hud_label(cmd::FOLLOW, 0.0), Some(2));
    assert_eq!(squads::hud_label(cmd::AT_EASE, 0.0), Some(3));
    assert_eq!(squads::hud_label(cmd::BOARD, 1.0), Some(4));
    assert_eq!(squads::hud_label(cmd::UNBOARD, 1.0), Some(5));
    assert_eq!(squads::hud_label(cmd::MOVE_OUT, 1.0), None);
    assert_eq!(squads::hud_label(cmd::HOLD, 1.0), None);
    assert_eq!(squads::hud_label(cmd::BOARD, 2.0), None);
    assert_eq!(squads::hud_label(cmd::BOARD, 3.0), None);
}

#[test]
fn real_2004_battle_enforces_vehicle_seat_orders_end_to_end() {
    let Some(content) = std::env::var_os("BFE_CONTENT_DIR") else {
        return;
    };
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            use crate::{
                abi::context::Context,
                gen::{F2SeatCommand, F2SeatOp, SeatReason, WorldClockState, WorldTickInput},
                host::{journal::SQUAD_LABELS, Capture},
                players::{
                    commands::{apply, Command},
                    owner::{Player, Players},
                },
                world::admit::Options,
            };
            use bfe_content::files::DirFiles;

            let root = std::path::PathBuf::from(content);
            let options = Options {
                family: bfe_family::GameFamily::Swbf1,
                map: "nab2".into(),
                side: "rep".into(),
                enhanced: false,
                seed: 1,
                heroes: false,
                unit: Some("rep_inf_clone_trooper".into()),
                name: None,
                bots: Default::default(),
                ..Default::default()
            };
            let context = Context::new();
            let admitted = context
                .world_admit(&DirFiles::new(&root, bfe_family::GameFamily::Swbf1), &options)
                .unwrap();
            context.world_step_init(admitted.setup).unwrap();
            let h = admitted.handles;
            let (explosions, tables) =
                crate::host::content_tables(&context, &root, &options, h.store_source).unwrap();
            context
                .world_host_start(
                    Some(Capture {
                        combat: h.combat,
                        presentation: h.presentation,
                        store_source: h.store_source,
                        explosions,
                    }),
                    tables,
                )
                .unwrap();
            context.world_host_client(h.player, h.edges).unwrap();

            // Run a few ticks so the world and human unit are live.
            let mut input = WorldTickInput {
                clock: WorldClockState {
                    hz: 60.,
                    dt: 1. / 60.,
                    max_steps: 8.,
                    budget: 0.035,
                    max_debt: 8.,
                    ..Default::default()
                },
                ai: true,
                live: true,
                mouse_scale: 1.,
                ..Default::default()
            };
            for tick in 1..=5 {
                input.tick = tick as f64;
                input.dt = 1. / 60.;
                input.at = 1000. + tick as f64 * 1000. / 60.;
                input.units = context.world_prepare_units().unwrap();
                let output = context.world_tick(input.clone()).unwrap();
                assert!(output.accepted);
                input.clock = output.clock;
            }

            context
                .owned(|world| {
                    let handle = world
                        .input
                        .players
                        .pool
                        .get(h.player as usize)
                        .and_then(|p| p.character.clone())
                        .expect("admitted human player handle");
                    let view = crate::battle::f4_connections::wire_view_in(
                        &world.battle,
                        &world.sim.store,
                        &handle,
                    )
                    .expect("human player connection view");
                    let human_unit = view.unit.expect("spawned human unit");

                    // Find a multi-seat vehicle on the map.
                    let hull = world
                        .sim
                        .store
                        .vehicle
                        .iter()
                        .find_map(|(r, v)| (v.alive && v.seats.len() >= 2).then_some(r))
                        .expect("multi-seat vehicle on nab2");
                    let hull_life = world.sim.store.vehicle.get(hull).unwrap().target_generation;
                    // Ensure all seats on this vehicle start empty for a deterministic check.
                    let existing_leases: Vec<Ref<SeatLease>> = world
                        .sim
                        .store
                        .vehicle
                        .get(hull)
                        .unwrap()
                        .seats
                        .iter()
                        .filter_map(|s| s.lease)
                        .collect();
                    for lease in existing_leases {
                        if let Some(u) = world.sim.store.seat_lease.get(lease).and_then(|l| l.unit) {
                            let ul = world.sim.store.unit.get(u).map_or(0.0, |u| u.generation);
                            crate::vehicles::module::f2::live_seats::command_in(
                                world,
                                F2SeatCommand {
                                    op: F2SeatOp::Unboard,
                                    unit: Some(u),
                                    unit_life: ul,
                                    hull: Some(hull),
                                    hull_life,
                                    lease: Some(lease),
                                    index: 0.0,
                                    placement: true,
                                    reason: SeatReason::Exit,
                                    safe: false,
                                    force: true,
                                    promote: None,
                                    post: None,
                                    direction: 0.0,
                                },
                            );
                        }
                    }

                    let mut players = Players::new();
                    players.activate(&mut world.sim.strings, 1);
                    let mut player = Player::new(0, 0., 4);
                    player.character = Some(handle);
                    let key = players.admit(player).unwrap();

                    let collect_squad_and_vo = |w: &mut crate::world::owner::World,
                                                ps: &mut Players,
                                                press_name: &str,
                                                tick: f64|
                     -> (Vec<&'static str>, Vec<String>) {
                        w.sim.events.clear();
                        let code = w.sim.strings.intern_str(press_name);
                        assert!(ps.pool.get_mut(key).unwrap().controls.accept(tick, tick, tick, &[], &[code]));
                        apply(w, ps, key, human_unit, &Command::default(), &[], tick, 1.0, tick / 60.0);
                        let mut squads_out = Vec::new();
                        let mut vo_out = Vec::new();
                        let words = w.sim.events.words();
                        let mut pos = 1;
                        while pos + 1 < words.len() {
                            let ev_code = words[pos] as u32;
                            let len = words[pos + 1] as usize;
                            let rec = &words[pos + 2..pos + 2 + len];
                            if ev_code == crate::gen::EVENT_PLAYER_SQUAD {
                                let e = crate::gen::PlayerSquad::take(
                                    &rec[..crate::gen::PlayerSquad::WORDS],
                                    &rec[crate::gen::PlayerSquad::WORDS..],
                                );
                                squads_out.push(SQUAD_LABELS[e.label as usize]);
                            } else if ev_code == crate::gen::EVENT_AI_VOICE {
                                let e = crate::gen::AiVoiceNotice::take(
                                    &rec[..crate::gen::AiVoiceNotice::WORDS],
                                    &rec[crate::gen::AiVoiceNotice::WORDS..],
                                );
                                vo_out.push(String::from_utf16_lossy(w.sim.strings.units(e.property)));
                            }
                            pos += 2 + len;
                        }
                        (squads_out, vo_out)
                    };

                    // 1) On foot: four infantry orders.
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadFollow", 10.), (vec!["follow"], vec!["SCFieldFollowSound".into()]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadAtEase", 11.), (vec!["atease"], vec!["SCFieldMoveOutSound".into()]));

                    // 2) Board seat 0 (driver) of the multi-seat vehicle.
                    let unit_life = world.sim.store.unit.get(human_unit).unwrap().generation;
                    let board = crate::vehicles::module::f2::live_seats::command_in(
                        world,
                        F2SeatCommand {
                            op: F2SeatOp::Board,
                            unit: Some(human_unit),
                            unit_life,
                            hull: Some(hull),
                            hull_life,
                            lease: None,
                            index: 0.0,
                            placement: true,
                            reason: SeatReason::Exit,
                            safe: false,
                            force: false,
                            promote: None,
                            post: None,
                            direction: 1.0,
                        },
                    );
                    assert!(board.accepted, "human boarded driver seat");
                    // F2 -> "board" / SCDriverGetInSound, F1 -> "unboard" / SCDriverGetOutSound, F3/F4 silent.
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadFollow", 12.), (vec!["board"], vec!["SCDriverGetInSound".into()]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadAtEase", 13.), (vec!["unboard"], vec!["SCDriverGetOutSound".into()]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadMoveOut", 14.), (vec![], vec![]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadHold", 15.), (vec![], vec![]));

                    // 3) Cycle to gunner seat (seat 1): all four keys silent and consumed.
                    let lease = world.sim.store.unit.get(human_unit).unwrap().seat.expect("driver lease");
                    let cycle = crate::vehicles::module::f2::live_seats::command_in(
                        world,
                        F2SeatCommand {
                            op: F2SeatOp::Cycle,
                            unit: Some(human_unit),
                            unit_life,
                            hull: Some(hull),
                            hull_life,
                            lease: Some(lease),
                            index: 0.0,
                            placement: true,
                            reason: SeatReason::Exit,
                            safe: false,
                            force: false,
                            promote: None,
                            post: None,
                            direction: 1.0,
                        },
                    );
                    assert!(cycle.accepted, "human cycled to gunner seat");
                    assert_ne!(world.sim.store.seat_lease.get(world.sim.store.unit.get(human_unit).unwrap().seat.unwrap()).unwrap().index, 0.0);
                    for (t, key_name) in ["squadMoveOut", "squadHold", "squadFollow", "squadAtEase"].into_iter().enumerate() {
                        assert_eq!(collect_squad_and_vo(world, &mut players, key_name, 16. + t as f64), (vec![], vec![]), "gunner {key_name}");
                    }

                    // 4) Exit vehicle: four infantry orders immediately restored.
                    let gunner_lease = world.sim.store.unit.get(human_unit).unwrap().seat.expect("gunner lease");
                    let exit = crate::vehicles::module::f2::live_seats::command_in(
                        world,
                        F2SeatCommand {
                            op: F2SeatOp::Unboard,
                            unit: Some(human_unit),
                            unit_life,
                            hull: Some(hull),
                            hull_life,
                            lease: Some(gunner_lease),
                            index: 0.0,
                            placement: true,
                            reason: SeatReason::Exit,
                            safe: false,
                            force: true,
                            promote: None,
                            post: None,
                            direction: 0.0,
                        },
                    );
                    assert!(exit.accepted, "human exited vehicle");
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadMoveOut", 21.), (vec!["moveout"], vec!["SCFieldMoveOutSound".into()]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadHold", 22.), (vec!["hold"], vec!["SCFieldHoldSound".into()]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadFollow", 23.), (vec!["follow"], vec!["SCFieldFollowSound".into()]));
                    assert_eq!(collect_squad_and_vo(world, &mut players, "squadAtEase", 24.), (vec!["atease"], vec!["SCFieldMoveOutSound".into()]));
                })
                .unwrap();

            context.dispose().unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}
