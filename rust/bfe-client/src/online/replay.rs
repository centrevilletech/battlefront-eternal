//! ClientPrediction supplies the private viewpoint; snapshot publication stays
//! authoritative at the server. This host packs the generated frame once and
//! lends the same prepared collision geometry to movement and display queries.
use crate::local::space::SeatHeld;
use super::{input::{Sender, PRESS_LASTS, STATE_TICKS}, receiver::Receiver};
use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use bfe_content_native::BattleContent;
use bfe_sim::{
    client::ClientPrediction,
    collision::CollisionOwner,
    gen::{ClientFrame, ClientResult, ClientShot, Soldier},
};
use std::{cell::RefCell, rc::Rc};
mod recon;
pub(crate) mod recon_shots;
pub(crate) use recon::{ReconShot, ReconTurn, ReconView};
pub const COMMANDS: usize = 128;
/// A correction this far (metres, counting the offset still easing) snaps the drawn body to the prediction.
pub const SNAP: f64 = 2.5;
/// The same for a soldier shoved out of a craft made on the pad he stood on: the hull's reach, eased as a push.
pub const PAD_PUSH_SNAP: f64 = 12.;
/// The time in which a correction shrinks to a third, in seconds, and the same for what a silence of the link leaves.
const EASE: f64 = 0.05;
const SILENCE_EASE: f64 = 0.1;
/// The server lets go of his keys after this many ticks without a command. A state this long after the one before ends a
/// silence in which that may have happened while his screen still showed him walking.
const LETS_GO: f64 = 30.;
/// His screen may go on by this many ticks more in one picture than he has made commands. That is how the lead of his clock
/// is set. When it is more, a silence had held it back.
const MADE_UP: f64 = 3.;
pub type Collision = Rc<RefCell<Box<CollisionOwner>>>;

#[inline(never)]
fn alloc_collision() -> Collision {
    Rc::new(RefCell::new(Box::new(CollisionOwner::new())))
}

/// Mouse motion that is in no command yet (the 60 Hz input clock has not
/// taken it), with the mouse settings it will be sent with, and how far that
/// clock is into its tick. The picture follows it on every drawn frame; the
/// simulation sees the same counts in the next command.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Loose {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub invert: bool,
    pub alpha: f64,
}
impl Loose {
    /// The counts turn a soldier's shown aim exactly as the next tick's
    /// replay will turn his body: divided by the weapon's zoom, through
    /// Soldier.lookRaw with its posture rate and pitch limits.
    pub fn turn(&self, body: &mut Soldier, zoom: f64) {
        self.turn_scaled(body, zoom, None);
    }

    /// `turn` with an explicit yaw multiplier for 2005 infantry.
    pub fn turn_scaled(&self, body: &mut Soldier, zoom: f64, turn_scale: Option<f64>) {
        if self.x == 0. && self.y == 0. {
            return;
        }
        let zoom = zoom.max(1.);
        let dx = self.x.clamp(-10000., 10000.) / zoom;
        let dy = self.y.clamp(-10000., 10000.) / zoom;
        let scale = self.scale.min(2.);
        match turn_scale {
            Some(ts) => body.look_raw_scaled(dx, dy, scale, self.invert, ts),
            None => body.look_raw(dx, dy, scale, self.invert),
        }
    }
}

// Retain the original command/relative-look pair until an applied checkpoint
// acknowledges it. Transport receipt alone cannot discard replay history.
pub struct History {
    /// The look the newest command has not taken (see [`Loose`]).
    pub loose: Loose,
    /// The tick of the newest correction; before the first, none is covered.
    pub corrected_tick: f64,
    rows: [ClientCommand; COMMANDS],
    looks: [ClientLook; COMMANDS],
    flights: [ClientFlightCommand; COMMANDS],
    seat_held: [SeatHeld; COMMANDS],
    space_sent: [bool; COMMANDS],
    /// He walks on a server. It fires for him only by the presses it has had, whatever he holds (see [`History::lost_holds`]).
    pub(super) on_foot: bool,
    /// For each trigger, the acknowledged command whose press began the newest hold, and the newest command whose press the
    /// server never had or has forgotten.
    began: [f64; 2],
    void: [f64; 2],
    swbf2_controls: [bfe_sim::units::infantry::Controls; COMMANDS],
    at: usize,
    count: usize,
    pub refused: u64,
    // The keys of the newest command the authority has applied, and its life.
    // Replay holds them through ticks that have no pending command of their own.
    held: u32,
    foot_axes: [f64; 2],
    held_generation: f64,
    // The same for a flyer's controls (throttle, brake, roll, boost).
    flight_held: u32,
    // The last acknowledged Space pilot controls for `held_generation`.
    held_pilot: bfe_sim::space::local::PilotControls,
    // The last acknowledged held 2005 soldier controls for `held_generation`.
    held_swbf2_controls: bfe_sim::units::infantry::Controls,
    // The newest command sent had the primary trigger down, and its life.
    firing: bool,
    // The same for the secondary trigger.
    secondary: bool,
    firing_generation: f64,
}
impl Default for History {
    fn default() -> Self {
        Self {
            loose: Loose::default(),
            corrected_tick: f64::NEG_INFINITY,
            rows: std::array::from_fn(|_| ClientCommand::default()),
            looks: std::array::from_fn(|_| ClientLook::default()),
            flights: std::array::from_fn(|_| ClientFlightCommand::default()),
            seat_held: [SeatHeld::default(); COMMANDS],
            space_sent: [false; COMMANDS],
            on_foot: false,
            began: [0.; 2],
            void: [f64::NEG_INFINITY; 2],
            swbf2_controls: [bfe_sim::units::infantry::Controls::default(); COMMANDS],
            at: 0,
            count: 0,
            refused: 0,
            held: 0,
            foot_axes: [0.; 2],
            held_generation: -1.,
            flight_held: 0,
            held_pilot: bfe_sim::space::local::PilotControls::default(),
            held_swbf2_controls: bfe_sim::units::infantry::Controls::default(),
            firing: false,
            secondary: false,
            firing_generation: -1.,
        }
    }
}
/// Whether a command presses each trigger, the primary and the secondary one.
fn presses(c: &ClientCommand) -> [bool; 2] {
    use bfe_sim::gen::ClientAction::{FirePrimary, FireSecondary};
    [(c.primary_count, FirePrimary), (c.secondary_count, FireSecondary)].map(|(count, action)| count != 0 || c.actions & (1 << action as u8) != 0)
}
/// The held bits of the given triggers.
fn trigger_bits(which: [bool; 2]) -> u32 {
    use bfe_sim::gen::ClientHeld::{Primary, Secondary};
    u32::from(which[0]) << Primary as u8 | u32::from(which[1]) << Secondary as u8
}
impl History {
    pub fn clear(&mut self) {
        (self.on_foot, self.began, self.void) = (false, [0.; 2], [f64::NEG_INFINITY; 2]);
        self.loose = Loose::default();
        self.corrected_tick = f64::NEG_INFINITY;
        self.at = 0;
        self.count = 0;
        self.held = 0;
        self.foot_axes = [0.; 2];
        self.held_generation = -1.;
        self.flight_held = 0;
        self.held_pilot = bfe_sim::space::local::PilotControls::default();
        self.held_swbf2_controls = bfe_sim::units::infantry::Controls::default();
        self.firing = false;
        self.secondary = false;
        self.firing_generation = -1.;
    }
    pub fn acknowledge(&mut self, sequence: f64) {
        while self.count != 0 && self.rows[self.at].sequence <= sequence {
            // The state before this one was past the time in which the server takes a press, and did not have it.
            let row = &self.rows[self.at];
            for (trigger, _) in presses(row).into_iter().enumerate().filter(|(_, press)| *press) {
                self.began[trigger] = row.sequence;
                if row.tick + PRESS_LASTS < self.corrected_tick { self.void[trigger] = row.sequence; }
            }
            self.held = self.rows[self.at].held;
            self.foot_axes = self.rows[self.at].foot_axes;
            if self.held_generation != self.rows[self.at].generation {
                self.held_pilot = bfe_sim::space::local::PilotControls::default();
                self.held_swbf2_controls = bfe_sim::units::infantry::Controls::default();
            }
            self.held_generation = self.rows[self.at].generation;
            self.flight_held = self.flights[self.at].held;
            let c = self.swbf2_controls[self.at];
            let primary_held = self.rows[self.at].held & (1 << bfe_sim::gen::ClientHeld::Primary as u8) != 0;
            self.held_swbf2_controls = bfe_sim::units::infantry::Controls {
                sprint: c.sprint,
                block: c.block,
                hold_to_block: c.hold_to_block,
                melee_held: if primary_held {
                    c.melee_held
                } else {
                    c.melee_held & !bfe_sim::combat::combo::ComboButton::Fire.bit()
                },
                ..Default::default()
            };
            if self.space_sent[self.at] {
                self.held_pilot = crate::local::space::controls(
                    &self.rows[self.at],
                    &self.looks[self.at],
                    &self.flights[self.at],
                    self.seat_held[self.at],
                );
            }
            self.at = (self.at + 1) % COMMANDS;
            self.count -= 1;
        }
    }
    // The world keeps the last applied keys down until a newer command
    // replaces them. Another life starts with none.
    pub fn held(&self, generation: f64) -> u32 {
        if self.held_generation == generation { self.held & !trigger_bits(self.lost_hold(0)) } else { 0 }
    }
    fn foot_axes(&self, generation: f64) -> [f64; 2] {
        if self.held_generation == generation { self.foot_axes } else { [0.; 2] }
    }
    pub fn flight_held(&self, generation: f64) -> u32 {
        if self.held_generation == generation { self.flight_held } else { 0 }
    }
    /// Marks a command as transmitted on the wire with a `PILOT` record so
    /// Space prediction replays only commands the server can actually receive.
    pub fn mark_space_sent(&mut self, sequence: u32) {
        for n in 0..self.count {
            let idx = (self.at + n) % COMMANDS;
            if self.rows[idx].sequence as u32 == sequence {
                self.space_sent[idx] = true;
                return;
            }
        }
    }
    /// Returns the last sent Space pilot controls acknowledged at or before
    /// `ack_sequence` for `generation`, matching `Mailbox::take_command`.
    pub fn held_pilot(
        &self,
        ack_sequence: u32,
        generation: f64,
    ) -> bfe_sim::space::local::PilotControls {
        let mut held = if self.held_generation == generation {
            self.held_pilot
        } else {
            bfe_sim::space::local::PilotControls::default()
        };
        for n in 0..self.count {
            let idx = (self.at + n) % COMMANDS;
            let row = &self.rows[idx];
            let seq = row.sequence as u32;
            if seq > ack_sequence {
                break;
            }
            if row.generation == generation && self.space_sent[idx] {
                held = crate::local::space::controls(
                    row,
                    &self.looks[idx],
                    &self.flights[idx],
                    self.seat_held[idx],
                );
            }
        }
        held
    }
    /// The primary trigger is down in the newest command of this life.
    pub fn firing(&self, generation: f64) -> bool {
        self.firing && self.firing_generation == generation && !self.lost_hold(self.count)[0]
    }
    /// The secondary trigger is down in the newest command of this life.
    pub fn secondary_held(&self, generation: f64) -> bool {
        self.secondary && self.firing_generation == generation && !self.lost_hold(self.count)[1]
    }
    pub fn push(&mut self, c: &ClientCommand, look: &ClientLook, flight: &ClientFlightCommand, tick: f64, generation: f64, sequence: f64) {
        self.push_with_seat(c, look, flight, SeatHeld::default(), tick, generation, sequence);
    }
    pub fn push_with_seat(&mut self, c: &ClientCommand, look: &ClientLook, flight: &ClientFlightCommand, seat_held: SeatHeld, tick: f64, generation: f64, sequence: f64) {
        // The command took every count there was: none is loose until the
        // frame says so again, and none can be applied twice.
        self.loose.x = 0.;
        self.loose.y = 0.;
        self.firing = c.held & (1 << bfe_sim::gen::ClientHeld::Primary as u8) != 0;
        self.secondary = c.held & (1 << bfe_sim::gen::ClientHeld::Secondary as u8) != 0;
        self.firing_generation = generation;
        if self.count == COMMANDS {
            self.at = (self.at + 1) % COMMANDS;
            self.count -= 1;
            self.refused += 1;
        }
        let at = (self.at + self.count) % COMMANDS;
        self.rows[at] = c.clone();
        self.rows[at].tick = tick;
        self.rows[at].generation = generation;
        self.rows[at].sequence = sequence;
        self.rows[at].sent = true;
        self.looks[at] = look.clone();
        self.flights[at] = flight.clone();
        self.seat_held[at] = seat_held;
        self.space_sent[at] = false;
        self.swbf2_controls[at] = bfe_sim::units::infantry::Controls::default();
        self.count += 1;
    }
    /// When the sender reports a new press for a held trigger, predict that press once.
    pub(super) fn pressed(&mut self, fires: &[bfe_presentation::network::outbound::Fire]) {
        use bfe_sim::gen::ClientAction;
        let Some(newest) = self.count.checked_sub(1) else { return };
        let row = &mut self.rows[(self.at + newest) % COMMANDS];
        for fire in fires.iter().filter(|fire| fire.pressed && !fire.held) {
            let (count, id, action) = if fire.button == 0 {
                (&mut row.primary_count, &mut row.primary_id, ClientAction::FirePrimary)
            } else {
                (&mut row.secondary_count, &mut row.secondary_id, ClientAction::FireSecondary)
            };
            if *count == 0 {
                (*count, *id) = (1, 0.);
                row.actions |= 1 << action as u8;
            }
        }
    }
    /// The battle scatters a shot by the number its press was sent with, so the
    /// newest command's press takes that number for the replay's shot.
    pub(super) fn sent_press(&mut self, button: u8, id: u32) {
        let Some(newest) = self.count.checked_sub(1) else { return };
        let row = &mut self.rows[(self.at + newest) % COMMANDS];
        let (count, press) = if button == 0 { (row.primary_count, &mut row.primary_id) } else { (row.secondary_count, &mut row.secondary_id) };
        if count != 0 { *press = f64::from(id); }
    }
    /// Attach the exact 2005 soldier controls produced for the command with `sequence`.
    pub fn set_swbf2_controls(&mut self, sequence: f64, controls: bfe_sim::units::infantry::Controls) {
        for n in (0..self.count).rev() {
            let idx = (self.at + n) % COMMANDS;
            if self.rows[idx].sequence == sequence {
                self.swbf2_controls[idx] = controls;
                return;
            }
        }
    }
    /// Held-only 2005 controls of the newest acknowledged command in `generation`.
    pub fn held_swbf2_controls(&self, generation: f64) -> bfe_sim::units::infantry::Controls {
        let mut held = if self.held_generation == generation { self.held_swbf2_controls } else { Default::default() };
        if self.lost_hold(0)[0] { held.melee_held &= !bfe_sim::combat::combo::ComboButton::Fire.bit(); }
        held
    }
    pub(super) fn write_swbf2_controls(&self, out: &mut Vec<bfe_sim::units::infantry::Controls>) {
        out.clear();
        for (n, lost) in self.lost_holds(STATE_TICKS).skip(1).enumerate() {
            let mut controls = self.swbf2_controls[(self.at + n) % COMMANDS];
            if lost[0] {
                let fire = bfe_sim::combat::combo::ComboButton::Fire.bit();
                (controls.melee_held, controls.melee_pressed) = (controls.melee_held & !fire, controls.melee_pressed & !fire);
            }
            controls.offhand_pressed &= !lost[1];
            out.push(controls);
        }
    }
    /// The press of command `sequence` counts for nothing at the server, nor does an older one, until he presses again.
    pub(super) fn forget_press(&mut self, trigger: usize, sequence: f64) { self.void[trigger] = self.void[trigger].max(sequence); }
    /// The server has the press of command `sequence`, which a guess had taken for lost.
    pub(super) fn recall_press(&mut self, trigger: usize, sequence: f64) {
        if self.void[trigger] == sequence { self.void[trigger] = f64::NEG_INFINITY; }
    }
    /// For the acknowledged commands and then for each waiting one: whether each trigger is up at the server although he
    /// holds it, because it does not have the press that began the hold. Without this the replay would fire that hold from
    /// every state again. A press counts as missing too once a state is `ticks` past it without it. If it still arrives, a
    /// later state tells of it.
    fn lost_holds(&self, ticks: f64) -> impl Iterator<Item = [bool; 2]> + '_ {
        let mut lost = std::array::from_fn(|trigger| self.on_foot && self.began[trigger] <= self.void[trigger]);
        std::iter::once(lost).chain((0..self.count).map(move |n| {
            let row = &self.rows[(self.at + n) % COMMANDS];
            for (trigger, _) in presses(row).into_iter().enumerate().filter(|(_, press)| *press) {
                lost[trigger] = self.on_foot && (row.sequence <= self.void[trigger] || row.tick + ticks <= self.corrected_tick);
            }
            lost
        }))
    }
    fn lost_hold(&self, waiting: usize) -> [bool; 2] { self.lost_holds(STATE_TICKS).nth(waiting).unwrap_or_default() }
    pub fn newest_sequence(&self) -> u32 { self.newest().0 }
    /// The newest waiting command (0: none waits) and its tick.
    fn newest(&self) -> (u32, f64) {
        if self.count == 0 { return (0, 0.); }
        let row = &self.rows[(self.at + self.count - 1) % COMMANDS];
        (row.sequence as u32, row.tick)
    }
    pub fn space_pending(
        &self,
        ack_sequence: u32,
    ) -> impl Iterator<Item = (u32, u32, u32, bfe_sim::space::local::PilotControls)> + '_ {
        (0..self.count).filter_map(move |n| {
            let idx = (self.at + n) % COMMANDS;
            let row = &self.rows[idx];
            let seq = row.sequence as u32;
            (seq > ack_sequence && self.space_sent[idx]).then(|| {
                (
                    row.tick.max(0.0) as u32,
                    seq,
                    row.generation.max(0.0) as u32,
                    crate::local::space::controls(
                        row,
                        &self.looks[idx],
                        &self.flights[idx],
                        self.seat_held[idx],
                    ),
                )
            })
        })
    }
    /// The look no command has yet, alone: for a view whose commands the
    /// prediction has already replayed (a pilot's seat). It goes in the last
    /// look row, the owner's loose group, with the settings the next command
    /// will carry, at the input clock's fraction of its tick (a turret's
    /// servo is drawn that far into the step those counts will drive).
    pub fn preview_loose(&self, phase: &mut bfe_presentation::network::preview::Phase) {
        use bfe_presentation::network_layout::{net_preview_frame as f, net_preview_look as l};
        let last = phase.looks.len() / l::STRIDE - 1;
        phase.looks[last * l::STRIDE + l::X] = self.loose.x;
        phase.looks[last * l::STRIDE + l::Y] = self.loose.y;
        phase.frame[f::LOOKS] = 1.;
        phase.frame[f::HAS_LOOSE] = 1.;
        phase.frame[f::SCALE] = self.loose.scale;
        phase.frame[f::INVERT] = self.loose.invert as u8 as f64;
        phase.frame[f::INPUT_ALPHA] = self.loose.alpha;
        phase.frame[f::PRESENT_ALPHA] = self.loose.alpha;
        phase.frame[f::COMMANDS] = 0.;
    }
    // The native display borrows the same acknowledged command tail as
    // movement replay. Shared Preview owns servo integration and angle arcs.
    pub fn preview(&self, phase: &mut bfe_presentation::network::preview::Phase) {
        use bfe_presentation::network_layout::{net_preview_command as c, net_preview_frame as f, net_preview_look as l};
        self.preview_loose(phase);
        // The last look row is the loose group's.
        let count = self.count.min(phase.commands.len() / c::STRIDE).min(phase.looks.len() / l::STRIDE - 1);
        phase.frame[f::COMMANDS] = count as f64;
        for n in 0..count {
            let index = (self.at + n) % COMMANDS;
            let row = &mut phase.commands[n * c::STRIDE..][..c::STRIDE];
            row.fill(0.);
            row[c::LOOK_AT] = n as f64;
            row[c::LOOK_COUNT] = 1.;
            row[c::LOOK_SENT] = 1.;
            row[c::HAS_SCALE] = self.rows[index].has_mouse_scale as u8 as f64;
            row[c::SCALE] = self.rows[index].mouse_scale;
            row[c::HAS_INVERT] = self.rows[index].invert.is_some() as u8 as f64;
            row[c::INVERT] = self.rows[index].invert.unwrap_or(false) as u8 as f64;
            // A 2005 turret's stick and turn-key speed, as the world takes them (turn right
            // turns yaw down, as the mouse does).
            let held = self.rows[index].held;
            let key_turn = f64::from(held & (1 << crate::generated_input::ClientHeld::TurnRight as u32) != 0)
                - f64::from(held & (1 << crate::generated_input::ClientHeld::TurnLeft as u32) != 0);
            let pad = self.flights[index].pad_axes;
            row[c::RATE_TURN] = -(key_turn + pad[0].clamp(-1., 1.)).clamp(-1., 1.);
            row[c::RATE_PITCH] = -pad[1].clamp(-1., 1.);
            phase.looks[n * l::STRIDE + l::X] = self.looks[index].x;
            phase.looks[n * l::STRIDE + l::Y] = self.looks[index].y;
        }
    }
    /// [`History::preview`] for a gun that turns by its speed in time. While a stick or key is held
    /// only every second command is sent, so the newest correction can cover the tick of a command
    /// that no receipt names yet. The gun has turned that tick already: the command gives only its
    /// mouse counts, to the first command after the correction.
    pub fn preview_ahead(&self, phase: &mut bfe_presentation::network::preview::Phase) {
        use bfe_presentation::network_layout::{net_preview_command as c, net_preview_frame as f};
        self.preview(phase);
        let count = phase.frame[f::COMMANDS] as usize;
        let covered = (0..count.saturating_sub(1)).take_while(|n| self.rows[(self.at + n) % COMMANDS].tick <= self.corrected_tick).count();
        phase.commands.copy_within(covered * c::STRIDE..count * c::STRIDE, 0);
        phase.commands[c::LOOK_AT] = 0.;
        phase.commands[c::LOOK_COUNT] = covered as f64 + 1.;
        phase.frame[f::COMMANDS] = (count - covered) as f64;
    }
    // Frame-relative offsets describe the look spans too. No per-command
    // callback, string key or intermediate object reaches the replay owner.
    pub(super) fn write(&self, words: &mut Vec<f64>) -> (u32, u32) {
        let start = words.len();
        words.resize(start + self.count * ClientCommand::WORDS, 0.);
        let looks = words.len();
        for n in 0..self.count {
            let row = &self.looks[(self.at + n) % COMMANDS];
            words.extend([row.x, row.y]);
        }
        let flights = words.len();
        let mut empty = Vec::new();
        for n in 0..self.count {
            let at = words.len();
            words.resize(at + ClientFlightCommand::WORDS, 0.);
            self.flights[(self.at + n) % COMMANDS].put(&mut words[at..], &mut empty);
        }
        for (n, lost) in self.lost_holds(STATE_TICKS).skip(1).enumerate() {
            use bfe_sim::gen::ClientAction::{FirePrimary, FireSecondary};
            let mut c = self.rows[(self.at + n) % COMMANDS].clone();
            c.held &= !trigger_bits(lost);
            for (_, action, count) in [(lost[0], FirePrimary, &mut c.primary_count), (lost[1], FireSecondary, &mut c.secondary_count)].into_iter().filter(|(lost, ..)| *lost) {
                c.actions &= !(1 << action as u8);
                *count = 0;
            }
            c.look_at = (looks + n * ClientLook::WORDS) as u32;
            c.look_count = 1;
            c.flight_at = (flights + n * ClientFlightCommand::WORDS) as u32;
            c.put(&mut words[start + n * ClientCommand::WORDS..], &mut empty);
        }
        (start as u32, self.count as u32)
    }
}
/// A round the player's own weapon fired in this frame's replay, ahead of
/// the world's answer (WeaponPrediction's shot notice): the tick it fired
/// on, the weapon (its place in the battle's weapon list), the trigger, the
/// spread it drew and his body as it fired.
pub struct Shot {
    pub tick: f64,
    pub weapon: usize,
    // The charge level it fired at (0: none; n: the weapon's nth charge).
    pub level: usize,
    pub button: u32,
    pub spread: [f64; 2],
    pub position: [f64; 3],
    pub aim: [f64; 2],
    // Where the shot was sent to aim (the command's fire aim: converged on
    // the point under the crosshair in third person), which the world's
    // round follows; the body's own aim when no command carried one.
    pub fire: [f64; 2],
    pub posture: usize,
    pub air: bool,
    // A droideka's, from its gun counter's gun (`gun`) to the point its
    // reticle is on, not from a soldier's gun origin along the aim.
    pub walker: bool,
    pub gun: f64,
    // A seated player's round: the mount and seat it left from, whose drawn
    // muzzle it starts at instead of a soldier's gun origin.
    pub vehicle: Option<MountedGun>,
    // A piloted recon droid's round: combat definition id, channel, muzzle origin and direction.
    pub recon: Option<ReconShot>,
    // The display resolves the posed gun before sound and rumble read
    // this same replay. A gun held at its authored limit emits no shot.
    pub(crate) suppressed: std::cell::Cell<bool>,
    // Displayed firing ray for mounted shots and Battlefront II weapon effects.
    pub(crate) origin: std::cell::Cell<Option<[f64; 3]>>,
    pub(crate) direction: std::cell::Cell<Option<[f64; 3]>>,
}
impl Shot {
    pub fn mount_key(&self) -> Option<(u32, u32, usize)> {
        self.vehicle.map(|gun| (gun.identity.0, gun.identity.1, gun.seat))
    }
}

/// A 2005 class's stealth field as a weapon that shows its use: its place in
/// the battle's weapon list, the id its sounds and clips go by, and its trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StealthDevice {
    pub def: usize,
    pub weapon: usize,
    pub channel: usize,
}
impl StealthDevice {
    fn new(defs: &bfe_content::defs::Defs, class: &bfe_content::defs::ClassDef, slot: usize) -> Option<Self> {
        let &def = class.weapons.get(slot)?;
        let weapon = defs.weapons.get(def)?;
        let channel = weapon.record.get("channel").and_then(bfe_content::Value::as_f64).unwrap_or(0.) as usize;
        Some(Self { def, weapon: weapon.registry_id? as usize, channel })
    }
}

/// The player's own stealth field, as his predicted weapons show it.
#[derive(Default)]
struct OwnStealth {
    life: [f64; 3],
    /// Whether it was on when last read; none before the first reading of a life.
    on: Option<bool>,
    /// The server's tick at that reading.
    read: f64,
    /// It was switched on in this frame.
    cue: bool,
    /// Counts those frames, for an owner that looks more than once in one.
    serial: u32,
}
impl OwnStealth {
    fn begin(&mut self, life: [f64; 3]) {
        self.cue = false;
        if self.life != life {
            (self.life, self.on, self.read) = (life, None, f64::NEG_INFINITY);
        }
    }
    fn switch_on(&mut self) {
        self.cue = true;
        self.serial = self.serial.wrapping_add(1);
    }
    fn predicted(&mut self, on: bool, tick: f64) {
        if on && self.on == Some(false) {
            self.switch_on();
        }
        (self.on, self.read) = (Some(on), tick);
    }
    /// The server's report shows a press only while the prediction does not:
    /// a press it showed is reported a round trip later.
    fn reported(&mut self, tick: f64) {
        if !self.cue && tick - self.read > STEALTH_REPORT_TICKS {
            self.switch_on();
        }
    }
}
const STEALTH_REPORT_TICKS: f64 = 60.;

/// The wire kind is part of the identity. Hulls and emplacements can have
/// the same id and generation. Slots select weapons, channels identify rounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MountedGun {
    pub kind: u32,
    pub identity: (u32, u32),
    pub seat: usize,
    pub slot: usize,
    pub barrel: usize,
}

/// ClientFrame.source is a continuation key. Compare the full lease before
/// issuing one, since packing the kind, seat and two u32s in a double loses
/// bits. Keep these keys disjoint from infantry's class ids.
#[derive(Default)]
struct MountSource {
    lease: Option<(u32, u32, u32, usize)>,
    serial: u32,
}
impl MountSource {
    fn update(&mut self, lease: Option<(u32, u32, u32, usize)>) -> f64 {
        if self.serial == 0 || self.lease != lease {
            self.lease = lease;
            self.serial = self.serial.wrapping_add(1).max(1);
        }
        -f64::from(self.serial)
    }
}

/// Mounted notices have no actor rows. Resolve each weapon in this result's
/// own arsenal, then leave the pose to the frame that draws its rig.
fn push_mounted_shots(
    shots: &mut Vec<Shot>,
    output: &[f64],
    (kind, id, generation, seat): (u32, u32, u32, usize),
    position: [f64; 3],
) {
    use bfe_sim::gen::Weapon;
    let Some(header) = output.get(..ClientResult::WORDS) else { return };
    let result = ClientResult::take(header, &[]);
    let Some(notices) = output.get(result.shots_at as usize..) else { return };
    let Some((count, weapons)) = output.get(result.weapons_at as usize..).and_then(|rows| rows.split_first()) else { return };
    for row in notices.as_chunks::<{ ClientShot::WORDS }>().0.iter().take(result.shots_count as usize) {
        let notice = ClientShot::take(row, &[]);
        let slot = notice.weapon as usize;
        if notice.kind != 0 || slot >= *count as usize {
            continue;
        }
        let Some(weapon) = weapons.as_chunks::<{ Weapon::WORDS }>().0.get(slot) else { continue };
        let Some(index) = Weapon::take(weapon, &[]).def.0.checked_sub(1) else { continue };
        let barrel = notice.visual_gun.map_or(0, |gun| gun.barrel as usize);
        shots.push(Shot {
            tick: notice.tick,
            weapon: index as usize,
            level: notice.level as usize,
            button: notice.button,
            spread: [notice.yaw, notice.pitch],
            position,
            // Soldier fields are unused for mounted shots. Their world ray
            // is resolved after the seat and turret previews have run.
            aim: [0.; 2],
            fire: [0.; 2],
            posture: 0,
            air: false,
            walker: false,
            gun: 0.,
            vehicle: Some(MountedGun { kind, identity: (id, generation), seat, slot, barrel }),
            recon: None,
            suppressed: Default::default(),
            origin: Default::default(),
            direction: Default::default(),
        });
    }
}
/// Which gun a droideka's predicted round leaves from: the world's gun
/// counter at its last correction, moved on by every round shown since then
/// (rounds the world had not fired by that correction's tick). Every such
/// round's tick is kept until a correction covers it (room for 64 is made at
/// the start, more only after 64 rounds without a correction).
struct WalkerGuns {
    fired: Vec<f64>,
}
impl WalkerGuns {
    fn new() -> Self {
        Self { fired: Vec::with_capacity(64) }
    }
    fn clear(&mut self) {
        self.fired.clear();
    }
    /// The gun counter the next round will take, the world's having been
    /// `gun` at its correction of `corrected` (nothing recorded).
    fn peek(&self, gun: f64, corrected: f64) -> f64 {
        gun + self.fired.iter().filter(|&&t| t > corrected).count() as f64
    }
    /// The gun counter for a round shown at `tick`, the world's counter
    /// having been `gun` at its correction of `corrected`.
    fn next(&mut self, gun: f64, corrected: f64, tick: f64) -> f64 {
        self.fired.retain(|&t| t > corrected);
        self.fired.push(tick);
        gun + (self.fired.len() - 1) as f64
    }
}

// ClientPrediction is the sole private gameplay continuation. This adapter
// retains only prerequisites, acknowledged commands and generated results.
// It cannot spawn entities, publish authoritative state or run a World tick.
// Infantry, mounted weapons and hull sessions all restore wire checkpoints.
pub struct Replay {
    pub collision: Collision,
    pub world: u32,
    owner: Box<ClientPrediction>,
    classes: Vec<Option<[f64; Soldier::WORDS]>>,
    /// A 2005 battle's class tuning by class id, read from this client's
    /// copy of the matched content by the rule the server's admission uses.
    pub swbf2_classes: Vec<Option<bfe_sim::movement::soldier::swbf2::Tuning>>,
    /// The 2005 stealth field of each class that has one.
    swbf2_stealth: Vec<Option<bfe_sim::units::infantry::CloakDef>>,
    stealth_devices: Vec<Option<StealthDevice>>,
    stealth: OwnStealth,
    /// Per-class 2005 melee combo machines for own-hero prediction.
    swbf2_melee_machines: Vec<Option<bfe_sim::combat::combo::ComboMachine>>,
    /// Retained per-frame scratch copying pending 2005 controls without allocating.
    swbf2_cmd_controls: Vec<bfe_sim::units::infantry::Controls>,
    /// A soldier class of a 2005 battle whose numbers this client's content
    /// does not give (the earliest in the class list), and why: such a client
    /// cannot take part.
    pub swbf2_refused: Option<(String, String)>,
    words: Vec<f64>,
    class: usize,
    pub body: Option<Soldier>,
    pub displayed: Option<Soldier>,
    before: Option<Soldier>,
    // How far the last displayed frame was into its tick.
    alpha: f64,
    look_yaw: f64,
    // The last tick shown and where the body was at it. When newer authority
    // moves that tick, the difference is eased out of the picture, not popped.
    shown_tick: f64,
    shown_position: [f64; 3],
    /// The newest command at the last picture, and the tick of the state it was drawn from.
    shown_command: u32,
    shown_state: f64,
    pub smoother: bfe_pose::smoothing::SmootherState,
    /// What a silence left is being eased.
    silence_left: f64,
    /// Corrections bigger than the smoother hides (shown as a jump), and the summed size of all.
    pub snaps: u64,
    pub correction_metres: f64,
    display: super::own_view::Display,
    walker_view: super::own_view::Walker,
    /// The player's own droideka as this frame draws it (see own_view::Walker).
    pub walker: Option<super::own_view::ShownWalker>,
    /// The yaw and pitch of the player's view in this frame, whatever he controls: the minimap's
    /// heading, and the aim his own droideka is drawn with.
    pub view: [f64; 2],
    /// The pose shared by the recon droid, its camera and its instruments.
    pub(crate) recon: Option<ReconView>,
    recon_replay: Box<recon::ReconReplay>,
    /// The droid's rounds shown ahead of the world, and the world's answers.
    pub(crate) recon_shots: recon_shots::ReconShots,
    // The zoom the prediction will divide the next tick's look by, while it predicts the body.
    predicted_zoom: Option<f64>,
    life: [f64; 3],
    pub fleet: Box<super::hull_replay::Fleet>,
    /// A Space battle's craft hulls in the soldier's collision world.
    craft_hulls: Option<super::space_hulls::CraftHulls>,
    pub space: Option<Box<super::space_receiver::SpacePredictor>>,
    /// An online 2005 battle on the ground: its doors, handed to the receiver when it connects.
    pub(crate) ground_doors: Option<Box<super::ground_doors::GroundDoors>>,
    props: super::props::Props,
    pub ticks: u64,
    weapon_at: usize,
    weapon_count: usize,
    arsenal: Box<super::checkpoint::Arsenal>,
    mounted: Box<super::checkpoint::Mounted>,
    mount_source: MountSource,
    /// The rounds this frame's replay fired for the first time.
    pub shots: Vec<Shot>,
    /// The tick of the newest round shown for each trigger.
    shown_rounds: [f64; 2],
    // Each weapon's ShotDelay in ticks, by its place in the weapon list, and
    // the tick a droideka's repeater may next be shown firing: a droideka's
    // weapons are not replayed here, so its bolts are drawn from the held
    // trigger at the weapon's own rate until the world's copies arrive.
    shot_delays: Vec<f64>,
    // Each weapon definition's (is a repair tool, its channel, its
    // ShotDelay in seconds), by place in the weapon list, and the repair
    // tool the last correction left firing (its definition and life).
    repair_facts: Vec<(bool, u8, f64)>,
    restored_repair_note: Option<(usize, f64)>,
    walker_next: f64,
    walker_ahead: bool,
    // Instant Action keeps the local world's arsenal for HUD, throws and repair,
    // even when drawing the predicted soldier and his rounds.
    followed: bool,
    local_prediction: bool,
    // The droideka rounds shown ahead of the world.
    walker_guns: WalkerGuns,
    // The reason and life whose prediction last failed, logged once.
    failed: Option<(&'static str, [f64; 3])>,
    // The flight ceiling last applied via `set_flight_ceiling`, so repeated
    // calls with the same value do not reset `self.class`.
    flight_ceiling: Option<f64>,
}
impl Replay {
    /// The mission fixes these settings for the epoch. Install them once,
    /// after its welcome and before the first predicted tick.
    pub(super) fn apply_flight_welcome(&mut self, receiver: &Receiver) -> Result<(), &'static str> {
        let Some(ceiling) = receiver.flight_ceiling else { return Ok(()); };
        if self.flight_ceiling == Some(ceiling) { return Ok(()); }
        if !receiver.landing_regions.is_empty() {
            let space = self.space.as_mut().ok_or("landing regions outside a Space battle")?;
            space.set_landing_regions(&receiver.landing_regions)?;
        }
        self.set_flight_ceiling(ceiling);
        Ok(())
    }

    /// A 2005 match's flight ceiling, as its welcome names it, in place of the
    /// one this client's files give: every class's soldier constants and
    /// every hull's flight environment take it, before any predicted tick.
    pub fn set_flight_ceiling(&mut self, ceiling: f64) {
        if self.flight_ceiling == Some(ceiling) {
            return;
        }
        self.flight_ceiling = Some(ceiling);
        for row in self.classes.iter_mut().flatten() {
            let mut soldier = Soldier::take(row, &[]);
            soldier.max_fly_height = ceiling;
            soldier.put(row, &mut Vec::new());
        }
        // The mover takes its class's constants again at the next step.
        self.class = usize::MAX;
        self.fleet.set_flight_ceiling(ceiling);
    }

    /// The gun counter the player's droideka's next round will take: the
    /// world's at its last correction, moved on by the rounds shown since.
    pub fn walker_next_gun(&self, r: &Receiver) -> f64 {
        self.walker_guns.peek(r.own.walker_gun, r.own.tick)
    }

    /// The first visible surface in the 2005 weapon's line of sight. A wall or another
    /// collision body in front of the building prevents its identification.
    pub(crate) fn aimed_building(&self, (from, dir): ([f64; 3], [f64; 3]), far: f64, ignore: i32, visible: u32) -> Option<usize> {
        let length = dir[0].hypot(dir[1]).hypot(dir[2]);
        if !length.is_finite() || length <= f64::EPSILON {
            return None;
        }
        let (body, _) = super::space_hulls::sight_ray(
            &mut self.collision.borrow_mut(), self.world, ignore, &self.space.as_ref()?.meta.data.bounds,
            (from, dir.map(|v| v / length)), far,
        )?;
        // In chase view the weapon and the camera need not see the same surface.
        if u32::try_from(body).ok()? != visible {
            return None;
        }
        self.props.building_for_body(visible)
    }

    /// The mounted subject stays out of its camera and aiming rays.
    pub fn mounted_body(&self, receiver: &Receiver) -> Option<u32> {
        let (id, generation, _) = receiver.own.mount?;
        self.mount_body(receiver, receiver.own.mount_kind, (id, generation))
    }

    /// A sight line may end at the hull or emplacement being identified.
    pub(crate) fn mount_body(&self, receiver: &Receiver, kind: u32, (id, generation): (u32, u32)) -> Option<u32> {
        use bfe_presentation::network_layout::{net_kind as k, net_record as r};
        match kind {
            k::VEHICLE => self.fleet.bodies.hull((id, generation)).map(|(body, _)| body),
            k::TURRET => {
                let turret = receiver.record(k::TURRET, id.into(), generation.into())?;
                self.props.built_body(turret[r::BUILDING] as usize)
            }
            _ => None,
        }
    }
    /// The ship gun the player works from a chair, by its building.
    pub(crate) fn chair(&self, receiver: &Receiver) -> Option<usize> {
        use crate::local::flight_view::OwnSpaceOverride;
        let space = receiver.space.as_ref()?;
        match self.space.as_ref().and_then(|s| s.override_pose.as_ref()) {
            Some(OwnSpaceOverride::Chair { chair, .. }) => Some(chair.building),
            Some(_) => None,
            None => Some(space.sample(receiver.clock.shown)?.0.chair?.building),
        }
    }
    /// The body the target panel's sight passes through: the player's mount, or the
    /// ship gun worked from a chair, which stands in its own gunner's view.
    pub(crate) fn sight_body(&self, receiver: &Receiver) -> Option<u32> {
        self.mounted_body(receiver).or_else(|| self.built_body(self.chair(receiver)?))
    }
    /// The body that stands for building `index` now.
    pub(crate) fn built_body(&self, index: usize) -> Option<u32> {
        self.props.built_body(index)
    }

    /// The client's prediction state, built straight through.
    pub fn new(content: &BattleContent) -> Result<Self, String> {
        crate::loading_work::finish(Self::admit(content))
    }

    /// `new` in loading steps: the collision install, the prop bodies, the
    /// fleet, the arsenal and the mounts each end a step when the loading
    /// frame's time is used up. No GPU work.
    pub async fn admit(content: &BattleContent) -> Result<Self, String> {
        let collision = alloc_collision();
        let installed = bfe_content::install::install_stepped(
            &mut **collision.borrow_mut(),
            &content.content.collision,
            &content.buildings_bvh,
            content.terrain_bvh.as_ref(),
            crate::loading_work::checkpoint,
        )
        .await?;
        crate::loading_work::checkpoint().await;
        let defs = content.defs()?;
        let mut classes = vec![None; defs.registry.classes.len() + 1];
        // Soldier constants come from the authority's class constructor. The
        // private owner never substitutes a native movement implementation.
        let height = content
            .content
            .battle
            .world
            .get("mission")
            .and_then(|m| m.get("maxFlyHeight"))
            .and_then(bfe_content::Value::as_f64)
            .unwrap_or(200.);
        for c in super::checkpoint::player_classes(&defs) {
            let Some(id) = c.registry_id else {
                continue;
            };
            if c.walker_clips.is_some() {
                continue;
            }
            // A 2005 class's body by the rule its authority builds it with.
            let s = match content.content.battle.family {
                bfe_family::GameFamily::Swbf2 => bfe_sim::movement::soldier::swbf2::classes::soldier_body(&c.record, height, c.getup_time, c.dive_time),
                bfe_family::GameFamily::Swbf1 => bfe_sim::units::class::soldier_body(&c.record, height, c.getup_time, c.dive_time),
            };
            let mut row = [0.; Soldier::WORDS];
            s.put(&mut row, &mut Vec::new());
            classes[id as usize] = Some(row);
        }
        crate::loading_work::checkpoint().await;
        let mut props = super::props::Props::new(&mut collision.borrow_mut(), installed.world, &content.content)?;
        let ground_doors = super::ground_doors::GroundDoors::admit(&content.content)?;
        crate::loading_work::checkpoint().await;
        let mut owner = Box::new(ClientPrediction::default());
        owner.configure_actor(&[0.]).map_err(str::to_string)?;
        // A Space battle's craft hulls join the soldier's world before the fleet sizes its flags and the
        // replay sizes its collision caches.
        let space_meta = super::space_receiver::SpaceClientMeta::build(
            &content.content.battle,
            Some(&defs),
            &mut collision.borrow_mut(),
            installed.world as usize,
        );
        let craft_hulls = space_meta.as_ref()
            .map(|meta| super::space_hulls::CraftHulls::new(&meta.data, &mut collision.borrow_mut(), installed.world));
        let fleet = Box::new(super::hull_replay::Fleet::new(content, &mut collision.borrow_mut(), installed.world)?);
        let recon_replay = Box::new(recon::ReconReplay::new(content)?);
        crate::loading_work::checkpoint().await;
        owner.configure_actor(&[0.]).map_err(str::to_string)?;
        owner.prepare_actor_collision(&collision.borrow().state, installed.world);
        let arsenal = Box::new(super::checkpoint::Arsenal::new(&defs, &mut owner)?);
        crate::loading_work::checkpoint().await;
        let buildings = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle);
        let mounted = Box::new(super::checkpoint::Mounted::new(&defs, &mut owner, None, &buildings)?);
        owner.reserve_native(4096, 32);
        // A 2005 battle's soldier classes, by the rule its admission reads them.
        let mut swbf2_stealth = Vec::new();
        let mut stealth_devices = Vec::new();
        let (mut swbf2_classes, mut swbf2_melee_machines, mut swbf2_refused) = (Vec::new(), Vec::new(), None);
        if content.content.battle.family == bfe_family::GameFamily::Swbf2 {
            swbf2_classes = vec![None; defs.registry.classes.len() + 1];
            swbf2_stealth = vec![None; swbf2_classes.len()];
            stealth_devices = vec![None; swbf2_classes.len()];
            swbf2_melee_machines = vec![None; defs.registry.classes.len() + 1];
            for c in super::checkpoint::player_classes(&defs) {
                match bfe_sim::movement::soldier::swbf2::classes::of_class(&content.content, &defs, c) {
                    Some(Ok(tuning)) => {
                        if let Some(id) = c.registry_id {
                            if let Some(slot) = swbf2_classes.get_mut(id as usize) {
                                *slot = Some(tuning);
                                let field = bfe_sim::units::infantry::cloak_def(&c.record);
                                swbf2_stealth[id as usize] = field;
                                stealth_devices[id as usize] = field.and_then(|field| StealthDevice::new(&defs, c, field.arsenal_index));
                            }
                            let side = defs.names.text(c.side);
                            if let (Some(slot), Ok(Some(machine))) = (
                                swbf2_melee_machines.get_mut(id as usize),
                                bfe_sim::units::infantry::melee_machine(
                                    &c.record,
                                    side,
                                    |path| content.textures.read(path).ok(),
                                ),
                            ) {
                                *slot = Some(machine);
                            }
                        }
                    }
                    Some(Err(why)) if swbf2_refused.is_none() => swbf2_refused = Some((defs.names.text(c.name).to_string(), why)),
                    _ => {}
                }
            }
        }
        let space = space_meta.map(|meta| {
            let mut space = Box::new(super::space_receiver::SpacePredictor::new(
                meta,
                collision.clone(),
                installed.world as usize,
            ));
            space.attach_animated_bodies(&props.animated_bodies());
            space
        });
        if let Some(space) = &space {
            props.bind_space_buildings(space.building_instances());
        }
        Ok(Self {
            ground_doors,
            props,
            fleet,
            craft_hulls,
            space,
            arsenal,
            mounted,
            mount_source: MountSource::default(),
            collision,
            world: installed.world,
            owner,
            classes,
            swbf2_classes,
            swbf2_stealth,
            stealth_devices,
            stealth: OwnStealth::default(),
            swbf2_melee_machines,
            swbf2_cmd_controls: Vec::with_capacity(COMMANDS),
            swbf2_refused,
            words: Vec::with_capacity(16384),
            class: usize::MAX,
            body: None, displayed: None, before: None, alpha: 0., look_yaw: 0., shown_tick: 0., shown_position: [0.; 3], shown_command: 0, shown_state: 0.,
            smoother: Default::default(), silence_left: 0., snaps: 0, correction_metres: 0., display: Default::default(),
            walker_view: Default::default(), walker: None, view: [0.; 2], recon: None, recon_replay, recon_shots: Default::default(), predicted_zoom: None, life: [0.; 3],
            ticks: 0,
            weapon_at: 0,
            weapon_count: 0,
            shots: Vec::with_capacity(32),
            shown_rounds: [0.; 2],
            shot_delays: defs.weapons.iter().map(|weapon| weapon.record.get("ShotDelay").and_then(bfe_content::Value::as_f64).unwrap_or(0.) * 60.).collect(),
            repair_facts: defs
                .weapons
                .iter()
                .map(|weapon| {
                    (
                        weapon.record.get("base").and_then(bfe_content::Value::as_str) == Some("repair"),
                        weapon.record.get("channel").and_then(bfe_content::Value::as_f64).unwrap_or(0.) as u8,
                        weapon.record.get("ShotDelay").and_then(bfe_content::Value::as_f64).unwrap_or(0.),
                    )
                })
                .collect(),
            restored_repair_note: None,
            walker_next: 0.,
            walker_ahead: false,
            followed: false,
            local_prediction: false,
            walker_guns: WalkerGuns::new(),
            failed: None,
            flight_ceiling: None,
        })
    }
    // HUD, arms and audio borrow the same completed arsenal. Iteration
    // exposes fixed generated rows rather than constructing weapon objects.
    // A hull result takes precedence through its own session identity; stale
    // infantry output is hidden whenever the current frame did not replay it.
    pub fn weapons(&self) -> impl Iterator<Item = bfe_sim::gen::Weapon> + '_ {
        self.owner
            .output
            .get(self.weapon_at + 1..)
            .unwrap_or(&[])
            .chunks_exact(bfe_sim::gen::Weapon::WORDS)
            .take(self.weapon_count)
            .map(|row| bfe_sim::gen::Weapon::take(row, &[]))
            .chain(self.fleet.weapons())
    }
    /// The tick the predicted body stands at.
    pub fn predicted_tick(&self) -> f64 { self.shown_tick }
    /// The tick it is displayed at, with the part of it a frame between two
    /// ticks shows.
    pub fn displayed_tick(&self) -> f64 { if self.before.is_some() { self.shown_tick - 1. + self.alpha } else { self.shown_tick } }
    /// The predicted energy of a 2005 soldier of `class`, as a share of what he
    /// can hold (below nought after an overdraw); none while his body is not predicted.
    pub fn swbf2_energy(&self, class: usize) -> Option<f64> {
        let tuning = self.swbf2_classes.get(class)?.as_ref().filter(|tuning| tuning.energy_capacity > 0.)?;
        self.body.as_ref()?;
        Some((self.swbf2_state()?.energy / tuning.energy_capacity).clamp(-1., 1.))
    }
    /// A 2005 soldier's predicted energy, sprint and roll.
    pub fn swbf2_state(&self) -> Option<&bfe_sim::movement::soldier::swbf2::State> {
        self.body.as_ref()?;
        self.owner.swbf2_state()
    }
    /// A 2005 hero's predicted melee combo state, clip clock, blade mask, swing turn, and turn factor.
    pub fn swbf2_melee(&self) -> Option<bfe_sim::client::PredictedMelee> {
        self.body.as_ref()?;
        self.owner.swbf2_melee()
    }
    /// The player's own shots are shown from this client's own firing (the
    /// replayed arsenal, or a droideka's held trigger), so the world's
    /// record of each is not shown again. Local 2005 battles handle rounds
    /// separately from the restored weapons (see shots_ahead).
    pub fn ahead(&self) -> bool {
        (self.body.is_some() && !self.followed) || self.walker_ahead
    }
    /// The player's own shots come from this client's firing (`shots`): the
    /// replayed body, a droideka's held trigger, or a local 2005 battle's
    /// predicted soldier. What shows, sounds or plays
    /// a shot leaves the world's record of each alone when this holds.
    pub fn shots_ahead(&self) -> bool {
        self.ahead() || self.local_prediction
    }
    /// The repair tool in the player's hand, as the server's last
    /// correction restored it (see `restored_repair_in`), for `generation`.
    pub fn restored_repair(&self, own: &super::receiver::Own) -> Option<usize> {
        let (def, generation) = self.restored_repair_note?;
        (generation == own.generation
            && own.alive
            && own.mount.is_none()
            && own.vehicle == 0.
            && !own.walker
            && own.remote.is_none()
            && self.body.is_some())
        .then_some(def)
    }
    // Recompute `restored_repair_note` from the restored arsenal and the
    // newest command's triggers, after a frame restored or predicted it.
    fn note_restored_repair(&mut self, r: &Receiver, sender: &Sender) {
        let generation = r.own.generation;
        let held = [sender.history.firing(generation), sender.history.secondary_held(generation)];
        let current = r.own.alive
            && r.own.mount.is_none()
            && r.own.vehicle == 0.
            && !r.own.walker
            && r.own.remote.is_none()
            && self.body.is_some()
            && self.fleet.identity.is_none();
        self.restored_repair_note = restored_repair_in(&self.arsenal.rows, &self.repair_facts, current, held).map(|def| (def, generation));
    }
    /// BFE_HUD_TRACE: each weapon's lock (target id, life, elapsed) as the
    /// server's last correction restored it, before this client replays.
    pub fn restored_locks(&self) -> Vec<(f64, f64, f64)> {
        self.arsenal.rows.iter().map(|w| (w.lock_target_id, w.lock_generation, (w.lock_elapsed * 100.).round() / 100.)).collect()
    }
    pub fn selected(&self) -> [f64; 2] {
        if self.fleet.identity.is_some() {
            return [0.; 2];
        }
        let at = self.weapon_at + 1 + self.weapon_count * bfe_sim::gen::Weapon::WORDS;
        self.owner.output.get(at..at + 2).map_or([0.; 2], |v| [v[0], v[1]])
    }
    /// Tick of the latest predicted soldier body stored in `self.body`.
    pub fn shown_tick(&self) -> f64 {
        self.shown_tick
    }
    /// The body as this frame draws it: between its last two ticks at
    /// `alpha`, and turned by the mouse motion no command has taken yet
    /// (`loose`, at the weapon's zoom), so the view follows the mouse at
    /// the frame rate while the body's ticks stay as the simulation ran them.
    /// A droideka, which is not replayed here, is drawn between the server's
    /// corrections of `own`.
    pub fn present(&mut self, alpha: f64, dt: f64, loose: &Loose, own: &super::receiver::Own) {
        let zoom = look_zoom(self.predicted_zoom, own.zoom);
        self.walker = None;
        if own.alive && own.walker && own.mount.is_none() && self.body.is_none() {
            self.walker = Some(self.walker_view.sample(own, self.life, dt));
        } else {
            self.walker_view.forget();
        }
        self.fleet.alpha = alpha;
        self.fleet.decay(dt);
        if let Some(space) = &mut self.space {
            space.present(alpha, dt);
        }
        // Without a prediction, `follow` eases on from the pose shown last.
        if let Some(view) = self.recon_replay.present(alpha, dt, loose) {
            self.recon = Some(view);
        }
        self.present_body(alpha, dt);
        if let Some(shown) = &mut self.displayed {
            turn_by_loose(&self.owner, loose, shown, zoom);
        }
    }
    fn present_body(&mut self, alpha: f64, dt: f64) {
        self.alpha = alpha;
        self.displayed = self.body.as_ref().map(|body| self.display.sample(body, self.before.as_ref(), self.look_yaw, self.life, alpha, dt));
        let tau = if self.silence_left > 0. { SILENCE_EASE } else { EASE };
        self.silence_left = (self.silence_left - dt.max(0.)).max(0.);
        if self.smoother.decay(tau, dt) || self.displayed.is_none() {
            self.smoother.reset();
            self.silence_left = 0.;
        }
        if let Some(shown) = &mut self.displayed {
            for axis in 0..3 {
                shown.position[axis] += self.smoother.offset[axis];
            }
        }
    }
    /// The tick of the newest predicted body and the tick this frame displays
    /// it at (between the tick before and that one), while a body is predicted.
    pub(crate) fn predicted_ticks(&self) -> Option<(f64, f64)> {
        if self.followed {
            return self.local_prediction.then(|| (self.shown_tick, self.displayed_tick()));
        }
        self.body.as_ref().map(|_| (self.shown_tick, self.shown_tick - 1. + self.alpha))
    }
    /// Predicted `(newest_tick, displayed_tick)` while a 2005 on-foot soldier body is
    /// predicted by `swbf2_predict_frame` (Instant Action and online).
    pub(crate) fn swbf2_predicted_ticks(&self) -> Option<(f64, f64)> {
        (self.body.is_some()
            && self.fleet.identity.is_none()
            && !self.recon_replay.active()
            && self.owner.swbf2_state().is_some())
            .then(|| self.predicted_ticks())
            .flatten()
    }
    /// Per-tick predicted 2005 soldier poses from the most recent `swbf2_predict_frame`.
    pub(crate) fn swbf2_steps(&self) -> &[bfe_sim::client::Swbf2StepPose] {
        self.owner.swbf2_steps()
    }
    /// Predicted 2005 weapon rows and selected slots from the most recent replay.
    pub(crate) fn swbf2_weapons(&self) -> (&[bfe_sim::gen::Weapon], [f64; 2]) {
        self.owner.swbf2_weapons()
    }
    /// The predicted zoom factor while the own infantry body is replayed, if any.
    pub fn predicted_zoom(&self) -> Option<f64> {
        self.predicted_zoom.filter(|zoom| zoom.is_finite())
    }
    /// The zoom factor to display and aim with for the own player: the replayed
    /// prediction while alive on foot (non-walker, non-mounted, non-remote),
    /// falling back to the server's last published zoom otherwise.
    pub fn display_zoom(&self, own: &super::receiver::Own) -> f64 {
        let on_foot = own.alive && own.mount.is_none() && !own.walker && own.remote.is_none();
        if on_foot {
            look_zoom(self.predicted_zoom, own.zoom)
        } else {
            own.zoom.max(1.)
        }
    }
    /// Whether the own soldier, on foot, looks through a zoomed weapon.
    pub(crate) fn zoomed_on_foot(&self, own: &super::receiver::Own) -> bool {
        own.alive && own.mount.is_none() && !own.walker && own.remote.is_none() && self.display_zoom(own) > 1.
    }
    /// The local world still publishes the parked soldier while his droid is
    /// out. Keep that pose for drawing him, but let the pilot keep his aim.
    pub(crate) fn follow(&mut self, receiver: &Receiver, sender: &mut Sender, own: &mut super::receiver::Own, dt: f64) {
        if !self.recon_replay.active() {
            self.recon = ReconView::sample(self.recon, receiver, sender, dt);
        }
        if let Some(recon) = self.recon {
            sender.yaw = recon.aim[0];
            sender.pitch = recon.aim[1];
        }
        if let Some(body) = &self.displayed {
            own.position = body.position;
            own.posture = body.posture as usize;
            own.air = body.air.map_or(0, |a| a as u8 + 1);
            if own.remote.is_none() {
                sender.yaw = body.aim_yaw;
                sender.pitch = body.aim_pitch;
            }
        }
        if let Some(walker) = &self.walker {
            own.position = walker.position;
        }
        self.view = [sender.yaw, sender.pitch];
    }
    /// On foot in a local 2005 battle, draw the same movement interval we
    /// already replay for firing. Keep the sender's per-frame mouse preview.
    pub(crate) fn present_local(&mut self, r: &Receiver, sender: &Sender, dt: f64) {
        self.stealth.begin([r.epoch, r.own.id, r.own.generation]);
        self.present_local_view(r, sender, dt);
        self.note_reported_stealth(r);
        self.recon_shots.frame(r);
    }
    fn present_local_view(&mut self, r: &Receiver, sender: &Sender, dt: f64) {
        let on_foot = r.own.alive && r.own.mount.is_none() && r.own.vehicle == 0.
            && !r.own.walker && r.own.remote.is_none() && r.space.is_none();
        if on_foot && self.predict(r, sender).is_ok() && self.body.is_some() && self.fleet.identity.is_none() {
            self.followed = true;
            self.local_prediction = true;
            self.present_local_body(sender.history.loose.alpha, dt);
            if let Some(shown) = &mut self.displayed {
                apply_local_infantry_aim(shown, r, sender);
            }
            self.restore_local_weapons(r, sender);
        } else if r.own.alive && r.own.remote.is_some() && self.predict(r, sender).is_ok() && self.recon_replay.active() {
            self.followed = true;
            self.local_prediction = true;
            self.recon = self.recon_replay.present(sender.history.loose.alpha, dt, &sender.history.loose);
            self.body = r.infantry_view.as_ref().and_then(|view| view.sample(r.clock.shown));
            self.displayed = self.body.clone();
            if let Some(shown) = &mut self.displayed {
                if let Some(constants) = self.classes.get(r.own.class).and_then(Option::as_ref) {
                    let class = Soldier::take(constants, &[]);
                    shown.max_turn = class.max_turn;
                    shown.max_pitch = class.max_pitch;
                    shown.pitch_limits = class.pitch_limits;
                }
                apply_local_infantry_aim(shown, r, sender);
            }
            self.restore_local_weapons(r, sender);
        } else {
            self.recon_replay.reset();
            self.present_local_infantry(r, sender);
        }
    }
    /// Stairs are drawn as the local world climbs them. The body counts the ground's lifts from
    /// the correction it was replayed from, a new count at every tick here, so the online stair
    /// offset would drop him a step and creep back.
    fn present_local_body(&mut self, alpha: f64, dt: f64) {
        for body in self.body.iter_mut().chain(&mut self.before) {
            body.ground_adjustment = 0.;
        }
        self.present_body(alpha, dt);
    }
    pub(crate) fn present_local_infantry(&mut self, r: &Receiver, sender: &Sender) {
        // Local mounted, walker, space and dead views present authoritative records without
        // running predict(). Move prop and hull collision bodies to the same tick as the field.
        {
            let mut collision = collision_mut(&self.collision);
            self.props.frame(r, &mut collision);
            self.fleet.bodies.frame(r, &mut collision, self.world);
        }
        self.followed = true;
        self.local_prediction = false;
        self.predicted_zoom = None;
        self.shots.clear();
        self.walker_ahead = false;
        self.before = None;
        self.smoother.reset();
        self.body = r.infantry_view.as_ref().and_then(|view| view.sample(r.clock.shown));
        self.displayed = self.body.clone();
        if let Some(shown) = &mut self.displayed {
            if let Some(constants) = self.classes.get(r.own.class).and_then(Option::as_ref) {
                let class = Soldier::take(constants, &[]);
                shown.max_turn = class.max_turn;
                shown.max_pitch = class.max_pitch;
                shown.pitch_limits = class.pitch_limits;
            }
            apply_local_infantry_aim(shown, r, sender);
        }
        self.restore_local_weapons(r, sender);
    }
    fn restore_local_weapons(&mut self, r: &Receiver, sender: &Sender) {
        self.weapon_count = 0;
        if r.own.alive && r.checkpoint_length != 0 && r.own.remote.is_none() {
            let checkpoint = &r.checkpoint[..r.checkpoint_length];
            if bfe_sim::prediction::corrections::own_mounted(checkpoint).ok().flatten().is_some() {
                if self.mounted.restore(r).is_ok() {
                    self.owner.output.clear();
                    let (at, _, _, _) = self.mounted.write(&mut self.owner.output, true);
                    self.weapon_at = at as usize;
                    self.weapon_count = self.mounted.rows.len();
                }
            } else if self.arsenal.restore(checkpoint).is_ok() {
                self.owner.output.clear();
                let (at, _) = self.arsenal.write(&mut self.owner.output);
                self.weapon_at = at as usize;
                self.weapon_count = self.arsenal.rows.len();
            }
        }
        self.note_restored_repair(r, sender);
    }

    /// Predicts the player's own body and seat. Prediction only runs ahead of
    /// the server: when it cannot run, the player plays on with the server's
    /// state, and the reason is logged once per reason and life.
    pub fn frame(&mut self, r: &Receiver, sender: &Sender) {
        self.followed = false;
        self.local_prediction = false;
        self.stealth.begin([r.epoch, r.own.id, r.own.generation]);
        let predicted = self.predict(r, sender);
        self.note_reported_stealth(r);
        self.recon_shots.frame(r);
        let Err(reason) = predicted else {
            self.note_restored_repair(r, sender);
            return;
        };
        self.restored_repair_note = None;
        self.recon_replay.reset();
        self.body = None;
        self.displayed = None;
        self.predicted_zoom = None;
        self.shots.clear();
        self.weapon_count = 0;
        self.walker_ahead = false;
        let failed = Some((reason, [r.epoch, r.own.id, r.own.generation]));
        if self.failed != failed {
            self.failed = failed;
            eprintln!("own prediction off: {reason}; showing the server's state");
        }
    }
    fn predict(&mut self, r: &Receiver, sender: &Sender) -> Result<(), &'static str> {
        // Clear result presence before examining the new correction. A dead
        // or mounted player must never keep the previous infantry position.
        // The retained numerical owners keep their allocations, but their
        // publications are admitted only by this frame's qualified mode.
        let drawn = self.body.take().is_some() && !r.deployed_local && self.life == [r.epoch, r.own.id, r.own.generation];
        self.displayed = None;
        self.predicted_zoom = None;
        self.shots.clear();
        self.walker_ahead = false;
        let interval = self.before.take();
        let life = [r.epoch, r.own.id, r.own.generation];
        if self.life != life {
            self.shown_tick = 0.;
            self.silence_left = 0.;
            self.smoother.reset();
            self.walker_next = 0.;
            self.walker_guns.clear();
        }
        self.life = life;
        self.weapon_count = 0;
        self.props.frame(r, &mut collision_mut(&self.collision));
        use bfe_presentation::network_layout::{net_kind as k, net_record as row};
        let lease = r.own.mount.map(|(id, generation, seat)| (r.own.mount_kind, id, generation, seat));
        // A movement checkpoint can still identify a piloted hull without
        // a weapon lease. Keep its movement continuation qualified too.
        let source = self.mount_source.update(lease.or_else(|| {
            (r.own.vehicle != 0.).then_some((k::VEHICLE, r.own.vehicle as u32, r.own.vehicle_generation as u32, 0))
        }));
        self.fleet.frame(r, sender, &mut self.words, &mut collision_mut(&self.collision), source);
        if let (Some((kind, id, generation, seat)), Some((hull, life)), Some(output), Some(state)) =
            (lease, self.fleet.identity, self.fleet.active_output(), &self.fleet.state)
        {
            if kind == k::VEHICLE && (f64::from(id), f64::from(generation)) == (hull, life) {
                push_mounted_shots(&mut self.shots, output, (kind, id, generation, seat), state.position);
            }
        }
        if let Some(space) = &mut self.space {
            space.frame(r, sender);
            if r.own.body_schema == bfe_sim::wire::space::OWN_BODY_SCHEMA {
                return Ok(());
            }
        }
        // His soldier walks against the craft as the server's does (`space_hulls`).
        if let (Some(hulls), Some(space)) = (&mut self.craft_hulls, r.space_online.as_deref()) {
            hulls.place(space, &mut collision_mut(&self.collision), &mut self.fleet.bodies.flags, self.shown_tick);
        }
        if r.own.remote.is_some() {
            let mut collision = self.collision.borrow_mut();
            self.recon_replay.predict(
                r,
                sender,
                &mut self.words,
                &self.fleet.bodies.flags,
                self.world,
                self.fleet.water_level(),
                &mut collision.state,
                &mut self.shots,
                &mut self.recon_shots,
            );
            return Ok(());
        }
        self.recon_replay.reset();
        if r.own.alive
            && r.checkpoint_length != 0
            && bfe_sim::prediction::corrections::own_mounted(&r.checkpoint[..r.checkpoint_length])?.is_some()
            && self.fleet.identity.is_none()
        {
            self.mounted.restore(r)?;
            let x = &mut self.words;
            x.clear();
            x.resize(ClientFrame::WORDS, 0.);
            let (weapons_at, weapons_words, mounts_at, mounts_count) = self.mounted.write(x, true);
            let (commands_at, commands_count) = sender.history.write(x);
            let frame = ClientFrame {
                mode: bfe_sim::gen::ClientMode::Mounted,
                epoch: r.epoch,
                source,
                identity: r.own.id,
                generation: r.own.generation,
                authority_tick: r.own.tick,
                ignored: -1.,
                weapons_at,
                weapons_words,
                mounts_at,
                mounts_count,
                commands_at,
                commands_count,
                // Ticks before the first pending command keep the last
                // applied trigger, as the world does.
                held: sender.history.held(r.own.generation),
                ..Default::default()
            };
            frame.put(x, &mut Vec::new());
            self.owner.predict_session(x, &mut self.collision.borrow_mut().state)?;
            let result = ClientResult::take(&self.owner.output, &[]);
            self.weapon_at = result.weapons_at as usize;
            self.weapon_count = self.owner.output[self.weapon_at] as usize;
            if let Some((kind, id, generation, seat)) = lease {
                if let Some(record) = r.record(kind, f64::from(id), f64::from(generation)) {
                    let position = std::array::from_fn(|i| record[row::POSITION + i]);
                    push_mounted_shots(&mut self.shots, &self.owner.output, (kind, id, generation, seat), position);
                }
            }
            return Ok(());
        }
        // A droideka's own checkpoint carries an unmounted arsenal beside its
        // walker body. Restore and publish those weapon rows so the HUD and
        // audio owners see the active blaster and shield state.
        if r.own.alive && r.own.walker && r.checkpoint_length != 0 {
            self.arsenal.restore(&r.checkpoint[..r.checkpoint_length])?;
            self.owner.output.clear();
            let (at, _) = self.arsenal.write(&mut self.owner.output);
            self.weapon_at = at as usize;
            self.weapon_count = self.arsenal.rows.len();
            // The repeater in hand (the first weapon), deployed and not
            // overheated, with the trigger down: one bolt every ShotDelay.
            let repeater = self.weapons().next();
            if let Some(weapon) = repeater {
                let index = weapon.def.0.saturating_sub(1) as usize;
                let delay = self.shot_delays.get(index).copied().unwrap_or(0.);
                self.walker_ahead = delay > 0.;
                // Folded or overheated, the repeater cannot fire: its first
                // bolt after that waits out its timer, as when the trigger is up.
                if !sender.history.firing(r.own.generation) || r.own.walker_mode >= 11 || weapon.overheated {
                    self.walker_next = r.latest + weapon.wait.max(0.) * 60.;
                } else if delay > 0. && r.latest >= self.walker_next {
                    let aim = sender.fire_aim.unwrap_or([sender.yaw, sender.pitch]);
                    let gun = self.walker_guns.next(r.own.walker_gun, r.own.tick, r.latest + 1.);
                    self.shots.push(Shot {
                        tick: r.latest + 1.,
                        weapon: index,
                        level: 0,
                        button: 0,
                        spread: [0.; 2],
                        position: r.own.position,
                        aim,
                        fire: aim,
                        posture: 0,
                        air: false,
                        walker: true,
                        gun,
                        vehicle: None,
                        recon: None,
                        suppressed: Default::default(),
                        origin: Default::default(),
                        direction: Default::default(),
                    });
                    self.walker_next = r.latest.max(self.walker_next) + delay;
                }
            }
            return Ok(());
        }
        let ready = if self.swbf2_classes.is_empty() {
            self.released_prepare_infantry(r)?
        } else {
            self.swbf2_prepare_infantry(r)?
        };
        if !ready {
            return Ok(());
        }
        let Some(constants) = self.classes.get(r.own.class).and_then(Option::as_ref) else {
            return Err("own class has no prepared infantry continuation");
        };
        // A picture goes on by one tick for each command made since the last one. After a silence it can make up many more at
        // once, or show him pulled back a long way. He is then compared with where a screen that had gone on evenly would
        // have had him, and the difference is eased.
        let (newest, last) = sender.history.newest();
        let commands = f64::from(newest.wrapping_sub(self.shown_command));
        let makes_up = drawn && newest != 0 && last - self.shown_tick - commands > MADE_UP;
        let check_tick = if makes_up { (last - commands).max(r.own.tick + 1.) } else { self.shown_tick };
        let after_silence = drawn && (makes_up || r.own.tick - self.shown_state > LETS_GO);
        (self.shown_command, self.shown_state) = (newest, r.own.tick);
        let mut collision = self.collision.borrow_mut();
        let x = &mut self.words;
        x.clear();
        x.resize(ClientFrame::WORDS, 0.);
        let actor = x.len();
        x.extend_from_slice(constants);
        let correction = x.len();
        for bytes in r.body_bytes[..r.body_length].chunks(4) {
            let mut packed = [0; 4];
            packed[..bytes.len()].copy_from_slice(bytes);
            x.push(u32::from_le_bytes(packed) as f64);
        }
        // Restore body and weapons from one validated own-player envelope.
        // Definitions remain cold prerequisites; compact mutable fields never
        // cross a JSON boundary. This keeps native and page rollback on the
        // same correction parser and weapon continuation.
        self.arsenal.restore(&r.checkpoint[..r.checkpoint_length])?;
        let (weapons, weapons_words) = self.arsenal.write(x);
        // An input acknowledgement can advance the clock by seconds while the
        // soldier's checkpoint is still old. Do not replay the last held keys
        // across that jump. Keep sending commands and let the next checkpoint
        // replay those still pending. Ordinary, continuous prediction carries on.
        let waiting_for_body = !r.deployed_local && r.latest - r.own.tick > LETS_GO
            && last - self.shown_tick.max(r.own.tick) > LETS_GO;
        let (commands_at, commands_count) = if waiting_for_body { (0, 0) } else { sender.history.write(x) };
        let flags_at = x.len();
        let flags_count = collision.state.worlds[self.world as usize].order.len();
        x.extend_from_slice(&self.fleet.bodies.flags);
        // separatePredictedSoldier reads remote capsule facts once for the
        // entire replay. The canonical client owner chooses its own changing
        // air/dive shape and applies the asymmetric push in command order.
        let crowd_at = x.len();
        let mut crowd_count = 0;
        use bfe_presentation::network_layout::net_kind as kind;
        for other in r.active().filter(|p| {
            (p[row::KIND] == kind::SOLDIER as f64 || p[row::KIND] == kind::DROIDEKA as f64)
                && p[row::ID] != r.own.id
                && p[row::DEAD] == 0.
                && p[row::SEAT_PRESENT] == 0.
        }) {
            if crowd_count == bfe_presentation::network_layout::net_limits::SLOTS {
                break;
            }
            let shape = if other[row::KIND] == kind::DROIDEKA as f64 {
                [1., 2., 1.]
            } else {
                match other[row::POSTURE] as u8 {
                    1 => [0.45, 1.45, 0.65],
                    2 => [0.8, 0.45, 0.25],
                    _ => [0.57, 1.65, 0.9],
                }
            };
            let at = x.len();
            x.resize(at + bfe_sim::gen::ClientCrowd::WORDS, 0.);
            bfe_sim::gen::ClientCrowd {
                position: std::array::from_fn(|i| other[row::POSITION + i]),
                radius: shape[0],
                height: shape[1],
                center: shape[2],
            }
            .put(&mut x[at..], &mut Vec::new());
            crowd_count += 1;
        }
        let frame = ClientFrame {
            crowd_at: crowd_at as u32,
            crowd_count: crowd_count as u32,
            epoch: r.epoch,
            identity: r.own.id,
            generation: r.own.generation,
            source: r.own.class as f64,
            authority_tick: r.own.tick,
            world: self.world,
            ignored: -1.,
            movement: true,
            actor_at: actor as u32,
            actor_words: Soldier::WORDS as u32,
            correction_at: correction as u32,
            correction_bytes: r.body_length as u32,
            flags_at: flags_at as u32,
            flags_count: flags_count as u32,
            weapons_at: weapons,
            weapons_words,
            kick: self.arsenal.kick,
            commands_at,
            commands_count,
            held: sender.history.held(r.own.generation),
            foot_axes: sender.history.foot_axes(r.own.generation),
            check_tick,
            mouse_scale: 1.,
            ..Default::default()
        };
        frame.put(x, &mut Vec::new());
        if self.owner.swbf2_state().is_some() {
            self.owner.set_online_spread(!r.deployed_local);
            if waiting_for_body {
                self.swbf2_cmd_controls.clear();
            } else {
                sender.history.write_swbf2_controls(&mut self.swbf2_cmd_controls);
            }
            let slot = r.own.id as u32;
            let life = r.own.generation as u32;
            let display = r.swbf2_combat_display(slot, life);
            let throw = r.swbf2_throw(slot, life);
            let authority = bfe_sim::client::Swbf2MeleeAuthority {
                summary_tick: r.swbf2_summary_tick(),
                melee: display.and_then(|d| d.melee),
                // His own combo state with his newest correction, the one this frame carries.
                own: r.swbf2_own_melee(),
                choked: display.is_some_and(|d| d.choked.is_some()),
                saber_locked: throw.is_some_and(|t| t.press.is_some() || t.launch.is_some()),
            };
            self.owner.set_swbf2_frame_inputs(
                sender.history.held_swbf2_controls(r.own.generation),
                &self.swbf2_cmd_controls,
                Some(authority),
            );
        }
        self.owner.predict_session(x, &mut collision.state)?;
        self.predicted_zoom = Some(self.owner.zoom());
        if self.owner.output.len() >= ClientResult::WORDS {
            let result = ClientResult::take(&self.owner.output, &[]);
            self.weapon_at = result.weapons_at as usize;
            self.weapon_count = self.owner.output.get(self.weapon_at).copied().unwrap_or(0.) as usize;
            if result.actor_words as usize == Soldier::WORDS {
                let body = Soldier::take(&self.owner.output[result.actor_at as usize..], &[]);
                if result.check_found {
                    // A soldier who stood in a pad's place may have been shoved out of a craft made there (the
                    // game makes it whoever stands there): that correction is drawn as a push, eased, not a snap.
                    let pushed = self.craft_hulls.as_ref().is_some_and(|hulls| hulls.in_pad_place(self.shown_position, self.shown_tick));
                    // Small corrections can arrive every frame. They must not keep the
                    // larger gap allowance alive indefinitely.
                    if after_silence { self.silence_left = 3. * SILENCE_EASE; }
                    let note = self.smoother.note(self.shown_position, result.check_position, if pushed || self.silence_left > 0. { PAD_PUSH_SNAP } else { SNAP });
                    self.correction_metres += note.size;
                    if note.size > 0.25 {
                        let d: [f64; 3] = std::array::from_fn(|i| result.check_position[i] - self.shown_position[i]);
                        eprintln!("prediction: corrected {:.2} m (dx {:.2} dy {:.2} dz {:.2}) at tick {} from authority tick {} with {} pending commands, {} soldiers near, air {}",
                            note.size, d[0], d[1], d[2], self.shown_tick, r.own.tick, commands_count, crowd_count, body_air(&self.owner.output, &result));
                    }
                    if note.reset {
                        self.snaps += 1;
                        self.silence_left = 0.;
                        self.smoother.reset();
                    }
                }
                self.shown_tick = result.tick;
                self.shown_position = body.position;
                self.body = Some(body);
                if result.ticks != 0 {
                    let at = result.before_at as usize;
                    self.before = self.owner.output.get(at..at + Soldier::WORDS).map(|row| Soldier::take(row, &[]));
                    self.look_yaw = result.look_yaw;
                } else if result.continued {
                    // A display frame between two ticks: the same body, still
                    // drawn part way along the tick it last took.
                    self.before = interval;
                }
                self.ticks += result.ticks as u64;
                let mut shots = std::mem::take(&mut self.shots);
                let weapons: Vec<bfe_sim::store::DefId> = self.weapons().map(|w| w.def).collect();
                push_infantry_shots(&mut shots, &self.owner.output, &result, &weapons, sender);
                drop_repeated_rounds(&mut shots, &mut self.shown_rounds, sender.history.lost_holds(0.).last().unwrap_or_default());
                self.shots = shots;
                drop(collision);
                self.note_predicted_stealth(r);
            }
        }
        Ok(())
    }

    // The field's phase is the shot pattern of its device's row: 0 while it is off.
    fn note_predicted_stealth(&mut self, r: &Receiver) {
        let Some(device) = self.stealth_devices.get(r.own.class).copied().flatten() else { return };
        let (rows, _) = self.owner.swbf2_weapons();
        if let Some(row) = rows.iter().find(|row| row.def.0 as usize == device.def + 1) {
            self.stealth.predicted(row.pattern != 0., r.latest);
        }
    }
    fn note_reported_stealth(&mut self, r: &Receiver) {
        if r.publications.stealth_on().contains(&(r.own.id as u32, r.own.generation as u32)) {
            self.stealth.reported(r.latest);
        }
    }
    /// The stealth field that soldier `id` of `class` switched on in this
    /// frame. The player's own shows with his press, everyone else's with the
    /// server's report. Nothing else a field does has a sound or a clip.
    pub(crate) fn stealth_cue(&self, r: &Receiver, id: (u32, u32), class: usize) -> Option<StealthDevice> {
        let on = if id == (r.own.id as u32, r.own.generation as u32) {
            self.stealth.cue
        } else {
            r.publications.stealth_on().contains(&id)
        };
        on.then(|| self.stealth_devices.get(class).copied().flatten()).flatten()
    }
    pub(crate) fn stealth_serial(&self) -> u32 { self.stealth.serial }
    #[cfg(test)]
    pub(crate) fn set_test_stealth(&mut self, class: usize, device: StealthDevice, pressed: bool) {
        self.stealth_devices.resize(self.stealth_devices.len().max(class + 1), None);
        self.stealth_devices[class] = Some(device);
        self.stealth.cue = false;
        if pressed { self.stealth.switch_on(); }
    }

    fn released_prepare_infantry(&mut self, r: &Receiver) -> Result<bool, &'static str> {
        if !r.own.alive || r.own.body_schema != 6 || r.own.vehicle != 0. {
            return Ok(false);
        }
        if self.classes.get(r.own.class).and_then(Option::as_ref).is_none() {
            return Err("own class has no prepared infantry continuation");
        }
        if self.class != r.own.class {
            self.owner.configure_actor(&[0.])?;
            self.class = r.own.class;
        }
        Ok(true)
    }

    fn swbf2_prepare_infantry(&mut self, r: &Receiver) -> Result<bool, &'static str> {
        // The soldier body 0x82 is a 2005 soldier, predicted with its class's tuning.
        let swbf2 = (r.own.body_schema == bfe_sim::movement::soldier::swbf2::body::SCHEMA)
            .then(|| self.swbf2_classes.get(r.own.class).copied().flatten());
        if !r.own.alive || (r.own.body_schema != 6 && swbf2.flatten().is_none()) || r.own.vehicle != 0. {
            return Ok(false);
        }
        if self.classes.get(r.own.class).and_then(Option::as_ref).is_none() {
            return Err("own class has no prepared infantry continuation");
        }
        if self.class != r.own.class || swbf2.is_some() != self.owner.swbf2_state().is_some() {
            match swbf2.flatten() {
                Some(tuning) => {
                    self.owner.configure_actor_for_family(&[0.], bfe_family::GameFamily::Swbf2)?;
                    self.owner.configure_swbf2(tuning)?;
                    self.owner.set_swbf2_stealth(self.swbf2_stealth.get(r.own.class).copied().flatten());
                    let machine = self
                        .swbf2_melee_machines
                        .get(r.own.class)
                        .and_then(Option::as_ref)
                        .cloned();
                    self.owner.configure_swbf2_melee(machine);
                }
                None => self.owner.configure_actor_for_family(&[0.], bfe_family::GameFamily::Swbf1)?,
            }
            self.class = r.own.class;
        }
        // Endurance's bonus, as the server last published his row: his energy comes back as fast
        // as the authority's.
        let bonus = r.mission.as_ref().zip(r.roster.local).map_or(0, |(mission, slot)| mission.bonus_of(slot));
        self.owner.set_swbf2_endurance(bonus & 1 << 6 != 0);
        Ok(true)
    }
}

/// The zoom the drawn body's loose look is divided by. The next tick's replay divides the same
/// counts by the prediction's own zoom, which follows the scope key at once; the server's zoom
/// only changes when its answer comes back, and until then a frame drawn with it turns at the
/// old speed and is pulled back at every tick. So: the prediction's while it predicts the body,
/// the server's last word otherwise.
fn look_zoom(predicted: Option<f64>, server: f64) -> f64 {
    predicted.filter(|zoom| zoom.is_finite()).unwrap_or(server).max(1.)
}
fn body_air(output: &[f64], result: &ClientResult) -> bool {
    output.get(result.actor_at as usize..).is_some_and(|row| row.len() >= Soldier::WORDS && Soldier::take(row, &[]).air.is_some())
}
impl Replay {
    /// The placed buildings' bodies in the own collision world.
    pub(crate) fn props(&self) -> &super::props::Props {
        &self.props
    }

    #[cfg(test)]
    pub(crate) fn set_test_props(&mut self, props: super::props::Props) {
        self.props = props;
    }
}

fn collision_mut(c: &Collision) -> std::cell::RefMut<'_, Box<CollisionOwner>> {
    c.borrow_mut()
}

/// The repair tool in the hand, from an arsenal as a correction restored
/// it (not as this client replayed it: the replay has no repair target, so
/// its copy stops firing at the next `ShotDelay` boundary). `facts` is each
/// definition's (is a repair tool, channel, ShotDelay seconds); `current`
/// says the player is alive, on foot and drawn from a current body; `held`
/// is the newest command's two triggers. The tool counts only while its
/// own trigger is still down in that newest command, so letting go ends it
/// the frame the command is sent, ahead of any correction.
pub(super) fn restored_repair_in(rows: &[bfe_sim::gen::Weapon], facts: &[(bool, u8, f64)], current: bool, held: [bool; 2]) -> Option<usize> {
    if !current {
        return None;
    }
    rows.iter().find_map(|weapon| {
        let def = (weapon.def.0 as usize).checked_sub(1)?;
        let &(repair, channel, _delay) = facts.get(def)?;
        (repair && weapon.firing && held.get(channel as usize).copied().unwrap_or(false)).then_some(def)
    })
}

#[cfg(test)]
#[path = "../../../bfe-server/tests/common/mod.rs"]
pub(crate) mod invented_content;

#[cfg(test)]
mod restored_repair_tests {
    use super::restored_repair_in;

    fn cutter(timer: f64) -> bfe_sim::gen::Weapon {
        bfe_sim::gen::Weapon { def: bfe_sim::store::DefId(2), firing: true, timer, ..Default::default() }
    }

    #[test]
    fn a_restored_cutter_stays_in_the_hand_until_its_button_is_up() {
        // Definition 1 (index 1) is a channel-1 cutter, ShotDelay 0.5 s.
        let facts = [(false, 0, 0.), (true, 1, 0.5)];
        // Restored just before its next tick, the rows do not change
        // between corrections: reported on every frame while held.
        let rows = [cutter(0.49)];
        for _ in 0..30 {
            assert_eq!(restored_repair_in(&rows, &facts, true, [false, true]), Some(1));
        }
        // Even at the boundary itself: the restored row is authoritative
        // until the next correction, not this client's replay.
        assert_eq!(restored_repair_in(&[cutter(0.5)], &facts, true, [false, true]), Some(1));
        // Letting go ends it at once, and no current body ends it too.
        assert_eq!(restored_repair_in(&rows, &facts, true, [false, false]), None);
        assert_eq!(restored_repair_in(&rows, &facts, false, [false, true]), None);
        // Not firing in the correction: nothing to show.
        let mut idle = cutter(0.);
        idle.firing = false;
        assert_eq!(restored_repair_in(&[idle], &facts, true, [false, true]), None);
        // A channel-0 cutter answers to the primary trigger instead.
        let primary_facts = [(false, 0, 0.), (true, 0, 0.25)];
        assert_eq!(restored_repair_in(&rows, &primary_facts, true, [true, false]), Some(1));
        assert_eq!(restored_repair_in(&rows, &primary_facts, true, [false, true]), None);
    }

    #[test]
    fn the_servers_report_of_a_stealth_press_shows_only_without_a_prediction() {
        let mut own = super::OwnStealth::default();
        let life = [1., 3., 1.];
        // Each frame's own reading (none: no prediction ran) and whether the server reported a press.
        let mut frame = |life, tick, on: Option<bool>, report| {
            own.begin(life);
            if let Some(on) = on { own.predicted(on, tick); }
            if report { own.reported(tick); }
            own.cue
        };
        assert!(!frame(life, 10., Some(true), false), "on when first seen");
        assert!(!frame(life, 11., Some(false), false));
        assert!(frame(life, 20., Some(true), false), "the press");
        assert!(!frame(life, 21., Some(true), false));
        assert!(!frame(life, 30., Some(true), true), "its report");
        assert!(!frame(life, 31., None, true), "its report as the prediction stops");
        assert!(frame(life, 200., None, true), "a press no prediction showed");
        let next = [1., 3., 2.];
        assert!(!frame(next, 201., Some(true), false), "his next life");
        assert!(!frame(next, 202., Some(false), false));
        assert!(frame(next, 203., Some(true), false));
    }

    #[test]
    fn a_presented_frame_notes_the_restored_tool_and_lets_go_with_the_button() {
        use super::super::{
            input::Sender,
            receiver::{Own, Receiver},
        };
        use super::Replay;
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        let dir = std::env::temp_dir().join(format!("bfe-client-repair-note-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        super::invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        // The last correction's arsenal, before any replay: a channel-1
        // cutter (definition 1) restored mid-repair.
        replay.arsenal.rows = vec![cutter(0.49)];
        replay.repair_facts = vec![(false, 0, 0.), (true, 1, 0.5)];
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.enable_local_infantry_view();
        let own = Own { id: 3., generation: 1., alive: true, tick: 10., ..Default::default() };
        receiver.infantry_view.as_mut().unwrap().publish(&own);
        receiver.own = Own { tick: 11., ..own };
        receiver.infantry_view.as_mut().unwrap().publish(&receiver.own);
        let mut sender = Sender::new(&[]);
        let look = ClientLook::default();
        let flight = ClientFlightCommand::default();
        let secondary = ClientCommand { held: 1u32 << bfe_sim::gen::ClientHeld::Secondary as u8, ..Default::default() };
        // Button down in the newest command: presenting the frame puts
        // the restored cutter in the player's hand.
        sender.history.push(&secondary, &look, &flight, 11., 1., 1.);
        replay.present_local_infantry(&receiver, &sender);
        assert_eq!(replay.restored_repair(&receiver.own), Some(1));
        // Letting go in the newest command ends it on the frame it is
        // sent, ahead of any correction.
        sender.history.push(&ClientCommand::default(), &look, &flight, 12., 1., 2.);
        replay.present_local_infantry(&receiver, &sender);
        assert_eq!(replay.restored_repair(&receiver.own), None);
        // Dying with the button down leaves nothing in the hand either.
        sender.history.push(&secondary, &look, &flight, 13., 1., 3.);
        receiver.own.alive = false;
        replay.present_local_infantry(&receiver, &sender);
        assert_eq!(replay.restored_repair(&receiver.own), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod control_settings_tests {
    use super::*;

    #[test]
    fn replay_and_preview_preserve_the_submitted_mouse_profile() {
        use bfe_presentation::network_layout::net_preview_command as c;
        let command = ClientCommand {
            mouse_scale: 0.6,
            has_mouse_scale: true,
            invert: Some(true),
            first_person: Some(false),
            ..Default::default()
        };
        let mut history = History::default();
        history.push(&command, &ClientLook { x: 50., y: 20. },
            &ClientFlightCommand::default(), 3., 1., 7.);
        let mut words = Vec::new();
        let (at, count) = history.write(&mut words);
        assert_eq!(count, 1);
        let actual = ClientCommand::take(&words[at as usize..], &[]);
        assert_eq!(actual.mouse_scale, command.mouse_scale);
        assert_eq!(actual.invert, command.invert);
        assert_eq!(actual.first_person, command.first_person);
        let mut phase = bfe_presentation::network::preview::Phase::new();
        history.preview(&mut phase);
        assert_eq!(phase.commands[c::SCALE], command.mouse_scale);
        assert_eq!(phase.commands[c::INVERT], 1.);
        // Applied authority checkpoints retire only the named command tail.
        history.acknowledge(6.);
        assert_eq!(history.write(&mut words).1, 1);
        assert_eq!(history.held(1.), 0);
        history.acknowledge(7.);
        assert_eq!(history.write(&mut words).1, 0);
    }

    // He holds a trigger from one press and presses again a little later. The replay has it down only by a press the server
    // has or can still have: not once a state is past the press without it, and not once the server has refused or forgotten it.
    #[test]
    fn replay_holds_a_trigger_only_by_a_press_the_server_has() {
        use bfe_sim::{combat::combo::ComboButton::Fire, gen::{ClientAction, ClientHeld}, units::infantry::Controls};
        const PRESSED: f64 = 10.;
        const AGAIN: f64 = 14.;
        const NEVER: f64 = f64::NEG_INFINITY;
        for (trigger, held, action) in [(0, ClientHeld::Primary, ClientAction::FirePrimary), (1, ClientHeld::Secondary, ClientAction::FireSecondary)] {
            let (held, action, first) = (1 << held as u8, 1 << action as u8, trigger == 0);
            // The newest state, the newest command it reports, the press the server refused, and from when on the trigger is down.
            for (state, taken, refused, down_from) in [
                (NEVER, 0., NEVER, PRESSED), (PRESSED + 2., 0., NEVER, PRESSED), (PRESSED + 3., 0., NEVER, AGAIN), (AGAIN + 2., 0., NEVER, AGAIN), (AGAIN + 3., 0., NEVER, f64::INFINITY),
                (PRESSED + 2., PRESSED + 1., NEVER, PRESSED), (PRESSED + 2., PRESSED + 1., PRESSED, AGAIN), (PRESSED + 2., 0., PRESSED, AGAIN), (AGAIN, AGAIN, PRESSED, PRESSED), (AGAIN, AGAIN, AGAIN, f64::INFINITY),
            ] {
                let mut history = History { on_foot: true, ..Default::default() };
                for tick in 9..17 {
                    let at = f64::from(tick);
                    let mut c = ClientCommand { held: 1 | if at < PRESSED { 0 } else { held }, ..Default::default() };
                    let press = at == PRESSED || at == AGAIN;
                    if press { c.actions = action; *(if first { &mut c.primary_count } else { &mut c.secondary_count }) = 1; }
                    history.push(&c, &ClientLook::default(), &ClientFlightCommand::default(), at, 1., at);
                    let fire = if first && at >= PRESSED { Fire.bit() } else { 0 };
                    history.set_swbf2_controls(at, Controls { melee_held: fire, melee_pressed: if press { fire } else { 0 }, offhand_pressed: press && !first, ..Default::default() });
                }
                history.acknowledge(taken);
                history.corrected_tick = state;
                history.forget_press(trigger, refused);
                let case = format!("trigger {trigger}, state {state}, taken {taken}, refused {refused}");
                let begins = if taken >= down_from { held } else { 0 };
                assert_eq!((history.held(1.), history.held_swbf2_controls(1.).melee_held != 0), (u32::from(taken != 0.) | begins, first && begins != 0), "{case}");
                assert_eq!(if first { history.firing(1.) } else { history.secondary_held(1.) }, down_from.is_finite(), "{case}");
                let (mut words, mut controls) = (Vec::new(), Vec::new());
                let (at, count) = history.write(&mut words);
                history.write_swbf2_controls(&mut controls);
                assert_eq!(controls.len(), count as usize);
                let (rows, _) = words[at as usize..].as_chunks::<{ ClientCommand::WORDS }>();
                for (row, controls) in rows[..count as usize].iter().zip(&controls) {
                    let c = ClientCommand::take(row, &[]);
                    let (down, press) = (c.tick >= down_from, c.tick >= down_from && (c.tick == PRESSED || c.tick == AGAIN));
                    assert_eq!(c.held, 1 | if down { held } else { 0 }, "{case}, command of {}", c.tick);
                    assert_eq!((c.actions, c.primary_count + c.secondary_count), (if press { action } else { 0 }, u32::from(press)), "{case}, command of {}", c.tick);
                    assert_eq!((controls.melee_held != 0, controls.melee_pressed != 0, controls.offhand_pressed), (first && down, first && press, !first && press), "{case}, command of {}", c.tick);
                }
            }
        }
    }

    #[test]
    fn replay_presses_a_trigger_that_was_down_when_he_came_to_it() {
        use bfe_presentation::network::outbound::Fire;
        let row = |c: &ClientCommand, fire: Fire| {
            let mut history = History::default();
            history.push(c, &ClientLook::default(), &ClientFlightCommand::default(), 1., 1., 1.);
            history.pressed(&[fire]);
            let mut words = Vec::new();
            let (at, _) = history.write(&mut words);
            let c = ClientCommand::take(&words[at as usize..], &[]);
            (c.actions, c.primary_count, c.primary_id, c.secondary_count)
        };
        let press = 1 << bfe_sim::gen::ClientAction::FirePrimary as u8;
        let down = Fire { button: 0, pressed: true, held: false };
        let holding = ClientCommand { held: 1 << bfe_sim::gen::ClientHeld::Primary as u8, ..Default::default() };
        assert_eq!(row(&holding, down), (press, 1, 0., 0));
        assert_eq!(row(&holding, Fire { held: true, ..down }), (0, 0, 0., 0), "he goes on holding");
        assert_eq!(row(&holding, Fire { pressed: false, ..down }), (0, 0, 0., 0), "he lets go");
        let own = ClientCommand { actions: press, primary_count: 2, primary_id: 7., ..holding };
        assert_eq!(row(&own, down), (press, 2, 7., 0), "his own presses stand");
    }

    #[test]
    fn replay_scatters_a_shot_by_the_number_its_press_was_sent_with() {
        let mut history = History::default();
        history.sent_press(0, 3);
        let press = ClientCommand { primary_count: 1, primary_id: 2., ..Default::default() };
        history.push(&press, &ClientLook::default(), &ClientFlightCommand::default(), 1., 1., 1.);
        history.sent_press(0, 5);
        history.sent_press(1, 6);
        let mut words = Vec::new();
        let (at, _) = history.write(&mut words);
        let c = ClientCommand::take(&words[at as usize..], &[]);
        assert_eq!((c.primary_id, c.secondary_id), (5., 0.), "a trigger he did not press has no number");
    }

    #[test]
    fn replay_holds_the_keys_of_the_last_applied_command() {
        let forward = ClientCommand { held: 1, foot_axes: [0.5, 0.03], ..Default::default() };
        let mut history = History::default();
        history.push(&forward, &ClientLook::default(), &ClientFlightCommand::default(), 10., 4., 1.);
        history.push(&ClientCommand::default(), &ClientLook::default(), &ClientFlightCommand::default(), 13., 4., 2.);
        // The world has applied the first: ticks 11 and 12 replay with its key down.
        history.acknowledge(1.);
        assert_eq!(history.held(4.), 1);
        assert_eq!(history.foot_axes(4.), forward.foot_axes);
        // Another life starts with nothing held.
        assert_eq!(history.held(5.), 0);
        assert_eq!(history.foot_axes(5.), [0.; 2]);
        history.acknowledge(2.);
        assert_eq!(history.held(4.), 0);
        assert_eq!(history.foot_axes(4.), [0.; 2]);
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    #[test]
    fn applied_flight_controls_carry_over_and_a_new_life_starts_with_none() {
        let mut history = History::default();
        let command = ClientCommand { held: 1 << bfe_sim::gen::ClientHeld::Primary as u8, ..Default::default() };
        let flight = ClientFlightCommand { held: 5, ..Default::default() };
        history.push(&command, &ClientLook::default(), &flight, 10., 1., 1.);
        history.acknowledge(1.);
        // The world keeps the flyer's last applied controls through ticks
        // that have no pending command, as it keeps a soldier's keys.
        assert_eq!(history.flight_held(1.), 5);
        assert_eq!(history.held(1.), command.held);
        assert!(history.firing(1.));
        // A restarted match can number its first life as the old one.
        history.clear();
        assert!(!history.firing(1.));
        assert_eq!(history.flight_held(1.), 0);
        assert_eq!(history.held(1.), 0);
    }
}

/// Keep the local 2005 infantry camera aligned with `Sender`'s lag-free
/// pointer preview instead of adding `loose` on top of the delayed playout
/// sample (`clock.shown`), which double-counts velocity between ticks and snaps
/// backward whenever a 60 Hz step drains `loose`.
pub(crate) fn apply_local_infantry_aim(shown: &mut Soldier, r: &Receiver, sender: &Sender) {
    if r.own.remote.is_some() {
        return;
    }
    if r.own.mount.is_none() {
        shown.aim_yaw = sender.yaw;
        shown.aim_pitch = sender.pitch;
    } else {
        sender.history.loose.turn(shown, r.own.zoom);
    }
}

/// The counts no command has taken yet turn the shown body as the next tick's replay will turn it: by
/// the replayed 2005 soldier's row for the state he is in, and not at all in the stand-up (the lock is
/// the replayed body's, which the shown body copies).
fn turn_by_loose(prediction: &ClientPrediction, loose: &Loose, shown: &mut Soldier, zoom: f64) {
    loose.turn_scaled(shown, zoom, prediction.swbf2_look_scale());
}

#[cfg(test)]
mod loose_tests {

    use super::*;
    use bfe_presentation::network::preview::Phase;
    use bfe_presentation::network_layout::{net_preview_frame as f, net_preview_look as l, net_preview_output as o};

    fn body() -> Soldier {
        Soldier { max_turn: 2., pitch_limits: [-0.8, 1.1], aim_yaw: 0.3, aim_pitch: 0.1, ..Default::default() }
    }

    // What a frame between two ticks shows is what the next tick's replay
    // computes from the same counts, so nothing jumps when the tick comes.
    #[test]
    fn the_loose_look_turns_the_shown_body_as_the_next_command_will() {
        let loose = Loose { x: 40., y: -12., scale: 1.5, invert: false, alpha: 0.4 };
        let mut shown = body();
        loose.turn(&mut shown, 2.);
        let mut replayed = body();
        replayed.look_raw(40. / 2., -12. / 2., 1.5, false);
        assert_eq!((shown.aim_yaw, shown.aim_pitch), (replayed.aim_yaw, replayed.aim_pitch));
        assert!(shown.aim_yaw < 0.3 && shown.aim_pitch > 0.1);
        // The pitch stops at the class limit, as the body's does.
        let mut up = body();
        Loose { y: -1e9, scale: 1., ..Default::default() }.turn(&mut up, 1.);
        assert_eq!(up.aim_pitch, 1.1);
        // Nothing loose: the body is drawn exactly as its tick left it.
        let mut still = Soldier { aim_pitch: 5., ..body() };
        Loose { scale: 1., ..Default::default() }.turn(&mut still, 1.);
        assert_eq!((still.aim_yaw, still.aim_pitch), (0.3, 5.));
    }

    // The frames between two ticks of a replayed 2005 soldier turn the counts by the row of the state he
    // is in, the scale the next tick's replay gives the same counts: the tumble row while he is thrown,
    // tumbling or sliding, none in the stand-up lock, the standing row otherwise.
    #[test]
    fn the_loose_look_turns_a_replayed_2005_soldier_by_the_row_of_his_state() {
        use bfe_sim::gen::{Air, Posture, UnitBody};
        use bfe_sim::movement::soldier::swbf2::{ControlSpeed, State, Tumble, TumblePhase, Tuning};
        use bfe_sim::movement::soldier::V3;
        let row = |turn| ControlSpeed { forward: 1., strafe: 1., turn };
        let tuning = Tuning {
            stand: row(1.), crouch: row(0.7), sprint: row(0.4), jump: row(0.55), jet: row(0.9), jetpack: None,
            roll: row(0.3), tumble: row(0.1), sprint_accelerate_time: 0.3, energy_capacity: 50., energy_floor: 0.,
            energy_restore: 5., energy_restore_idle: 7.5, energy_drain_sprint: 40., energy_min_sprint: 10.,
            energy_cost_jump: 1.5, energy_cost_jump_sprint: None, energy_cost_roll: 10., jump_height: 1.6,
            jump_forward_speed_factor: 1.2, jump_strafe_speed_factor: 0.8, roll_speed_factor: 1.8, roll_frames: 19,
            recover_from_tumble: false, getup_front_seconds: 1., getup_back_seconds: 1.,
        };
        let loose = Loose { x: 40., y: 0., scale: 1., invert: false, alpha: 0.5 };
        let mut collision = CollisionOwner::new();
        let world = collision.world_new(0, -1, -1);
        let mut standing_turn = 0.;
        // (phase, the body he is in, the share of the standing turn)
        for (phase, posture, air, grounded, lock, share) in [
            (None, Posture::Stand, None, true, 0., 1.),
            (Some(TumblePhase::Thrown), Posture::Stand, Some(Air::Thrown), false, 0., 0.1),
            (Some(TumblePhase::Tumble), Posture::Crouch, None, true, 0., 0.1),
            (Some(TumblePhase::Landed), Posture::Crouch, None, true, 0., 0.1),
            (Some(TumblePhase::GetUp), Posture::Stand, None, true, 0.8, 0.),
        ] {
            let mut state = State::new(&tuning);
            state.tumble = phase.map(|p| {
                let mut t = Tumble::enter(V3::ZERO, 0., 1);
                t.phase = p;
                t
            });
            let soldier = Soldier {
                max_turn: 2., pitch_limits: [-0.8, 1.1], position: [1., 2., 3.], settled: [1., 2., 3.], normal: [0., 1., 0.],
                posture, air, grounded, lock, aim_yaw: 0.3, ..Default::default()
            };
            let defs = bfe_sim::combat::defs::WeaponDefs::default();
            let mut capture = bfe_sim::wire::store_own::Capture::new(&defs);
            capture.foot_swbf2(&UnitBody::Soldier(soldier.clone()), &state, [false; 2], None).unwrap();
            let bytes = capture.body.value.clone();
            let mut words = vec![0.; ClientFrame::WORDS + Soldier::WORDS];
            soldier.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
            let correction_at = words.len() as u32;
            for chunk in bytes.chunks(4) {
                let mut padded = [0; 4];
                padded[..chunk.len()].copy_from_slice(chunk);
                words.push(u32::from_le_bytes(padded).into());
            }
            let weapons_at = words.len() as u32;
            words.extend([0., 0., 0., 0., 0.]);
            let frame = ClientFrame { epoch: 1., identity: 1., generation: 1., source: 1., movement: true, world,
                ignored: -1., authority_tick: 10., actor_at: ClientFrame::WORDS as u32, actor_words: Soldier::WORDS as u32,
                correction_at, correction_bytes: bytes.len() as u32, weapons_at, weapons_words: 5, mouse_scale: 1.,
                ..Default::default() };
            frame.put(&mut words, &mut Vec::new());
            let mut prediction = ClientPrediction::default();
            prediction.configure_actor_for_family(&[0.], bfe_family::GameFamily::Swbf2).unwrap();
            prediction.configure_swbf2(tuning).unwrap();
            prediction.predict_session(&words, &mut collision.state).unwrap();
            let mut shown = soldier.clone();
            turn_by_loose(&prediction, &loose, &mut shown, 1.);
            let turn = shown.aim_yaw - 0.3;
            if phase.is_none() {
                standing_turn = turn;
                assert!(standing_turn < 0.);
            }
            assert!((turn - standing_turn * share).abs() < 1e-12, "{phase:?}: turned {turn} against {}", standing_turn * share);
        }
    }

    // Raising a 4x scope: the prediction is zoomed at once, the server's answer is still 1x.
    // The frames before the next tick must turn at the scope's speed, as that tick will.
    #[test]
    fn only_a_living_soldier_on_his_feet_is_zoomed_on_foot() {
        let dir = std::env::temp_dir().join(format!("bfe-client-zoom-on-foot-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        let own = super::super::receiver::Own { alive: true, zoom: 2., ..Default::default() };
        assert!(replay.zoomed_on_foot(&own));
        for other in [
            super::super::receiver::Own { zoom: 1., ..own },
            super::super::receiver::Own { alive: false, ..own },
            super::super::receiver::Own { walker: true, ..own },
            super::super::receiver::Own { mount: Some((1, 1, 0)), ..own },
        ] {
            assert!(!replay.zoomed_on_foot(&other));
        }
        // His own press shows before the server answers it.
        replay.predicted_zoom = Some(1.);
        assert!(!replay.zoomed_on_foot(&own));
        drop(content);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn the_loose_look_is_divided_by_the_predictions_zoom() {
        assert_eq!(look_zoom(Some(4.), 1.), 4.);
        assert_eq!(look_zoom(Some(1.), 4.), 1.);
        assert_eq!(look_zoom(None, 2.5), 2.5);
        assert_eq!(look_zoom(None, 0.), 1.);
        let loose = Loose { x: 40., y: 0., scale: 1., invert: false, alpha: 0.5 };
        let mut shown = body();
        loose.turn(&mut shown, look_zoom(Some(4.), 1.));
        let mut next_tick = body();
        next_tick.look_raw(40. / 4., 0., 1., false);
        assert_eq!(shown.aim_yaw, next_tick.aim_yaw);
    }

    // A turret held against its upper pitch stop with the mouse still pushing: every frame of
    // the tick, and the next tick, shows it on the stop. (Unwinding the loose step by the
    // servo's velocity drew it up to a tick's travel below the stop at the start of each tick.)
    #[test]
    fn a_turret_at_its_pitch_stop_stays_on_it_between_ticks() {
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let shown = |commands: usize, loose: f64, alpha: f64| {
            let mut history = History::default();
            for n in 0..commands {
                history.push(&command, &ClientLook { x: 0., y: -60. }, &ClientFlightCommand::default(), n as f64, 1., n as f64 + 1.);
            }
            history.loose = Loose { x: 0., y: loose, scale: 1., invert: false, alpha };
            let mut phase = Phase::new();
            phase.frame[f::ENABLED] = 1.;
            phase.frame[f::PREDICTED] = 1.;
            phase.frame[f::TURRET_ACTIVE] = 1.;
            phase.frame[f::TURN_RATE] = 2.;
            phase.frame[f::FILTER] = 20.;
            phase.frame[f::TURRET_PITCH_LOW] = -0.3;
            phase.frame[f::TURRET_PITCH_HIGH] = 0.3;
            history.preview(&mut phase);
            phase.present();
            (phase.output[o::SHOWN_PITCH], phase.output[o::TURRET_PITCH], phase.output[o::TURRET_PITCH_VEL])
        };
        // Forty ticks of pushing up put the servo on the stop, still with a rate.
        let (_, servo, rate) = shown(40, 0., 1.);
        assert_eq!(servo, 0.3);
        assert!(rate > 0.5, "{rate}");
        for (loose, alpha) in [(0., 0.), (-15., 0.25), (-30., 0.5), (-45., 0.75), (-60., 1.)] {
            assert_eq!(shown(40, loose, alpha).0, 0.3, "at {alpha} of the tick");
        }
        assert_eq!(shown(41, 0., 0.).0, 0.3);
        // On the way to the stop the last tick is still drawn part by part, and ends on it.
        let rising: Vec<f64> = [0., 0.5, 1.].iter().map(|alpha| shown(5, -60. * alpha, *alpha).0).collect();
        assert!(rising[0] < rising[1] && rising[1] < rising[2] && rising[2] <= 0.3, "{rising:?}");
    }

    // A turret with a yaw arc, turned into its stop: the tick that reaches the stop is drawn
    // part by part too (the stop drops the servo's rate, so unwinding by it showed the stop at
    // the first frame of the tick).
    #[test]
    fn a_turret_eases_into_its_yaw_stop() {
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let shown = |commands: usize, loose: f64, alpha: f64| {
            let mut history = History::default();
            for n in 0..commands {
                history.push(&command, &ClientLook { x: -60., y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64 + 1.);
            }
            history.loose = Loose { x: loose, y: 0., scale: 1., invert: false, alpha };
            let mut phase = Phase::new();
            phase.frame[f::ENABLED] = 1.;
            phase.frame[f::PREDICTED] = 1.;
            phase.frame[f::TURRET_ACTIVE] = 1.;
            phase.frame[f::TURN_RATE] = 2.;
            phase.frame[f::FILTER] = 20.;
            phase.frame[f::HAS_YAW_ARC] = 1.;
            phase.frame[f::ARC_LOW] = -0.2;
            phase.frame[f::ARC_HIGH] = 0.2;
            phase.frame[f::TURRET_PITCH_LOW] = -1.;
            phase.frame[f::TURRET_PITCH_HIGH] = 1.;
            history.preview(&mut phase);
            phase.present();
            (phase.output[o::SHOWN_YAW], phase.output[o::TURRET_YAW])
        };
        // (The stop is 0.2 to the last bit or one below it: the arc wraps the angle before it clamps.)
        let on_stop = |yaw: f64| (yaw - 0.2).abs() < 1e-12;
        assert!(on_stop(shown(40, 0., 1.).1));
        // The tick whose step reaches the stop: the servo is short of it before the step, on it after.
        let reaching = (1..60).find(|&n| shown(n, 0., 0.).0 < 0.2 - 1e-9 && on_stop(shown(n, -60., 1.).0)).expect("the stop is reached");
        let before = shown(reaching, 0., 0.).0;
        let frames: Vec<f64> = [0.25, 0.5, 0.75, 1.].iter().map(|alpha| shown(reaching, -60. * alpha, *alpha).0).collect();
        assert!(before < frames[0] && frames.windows(2).all(|pair| pair[0] < pair[1]) && on_stop(frames[3]), "{before} {frames:?}");
        assert!(frames[0] < 0.2 - (0.2 - before) * 0.5, "the first quarter of the tick is not the stop: {before} {frames:?}");
        assert!(on_stop(shown(reaching + 1, 0., 0.).0));
    }

    #[test]
    fn a_command_takes_the_loose_look_with_it() {
        let mut history = History::default();
        history.loose = Loose { x: 5., y: 7., scale: 1., invert: false, alpha: 0.5 };
        history.push(&ClientCommand::default(), &ClientLook { x: 5., y: 7. }, &ClientFlightCommand::default(), 3., 1., 1.);
        assert_eq!((history.loose.x, history.loose.y), (0., 0.));
        history.loose.x = 2.;
        history.clear();
        assert_eq!(history.loose, Loose::default());
    }

    // A seat's view (a vehicle's passenger or gunner) turns by the loose
    // look on top of its commands, with the settings of the moment.
    #[test]
    fn a_seat_view_turns_by_the_loose_look_after_its_commands() {
        let mut history = History::default();
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        history.push(&command, &ClientLook { x: 50., y: 0. }, &ClientFlightCommand::default(), 3., 1., 7.);
        history.loose = Loose { x: 3., y: -4., scale: 0.5, invert: true, alpha: 0.25 };
        let mut phase = Phase::new();
        phase.frame[f::ENABLED] = 1.;
        phase.frame[f::PREDICTED] = 1.;
        phase.frame[f::VEHICLE_ACTIVE] = 1.;
        phase.frame[f::VEHICLE_PITCH_LOW] = -1.;
        phase.frame[f::VEHICLE_PITCH_HIGH] = 1.;
        history.preview(&mut phase);
        assert_eq!((phase.frame[f::COMMANDS], phase.frame[f::LOOKS], phase.frame[f::HAS_LOOSE]), (1., 1., 1.));
        let last = phase.looks.len() - l::STRIDE;
        assert_eq!((phase.looks[last + l::X], phase.looks[last + l::Y]), (3., -4.));
        phase.present();
        assert!((phase.output[o::VEHICLE_YAW] - -(50. + 3. * 0.5) / 2048.).abs() < 1e-15);
        assert!((phase.output[o::VEHICLE_PITCH] - -4. * 0.5 / 2048.).abs() < 1e-15);
    }

    // A manned turret's servo is drawn part of the way into the step the
    // loose look will drive: every frame between two ticks shows a new aim,
    // and the last one before the tick is the aim the tick then computes.
    #[test]
    fn a_turret_aim_moves_between_ticks_and_meets_the_next_tick() {
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let shown = |commands: &[f64], loose: f64, alpha: f64| {
            let mut history = History::default();
            for (n, x) in commands.iter().enumerate() {
                history.push(&command, &ClientLook { x: *x, y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64 + 1.);
            }
            history.loose = Loose { x: loose, y: 0., scale: 1., invert: false, alpha };
            let mut phase = Phase::new();
            phase.frame[f::ENABLED] = 1.;
            phase.frame[f::PREDICTED] = 1.;
            phase.frame[f::TURRET_ACTIVE] = 1.;
            phase.frame[f::TURN_RATE] = 2.;
            phase.frame[f::FILTER] = 20.;
            phase.frame[f::TURRET_PITCH_LOW] = -1.;
            phase.frame[f::TURRET_PITCH_HIGH] = 1.;
            history.preview(&mut phase);
            phase.present();
            phase.output[o::SHOWN_YAW]
        };
        let frames = [shown(&[30.], 0., 0.), shown(&[30.], 8., 0.3), shown(&[30.], 16., 0.6), shown(&[30.], 24., 1.)];
        assert!(frames.windows(2).all(|pair| pair[1] < pair[0]), "{frames:?}");
        let next_tick = shown(&[30., 24.], 0., 0.);
        assert!((frames[3] - next_tick).abs() < 1e-12, "{} {next_tick}", frames[3]);
    }

    // Walking up a slope the ground lifts him 4 cm a tick, and the replay counts those lifts from
    // the newest correction, two or three ticks ago by turns. He must be drawn rising evenly.
    #[test]
    fn a_local_climb_is_drawn_evenly_whatever_the_number_of_replayed_ticks() {
        let dir = std::env::temp_dir().join(format!("bfe-client-local-climb-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        super::invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        for frame in 0..240 {
            let (tick, alpha) = (f64::from(frame / 2 + 1), f64::from(frame % 2) / 2.);
            let replayed = f64::from(3 - frame % 2);
            let at = |tick: f64, ticks: f64| Soldier { position: [0., 0.04 * tick, 0.], ground_adjustment: 0.04 * ticks, ..Default::default() };
            replay.before = Some(at(tick - 1., replayed - 1.));
            replay.body = Some(at(tick, replayed));
            replay.present_local_body(alpha, 1. / 120.);
            let (shown, expected) = (replay.displayed.as_ref().unwrap().position[1], 0.04 * (tick - 1. + alpha));
            // The first frame of a life is drawn at the body.
            assert!(frame == 0 || (shown - expected).abs() < 1e-9, "frame {frame}: {shown} {expected}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    // When local 2005 infantry has no client-side body prediction, body
    // position interpolates on `clock.shown` while look angles come from
    // `Sender`'s lag-free pointer preview so mouse turns stay monotonic across
    // 60 Hz step drains and server acknowledgements at high frame rates.
    #[test]
    fn local_infantry_aim_tracks_mouse_monotonically_without_tick_snapback() {
        let max_turn = 3.25;
        let pitch_limits = [-0.75, 0.95];
        let mouse_scale = 1.1;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.enable_local_infantry_view();
        receiver.welcomed = true;
        receiver.complete = true;
        receiver.corrections = 1;
        receiver.own.id = 7.;
        receiver.own.generation = 1.;
        receiver.own.alive = true;
        receiver.own.class = 1;
        receiver.own.zoom = 1.;
        let mut sender = Sender::new(&[
            crate::online::input::ClassTurn::classic(2.0, [-0.8, 1.1]),
            crate::online::input::ClassTurn::classic(max_turn, pitch_limits),
        ]);
        let mut auth = Soldier { max_turn, pitch_limits, ..Default::default() };
        let mut pending: std::collections::VecDeque<(u32, f64, f64, f64)> = Default::default();
        let command = ClientCommand { mouse_scale, has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let mut expected = Soldier { max_turn, pitch_limits, ..Default::default() };
        let mut loose_x = 0.;
        let mut loose_y = 0.;
        let mut world_tick = 0.;

        // 4 rendered frames per 60 Hz tick (240 Hz), 12 ticks, 2-tick ack latency,
        // and display clock trailing 2.5 ticks behind the newest published tick.
        for frame in 0..48 {
            let (dx, dy) = (3.0, -1.0);
            loose_x += dx;
            loose_y += dy;
            expected.look_raw(dx, dy, mouse_scale, false);

            if frame % 4 == 0 {
                world_tick += 1.;
                // Acknowledge commands sent 2 ticks ago on the authoritative body.
                if let Some((seq, px, py, pscale)) = pending.front().copied() {
                    if world_tick >= f64::from(seq) + 2. {
                        pending.pop_front();
                        auth.look_raw(px, py, pscale, false);
                        receiver.corrected_sequence = f64::from(seq);
                    }
                }
                receiver.latest = world_tick;
                receiver.own.tick = world_tick;
                receiver.own.yaw = auth.aim_yaw;
                receiver.own.pitch = auth.aim_pitch;
                receiver.own.position[2] = world_tick * 0.1;
                if let Some(view) = &mut receiver.infantry_view {
                    view.publish(&receiver.own);
                }
                sender.feedback(&mut receiver);
                sender.local_next_tick(world_tick + 1.);
                let sent_look = ClientLook { x: loose_x, y: loose_y };
                sender.tick(&command, &sent_look, &ClientFlightCommand::default(), &receiver, 0., frame as f64);
                pending.push_back((sender.command_sequence() as u32, loose_x, loose_y, mouse_scale));
                loose_x = 0.;
                loose_y = 0.;
            }

            receiver.clock.shown = (world_tick - 2.5).max(1.);
            sender.set_loose(&ClientLook { x: loose_x, y: loose_y }, mouse_scale, false, (frame % 4) as f64 / 4.);
            sender.preview(&receiver);
            sender.ease_walker_turn(&receiver, 1. / 240.);
            let mut shown = receiver.infantry_view.as_ref().unwrap().sample(receiver.clock.shown).unwrap();
            shown.max_turn = max_turn;
            shown.pitch_limits = pitch_limits;
            apply_local_infantry_aim(&mut shown, &receiver, &sender);

            assert!(
                (shown.aim_yaw - expected.aim_yaw).abs() < 1e-12,
                "frame {frame}: yaw {} != expected {}",
                shown.aim_yaw,
                expected.aim_yaw,
            );
            assert!(
                (shown.aim_pitch - expected.aim_pitch).abs() < 1e-12,
                "frame {frame}: pitch {} != expected {}",
                shown.aim_pitch,
                expected.aim_pitch,
            );
        }
    }
}

/// A press that is late is replayed after the newest state, a few ticks behind its own, and every round of that hold with it.
/// So a round he has been shown comes once more, by less than the time between two states.
fn drop_repeated_rounds(shots: &mut Vec<Shot>, shown: &mut [f64; 2], late: [bool; 2]) {
    shots.retain(|shot| {
        let trigger = usize::from(shot.button != 0);
        let again = late[trigger] && shot.tick > shown[trigger] && shot.tick <= shown[trigger] + STATE_TICKS;
        if !again { shown[trigger] = shot.tick; }
        !again
    });
}
fn push_infantry_shots(
    shots: &mut Vec<Shot>,
    words: &[f64],
    result: &ClientResult,
    weapons: &[bfe_sim::store::DefId],
    sender: &super::input::Sender,
) {
    // Each notice is followed by the body as it fired.
    let stride = ClientShot::WORDS + Soldier::WORDS;
    for n in 0..result.shots_count as usize {
        let at = result.shots_at as usize + n * stride;
        let Some(row) = words.get(at..at + stride) else {
            break;
        };
        let shot = ClientShot::take(row, &[]);
        let Some(&def) = weapons.get(shot.weapon as usize) else {
            continue;
        };
        // Kind 0 is a round; repairs and melee swings fire none.
        if shot.kind != 0 || shots.len() == shots.capacity() {
            continue;
        }
        let body = Soldier::take(&row[ClientShot::WORDS..], &[]);
        shots.push(Shot {
            tick: shot.tick,
            weapon: def.0.saturating_sub(1) as usize,
            level: shot.level as usize,
            button: shot.button,
            spread: [shot.yaw, shot.pitch],
            position: body.position,
            aim: [body.aim_yaw, body.aim_pitch],
            fire: sender
                .fire_aim_for(shot.tick, shot.button)
                .or(sender.fire_aim)
                .unwrap_or([body.aim_yaw, body.aim_pitch]),
            posture: body.posture as usize,
            air: body.air.is_some(),
            walker: false,
            gun: 0.,
            vehicle: None,
            recon: None,
            suppressed: Default::default(),
            origin: Default::default(),
            direction: Default::default(),
        });
    }
}

#[cfg(test)]
mod replay_fire_aim_tests {
    use super::*;
    use super::super::input::Sender;
    use super::super::receiver::Receiver;
    use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
    use bfe_sim::gen::{ClientResult, ClientShot, Soldier};
    use bfe_sim::store::DefId;

    #[test]
    fn replay_infantry_shots_match_held_fire_charge_release_adjacent_presses_and_multi_tick_offset() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.welcomed = true;
        receiver.corrections = 1;
        receiver.own.alive = true;
        receiver.own.class = 0;
        receiver.own.zoom = 1.0;
        let mut sender = Sender::default();
        let look = ClientLook::default();
        let flight = ClientFlightCommand::default();

        let step = |sender: &mut Sender, receiver: &mut Receiver, tick: f64, held: u32, yaw: f64, pitch: f64| -> f64 {
            receiver.latest = tick - 1.;
            receiver.own.yaw = yaw;
            receiver.own.pitch = pitch;
            sender.local_next_tick(tick);
            let cmd = ClientCommand { held, ..ClientCommand::default() };
            sender.tick(&cmd, &look, &flight, receiver, 0., tick);
            sender.command_tick()
        };

        let primary = 1u32 << ClientHeld::Primary as u8;
        // 1. Two presses/edges 1 tick apart with distinct aims.
        let t0 = step(&mut sender, &mut receiver, 10., primary, 0.10, -0.01);
        let _t1 = step(&mut sender, &mut receiver, 11., 0, 0.15, -0.02); // release
        // 2. Re-press, then hold automatic fire while panning.
        let _t2 = step(&mut sender, &mut receiver, 12., primary, 0.20, -0.03);
        let _t3 = step(&mut sender, &mut receiver, 13., primary, 0.30, -0.04);
        let t_held = step(&mut sender, &mut receiver, 14., primary, 0.40, -0.05);
        // 3. Charge-release shot: release trigger with its own aim.
        let t_rel = step(&mut sender, &mut receiver, 15., 0, 0.50, -0.06);
        // 4. Subsequent idle tick turns the player away and overwrites sender.fire_aim.
        let _t_idle = step(&mut sender, &mut receiver, 22., 0, 1.40, 0.35);

        // Feed Replay's own ClientShot + Soldier rows:
        // - t0: initial press (must not grab _t1's aim)
        // - t_held: held automatic round (no press edge on t_held!)
        // - t_rel: charge-release round (release edge, pressed == false!)
        // - t_rel + 3: shot emitted 3 ticks after release/edge (offset > 1 tick!)
        let stride = ClientShot::WORDS + Soldier::WORDS;
        let mut words = vec![0.; ClientResult::WORDS];
        let shots_at = words.len() as u32;
        for &tick in &[t0, t_held, t_rel, t_rel + 3.] {
            let at = words.len();
            words.resize(at + stride, 0.);
            ClientShot { tick, weapon: 0, button: 0, kind: 0, ..Default::default() }
                .put(&mut words[at..at + ClientShot::WORDS], &mut Vec::new());
            Soldier { aim_yaw: 1.40, aim_pitch: 0.35, ..Default::default() }
                .put(&mut words[at + ClientShot::WORDS..at + stride], &mut Vec::new());
        }
        let result = ClientResult { shots_at, shots_count: 4, ..Default::default() };
        let mut shots = Vec::with_capacity(8);
        push_infantry_shots(&mut shots, &words, &result, &[DefId(1)], &sender);
        assert_eq!(shots.len(), 4);
        assert_eq!(shots[0].fire, [0.10, -0.01], "adjacent tick 10 must keep tick 10's aim");
        assert_eq!(shots[1].fire, [0.40, -0.05], "held automatic round at tick 14 must get tick 14's aim");
        assert_eq!(shots[2].fire, [0.50, -0.06], "charge-release round at tick 15 must get release aim");
        assert_eq!(shots[3].fire, [0.50, -0.06], "shot 3 ticks after last fire must use nearest fire aim, not stale tick-22 aim");
    }
}

#[cfg(test)]
mod mounted_shot_tests {
    use super::*;
    use bfe_presentation::network_layout::net_kind as k;
    use bfe_sim::{gen::{LastGun, Weapon}, store::DefId};

    #[test]
    fn mounted_continuation_tracks_kind_generation_seat_and_reentry() {
        let mut source = MountSource::default();
        // A mounted checkpoint can arrive before the matching body.
        let mut last = source.update(None);
        assert!(last < 0.);
        assert_eq!(source.update(None), last);
        for lease in [
            Some((k::VEHICLE, 9, u32::MAX, 0)),
            Some((k::VEHICLE, 9, u32::MAX, 1)),
            Some((k::VEHICLE, 9, 2, 1)),
            Some((k::VEHICLE, 9, 2, 0)),
            Some((k::TURRET, 9, 2, 0)),
            None,
            Some((k::TURRET, 9, 2, 0)),
        ] {
            let next = source.update(lease);
            assert!(next < last);
            assert_eq!(source.update(lease), next);
            last = next;
        }
    }

    #[test]
    fn mounted_round_resolves_the_slot_separately_from_channel_and_barrel() {
        let mut words = vec![0.; ClientResult::WORDS + 7];
        let weapons_at = words.len() as u32;
        words.push(2.);
        for def in [3, 91] {
            let at = words.len();
            words.resize(at + Weapon::WORDS, 0.);
            Weapon { def: DefId(def), ..Default::default() }.put(&mut words[at..], &mut Vec::new());
        }
        let shots_at = words.len() as u32;
        for (kind, weapon) in [(0, 1), (1, 0), (0, 2)] {
            let at = words.len();
            words.resize(at + ClientShot::WORDS, 0.);
            ClientShot {
                tick: 123., weapon, button: 0, kind, level: 2., yaw: 0.1, pitch: -0.2,
                visual_gun: Some(LastGun { index: 1., barrel: 5. }), ..Default::default()
            }.put(&mut words[at..], &mut Vec::new());
        }
        ClientResult { weapons_at, shots_at, shots_count: 3, ..Default::default() }.put(&mut words, &mut Vec::new());
        let mut shots = Vec::new();
        push_mounted_shots(&mut shots, &words, (k::VEHICLE, 7, 4, 2), [0.; 3]);
        assert_eq!(shots.len(), 1, "a repair and a missing slot must not draw projectiles");
        let shot = &shots[0];
        assert_eq!(shot.mount_key(), Some((7, 4, 2)));
        assert_eq!(shot.vehicle, Some(MountedGun { kind: k::VEHICLE, identity: (7, 4), seat: 2, slot: 1, barrel: 5 }));
        assert_eq!((shot.weapon, shot.button, shot.level, shot.tick), (90, 0, 2, 123.));
        assert_eq!(shot.spread, [0.1, -0.2]);
    }
}

#[cfg(test)]
mod walker_gun_tests {
    use super::*;
    // Twenty rounds shown with no correction: each leaves the next gun, the
    // seventeenth too. A correction that has the world past some of them
    // moves the count on from the world's counter by those it has not had,
    // however few it covers (the first two here, then ten).
    #[test]
    fn a_droidekas_predicted_rounds_take_the_guns_in_turn_past_sixteen() {
        let mut guns = WalkerGuns::new();
        let shown: Vec<f64> = (0..20).map(|k| guns.next(4., 100., 101. + 6. * k as f64)).collect();
        assert_eq!(shown, (0..20).map(|k| 4. + k as f64).collect::<Vec<_>>());
        // The world fired the first two (ticks 101 and 107) by tick 110: its
        // counter is 6, and 18 shown rounds are still ahead of it.
        assert_eq!(guns.peek(6., 110.), 24.);
        assert_eq!(guns.next(6., 110., 221.), 24.);
        // The world fired the first ten (ticks 101..155): its counter is 14,
        // and 11 shown rounds (ticks 161..215 and 221) are ahead of it.
        assert_eq!(guns.next(14., 155., 227.), 25.);
        // A correction past all 22 rounds shown: the world's counter is 26.
        assert_eq!(guns.next(26., 227., 233.), 26.);
        guns.clear();
        assert_eq!(guns.next(0., 300., 301.), 0.);
    }
}

#[cfg(test)]
mod swbf2_controls_history_tests {
    use super::*;
    use bfe_sim::combat::combo::ComboButton;
    use bfe_sim::units::infantry::Controls;

    #[test]
    fn history_keeps_held_controls_masks_tap_fire_and_resets_on_new_life() {
        let mut h = History::default();
        let fire = ComboButton::Fire.bit();
        let sprint = ComboButton::Sprint.bit();

        // Single-tick fire tap (Primary bit off in `held`) while holding Sprint.
        let tap_cmd = ClientCommand {
            held: 1 << bfe_sim::gen::ClientHeld::Sprint as u8,
            ..ClientCommand::default()
        };
        h.push(&tap_cmd, &ClientLook::default(), &ClientFlightCommand::default(), 10., 1., 1.);
        h.set_swbf2_controls(
            1.,
            Controls {
                sprint: true,
                melee_held: sprint | fire,
                melee_pressed: fire,
                roll: true,
                ..Controls::default()
            },
        );
        let mut out = Vec::new();
        h.write_swbf2_controls(&mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].melee_held, sprint | fire);
        assert_eq!(out[0].melee_pressed, fire);
        assert!(out[0].roll);

        // Acknowledging seq 1 preserves held Sprint, clears one-shot edges, and masks unheld tap Fire.
        h.acknowledge(1.);
        let held = h.held_swbf2_controls(1.);
        assert!(held.sprint);
        assert_eq!(held.melee_held, sprint);
        assert_eq!(held.melee_pressed, 0);
        assert!(!held.roll);
        // A different life sees cleared held controls.
        assert_eq!(h.held_swbf2_controls(2.).melee_held, 0);

        // Held Primary stays set in `held_swbf2_controls` after acknowledgement.
        let hold_cmd = ClientCommand {
            held: 1 << bfe_sim::gen::ClientHeld::Primary as u8,
            ..ClientCommand::default()
        };
        h.push(&hold_cmd, &ClientLook::default(), &ClientFlightCommand::default(), 11., 1., 2.);
        h.set_swbf2_controls(2., Controls { melee_held: fire, ..Controls::default() });
        h.acknowledge(2.);
        assert_eq!(h.held_swbf2_controls(1.).melee_held, fire);
    }
}
