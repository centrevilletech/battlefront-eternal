//! Flags in a space battle: which pilot flies for one, and where to.
//!
//! A craft takes a flag by touching it and scores by carrying it into its
//! army's area. One bot of each army flies for the flags at a time: the pilot
//! who carries one, to that area, or else the nearest pilot in the fight to a
//! flag its army may take, wherever the flag lies now. The others fight on.
//! Of two enemies who fly for one flag, one stands aside near it for the other.
//! What a flag does (taken, dropped, sent home) stays the battle's own.

use super::steer::escape_from;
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

/// How far from a flag (metres) a pilot stays while he lets the enemy who also
/// flies for it go first, and the ticks he does so before it is his turn. Two
/// craft that come at a flag together turn away from each other to pass, and
/// from like courses they would do so on every pass and never touch it.
pub const PROVISIONAL_CONTEST_ROOM: f64 = 150.0;
pub const PROVISIONAL_CONTEST_TURN_TICKS: u32 = 600;

/// What one army's flag pilot does this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Errand {
    /// The pilot's unit slot.
    pub slot: usize,
    pub flag: u32,
    /// The lying flag, or the middle of the area a carried one goes to.
    pub to: [f64; 3],
    /// He has the flag.
    pub carrying: bool,
    /// He lets the enemy who flies for the same flag go first.
    pub aside: bool,
}

impl PilotBots {
    /// Each army's flag errand this tick; none outside a space flag battle.
    pub(super) fn flag_errands(&mut self, world: &World) -> [Option<Errand>; 2] {
        let found = self.find_errands(world);
        let mut errands = found.map(|e| e.map(|(errand, _)| errand));
        // Both armies have an errand for one flag only while it lies free: a
        // carried one is its carrier's alone.
        match found {
            [Some((one, one_away)), Some((two, two_away))] if one.flag == two.flag => {
                let second = right_of_way([one_away, two_away], &mut self.flag_waits);
                if let Some(errand) = second.and_then(|army| errands[army].as_mut()) {
                    errand.aside = true;
                }
            }
            _ => self.flag_waits = [0; 2],
        }
        errands
    }

    /// Each army's errand and how far its pilot is from where it goes.
    fn find_errands(&self, world: &World) -> [Option<(Errand, f64)>; 2] {
        let Some(rules) = world.event_rules() else { return [None; 2] };
        let Some(ctf) = rules.ctf().filter(|c| c.space) else { return [None; 2] };
        let markers: &[MapMarker] = rules.mission().map_or(&[], |(script, _)| script.host().map_markers.as_slice());
        ARMIES.map(|army| self.find_errand(world, ctf, rules.ai_goals(), markers, army))
    }

    fn find_errand(&self, world: &World, ctf: &Ctf, goals: Option<&dyn GoalTable>, markers: &[MapMarker], army: i32) -> Option<(Errand, f64)> {
        // The army's bots at the controls of a craft in flight.
        let pilots = || {
            self.bots.iter().enumerate().filter_map(move |(slot, bot)| {
                let seat = bot.receipt.filter(|s| bot.active && s.seat == 0)?;
                let craft = world.space_seat_fighter(seat)?;
                (craft.team == army && craft.state == SpaceFlightState::Flying).then_some((slot, bot, craft.position))
            })
        };
        for (flag, index) in ctf.flags.iter().zip(0u32..) {
            let Some(carrier) = flag.carrier else { continue };
            let carries = |unit| world.sim.store.unit.get(unit).and_then(|u| u.character) == Some(carrier);
            if let Some((slot, _, at)) = pilots().find(|(_, bot, _)| carries(bot.unit)) {
                let to = delivery(goals, markers, ctf, army, index)?;
                return Some((Errand { slot, flag: index, to, carrying: true, aside: false }, dist(at, to)));
            }
        }
        // A pilot mending its craft or flying clear of guns is left to it.
        let mut nearest: Option<(Errand, f64)> = None;
        let lying = ctf.flags.iter().zip(0u32..).filter(|(f, _)| f.carrier.is_none());
        for (flag, index) in lying.filter(|(f, _)| f.team == 0.0 || f.team != f64::from(army) || f.allow_team_pickup) {
            for (slot, bot, at) in pilots() {
                if bot.phase != PilotPhase::Fight || bot.mending || self.tick < bot.disengage_until {
                    continue;
                }
                let away = dist(at, flag.position);
                if nearest.is_none_or(|(_, least)| away < least) {
                    nearest = Some((Errand { slot, flag: index, to: flag.position, carrying: false, aside: false }, away));
                }
            }
        }
        nearest
    }
}

/// Which of the two pilots flying for one flag, `away` metres from it, lets the
/// other go first: the farther one (army 2's when they are level), and none
/// until he is near it. `waits` counts the ticks each has stood aside: after a
/// full turn of it he goes next, however far, so that an enemy who never takes
/// the flag does not keep him off it for good.
pub(super) fn right_of_way(away: [f64; 2], waits: &mut [u32; 2]) -> Option<usize> {
    let turns = waits.map(|ticks| ticks / PROVISIONAL_CONTEST_TURN_TICKS);
    let second = usize::from(if turns[0] == turns[1] { away[1] >= away[0] } else { turns[1] < turns[0] });
    if away[second] >= PROVISIONAL_CONTEST_ROOM {
        return None;
    }
    waits[second] = waits[second].saturating_add(1);
    Some(second)
}

/// Where `army` takes flag `flag`: the area its flag offense names, as its
/// soldiers on foot carry it; else the one region the mission's script marks
/// for that army or for every army (team 0), as it shows a player who has the
/// flag where to take it. Only an area the script has active answers to a flag
/// brought in, so among several an active one comes first: the first the
/// goals name, or the only one marked. None when the mission says neither, or
/// marks several alike.
pub(super) fn delivery(goals: Option<&dyn GoalTable>, markers: &[MapMarker], ctf: &Ctf, army: i32, flag: u32) -> Option<[f64; 3]> {
    let active = |region: &u32| ctf.region_active(*region);
    let named = || {
        let rows = goals.into_iter().flat_map(|goals| (0..goals.len()).map(move |index| goals.row(index)));
        rows.filter_map(move |row| match (row.target, row.extra) {
            (GoalArg::Name(area), GoalArg::Name(name))
                if row.kind == GoalKind::CtfOffense && i32::from(row.team) == army && ctf.flag(name) == Some(flag) =>
            {
                ctf.region(area)
            }
            _ => None,
        })
    };
    let marked = || {
        markers.iter().filter(move |m| m.team == army || m.team == 0).filter_map(|m| match &m.on {
            MarkerOn::Region(region) => Some(*region),
            MarkerOn::Entity(_) => None,
        })
    };
    let region = named().find(active).or_else(|| named().next()).or_else(|| only(marked())).or_else(|| only(marked().filter(active)))?;
    ctf.regions.get(region as usize).map(|r| r.centre)
}

/// The region they all are, if they are all one.
fn only(mut regions: impl Iterator<Item = u32>) -> Option<u32> {
    let first = regions.next()?;
    regions.all(|region| region == first).then_some(first)
}

/// The way and the throttle of a pilot who stands aside near the flag at `at`:
/// round it and outward, at his slowest, to be soon back when his turn comes.
pub(super) fn stand_aside(f: &CraftView, at: [f64; 3]) -> ([f64; 3], f64) {
    (escape_from(f.heading, unit(sub(f.position, at)), f.up), -1.0)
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
