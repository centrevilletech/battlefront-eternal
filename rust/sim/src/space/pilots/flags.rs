//! Flags in a space battle: which pilot flies for one, and where to.
//!
//! A craft takes a flag by touching it and scores by carrying it into its
//! army's area. One bot of each army flies for the flags at a time: the pilot
//! who carries one, to that area, or else the nearest pilot in the fight to a
//! flag its army may take, wherever the flag lies now. The others fight on.
//! What a flag does (taken, dropped, sent home) stays the battle's own.

use super::vec::{cross, dist, dot, len, sub, unit};
use super::{CraftView, PilotBots, PilotPhase, ProfileView};
use crate::ai::goals::{GoalArg, GoalKind, GoalTable};
use crate::battle::ctf::Ctf;
use crate::battle::script::state::{MapMarker, MarkerOn};
use crate::space::flight::SpaceFlightState;
use crate::world::owner::World;

/// The two armies that play for the flags.
const ARMIES: [i32; 2] = [1, 2];

/// A pilot turns toward a point only while the point lies this many times
/// outside the circle its craft turns on; inside, it would go round the point
/// for good, so it flies straight on first.
pub const PROVISIONAL_POINT_CIRCLE: f64 = 1.25;

/// What one army's flag pilot does this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Errand {
    /// The pilot's unit slot.
    pub slot: usize,
    /// The lying flag, or the middle of the area a carried one goes to.
    pub to: [f64; 3],
    /// He has the flag.
    pub carrying: bool,
}

impl PilotBots {
    /// Each army's flag errand this tick; none outside a space flag battle.
    pub(super) fn flag_errands(&self, world: &World) -> [Option<Errand>; 2] {
        let Some(rules) = world.event_rules() else { return [None; 2] };
        let Some(ctf) = rules.ctf().filter(|c| c.space) else { return [None; 2] };
        let markers: &[MapMarker] = rules.mission().map_or(&[], |(script, _)| script.host().map_markers.as_slice());
        ARMIES.map(|army| self.flag_errand(world, ctf, rules.ai_goals(), markers, army))
    }

    fn flag_errand(&self, world: &World, ctf: &Ctf, goals: Option<&dyn GoalTable>, markers: &[MapMarker], army: i32) -> Option<Errand> {
        // The army's bots at the controls of a craft in flight.
        let pilots = || {
            self.bots.iter().enumerate().filter_map(move |(slot, bot)| {
                let seat = bot.receipt.filter(|s| bot.active && s.seat == 0)?;
                let craft = world.space_seat_fighter(seat)?;
                (craft.team == army && craft.state == SpaceFlightState::Flying).then_some((slot, bot, craft.position))
            })
        };
        for (index, flag) in ctf.flags.iter().enumerate() {
            let Some(carrier) = flag.carrier else { continue };
            let carries = |unit| world.sim.store.unit.get(unit).and_then(|u| u.character) == Some(carrier);
            if let Some((slot, _, _)) = pilots().find(|(_, bot, _)| carries(bot.unit)) {
                let to = delivery(goals, markers, ctf, army, index as u32)?;
                return Some(Errand { slot, to, carrying: true });
            }
        }
        // A pilot mending its craft or flying clear of guns is left to it.
        let mut nearest: Option<(f64, Errand)> = None;
        for flag in ctf.flags.iter().filter(|f| f.carrier.is_none() && (f.team == 0.0 || f.team != f64::from(army) || f.allow_team_pickup)) {
            for (slot, bot, at) in pilots() {
                if bot.phase != PilotPhase::Fight || bot.mending || self.tick < bot.disengage_until {
                    continue;
                }
                let away = dist(at, flag.position);
                if nearest.is_none_or(|(least, _)| away < least) {
                    nearest = Some((away, Errand { slot, to: flag.position, carrying: false }));
                }
            }
        }
        nearest.map(|(_, errand)| errand)
    }
}

/// Where `army` takes flag `flag`: the area its flag offense names, as its
/// soldiers on foot carry it; else the one region the mission's script marks
/// for that army, as it shows a player who has the flag where to take it.
/// None when the mission says neither, or marks several.
pub(super) fn delivery(goals: Option<&dyn GoalTable>, markers: &[MapMarker], ctf: &Ctf, army: i32, flag: u32) -> Option<[f64; 3]> {
    let centre = |region: u32| ctf.regions.get(region as usize).map(|r| r.centre);
    if let Some(goals) = goals {
        for index in 0..goals.len() {
            let row = goals.row(index);
            if row.kind != GoalKind::CtfOffense || i32::from(row.team) != army {
                continue;
            }
            let (GoalArg::Name(area), GoalArg::Name(name)) = (row.target, row.extra) else { continue };
            if ctf.flag(name) == Some(flag) {
                if let Some(at) = ctf.region(area).and_then(centre) {
                    return Some(at);
                }
            }
        }
    }
    let mut marked = markers.iter().filter(|m| m.team == army).filter_map(|m| match &m.on {
        MarkerOn::Region(region) => Some(*region),
        MarkerOn::Entity(_) => None,
    });
    let region = marked.next()?;
    if marked.next().is_some() {
        return None;
    }
    centre(region)
}

/// The way and the throttle that bring a craft through the point `to`: fast
/// from afar and slow close by, as at a craft it attacks, and at its slowest
/// while it turns, when its circle is smallest.
pub(super) fn course(f: &CraftView, pv: &ProfileView, to: [f64; 3]) -> ([f64; 3], f64) {
    let away = dist(to, f.position);
    let way = unit(sub(to, f.position));
    // The circle its nose is tangent to that passes through the point is
    // `away` across twice the sine of the angle between the two.
    let circle = pv.turn_radius * f.airspeed / v8math::max(1.0, pv.min_speed);
    if away < 2.0 * PROVISIONAL_POINT_CIRCLE * circle * len(cross(way, f.forward)) {
        return (f.forward, -1.0);
    }
    let throttle = if away > 600.0 {
        1.0
    } else if away < 180.0 || dot(way, f.forward) < 0.7 {
        -1.0
    } else {
        0.0
    };
    (way, throttle)
}
