//! A 2005 soldier class's movement, read from the matched prepared content:
//! its numbers (the class record's properties, its jetpack among them, the
//! frame count of its forward roll clip and the lengths of its two stand-up
//! clips) and the acceleration its body takes. A number the class leaves out
//! is the one the 2005 game's soldier class holds before it reads a class
//! ([`DEFAULT_CONTROL_SPEEDS`] and the defaults beside it): some of the
//! game's own classes carry only the 2004 game's keys and move by those
//! defaults alone. This is the one rule for local
//! play, the authority and prediction: a networked battle's admission
//! registers the numbers on the server and builds its bodies by it; a client
//! reads both from its own copy of the same content, which the match's
//! content digest covers (the sides' `units.json` and every animation bank).

use super::{ControlSpeed, Jetpack, Tuning, DEFAULT_GETUP_BACK_SECONDS, DEFAULT_GETUP_FRONT_SECONDS};
use crate::movement::soldier::Jet;
use bfe_content::{content::Content, defs::{ClassDef, Defs}, value::Value};
use bfe_pose::character::stance;

/// The record's `[name, value]` properties, in inheritance order: a later
/// pair overrides an earlier one, so readers search from the end.
pub(crate) fn pairs(record: &Value) -> impl DoubleEndedIterator<Item = (&str, &str)> {
    record.get("properties").and_then(Value::as_array).unwrap_or_default().iter().filter_map(|v| {
        let [name, value] = v.as_array()? else { return None };
        Some((name.as_str()?, value.as_str()?))
    })
}

/// Whether a class carries a melee combo: a non-hover jet class with one
/// makes a Force double jump instead of flying.
pub(crate) fn has_melee_weapon(record: &Value) -> bool {
    bfe_pose::character::array(record, "weapons")
        .iter()
        .any(|weapon| {
            bfe_pose::character::array(weapon, "comboBindings")
                .iter()
                .any(|binding| binding.get("mode").and_then(Value::as_str) == Some("melee"))
        })
}

/// A class's jetpack: none unless its properties give a jump or a push.
/// Jet numbers must be finite and nonnegative. JetAcceleration defaults
/// to 20 for all soldiers. Other missing jet numbers default to zero.
pub fn jetpack(record: &Value) -> Result<Option<Jetpack>, String> {
    let get = |name: &str| pairs(record).rev().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, v)| v);
    let number = |name: &str| match get(name) {
        Some(value) => value.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.)
            .ok_or_else(|| format!("invalid infantry property {name}")),
        None if name == "JetAcceleration" => Ok(20.),
        None => Ok(0.),
    };
    let jump = number("JetJump")?;
    let push = number("JetPush")?;
    if jump == 0. && push == 0. { return Ok(None); }
    let hover = get("JetType").is_some_and(|v| v.eq_ignore_ascii_case("hover"));
    Ok(Some(Jetpack {
        physics: Jet {
            jump, push,
            recharge: number("JetFuelRechargeRate")?,
            cost: number("JetFuelCost")?,
            initial: number("JetFuelInitialCost")?,
            min_border: number("JetFuelMinBorder")?,
            hover,
        },
        acceleration: number("JetAcceleration")?,
        energy_cost: number("JetEnergyDrain")?,
        force_jump: has_melee_weapon(record) && !hover,
    }))
}

/// The `ControlSpeed` rows of the 2005 game's soldier class before it reads a
/// class (forward, strafe, turn): the row a class that names none moves by.
/// Source: data `ControlSpeed`: the rows the 2005 game's soldier class holds
/// before it reads a class's own.
pub const DEFAULT_CONTROL_SPEEDS: [(&str, [f64; 3]); 7] = [
    ("stand", [1.0, 1.0, 1.0]),
    ("crouch", [0.7, 0.6, 1.0]),
    ("sprint", [1.5, 0.5, 0.2]),
    ("jump", [0.03, 0.03, 0.5]),
    ("jet", [0.3, 0.3, 1.0]),
    ("roll", [0.02, 0.02, 0.6]),
    ("tumble", [0.0, 0.0, 0.1]),
];
/// The seconds a sprint takes to reach its full speed.
/// Source: data `SprintAccelerateTime`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_SPRINT_ACCELERATE_TIME: f64 = 0.5;
/// The energy capacity.
/// Source: data `EnergyBar`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_BAR: f64 = 100.0;
/// The balance a sprint waits for after the energy ran out.
/// Source: data `EnergyMinSprint`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_MIN_SPRINT: f64 = 20.0;
/// The energy recovered per second while moving.
/// Source: data `EnergyRestore`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_RESTORE: f64 = 10.0;
/// The energy recovered per second while standing still.
/// Source: data `EnergyRestoreIdle`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_RESTORE_IDLE: f64 = 15.0;
/// The energy a sprint drains per second.
/// Source: data `EnergyDrainSprint`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_DRAIN_SPRINT: f64 = 20.0;
/// The energy a jump costs.
/// Source: data `EnergyCostJump`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_COST_JUMP: f64 = 10.0;
/// The energy a roll costs.
/// Source: data `EnergyCostRoll`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_COST_ROLL: f64 = 10.0;
/// What a jump out of a sprint costs at least; no stock class names its own.
/// Source: data `EnergyCostJumpSprint`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ENERGY_COST_JUMP_SPRINT: f64 = 30.0;
/// The take-off speed of its jump is 8 m/s: the `JumpHeight` that gives it
/// under the soldier's gravity of 18 m/s per second.
/// Source: data `JumpHeight`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_JUMP_HEIGHT: f64 = 16.0 / 9.0;
/// The share of the run speed a jump carries forward.
/// Source: data `JumpForwardSpeedFactor`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_JUMP_FORWARD_SPEED_FACTOR: f64 = 1.3;
/// The share of the strafe speed a jump carries sideways.
/// Source: data `JumpStrafeSpeedFactor`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_JUMP_STRAFE_SPEED_FACTOR: f64 = 1.0;
/// The share of the run speed a roll moves at.
/// Source: data `RollSpeedFactor`: the 2005 soldier class's value before it reads a class.
pub const DEFAULT_ROLL_SPEED_FACTOR: f64 = 1.7;

/// A class's `ControlSpeed` row for one posture, read as the game reads its
/// rows: in order from the default row, each row of the posture replaces the
/// numbers it gives (forward, then strafe, then turn); a word that is not
/// a number ends the row there, and the numbers after it stay.
pub(crate) fn control_speed(record: &Value, mode: &str) -> ControlSpeed {
    let [mut forward, mut strafe, mut turn] = DEFAULT_CONTROL_SPEEDS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(mode))
        .map_or([0.; 3], |(_, row)| *row);
    for (key, line) in pairs(record) {
        if key.eq_ignore_ascii_case("ControlSpeed") {
            let mut words = line.split_ascii_whitespace();
            if words.next().is_some_and(|s| s.eq_ignore_ascii_case(mode)) {
                for slot in [&mut forward, &mut strafe, &mut turn] {
                    match words.next().and_then(|s| s.parse::<f64>().ok()) {
                        Some(value) => *slot = value,
                        None => break,
                    }
                }
            }
        }
    }
    ControlSpeed { forward, strafe, turn }
}

/// The acceleration a class's body takes in place of the soldier default:
/// its last `Acceleration` property when that is finite and nonnegative.
pub fn body_acceleration(record: &Value) -> Option<f64> {
    pairs(record).rev().find(|(key, _)| key.eq_ignore_ascii_case("Acceleration"))
        .and_then(|(_, v)| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.)
}

/// The body a 2005 soldier class's units take: the soldier body of its
/// record, with its `Acceleration` property ([`body_acceleration`]).
pub fn soldier_body(record: &Value, ceiling: f64, getup: f64, dive: f64) -> crate::gen::Soldier {
    let mut body = crate::units::class::soldier_body(record, ceiling, getup, dive);
    if let Some(acceleration) = body_acceleration(record) {
        body.accel = acceleration;
    }
    body
}

/// A class's movement numbers from its record, the frames of its roll clip
/// and its two stand-up lengths.
pub fn tuning(
    record: &Value,
    roll_frames: u32,
    getup_front_seconds: f64,
    getup_back_seconds: f64,
) -> Result<Tuning, String> {
    let last = |key: &str| pairs(record).rev().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v);
    let number = |key: &str| last(key).and_then(|v| v.parse::<f64>().ok());
    // The class's last value of `key`, the game's default when it gives none.
    let given = |key: &str| {
        last(key).map(|v| v.parse::<f64>().map_err(|_| format!("invalid infantry property {key}"))).transpose()
    };
    let or = |key: &str, default: f64| given(key).map(|v| v.unwrap_or(default));
    // Each row can change the other limit, including a threshold inherited
    // from a parent whose child removes the energy bar. The game takes a
    // negative number as zero. A last row that is no number refuses.
    given("EnergyBar")?;
    given("EnergyMinSprint")?;
    let mut energy_capacity = DEFAULT_ENERGY_BAR;
    let mut energy_min_sprint = DEFAULT_ENERGY_MIN_SPRINT;
    for (key, value) in pairs(record) {
        let Ok(number) = value.parse::<f64>() else { continue };
        let limit = if number > 0. { number } else { 0. };
        if key.eq_ignore_ascii_case("EnergyBar") {
            energy_capacity = limit;
            energy_min_sprint = v8math::min(energy_min_sprint, limit);
        } else if key.eq_ignore_ascii_case("EnergyMinSprint") {
            energy_min_sprint = limit;
            energy_capacity = v8math::max(energy_capacity, limit);
        }
    }
    let speed = |mode: &str| control_speed(record, mode);
    let energy_cost_jump = or("EnergyCostJump", DEFAULT_ENERGY_COST_JUMP)?;
    let energy_cost_jump_sprint = or("EnergyCostJumpSprint", DEFAULT_ENERGY_COST_JUMP_SPRINT)?;
    let energy_cost_roll = or("EnergyCostRoll", DEFAULT_ENERGY_COST_ROLL)?;
    // Once it has read a class the game lowers the class's energy floor to minus its dearest
    // single charge: a jump, a sprinting jump, a roll or a jet ignition (`JetEnergyDrain`, read
    // for every class, nought when absent). An overdraw leaves the balance that far below zero.
    let jet_drain = number("JetEnergyDrain").filter(|v| v.is_finite() && *v > 0.).unwrap_or(0.);
    let dearest = [energy_cost_jump, energy_cost_jump_sprint, energy_cost_roll, jet_drain]
        .into_iter()
        .fold(0., crate::movement::soldier::js_max);
    let value = Tuning {
        stand: speed("stand"),
        crouch: speed("crouch"),
        jump: speed("jump"),
        jet: speed("jet"),
        sprint: speed("sprint"),
        roll: speed("roll"),
        tumble: speed("tumble"),
        jetpack: jetpack(record)?,
        sprint_accelerate_time: or("SprintAccelerateTime", DEFAULT_SPRINT_ACCELERATE_TIME)?,
        energy_capacity,
        energy_floor: if dearest > 0. { -dearest } else { 0. },
        energy_restore: or("EnergyRestore", DEFAULT_ENERGY_RESTORE)?,
        energy_restore_idle: or("EnergyRestoreIdle", DEFAULT_ENERGY_RESTORE_IDLE)?,
        energy_drain_sprint: or("EnergyDrainSprint", DEFAULT_ENERGY_DRAIN_SPRINT)?,
        energy_min_sprint,
        energy_cost_jump,
        energy_cost_jump_sprint: Some(energy_cost_jump_sprint),
        energy_cost_roll,
        jump_height: or("JumpHeight", DEFAULT_JUMP_HEIGHT)?,
        jump_forward_speed_factor: or("JumpForwardSpeedFactor", DEFAULT_JUMP_FORWARD_SPEED_FACTOR)?,
        jump_strafe_speed_factor: or("JumpStrafeSpeedFactor", DEFAULT_JUMP_STRAFE_SPEED_FACTOR)?,
        roll_speed_factor: or("RollSpeedFactor", DEFAULT_ROLL_SPEED_FACTOR)?,
        roll_frames,
        recover_from_tumble: number("RecoverFromTumble").is_some_and(|v| v != 0.),
        getup_front_seconds,
        getup_back_seconds,
    };
    value.validate().map_err(|e| e.to_string())?;
    Ok(value)
}

/// The frames of the forward roll a class plays: its movement slot's dive,
/// the same slot the display binds (`bfe_pose::character::stance`), from the
/// class's own clips (`side/name`) or else its body's. Zero when it has none.
pub fn roll_frames(content: &Content, side: &str, name: &str, body: Option<usize>) -> u32 {
    let body = body.and_then(|index| content.body_clips.get(index)).map(|(_, clips)| clips.as_ref());
    let clips = stance::movement_clips(content, &format!("{side}/{name}"), body);
    let own = stance::RollSlot::movement(clips)
        .resolve("forward")
        .and_then(|roll| roll.layers[0])
        .map_or(0, |clip| u32::try_from(clip.frames).unwrap_or(u32::MAX));
    timed_by_rifle_dive(&content.body_clips, own)
}

/// The game times every soldier's roll by the battle's rifle dive, whatever his weapon or body; his own dive (a tool
/// or launcher dive) is only what he is drawn doing. A class without a dive of its own (`own` 0) has no roll.
fn timed_by_rifle_dive(bodies: &[(String, std::rc::Rc<bfe_content::clips::Clips>)], own: u32) -> u32 {
    if own == 0 {
        return 0;
    }
    bodies.iter().find_map(|(_, clips)| clips.get(RIFLE_DIVE)).map(|clip| clip.frames_f64())
        .filter(|frames| frames.is_finite() && *frames >= 1.0 && *frames <= f64::from(u16::MAX))
        .map_or(own, |frames| frames as u32)
}

/// The common bank's rifle dive, the one clip whose length times a roll.
const RIFLE_DIVE: &str = "human_rifle_diveforward";

/// The lengths, in seconds, of a class's face-down and face-up stand-up
/// clips (`stand_getupfront`, `stand_getupback`) from the same clips, or the
/// game's defaults where a class has none.
pub fn getup_seconds(content: &Content, side: &str, name: &str, body: Option<usize>) -> (f64, f64) {
    let body = body.and_then(|index| content.body_clips.get(index)).map(|(_, clips)| clips.as_ref());
    let clips = stance::movement_clips(content, &format!("{side}/{name}"), body);
    let length = |slot: &str, default: f64| {
        clips.and_then(|c| c.swbf2_slot(slot)).map(|c| c.duration).filter(|d| d.is_finite() && *d > 0.).unwrap_or(default)
    };
    (length("stand_getupfront", DEFAULT_GETUP_FRONT_SECONDS), length("stand_getupback", DEFAULT_GETUP_BACK_SECONDS))
}

/// A soldier class's movement numbers, or why it has none; None for a class
/// that is not a soldier.
pub fn of_class(content: &Content, defs: &Defs, class: &ClassDef) -> Option<Result<Tuning, String>> {
    if class.record.get("base").and_then(Value::as_str) != Some("soldier") {
        return None;
    }
    let (side, name) = (defs.names.text(class.side), defs.names.text(class.name));
    let (front, back) = getup_seconds(content, side, name, class.clips);
    Some(tuning(&class.record, roll_frames(content, side, name, class.clips), front, back))
}

/// Every soldier class of the battle, in the class list's order, with its
/// movement numbers or why it has none.
pub fn of_battle(content: &Content, defs: &Defs) -> Vec<(String, Result<Tuning, String>)> {
    defs.classes
        .iter()
        .filter_map(|class| Some((defs.names.text(class.name).to_string(), of_class(content, defs, class)?)))
        .collect()
}

/// Why the soldier class `name` has no movement numbers, as a clause for a
/// refusal; empty when the battle has no such soldier class.
pub fn refusal(content: &Content, defs: &Defs, name: &str) -> String {
    of_battle(content, defs).into_iter().find(|(class, _)| class == name)
        .and_then(|(_, tuning)| tuning.err()).map_or_else(String::new, |why| format!(": {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(properties: &[(&str, &str)]) -> Value {
        let rows: Vec<String> = properties.iter().map(|(k, v)| format!("[{k:?},{v:?}]")).collect();
        bfe_content::json::parse_bytes(format!(r#"{{"base":"soldier","properties":[{}]}}"#, rows.join(",")).as_bytes()).unwrap()
    }

    /// An invented class: every property the rule reads, once.
    fn complete() -> Vec<(&'static str, &'static str)> {
        vec![("ControlSpeed", "stand 1.0 0.8 1.1"), ("ControlSpeed", "crouch 0.5 0.4 0.9"), ("ControlSpeed", "jump 0.1 0.1 0.3"),
            ("ControlSpeed", "jet 0.6 0.6 0.6"), ("ControlSpeed", "sprint 1.7 0.4 0.5"), ("ControlSpeed", "roll 0.0 0.0 0.2"),
            ("ControlSpeed", "tumble 0.0 0.0 0.1"), ("SprintAccelerateTime", "0.4"), ("EnergyBar", "60"), ("EnergyRestore", "6"),
            ("EnergyRestoreIdle", "8"), ("EnergyDrainSprint", "18"), ("EnergyMinSprint", "12"), ("EnergyCostJump", "2"),
            ("EnergyCostRoll", "9"), ("JumpHeight", "1.5"), ("JumpForwardSpeedFactor", "1.1"), ("JumpStrafeSpeedFactor", "0.7"),
            ("RollSpeedFactor", "1.9")]
    }

    #[test]
    fn a_class_record_and_its_roll_clip_give_its_numbers() {
        let mut rows = complete();
        // A later row overrides an earlier one, as inheritance writes them.
        rows.push(("EnergyBar", "75"));
        rows.push(("controlspeed", "SPRINT 1.8 0.45 0.55"));
        let t = tuning(&record(&rows), 26, 1.2, 1.4).unwrap();
        assert_eq!((t.energy_capacity, t.sprint.forward, t.sprint.turn, t.roll_frames), (75., 1.8, 0.55, 26));
        assert_eq!((t.stand.strafe, t.energy_cost_jump_sprint, t.energy_floor), (0.8, Some(30.), -30.));
        assert_eq!((t.getup_front_seconds, t.getup_back_seconds, t.recover_from_tumble), (1.2, 1.4, false));
        rows.push(("EnergyCostJumpSprint", "3"));
        assert_eq!(tuning(&record(&rows), 26, 1.2, 1.4).unwrap().energy_cost_jump_sprint, Some(3.));
        // An unreadable property is named; a value out of range refuses.
        let mut unreadable = complete();
        unreadable.push(("EnergyRestore", "plenty"));
        assert_eq!(tuning(&record(&unreadable), 26, 1.2, 1.4).unwrap_err(), "invalid infantry property EnergyRestore");
        let mut negative = complete();
        negative.push(("JumpHeight", "-1"));
        assert!(tuning(&record(&negative), 26, 1.2, 1.4).is_err());
    }

    // The game lowers a class's energy floor to minus its dearest single charge once it has read
    // the class: an overdraw leaves the balance below zero, and the soldier wins the debt back
    // before the latch clears at EnergyMinSprint.
    #[test]
    fn an_overdraw_leaves_the_balance_below_zero_down_to_the_dearest_charge() {
        use crate::movement::soldier::swbf2::State;
        // Jump 2, roll 9 and the sprinting jump at the game's default 30.
        let t = tuning(&record(&complete()), 26, 1.2, 1.4).unwrap();
        assert_eq!(t.energy_floor, -30.);
        let mut rows = complete();
        rows.push(("EnergyCostJumpSprint", "3"));
        assert_eq!(tuning(&record(&rows), 26, 1.2, 1.4).unwrap().energy_floor, -9.);
        rows.extend([("JetJump", "6"), ("JetEnergyDrain", "40")]);
        assert_eq!(tuning(&record(&rows), 26, 1.2, 1.4).unwrap().energy_floor, -40.);
        // A class that charges nothing keeps its floor at nought.
        let free = [("EnergyCostJump", "0"), ("EnergyCostJumpSprint", "0"), ("EnergyCostRoll", "0")];
        assert_eq!(tuning(&record(&free), 0, 1.2, 1.4).unwrap().energy_floor, 0.);

        let mut state = State::new(&t);
        state.energy = 4.;
        assert!(state.charge(t.energy_cost_roll, &t));
        assert_eq!((state.energy, state.exhausted), (-5., true));
        // Nothing more is charged until the debt and the threshold (12) are won back.
        assert!(!state.charge(t.energy_cost_jump, &t));
        state.recover(16., &t);
        assert_eq!((state.energy, state.exhausted), (11., true));
        state.recover(1., &t);
        assert_eq!((state.energy, state.exhausted), (12., false));
        // The dearest charge from an empty bar reaches the floor itself.
        state.energy = 0.;
        assert!(state.charge(30., &t));
        assert_eq!((state.energy, state.exhausted), (-30., true));
    }

    #[test]
    fn every_roll_is_timed_by_the_rifle_dive_whatever_the_class_draws() {
        use bfe_content::clips::{Clip, Clips};
        use std::rc::Rc;
        let clip = |name: &str, frames: f64| Clip { name: name.into(), fps: 30., frames: Value::Number(frames), tracks: Vec::new(),
            floats: Rc::from(Vec::<f32>::new()), start: 0, end: 0, duration: (frames - 1.) / 30., root_motion: false, stride: 0., speed: 0. };
        let list = |clips: Vec<Clip>| Rc::new(Clips { list: clips });
        let bodies = vec![("droid".to_string(), list(Vec::new())),
            ("human".to_string(), list(vec![clip("human_rifle_diveforward", 35.), clip("human_tool_diveforward", 49.)]))];
        // A class drawn diving with a tool (49 frames) or a launcher (55) rolls for the rifle dive's 35.
        for own in [35, 49, 55] {
            assert_eq!(timed_by_rifle_dive(&bodies, own), 35, "{own}");
        }
        // A class with no dive of its own still has no roll; a battle without the rifle dive keeps the class's own.
        assert_eq!(timed_by_rifle_dive(&bodies, 0), 0);
        assert_eq!(timed_by_rifle_dive(&bodies[..1], 49), 49);
    }

    // A class that leaves a number out moves by the game's soldier class
    // default; one with no movement rows at all (only the 2004 game's keys)
    // moves by the defaults alone.
    #[test]
    fn a_number_a_class_leaves_out_is_the_game_default() {
        let bare = tuning(&record(&[("MaxSpeed", "5"), ("Acceleraton", "40")]), 0, 1.2, 1.4).unwrap();
        let rows = [bare.stand, bare.crouch, bare.sprint, bare.jump, bare.jet, bare.roll, bare.tumble];
        for ((mode, default), row) in DEFAULT_CONTROL_SPEEDS.iter().zip(rows) {
            assert_eq!([row.forward, row.strafe, row.turn], *default, "{mode}");
        }
        assert_eq!((bare.sprint_accelerate_time, bare.energy_capacity, bare.energy_min_sprint, bare.energy_restore,
            bare.energy_restore_idle, bare.energy_drain_sprint, bare.energy_cost_jump, bare.energy_cost_roll),
            (0.5, 100., 20., 10., 15., 20., 10., 10.));
        assert_eq!((bare.jump_forward_speed_factor, bare.jump_strafe_speed_factor, bare.roll_speed_factor), (1.3, 1., 1.7));
        assert_eq!(bare.energy_cost_jump_sprint, Some(30.));
        assert_eq!((2. * crate::movement::soldier::GRAVITY * bare.jump_height).sqrt(), 8.);
        assert!(bare.jetpack.is_none() && !bare.recover_from_tumble);
        // One number left out among the rest.
        let without = |key: &str| complete().into_iter().filter(|(k, _)| *k != key).collect::<Vec<_>>();
        let t = tuning(&record(&without("EnergyCostRoll")), 26, 1.2, 1.4).unwrap();
        assert_eq!((t.energy_cost_roll, t.energy_cost_jump, t.energy_capacity), (10., 2., 60.));
        // A capacity below the default threshold holds the threshold at it;
        // a threshold above the default capacity raises the capacity to it.
        let low = tuning(&record(&[("EnergyBar", "12")]), 0, 1.2, 1.4).unwrap();
        assert_eq!((low.energy_capacity, low.energy_min_sprint), (12., 12.));
        let high = tuning(&record(&[("EnergyMinSprint", "130")]), 0, 1.2, 1.4).unwrap();
        assert_eq!((high.energy_capacity, high.energy_min_sprint), (130., 130.));
    }

    #[test]
    fn inherited_energy_limits_adjust_each_other_in_property_order() {
        let mut rows = complete();
        rows.push(("EnergyBar", "0"));
        let limits = |rows: &[(&str, &str)]| {
            let t = tuning(&record(rows), 0, 1., 1.).unwrap();
            (t.energy_capacity, t.energy_min_sprint)
        };
        assert_eq!(limits(&rows), (0., 0.));
        rows.push(("EnergyBar", "5"));
        assert_eq!(limits(&rows), (5., 0.));
        rows.push(("energyminsprint", "9"));
        assert_eq!(limits(&rows), (9., 9.));
        // A replaced row that is no number changes nothing; a negative one is
        // zero; a last one that is no number, or is endless, refuses.
        rows.extend([("EnergyBar", "none"), ("EnergyBar", "50"), ("EnergyMinSprint", "-3")]);
        assert_eq!(limits(&rows), (50., 0.));
        for value in ["none", "", "inf", "1e999"] {
            let mut last = rows.clone();
            last.push(("EnergyBar", value));
            assert!(tuning(&record(&last), 0, 1., 1.).is_err(), "{value}");
        }
    }

    // Rows apply in order; a row of a posture replaces the numbers it gives
    // and stops at a word that is not a number.
    #[test]
    fn control_speed_rows_replace_the_numbers_they_give() {
        let mut rows = complete();
        rows.push(("ControlSpeed", "crouch 0.25"));
        rows.push(("ControlSpeed", "roll 0.5 fast 0.9"));
        rows.push(("ControlSpeed", "jet"));
        let t = tuning(&record(&rows), 26, 1.2, 1.4).unwrap();
        assert_eq!([t.crouch.forward, t.crouch.strafe, t.crouch.turn], [0.25, 0.4, 0.9]);
        assert_eq!([t.roll.forward, t.roll.strafe, t.roll.turn], [0.5, 0., 0.2]);
        assert_eq!([t.jet.forward, t.jet.strafe, t.jet.turn], [0.6, 0.6, 0.6]);
        let partial = tuning(&record(&[("ControlSpeed", "sprint 2.5 0.75")]), 0, 1.2, 1.4).unwrap();
        assert_eq!([partial.sprint.forward, partial.sprint.strafe, partial.sprint.turn], [2.5, 0.75, 0.2]);
    }

    // An invented jet class: an ignition energy cost or none, hover or not, its
    // own acceleration; a later row overrides an earlier one in any case; a
    // class with no jump and no push has no jetpack; an unreadable jet number
    // refuses.
    #[test]
    fn a_class_record_gives_its_jetpack() {
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut rows = complete();
            rows.extend_from_slice(extra);
            tuning(&record(&rows), 26, 1.2, 1.4)
        };
        assert!(with(&[]).unwrap().jetpack.is_none());
        assert!(with(&[("JetType", "hover"), ("JetFuelCost", "0.2")]).unwrap().jetpack.is_none());
        let fuel = with(&[("JetJump", "4.75"), ("JetPush", "7.25"), ("JetType", "Hover"), ("JetFuelRechargeRate", "0.07"),
            ("JetFuelCost", "0.17"), ("JetFuelInitialCost", "0.31"), ("JetFuelMinBorder", "0.19"), ("JetAcceleration", "27")])
            .unwrap().jetpack.unwrap();
        assert_eq!((fuel.physics.jump, fuel.physics.push, fuel.physics.recharge, fuel.physics.cost, fuel.physics.initial,
            fuel.physics.min_border, fuel.physics.hover, fuel.acceleration), (4.75, 7.25, 0.07, 0.17, 0.31, 0.19, true, 27.));
        assert_eq!((fuel.energy_cost, fuel.force_jump), (0., false));
        let bare = with(&[("JetPush", "2"), ("JetType", "hover"), ("JetFuelCost", ".36")]).unwrap().jetpack.unwrap();
        assert_eq!((bare.physics.push, bare.physics.cost, bare.physics.hover, bare.energy_cost), (2., 0.36, true, 0.));
        let energy = with(&[("JetJump", "2"), ("jetjump", "9"), ("JetEnergyDrain", "13")]).unwrap().jetpack.unwrap();
        assert_eq!((energy.physics.jump, energy.physics.push, energy.physics.hover, energy.acceleration), (9., 0., false, 20.));
        assert_eq!(energy.energy_cost, 13.);
        assert_eq!(with(&[("JetPush", "3"), ("JetEnergyDrain", "0")]).unwrap().jetpack.unwrap().energy_cost, 0.);
        for (key, value) in [("JetJump", "NaN"), ("JetPush", "-1"), ("JetEnergyDrain", "fast"), ("JetFuelCost", "inf")] {
            let rows = [("JetJump", "4"), (key, value)];
            assert_eq!(with(&rows).unwrap_err(), format!("invalid infantry property {key}"), "{key} {value}");
        }
    }

    #[test]
    fn jet_acceleration_defaults_independently_of_wings_and_ground_speed() {
        let mut rows = vec![("JetPush", "6"), ("Acceleraton", "23"), ("JetType", "Hover")];
        let rate = |rows: &[(&str, &str)]| jetpack(&record(rows)).unwrap().unwrap().acceleration;
        assert_eq!(rate(&rows), 20.);
        rows.push(("animatedaddon", "Wings"));
        assert_eq!(rate(&rows), 20.);
        rows.push(("JetAcceleration", "0"));
        assert_eq!(rate(&rows), 0.);
        rows.push(("jetacceleration", "17"));
        assert_eq!(rate(&rows), 17.);
        rows.push(("JetAcceleration", "-1"));
        assert!(jetpack(&record(&rows)).is_err());
    }

    // The body takes the class's last readable Acceleration; the soldier
    // default stays where the class names none or an unreadable one.
    #[test]
    fn a_class_record_gives_its_body_acceleration() {
        let default = crate::units::class::soldier_body(&record(&complete()), 200., 0., 0.).accel;
        assert_eq!(soldier_body(&record(&complete()), 200., 0., 0.).accel, default);
        let mut rows = complete();
        rows.push(("Acceleration", "70"));
        rows.push(("acceleration", "90.0"));
        assert_eq!((body_acceleration(&record(&rows)), soldier_body(&record(&rows), 200., 0., 0.).accel), (Some(90.), 90.));
        rows.push(("Acceleration", "-5"));
        assert_eq!(body_acceleration(&record(&rows)), None);
        assert_eq!(soldier_body(&record(&rows), 200., 0., 0.).accel, default);
    }
}
