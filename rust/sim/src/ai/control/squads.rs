//! Squad commands and AI voice lines: the command kinds,
//! the voice bank, and Battlefront II's targeted orders.

use super::{controller::{goal, CommandQueue, SourceGoal, SquadCommand}, goal_orders, vec as v, AiWorld, Core, EntRef, UKey};
use super::super::nav::math::Vec3;
use crate::ai::owned::scratch::List;

pub mod command {
    pub const MOVE_OUT: f64 = 0.0;
    pub const AT_EASE: f64 = 1.0;
    pub const HOLD: f64 = 2.0;
    pub const FOLLOW: f64 = 3.0;
    pub const BOARD: f64 = 4.0;
    pub const UNBOARD: f64 = 5.0;
}

/// The command sound bank by offset.
pub const VO_BANK: [(f64, &str, &str); 13] = [
    (0x00 as f64, "FieldMoveOut", "tac_moveout"),
    (0x08 as f64, "FieldHold", "tac_hold"),
    (0x10 as f64, "FieldFollow", "tac_follow"),
    (0x18 as f64, "DriverGetIn", "tac_needgunner"),
    (0x20 as f64, "DriverGetOut", "tac_moveout"),
    (0x28 as f64, "PassengerMoveOut", "tac_spreadout"),
    (0x30 as f64, "PassengerStop", "tac_stop"),
    (0x38 as f64, "PassengerGetIn", "tac_needgunner"),
    (0x40 as f64, "PassengerGetOut", "tac_moveout"),
    (0x48 as f64, "GunnerAllClear", "tac_allclear"),
    (0x50 as f64, "GunnerSteady", "tac_stop"),
    (0x58 as f64, "GunnerGetIn", "tac_needgunner"),
    (0x60 as f64, "GunnerGetOut", "tac_moveout"),
];

/// The two authored banks share the same finite command table. Resolve
/// property text here so emitting a command never builds a String in a tick.
pub const VO_PROPERTIES:[[&str;2];13]=[
    ["AISCFieldMoveOutSound", "SCFieldMoveOutSound"],
    ["AISCFieldHoldSound", "SCFieldHoldSound"],
    ["AISCFieldFollowSound", "SCFieldFollowSound"],
    ["AISCDriverGetInSound", "SCDriverGetInSound"],
    ["AISCDriverGetOutSound", "SCDriverGetOutSound"],
    ["AISCPassengerMoveOutSound", "SCPassengerMoveOutSound"],
    ["AISCPassengerStopSound", "SCPassengerStopSound"],
    ["AISCPassengerGetInSound", "SCPassengerGetInSound"],
    ["AISCPassengerGetOutSound", "SCPassengerGetOutSound"],
    ["AISCGunnerAllClearSound", "SCGunnerAllClearSound"],
    ["AISCGunnerSteadySound", "SCGunnerSteadySound"],
    ["AISCGunnerGetInSound", "SCGunnerGetInSound"],
    ["AISCGunnerGetOutSound", "SCGunnerGetOutSound"],
];

/// Command -> bank offset, per context: 0 unboarded, 1
/// other boarded control, 2 (never selected), 3 mounted turret.
pub fn vo_offset(kind: f64, context: f64) -> Option<f64> {
    use command as k;
    let table: &[(f64, f64)] = if context == 0.0 {
        &[(k::MOVE_OUT, 0x00 as f64), (k::AT_EASE, 0x00 as f64), (k::HOLD, 0x08 as f64), (k::FOLLOW, 0x10 as f64)]
    } else if context == 1.0 {
        &[(k::BOARD, 0x18 as f64), (k::UNBOARD, 0x20 as f64)]
    } else if context == 2.0 {
        &[(k::MOVE_OUT, 0x28 as f64), (k::AT_EASE, 0x28 as f64), (k::HOLD, 0x30 as f64), (k::BOARD, 0x38 as f64), (k::UNBOARD, 0x40 as f64)]
    } else if context == 3.0 {
        &[(k::MOVE_OUT, 0x48 as f64), (k::AT_EASE, 0x48 as f64), (k::HOLD, 0x50 as f64), (k::BOARD, 0x58 as f64), (k::UNBOARD, 0x60 as f64)]
    } else {
        &[]
    };
    table.iter().find(|(c, _)| *c == kind).map(|e| e.1)
}

/// A bank entry (voEntry).
pub struct VoEntry {
    pub offset: f64,
    pub property: &'static str,
    pub suffix: &'static str,
}

pub fn vo_entry(kind: f64, context: f64, human: bool) -> Option<VoEntry> {
    let offset = vo_offset(kind, context)?;
    let index=VO_BANK.iter().position(|(value,_,_)|*value==offset)?;
    let (_,_,suffix)=VO_BANK[index];
    Some(VoEntry {
        offset: if human { offset + 0x68 as f64 } else { offset },
        property: VO_PROPERTIES[index][usize::from(human)],
        suffix,
    })
}

/// The `SQUAD_LABELS` index of the menu line a spoken order lights: four
/// lines (up, down, right, left) for each of on foot, in a vehicle and at a gun.
pub fn menu_label(kind: f64, context: f64) -> u32 {
    let line = [0, 3, 1, 2, 2, 3][kind as usize];
    line + if context == 0.0 { 0 } else if context == 1.0 { 4 } else { 8 }
}

/// Battlefront II class voice events for the order and answer.
pub const SWBF2_VO: [[&str; 2]; 4] = [
    ["SC_Follow", "SC_FollowResponse"],
    ["SC_StopFollow", "SC_StopFollowResponse"],
    ["SC_GetIn", "SC_GetInResponse"],
    ["SC_GetOut", "SC_GetOutResponse"],
];

pub fn swbf2_voice(kind: f64) -> [&'static str; 2] {
    match kind {
        command::FOLLOW => SWBF2_VO[0],
        command::BOARD => SWBF2_VO[2],
        command::UNBOARD => SWBF2_VO[3],
        _ => SWBF2_VO[1],
    }
}

/// The number of soldiers a private, sergeant, captain or general can lead.
/// The 2005 game counts every player in a network battle as a sergeant.
pub(crate) fn followers(medals: u32) -> usize {
    match medals { 0..=19 => 1, 20..=99 => 2, 100..=299 => 3, _ => 4 }
}

/// How far off a soldier can be called: about as far as a rifle's reticle marks a friend.
const REACH: f64 = 120.;

/// How well a soldier at `to` stands under the sights, lower first: by his distance from the
/// line of aim, then along it, as the reticle ranks its targets. None when he is off it.
/// The line is wider close by, where the chase camera looks past the player's shoulder.
fn sight(aim: Vec3, to: Vec3) -> Option<f64> {
    let along = v::dot(aim, to);
    let off = v::length_sq(to) - along * along;
    let near = along <= 30. && off <= along * along * 0.108;
    (along > 0. && (off <= 4. || near)).then_some(16. * off + along)
}

/// A follower may have stopped to fight. His saved order still occupies a
/// squad place and only the same leader, in the same life, can dismiss him.
pub(super) fn following(orders: &CommandQueue) -> Option<EntRef> {
    std::iter::once(&orders.current).filter(|_| !orders.current_done)
        .chain(orders.queue.iter()).find(|order| order.kind == goal::FOLLOW)?.ref_a
}

impl Core {
    /// The single 2005 button addresses one visible soldier in the player's
    /// sights. Select on the host, including orders awaiting their first turn.
    pub(super) fn order_soldier<W: AiWorld + ?Sized>(&mut self, w: &mut W, source: usize, sender: UKey) -> Option<usize> {
        let player = w.unit_scalars(sender);
        if w.paused() || !w.character(source).human || !player.alive || player.hero { return None; }
        let leader = EntRef { unit: sender, generation: player.generation };
        let aim = w.unit_forward(sender)?;
        let from = w.unit_origin(sender)?;
        let mut count = 0;
        let mut first = None;
        let mut best = None;
        let mut score = f64::INFINITY;
        for i in 0..self.live.len() {
            let ci = self.live[i];
            let Some(unit) = self.controllers[ci].unit else { continue };
            let body = w.unit_scalars(unit);
            if !body.alive || body.hero || body.human || w.character(self.controllers[ci].character).human
                || self.relation(player.team, body.team) <= 0. || (self.options.bind.vehicles && w.vehicles_boarded(ci)) { continue; }
            // An order from a leader who has died or left can still wait behind a fight. It binds nobody.
            let order = following(&self.controllers[ci].commands).filter(|leader| self.resolve(&*w, Some(*leader)).is_some());
            if order == Some(leader) { count += 1; first.get_or_insert(ci); }
            if v::distance_sq(body.position, player.position) > REACH * REACH { continue; }
            let Some(point) = w.unit_aim_point(unit) else { continue };
            let Some(value) = sight(aim, v::sub(point, from)) else { continue };
            if value >= score || !w.squad_visible(sender, unit) { continue; }
            score = value;
            best = Some((ci, unit, order));
        }
        let (ci, unit, order) = best?;
        let kind = if let Some(current) = order {
            if current != leader { return None; }
            self.dismiss(w, ci);
            command::MOVE_OUT
        } else {
            self.dismiss(w, ci);
            let orders = &mut self.controllers[ci].commands;
            // Commit the order before acknowledging it. Preserve a pending
            // change of post and resume it when the player lets him go.
            let follow = SourceGoal::follow(Some(leader), Some(leader));
            if orders.latch {
                if orders.count() >= super::controller::COMMAND_CAPACITY { return None; }
                orders.queue.insert(0, follow);
            } else if orders.current_done || orders.current.kind == goal::NONE {
                orders.prepend_one(follow);
            } else {
                orders.prepend_two(orders.current_copy(), follow);
            }
            if count >= w.squad_limit() {
                if let Some(previous) = first { self.dismiss(w, previous); }
            }
            command::FOLLOW
        };
        let command = SquadCommand { source: Some(source), kind, time: self.now(w), target: Some(leader) };
        self.controllers[ci].last_command = Some(command);
        self.command_vo(w, command, 0.);
        w.emit_vo(unit, "tac_yes", swbf2_voice(kind)[1], kind, None, None, None);
        Some(ci)
    }

    /// Holding the 2005 button for a second sends the whole squad off.
    pub(super) fn release_squad<W: AiWorld + ?Sized>(&mut self, w: &mut W, source: usize, sender: UKey) -> List<usize> {
        let mut released = w.index_buffer();
        let player = w.unit_scalars(sender);
        if w.paused() || !w.character(source).human || !player.alive { return released; }
        let leader = Some(EntRef { unit: sender, generation: player.generation });
        for i in 0..self.live.len() {
            let ci = self.live[i];
            if following(&self.controllers[ci].commands) == leader { released.push(ci); }
        }
        if released.is_empty() { return released; }
        let command = SquadCommand { source: Some(source), kind: command::MOVE_OUT, time: self.now(w), target: leader };
        self.command_vo(w, command, 0.);
        for i in 0..released.len() {
            let ci = released[i];
            self.dismiss(w, ci);
            self.controllers[ci].last_command = Some(command);
            if let Some(unit) = self.controllers[ci].unit {
                w.emit_vo(unit, "tac_yes", swbf2_voice(command.kind)[1], command.kind, None, None, None);
            }
        }
        released
    }

    pub(super) fn dismiss<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize) {
        self.stop_running(w, ci);
        if self.controllers[ci].trail.take().is_some() {
            goal_orders::cancel(&mut self.controllers[ci].commands, |order| order.kind == goal::RECOVERY);
        }
        goal_orders::cancel(&mut self.controllers[ci].commands, |order| order.kind == goal::FOLLOW);
    }
}

#[test]
fn squad_size_by_career_rank() {
    assert_eq!([0, 19, 20, 99, 100, 299, 300, 500].map(followers), [1, 1, 2, 2, 3, 3, 4, 4]);
}
