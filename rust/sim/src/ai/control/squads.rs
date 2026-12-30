//! Squad commands and AI voice lines: the command kinds,
//! the voice bank, and Battlefront II's targeted orders.

use super::{controller::{goal, CommandQueue, SourceGoal, SquadCommand}, goal_orders, vec as v, AiWorld, Core, EntRef, UKey};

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
pub(crate) fn followers(medals: u32) -> usize {
    match medals { 0..=19 => 1, 20..=99 => 2, 100..=299 => 3, _ => 4 }
}

/// A follower may have stopped to fight. His saved order still occupies a
/// squad place and only the same leader, in the same life, can dismiss him.
fn following(orders: &CommandQueue) -> Option<EntRef> {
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
        let mut count = 0;
        let mut first = None;
        let mut best = None;
        let mut alignment = 0.95;
        let mut range_sq = 30. * 30.;
        for &ci in &self.live {
            let bot = &self.controllers[ci];
            let Some(unit) = bot.unit else { continue };
            let body = w.unit_scalars(unit);
            if !body.alive || body.hero || body.human || w.character(bot.character).human
                || self.relation(player.team, body.team) <= 0. || (self.options.bind.vehicles && w.vehicles_boarded(ci)) { continue; }
            let order = following(&bot.commands);
            if order == Some(leader) { count += 1; first.get_or_insert(ci); }
            let delta = v::sub(body.position, player.position);
            let distance = v::length_sq(delta);
            if distance > 30. * 30. { continue; }
            let dot = v::dot(aim, v::normalize(delta));
            if dot < alignment || (dot == alignment && distance >= range_sq) || !w.squad_visible(sender, unit) { continue; }
            alignment = dot;
            range_sq = distance;
            best = Some((ci, unit, order));
        }
        let (ci, unit, order) = best?;
        let kind = if let Some(current) = order {
            if current != leader { return None; }
            self.dismiss(ci);
            command::MOVE_OUT
        } else {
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
                if let Some(previous) = first { self.dismiss(previous); }
            }
            command::FOLLOW
        };
        let command = SquadCommand { source: Some(source), kind, time: self.now(w), target: Some(leader) };
        self.controllers[ci].last_command = Some(command);
        self.command_vo(w, command, 0.);
        w.emit_vo(unit, "tac_yes", swbf2_voice(kind)[1], kind, None, None, None);
        Some(ci)
    }

    fn dismiss(&mut self, ci: usize) {
        goal_orders::cancel(&mut self.controllers[ci].commands, |order| order.kind == goal::FOLLOW);
    }
}

#[test]
fn squad_size_by_career_rank() {
    assert_eq!([0, 19, 20, 99, 100, 299, 300, 500].map(followers), [1, 1, 2, 2, 3, 3, 4, 4]);
}
