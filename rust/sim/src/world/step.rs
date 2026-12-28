//! Game.step's authoritative interval. The host prepares one input boundary
//! and consumes publication only after every native phase has returned.
//! Each phase retains its original service loans and recursive death/shot
//! journal points; the coordinator never holds a store borrow across an entry.
use crate::{world::owner::World, gen::{WorldTickInput, WorldTickOutput, WorldTickSetup}};

impl World {
    /// Cold binding adopts WaterState's independent authoritative clock.
    /// Ordinary ticks never reimport or advance it from a client frame.
    pub fn step_init(&mut self, setup: &WorldTickSetup) {
        self.tick.water=setup.water.then_some(super::Water {
            time:setup.water_time,height:setup.water_height,bobbing:setup.water_bob,wave:0.0,
        });
    }

    /// The caller keeps input independent of the shared command block.
    /// Calling existing owner entries preserves their independent event epochs,
    /// numeric substeps and publication banks without a host phase dispatcher.
    pub fn step(&mut self, input: &WorldTickInput) -> WorldTickOutput {
        let Some(infantry) = &mut self.units.infantry else { return self.step_world(input) };
        let previous = infantry.tick;
        infantry.tick = input.tick as u32;
        let outcome = self.step_world(input);
        if outcome.accepted {
            crate::units::infantry::contact::observe_lives(self);
        } else if let Some(infantry) = &mut self.units.infantry {
            infantry.tick = previous;
        }
        outcome
    }

    fn step_world(&mut self, input: &WorldTickInput) -> WorldTickOutput {
        let mut output = WorldTickOutput {clock:input.clock.clone(),..Default::default()};
        if input.dt.is_finite() && input.dt >= 0.0 && input.tick.is_finite() && !self.tick.running
            && crate::units::f3::registered_viewpoint_in(&self.units).is_some_and(|r|self.sim.store.unit.get(r).is_some())
            && input.tick==input.clock.tick+1.0
            && super::clock::advance(&mut output.clock,input.dt,false,&mut CompletedClock)==Ok(1.0) {
            // The match's players act before the world advances, as its
            // host did between ticks. The host read each of those commands'
            // publications as it made them; here it reads only the tick's,
            // so their rows stay deferred and encode against what it last
            // consumed, like every command made inside the tick.
            self.tick.running=true;
            crate::players::step::run(self,input);
            // A life begun since the last tick, or by a player just now, may throw in this one.
            crate::units::f3_items::bind_lives_in(self);
            // The host delivers these notices with the clock of the tick before,
            // as it did when it ran the players itself.
            output.players_events=self.sim.events.len() as u32;
            let water=self.tick.water.as_mut();
            let level=if let Some(water)=water {
                let level=water.step(input.dt);output.water_time=water.time;output.wave=water.wave;level
            }else{f64::NAN};
            output.level=level;
            crate::ordnance::module::ord_water_in(self,0,u32::from(level.is_finite()));
            crate::ordnance::module::ord_water_in(self,1,u32::from(level.is_finite()));
            if input.ai {
                for (index, kind) in [0.0,2.0,3.0,1.0].into_iter().enumerate() {
                    if input.squads & (1<<index)==0 {continue;}
                    let Some(local)=crate::units::f3::registered_viewpoint_in(&self.units) else {continue};
                    let Some(unit)=self.sim.store.unit.get(local) else {continue};
                    if unit.combat.dead {continue;}
                    let Some(character)=unit.character.and_then(|r| crate::battle::f4_core::character_handle_in(&mut self.battle, r)) else {continue};
                    let command=crate::gen::AiPlayerCommand {character,kind,time:input.tick/60.0};
                    self.sim.calls.result(crate::gen::AiPlayerCommand::WORDS,|row,heap|command.put(row,heap));
                    if crate::ai::owned::entry::ai_world_command_in(self)!=0 {output.squads|=1<<index;}
                }
            }
            crate::vehicles::module::f2::world_level_in(self,if level.is_finite() {level}else{0.0});
            crate::space::step_world_in(self, input.dt);
            crate::battle::ground_doors::step_in(self, input.dt);
            crate::battle::ground_anims::step_in(self, input.dt);
            crate::battle::ground_anims::put_out_in(self);
            crate::battle::f4_live::f4_viewpoint_clock_in(self);
            if input.camera!=0 {crate::cameras::world_frame(self,input.camera,input.offline_camera);}
            let ai = !input.ai || crate::ai::owned::entry::ai_world_phase_in(self) != 0;
            if !input.ai {
                self.ai.begin_nav_tick(input.tick as u32);
            }
            // 2005 space battles only: the bot pilots send their controls.
            if ai && input.ai { crate::space::pilots::after_ai_in(self, input.dt); }
            // 2005 space battles only: soldiers meet a craft's bodies for soldiers.
            let units = |w: &mut World| crate::units::f3::f3_step_in(w, input.units, input.dt, level, input.tick);
            if ai && crate::space::hulls_meet(self, crate::space::flight::HullMeets::Soldiers, units) != 0 {
                if input.live { crate::battle::f4_live::f4_live_in(self); }
                output.ordnance = crate::ordnance::module::ord_update_in(self,input.dt);
                let targets = crate::units::f3_items::world_targets_in(self);
                if let Some(targets)=targets {
                    output.items = crate::items::module::items_update_in(self,input.dt, targets);
                }
                crate::battle::f4_tail::f4_tail_in(self);
                if input.ai { crate::ai::owned::entry::ai_world_dangers_in(self); }
                output.accepted = targets.is_some();
            }
            self.tick.running=false;
            // Each producer kept dirty rows and retired leases until this point.
            // Commit their encoded baselines once, against what the host consumed.
            crate::units::f3::publish_changed_in(self);
        }
        output
    }
}

pub fn world_step_init_in(w: &mut World) -> Option<&mut [f64]> {
    let setup={let(row,heap)=w.sim.calls.args();WorldTickSetup::take(row,heap)};
    w.step_init(&setup); Some(&mut w.tick.input[..])
}

pub fn world_step_run_in(w: &mut World) -> Option<&[f64]> {
    let input=WorldTickInput::take(&w.tick.input,&[]);
    let output=w.step(&input);
    let result=&mut w.tick.output;
    result.begin(1,WorldTickOutput::WORDS);
    let (row,heap)=result.row(0);output.put(row,heap);result.finish();Some(&result.words[..])
}

// Game.step consumes one already-stamped command, so pacing and host now()
// are outside this interval. Reuse FixedClock's compensated arithmetic and
// publish its completion after the tick's ordered notices have been delivered.
struct CompletedClock;
impl super::clock::Host for CompletedClock {
    fn now(&mut self,_:&mut crate::gen::WorldClockState)->f64 {0.0}
    fn step(&mut self,_:&mut crate::gen::WorldClockState,_:f64,_:f64) {}
}

