//! Detached hull sessions join ClientPrediction without creating a World.
//! Cold constructors and collision shapes are shared with authority; frames
//! lend correction bytes and pending input to those prepared private owners.
use super::{input::Sender, receiver::Receiver};
use bfe_content::install::CollisionKernel;
use bfe_content_native::BattleContent;
use bfe_sim::{
    client::{hulls::Session, ClientPrediction},
    collision::CollisionOwner,
    flight::{config::Tunings, Environment},
    gen::{ClientFrame, ClientHull, ClientHullSeat, ClientHullState, ClientMode, ClientResult},
    store::{Ref, Strings},
    vehicles::{
        build::{build, HullSource},
        native::{Collider, Collision, MapRules},
    },
};
use three::Matrix4;
// A private hull session contains the same movement owner used by the client.
// It has class constants, collision services and a mutable continuation, but
// no unit registry, spawning owner or authoritative battle scheduler.
// Restoring a checkpoint always replaces its authority baseline.
struct Hull {
    speed:f64,
    flying:bool,
    owner: ClientPrediction,
    arsenal: super::checkpoint::Mounted,
}
pub struct Fleet {
    world: u32,pub bodies:super::collision::Bodies,
    hulls: Vec<Hull>,
    classes: Vec<Option<usize>>,
    pub state: Option<ClientHullState>,
    pub identity: Option<(f64, f64)>,
    pub walk: [f64; 4],
    pub aim: [f64; 2],
    /// The turn the last tick gave the driver's view besides his own look (the hull carrying it): drawn as the tick
    /// goes by, like the hull, so his view and camera do not move in steps against it.
    carried: f64,
    pub ticks: u64,
    pub continued: bool,
    pub prediction_tick: f64,
    pub alpha: f64,
    /// Hides a small correction of the piloted hull's prediction, as the client's vehicle
    /// smoother does. Fast aircraft allow more travel between corrections.
    pub smoother: bfe_pose::smoothing::SmootherState,
    pub snaps: u64,
    pub correction_metres: f64,
    shown_tick: f64,
    shown_position: [f64; 3],
    shown_source: f64,
    active: Option<usize>,
    frozen_weapons: bool,
    // The vehicle (generation * 65536 + id) whose prediction last failed, logged once.
    failed: f64,
    water:Option<bfe_sim::units::water::WaterState>,last_water:f64,
    /// The flight environment built from this client's files, and whether
    /// the map authored its ceiling, for a match whose authority names the
    /// ceiling.
    flight: Option<(Environment, bool)>,
}
// A single missed update can move a fast flyer farther than the ground
// snap limit. Use the same bounded travel allowance as a Space pilot.
pub(super) fn flight_snap_distance(speed: f64) -> f64 {
    (speed * 0.15).clamp(8., 30.)
}

impl Fleet {
    /// The smoothing offset of the piloted hull's drawn position.
    pub fn offset(&self) -> [f64; 3] {
        if self.identity.is_some() { self.smoother.offset } else { [0.; 3] }
    }
    pub fn decay(&mut self, dt: f64) {
        if self.smoother.decay(0.05, dt) {
            self.smoother.reset();
        }
    }
    /// Where the piloted hull is drawn this frame: between its last two
    /// ticks at the input clock's fraction, with the smoothing offset.
    pub fn shown_position(&self) -> Option<[f64; 3]> {
        let hull = self.state.as_ref()?;
        let from = hull.tick_from.unwrap_or(hull.position);
        let offset = self.offset();
        Some(std::array::from_fn(|k| from[k] + (hull.position[k] - from[k]) * self.alpha.clamp(0., 1.) + offset[k]))
    }
    /// The piloted ground hull's heading as this frame draws it, between its last two ticks.
    fn shown_yaw(&self, hull: &ClientHullState) -> f64 {
        let from = hull.tick_from_yaw.unwrap_or(hull.yaw);
        from + bfe_sim::vehicles::hull::angle(hull.yaw - from) * self.alpha.clamp(0., 1.)
    }
    /// The driver's aim as this frame draws it. A ground hull's driver has every command's look in his predicted
    /// aim: the counts no command has yet turn the shown aim the same way (a craft's stick has no preview).
    pub fn shown_aim(&self, view: &super::seat_view::View, history: &super::replay::History,
        preview: &mut bfe_presentation::network::preview::Phase) -> [f64; 2] {
        use bfe_presentation::network_layout::{net_preview_frame as p, net_preview_output as po};
        let (Some(hull), Some(index)) = (&self.state, self.active) else { return self.aim };
        if self.hulls[index].flying { return self.aim; }
        let a = &mut preview.frame;
        a.fill(0.);
        a[p::ENABLED] = 1.;
        a[p::PREDICTED] = 1.;
        a[p::ZOOM] = 1.;
        a[p::VEHICLE_ACTIVE] = 1.;
        a[p::HULL_YAW] = self.shown_yaw(hull);
        a[p::SEAT_YAW] = self.aim[0] - (1. - self.alpha.clamp(0., 1.)) * self.carried;
        a[p::SEAT_PITCH] = self.aim[1];
        view.preview(a, false);
        history.preview_loose(preview);
        preview.present();
        [preview.output[po::VEHICLE_YAW], preview.output[po::VEHICLE_PITCH]]
    }
    pub fn vehicle_motion(&self)->(f64,f64){
        let Some(index)=self.active.filter(|_|self.identity.is_some())else{return(0.,0.);};
        let Some(state)=self.state.as_ref()else{return(0.,0.);};let hull=&self.hulls[index];
        if hull.flying||!state.alive{return(0.,state.yaw_rate);}
        let speed=state.velocity.iter().map(|v|v*v).sum::<f64>().sqrt();let t=((speed-12.)/((hull.speed*0.85).max(25.)-12.)).clamp(0.,1.);
        (t*t*(3.-2.*t),state.yaw_rate)
    }
    pub fn new(content: &BattleContent, collision: &mut CollisionOwner, world: u32) -> Result<Self, String> {
        let defs = content.defs()?;
        let mut classes = vec![None; defs.registry.classes.len() + 1];let mut geometries=Vec::new();
        let mut hulls = Vec::new();let water=super::water::simulated(content);
        let height=content.content.battle.world.get("mission").and_then(|m|m.get("maxFlyHeight")).and_then(bfe_content::Value::as_f64).unwrap_or(200.);
        let mut flight=bfe_content::Object::new();flight.set(std::rc::Rc::from("ceiling"),bfe_content::Value::Number(height));
        if let Some(authored)=content.content.battle.world.get("flight").and_then(bfe_content::Value::as_object){for(key,value)in authored.entries(){flight.set(std::rc::Rc::from(key),value.clone());}}
        let mut environment=Environment::from_content(&bfe_content::Value::Object(std::rc::Rc::new(flight)),height);environment.assists=true;
        let map_rules = build_map_rules(&content.content.battle.world, content.content.collision.kill_y)?;

        // ClientHull.configure resolves shapes and class constants while
        // loading. Each class owns one private solver; live wire identities
        // select it later. These query bodies stay disabled in the replica
        // collision world, preventing a second copy from blocking movement.
        for class in &defs.vehicles {
            let (Some(id), Some(template)) = (class.registry_id, class.template) else {
                continue;
            };
            let index = hulls.len();
            let t = &content.content.vehicle_templates[template];
            let geometry =
                bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&t.shape.positions), &t.shape.indices);
            let positions = collision.positions(&t.shape.positions);
            let tree = collision.tree(positions, &t.shape.indices, &geometry);
            // createBodyShape installs polygon identities as well as its BVH.
            // Rays need only triangles, but sphere gathering also groups those
            // triangles by authored polygon when the player touches a hull.
            collision.state.trees[tree as usize].polygons.extend_from_slice(&t.shape.polygons);
            let kernel = collision.body_new(tree, 1) as u32;
            let (lo, hi) = bfe_sim::vehicles::build::local_bounds(&t.shape.positions, &t.shape.indices);
            let bounds = [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]];
            let matrix = Matrix4::default().elements;
            let io = collision.io_mut();
            io[20..26].copy_from_slice(&bounds);
            io[26..42].copy_from_slice(&matrix);
            io[42..58].copy_from_slice(&matrix);
            collision.body_set(kernel);collision.enable_body(kernel,false);
            let w = &mut collision.state.worlds[world as usize];
            w.order.push(kernel);
            w.version += 1;
            let name = defs.names.text(class.name);
            let source = HullSource {
                name,
                def: &class.record,
                template: t,
                slot: index,
                slot_matrix: &matrix,
                swbf2: content.content.battle.family == bfe_family::GameFamily::Swbf2,
            };
            let (mut hull, _) = build(&source, index, Ref::new(index as u32, 0), index as u32);
            let mut strings = Strings::default();
            strings.intern_str("");
            if hull.flying {
                hull.flight.init(
                    bfe_sim::flight::config::flight_class(name),
                    bfe_sim::flight::Config::for_family(&class.record, content.content.battle.family),
                    &three::Quaternion::default(),
                );
            }
            let mut row = hull.initial_record(&mut strings);
            row.name = strings.intern_str(name);
            let mut queries = Collision::new(world as usize, None);
            queries.add_collider(
                index as u32,
                Collider {
                    kernel,
                    local_bounds: bounds,
                    walls: vec![-1; hull.probes.len()],
                    springs: vec![],
                },
            );
            queries.prepare(&collision.state);
            let rules = map_rules.clone();
            let speed=hull.speed;let flying=hull.flying;
            // A ground hull's body leans with the ground (its record's tilt and roll); a flyer's
            // quaternion is its whole frame.
            geometries.push(super::collision::Geometry{class:id as usize,tree,bounds,leans:!flying});
            let owner=Session::new(hull,row,strings,queries,rules,environment.clone(),Tunings::default());
            let mut prediction = ClientPrediction::default();
            prediction.install_hull(owner);
            prediction.reserve_native(4096, 32);
            let arsenal = super::checkpoint::Mounted::new(&defs, &mut prediction, Some(id as usize), &[])?;
            classes[id as usize] = Some(index);
            hulls.push(Hull {
                speed,flying,
                owner: prediction,
                arsenal,
            });
        }
        // Remote hulls contribute query geometry only. All private solvers
        // bind the same prepared collider bank, then reserve their query
        // scratch once against its final size. Adding it after the first
        // correction would allocate inside the first replayed movement step.
        let bodies=super::collision::Bodies::new(collision,world,&geometries,hulls.len()as u32);
        for hull in &mut hulls {for(body,collider)in bodies.colliders(){hull.owner.bind_native_collider(body,collider);}
            hull.owner.prepare_native_collision(&mut collision.state);
        }
        let authored = content.content.battle.world.get("flight").and_then(bfe_content::Value::as_object);
        let mut fleet = Self::with(world, bodies, hulls, classes, water);
        fleet.flight = Some((environment, authored.is_some_and(|f| f.get("ceiling").is_some())));
        Ok(fleet)
    }

    /// The simulated water's level this frame, on a map that has water.
    pub(super) fn water_level(&self) -> Option<f64> {
        self.water.as_ref().map(|water| water.level())
    }

    /// A 2005 match's flight ceiling, as its welcome names it: every hull's
    /// environment is built with it where this client's files built one with
    /// the mission's (the ceiling and the fly height), and the map's own
    /// authored values stay.
    pub fn set_flight_ceiling(&mut self, ceiling: f64) {
        let Some((environment, authored_ceiling)) = &mut self.flight else { return };
        environment.max_fly_height = ceiling;
        if !*authored_ceiling { environment.ceiling = Some(ceiling); }
        for hull in &mut self.hulls { hull.owner.set_hull_environment(environment.clone()); }
    }
    #[cfg(test)]
    pub(crate) fn empty_for_test(collision: &mut CollisionOwner, world: u32) -> Self {
        let bodies = super::collision::Bodies::new(collision, world, &[], 0);
        Self::with(world, bodies, Vec::new(), Vec::new(), None)
    }

    fn with(world: u32, bodies: super::collision::Bodies, hulls: Vec<Hull>, classes: Vec<Option<usize>>,
        water: Option<bfe_sim::units::water::WaterState>) -> Self {
        Self {
            world,bodies,
            hulls,
            classes,
            state: None,
            identity: None,
            walk: [0.; 4],
            aim: [0.; 2],
            carried: 0.,
            ticks: 0,
            continued: false,
            prediction_tick: 0.,
            smoother: Default::default(),
            snaps: 0,
            correction_metres: 0.,
            shown_tick: 0.,
            shown_position: [0.; 3],
            shown_source: 0.,
            alpha: 1.,
            active: None,
            frozen_weapons: false,
            failed: -1.,
            water, last_water: 0.,
            flight: None,
        }
    }
    pub fn weapons(&self) -> impl Iterator<Item = bfe_sim::gen::Weapon> + '_ {
        let owner = self
            .identity
            .and_then(|_| self.state.as_ref())
            .and_then(|_| self.active_owner());
        let frozen = self.active.filter(|_| self.frozen_weapons && self.identity.is_some())
            .map_or(&[][..], |i| self.hulls[i].arsenal.rows.as_slice());
        let output = owner.map_or(&[][..], |o| o.output.as_slice());
        let at = if output.len() >= ClientResult::WORDS {
            ClientResult::take(output, &[]).weapons_at as usize
        } else {
            0
        };
        let count = output.get(at).copied().unwrap_or(0.) as usize;
        output
            .get(at + 1..)
            .unwrap_or(&[])
            .chunks_exact(bfe_sim::gen::Weapon::WORDS)
            .take(count)
            .map(|row| bfe_sim::gen::Weapon::take(row, &[]))
            .chain(frozen.iter().cloned())
    }
    fn active_owner(&self) -> Option<&ClientPrediction> {
        self.active.map(|i| &self.hulls[i].owner)
    }
    /// The piloted hull owner's latest frame output (its weapon rows and
    /// mounted shot notices), for the replay to draw its rounds ahead.
    pub fn active_output(&self) -> Option<&[f64]> {
        self.active_owner().map(|owner| owner.output.as_slice())
    }
    /// Predicts the vehicle the player pilots. Prediction only runs ahead of the
    /// server: when it cannot run for this vehicle, the player sees and drives
    /// the vehicle where the server has it, and the reason is logged once.
    pub fn frame(&mut self, receiver: &Receiver, sender: &Sender, words: &mut Vec<f64>, collision: &mut CollisionOwner, source: f64) {
        let Err(reason) = self.predict(receiver, sender, words, collision, source) else { return };
        self.state = None;
        self.identity = None;
        self.continued = false;
        self.frozen_weapons = false;
        self.active = None;
        if let Some(index) = self.piloted(receiver).and_then(|(_, index)| index) {
            self.hulls[index].owner.reset();
        }
        let source = receiver.own.vehicle_generation * 65536. + receiver.own.vehicle;
        if self.failed != source {
            self.failed = source;
            eprintln!("vehicle prediction off for vehicle {} (generation {}): {reason}; showing the server's state",
                receiver.own.vehicle, receiver.own.vehicle_generation);
        }
    }
    /// The hull record the player pilots, and its private prediction hull when its class has one.
    fn piloted<'a>(&self, receiver: &'a Receiver) -> Option<(&'a [f64; bfe_presentation::network_layout::net_record::STRIDE], Option<usize>)> {
        use bfe_presentation::network_layout::{net_kind as k, net_record as r};
        if receiver.own.vehicle == 0. || ![7, 10].contains(&receiver.own.body_schema) {
            return None;
        }
        let row = receiver.record(k::VEHICLE, receiver.own.vehicle, receiver.own.vehicle_generation)?;
        Some((row, self.classes.get(row[r::CLASS_ID] as usize).copied().flatten()))
    }
    // ClientPrediction replays the acknowledged command tail from the exact
    // own body checkpoint. Datagram receipt ACKs are deliberately insufficient:
    // the server can have received an input it has not yet applied.
    // The displayed remote hull and private movement result remain distinct.
    fn predict(
        &mut self,
        receiver: &Receiver,
        sender: &Sender,
        words: &mut Vec<f64>,
        collision: &mut CollisionOwner,
        source: f64,
    ) -> Result<(), &'static str> {
        self.bodies.frame(receiver,collision,self.world);
        if let Some(water)=&mut self.water{water.step((receiver.clock.shown-self.last_water).max(0.)/60.);}self.last_water=receiver.clock.shown;
        self.state = None;
        self.identity = None;
        self.continued = false;
        self.prediction_tick = 0.;
        // A hull the player stopped piloting (another seat, on foot, dead)
        // starts again from authority when the player takes it back: its
        // old continuation would replay the commands of the other seat.
        let was = self.active.take();
        self.frozen_weapons = false;
        let piloted = self.piloted(receiver);
        if let Some(was) = was.filter(|was| piloted.is_none_or(|(_, index)| index != Some(*was))) {
            self.hulls[was].owner.reset();
        }
        let Some((row, index)) = piloted else {
            return Ok(());
        };
        let Some(index) = index else {
            return Err("missing private hull class");
        };
        let Hull { owner, arsenal, flying, .. } = &mut self.hulls[index];
        words.clear();
        words.resize(ClientFrame::WORDS, 0.);
        let hull_at = owner.native_hull_frame(words, receiver.own.body_schema as u32, self.water.as_ref().map_or(f64::NAN,|w|w.level()))?;
        // Compact motion corrections omit gait. On a rewind the client clones
        // the authoritative facade's walk cursor, not the previous prediction
        // (which would advance the same pending ticks a second time).
        let mut hull = ClientHull::take(&words[hull_at as usize..], &[]);
        use bfe_presentation::network_layout::net_record as r;
        hull.walk_phase = row[r::WALK_PHASE] / 1000.;
        hull.walk_blend = row[r::WALK_BLEND] / 255.;
        hull.walk_from_phase = hull.walk_phase;
        hull.walk_from_blend = hull.walk_blend;
        // Ask the replay where the hull is at the tick drawn last, to compare after a rewind.
        if source != self.shown_source {
            self.smoother.reset();
            self.shown_tick = 0.;
        }
        hull.check_tick = self.shown_tick;
        hull.put(&mut words[hull_at as usize..], &mut Vec::new());
        // Collision presence follows the current snapshot's qualified hull
        // identities. The piloted hull is excluded from its own query world;
        // other live hulls remain available to all replayed collision steps.
        // Static map geometry is shared with presentation queries.
        let flags_at = words.len();
        let flags_count = collision
            .state
            .worlds
            .get(self.world as usize)
            .map_or(0, |w| w.order.len());
        words.extend_from_slice(&self.bodies.flags);
        let correction_at = words.len();
        for bytes in receiver.body_bytes[..receiver.body_length].chunks(4) {
            let mut word = [0; 4];
            word[..bytes.len()].copy_from_slice(bytes);
            words.push(u32::from_le_bytes(word) as f64);
        }
        arsenal.restore(receiver)?;
        // Vehicle.fireSeat freezes timers at the authority flight state, even
        // when private movement predicts the following takeoff transition.
        self.frozen_weapons = receiver.own.flight.is_some_and(|state| state != bfe_sim::gen::FlightState::Flying as u8);
        let (weapons_at, weapons_words, mounts_at, mounts_count) = arsenal.write(words, !self.frozen_weapons);
        let (commands_at, commands_count) = sender.history.write(words);
        let frame = ClientFrame {
            mode: ClientMode::Hull,
            epoch: receiver.epoch,
            identity: receiver.own.id,
            generation: receiver.own.generation,
            source,
            authority_tick: receiver.own.tick,
            ignored: -1.,
            hull_at,
            flags_at: flags_at as u32,
            flags_count: flags_count as u32,
            correction_at: correction_at as u32,
            correction_bytes: receiver.body_length as u32,
            weapons_at,
            weapons_words,
            mounts_at,
            mounts_count,
            commands_at,
            commands_count,
            held: sender.history.held(receiver.own.generation),
            flight_held: sender.history.flight_held(receiver.own.generation),
            mouse_scale: 1.,
            ..Default::default()
        };
        frame.put(words, &mut Vec::new());
        owner.predict_session(words, &mut collision.state)?;
        let result = ClientResult::take(&owner.output, &[]);
        self.continued = result.continued;
        self.prediction_tick = result.tick;
        let hull = ClientHull::take(&owner.output[result.hull_at as usize..], &[]);
        let state = ClientHullState::take(&owner.output[hull.state_at as usize..], &[]);
        if result.check_found && self.shown_tick != 0. {
            let snap = if *flying && state.alive {
                flight_snap_distance(state.velocity.iter().map(|v| v * v).sum::<f64>().sqrt())
            } else {
                3.
            };
            let note = self.smoother.note(self.shown_position, result.check_position, snap);
            self.correction_metres += note.size;
            if note.reset {
                self.snaps += 1;
                self.smoother.reset();
            }
        }
        self.shown_tick = result.tick;
        self.shown_position = state.position;
        self.shown_source = source;
        self.state = Some(state);
        self.walk = [
            hull.walk_phase,
            hull.walk_blend,
            hull.walk_from_phase,
            hull.walk_from_blend,
        ];
        if hull.seats_count > 0 {
            let seat = ClientHullSeat::take(&owner.output[hull.seats_at as usize..], &[]);
            self.aim = [seat.aim_yaw, seat.pitch];
            // With nothing new replayed, the last tick is still the one being drawn.
            if result.ticks > 0 || !result.continued { self.carried = result.look_yaw; }
        }
        self.identity = Some((receiver.own.vehicle, receiver.own.vehicle_generation));
        self.active = Some(index);
        self.ticks += result.ticks as u64;
        Ok(())
    }
}

pub(super) fn build_map_rules(world: &bfe_content::Value, kill_y: f64) -> Result<MapRules, String> {
    let text = bfe_sim::world::admit::rows::fleet::map_rules(world)
        .map_err(|e| format!("hull replay map rules: {e:?}"))?;
    let parsed = bfe_content::json::parse(&text)
        .map_err(|e| format!("hull replay map rules json: {e:?}"))?;
    Ok(MapRules::from_json(&parsed, kill_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_presentation::network_layout::{net_kind as k, net_record as r};

    #[test]
    fn fighter_corrections_allow_one_late_update_but_still_snap_teleports() {
        let mut visual = bfe_pose::smoothing::SmootherState::default();
        let threshold = flight_snap_distance(105.);
        assert!(!visual.note([0.; 3], [0., 0., 5.25], threshold).reset);
        assert!(visual.note([0.; 3], [0., 0., 40.], threshold).reset);
        assert_eq!(flight_snap_distance(0.), 8.);
        assert_eq!(flight_snap_distance(400.), 30.);
    }

    #[test]
    fn map_rules_match_server_for_2005_and_2004_worlds() {
        let world_2005 = bfe_content::json::parse(r#"{
            "family":"swbf2",
            "regions":[
                {"name":"damageregion damagerate=1000 personscale=200","type":"box","size":[10,5,10],"center":[0,0,0]},
                {"name":"fall","type":"box","size":[10,5,10],"center":[50,0,0]}
            ],
            "deathRegions":[{"name":"deathregion1","type":"box","size":[10,5,10],"center":[100,0,0]}],
            "mission":{"deathRegions":["fall"]}
        }"#).unwrap();
        let rules_2005 = build_map_rules(&world_2005, -110.0).unwrap();
        assert_eq!(rules_2005.damage.len(), 1);
        assert_eq!(rules_2005.named.len(), 1);
        assert!(rules_2005.regions.is_empty(), "2005 worlds use script regions, not 2004 deathRegions");
        assert!(rules_2005.in_script_death_region(&three::Vector3::new(50.0, 0.0, 0.0)));

        let world_2004 = bfe_content::json::parse(r#"{
            "water":{"cell":10,"offset":[20,20],"grid":4,"cells":[[0,0],[1,1]]},
            "deathRegions":[{"name":"deathregion1","type":"box","size":[10,5,10],"center":[100,0,0]}]
        }"#).unwrap();
        let rules_2004 = build_map_rules(&world_2004, -110.0).unwrap();
        assert_eq!(rules_2004.regions.len(), 1);
        assert!(rules_2004.damage.is_empty());
        assert!(rules_2004.water.as_ref().unwrap().over(-20.0, -20.0));
        assert!(rules_2004.water.as_ref().unwrap().over(-5.0, -5.0));
        assert!(!rules_2004.water.as_ref().unwrap().over(-5.0, -15.0));
    }

    #[test]
    fn piloting_a_class_without_a_prediction_hull_shows_the_server_hull() {
        let mut collision = CollisionOwner::new();
        let world = collision.world_new(0, -1, -1);
        let bodies = super::super::collision::Bodies::new(&mut collision, world, &[], 0);
        let mut fleet = Fleet::with(world, bodies, Vec::new(), vec![None; 16], None);
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.vehicle = 2.;
        receiver.own.vehicle_generation = 1.;
        receiver.own.body_schema = 10;
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::VEHICLE as f64;
        row[r::ID] = 2.;
        row[r::GENERATION] = 1.;
        row[r::CLASS_ID] = 12.;
        receiver.insert_fact(k::VEHICLE, row);
        let sender = Sender::default();
        let mut words = Vec::new();
        for _ in 0..2 {
            fleet.frame(&receiver, &sender, &mut words, &mut collision, 0.);
            assert!(fleet.state.is_none() && fleet.identity.is_none());
            assert_eq!(fleet.failed, 65536. + 2.);
        }
    }
}
