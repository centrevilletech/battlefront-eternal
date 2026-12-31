//! What a hull's tick reads of its class, from the battle's content
//! (rust/content): the hover's keys and springs (src/vehicle-hover.js
//! hoverClass), a walker's legs (`fx.legs`), each seat's aim rates for a bot
//! (aimCrew), and what its destruction reads (setHealth: `fx.dying.span`,
//! `fx.explosionOffset`, `explosion`). The hull's own fields (its speeds,
//! box, probes) are the store's (rust/sim/schema/vehicles.json).

use super::hull::{Boost, HoverClass, Legs, Spring};
use bfe_content::odf::{class_setting, num};
use bfe_content::value::Value;
use three::Vector3;

/// Default hover collision damage rule (`CollisionThreshold`, `CollisionScale`).
pub const HOVER_COLLISION_THRESHOLD: [f64; 3] = [7.5, 2.5, 0.0];
pub const HOVER_COLLISION_SCALE: [f64; 3] = [1.0, 0.0, 0.0];

/// A hull class's keys for the tick.
#[derive(Clone, Debug, Default)]
pub struct HullClass {
    pub swbf2: bool,
    pub hover: HoverClass,
    pub legs: Option<Legs>,
    /// A 2005 walker's turn speeds (`walk.turn`): standing, pushed, boosting.
    pub turn_speeds: Option<[f64; 3]>,
    /// The most a 2004 walker's hull turns (radians a second): twice its StoppedTurnSpeed, walking or not. Its
    /// MaxTurnSpeed is how far past his arc a driver's look must go in a second to ask for all of it.
    pub walker_turn: Option<f64>,
    /// How far a walker's driver looks away from its heading (seat 0's YawLimits, none authored: not at all).
    /// Seat 0's own yaw limits stay open: a look past this arc is what turns the hull. None: not a walker.
    pub steer_arc: Option<[f64; 2]>,
    /// The bearing off the view a 2005 walker turns to with the stick fully across (ThrustAngleToStrafe, radians).
    pub side_bearing: f64,
    /// Each seat's (TurnRate, PitchRate) as aimCrew reads them, over the
    /// class's and, for the turn, the hull's own turn rate.
    pub seat_rates: Vec<(f64, f64)>,
    pub dying_span: f64,
    pub explosion_offset: Option<[f64; 3]>,
    pub has_explosion: bool,
    /// dyingTick's blast: `finalExplosion || explosion`, at `fx.dying.finalOffset || [0, 0, 0]`.
    pub has_final_explosion: bool,
    pub final_offset: [f64; 3],
    /// A 2005 ground hull's boost (`def.boost`, the 2005 class reader's; none in a 2004 class).
    pub boost: Option<Boost>,
    /// A 2005 hull's weak spots (`def.hitLocations`, the 2005 class reader's; none in a 2004 class).
    pub hit_locations: Vec<HitLocation>,
    /// The middles of the collision parts missiles steer for, in the model (`def.targets`, the class's
    /// TargetableCollision parts). None: they steer for the middle of the hull.
    pub targets: Vec<[f64; 3]>,
}

/// A 2005 hull's weak spot: one of its model's collision primitives (its kind, size and placement in the
/// model) and the scale a round striking it deals.
#[derive(Clone, Debug, PartialEq)]
pub struct HitLocation {
    pub kind: u8,
    pub size: [f64; 3],
    pub matrix: [f64; 16],
    pub scale: f64,
}

/// How far outside a weak spot's primitive a strike still counts as on it (m).
const SPOT_MARGIN: f64 = 0.1;

impl HitLocation {
    /// Whether a point in the hull's model frame lies on this spot: within its primitive (a sphere by its radius, a
    /// cylinder about its y axis by its radius and height, a box by its sizes as half extents, the readers' largest
    /// reading of each), give or take [`SPOT_MARGIN`].
    pub fn contains(&self, point: &Vector3) -> bool {
        let mut inverse = three::Matrix4 { elements: self.matrix };
        inverse.invert();
        let mut q = *point;
        q.apply_matrix4(&inverse);
        let [a, b, c] = self.size.map(|s| s + SPOT_MARGIN);
        match self.kind {
            2 => q.x * q.x + q.z * q.z <= a * a && q.y.abs() <= b,
            4 => q.x.abs() <= a && q.y.abs() <= b && q.z.abs() <= c,
            _ => q.x * q.x + q.y * q.y + q.z * q.z <= a * a,
        }
    }
}

fn number(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// JavaScript's truthiness of a content value.
fn truthy(v: Option<&Value>) -> bool {
    v.is_some_and(Value::truthy)
}

impl HullClass {
    /// The class `def` (the vehicle pack's), for a hull whose own turn rate
    /// is `turn_rate`.
    pub fn new(def: &Value, turn_rate: f64) -> HullClass {
        Self::for_game(def, turn_rate, true)
    }

    pub(super) fn for_game(def: &Value, turn_rate: f64, swbf2: bool) -> HullClass {
        let n = |name: &str, fallback: f64| num(class_setting(Some(def), name), fallback);
        let springs = def.get("springs").and_then(Value::as_array).unwrap_or(&[]);
        let hover = HoverClass {
            altitude: n("SetAltitude", 1.0),
            gravity_scale: n("GravityScale", 1.0),
            lift_spring: n("LiftSpring", 5.0),
            lift_damp: n("LiftDamp", 2.0),
            traction: n("Traction", 10.0),
            level_spring: n("LevelSpring", 10.0),
            level_damp: n("LevelDamp", 3.0),
            // What the original gives a class that leaves one out (the AAC-1 names no OmegaZDamp).
            velocity_spring: n("VelocitySpring", 15.0),
            velocity_damp: n("VelocityDamp", 5.0),
            omega_x_spring: n("OmegaXSpring", 3.0),
            omega_x_damp: n("OmegaXDamp", 1.0),
            omega_z_spring: n("OmegaZSpring", 3.0),
            omega_z_damp: n("OmegaZDamp", 1.0),
            collision_threshold: crate::units::class::triple(class_setting(Some(def), "CollisionThreshold"), HOVER_COLLISION_THRESHOLD),
            collision_scale: crate::units::class::triple(class_setting(Some(def), "CollisionScale"), HOVER_COLLISION_SCALE),
            floats: !swbf2 || n("FloatsOnWater", 1.0) != 0.0,
            springs: springs
                .iter()
                .take(super::hover::SPRINGS)
                .map(|s| {
                    let at = s.get("at").and_then(Value::as_array).unwrap_or(&[]);
                    let factors = s.get("factors").and_then(Value::as_array).unwrap_or(&[]);
                    let f = |i: usize| number(factors.get(i));
                    Spring {
                        at: Vector3::new(number(at.first()), number(at.get(1)), number(at.get(2))),
                        radius: number(s.get("radius")),
                        length: number(s.get("length")),
                        factors: [f(0), f(1), f(2), f(3), f(4), f(5)],
                    }
                })
                .collect(),
        };
        let fx = def.get("fx");
        let legs = fx.and_then(|f| f.get("legs")).filter(|l| l.truthy()).map(|l| Legs {
            ray_length: number(l.get("rayLength")),
            orient_roll: truthy(l.get("orientRoll")),
            width: number(l.get("width")),
            swbf2: truthy(l.get("swbf2")),
            pairs: l
                .get("pairs")
                .and_then(Value::as_array)
                .unwrap_or(&[])
                .iter()
                .map(|p| {
                    let at = |which: &str| {
                        let a = p.get(which).and_then(|f| f.get("at")).and_then(Value::as_array).unwrap_or(&[]);
                        [number(a.first()), number(a.get(1)), number(a.get(2))]
                    };
                    [at("left"), at("right")]
                })
                .collect(),
        });
        let settings = def.get("settings");
        let class_turn = num(settings.and_then(|s| s.get("TurnRate")), turn_rate);
        let class_pitch = num(settings.and_then(|s| s.get("PitchRate")), 1.0);
        let seat_rates = def
            .get("seats")
            .and_then(Value::as_array)
            .unwrap_or(&[])
            .iter()
            .map(|seat| {
                let s = seat.get("settings");
                (num(s.and_then(|s| s.get("TurnRate")), class_turn), num(s.and_then(|s| s.get("PitchRate")), class_pitch))
            })
            .collect();
        let dying = fx.and_then(|f| f.get("dying")).and_then(|d| d.get("span"));
        let dying_span = match dying.and_then(Value::as_f64) {
            Some(x) if !(x == 0.0 || x.is_nan()) => x,
            _ => 0.0,
        };
        let explosion_offset = fx.and_then(|f| f.get("explosionOffset")).filter(|o| o.truthy()).map(|o| {
            let a = o.as_array().unwrap_or(&[]);
            [number(a.first()), number(a.get(1)), number(a.get(2))]
        });
        let final_offset = fx.and_then(|f| f.get("dying")).and_then(|d| d.get("finalOffset")).filter(|o| o.truthy()).map_or([0.0, 0.0, 0.0], |o| {
            let a = o.as_array().unwrap_or(&[]);
            [number(a.first()), number(a.get(1)), number(a.get(2))]
        });
        HullClass {
            swbf2,
            hover,
            legs,
            seat_rates,
            dying_span,
            explosion_offset,
            has_explosion: truthy(def.get("explosion")),
            has_final_explosion: truthy(def.get("finalExplosion")) || truthy(def.get("explosion")),
            final_offset,
            turn_speeds: def.get("walk").and_then(|w| w.get("turn")).and_then(Value::as_array).filter(|a| a.len() == 3)
                .map(|a| [number(a.first()), number(a.get(1)), number(a.get(2))]),
            walker_turn: matches!(def.get("base").and_then(Value::as_str), Some("walker" | "commandwalker"))
                .then(|| 2.0 * n("StoppedTurnSpeed", 0.1)),
            steer_arc: crate::rig::construction::steer_arc(def),
            side_bearing: n("ThrustAngleToStrafe", 87.0) * std::f64::consts::PI / 180.0,
            boost: def.get("boost").filter(|b| b.truthy()).map(|b| Boost {
                speed: number(b.get("speed")),
                acceleration: b.get("acceleration").and_then(Value::as_f64),
                bar: number(b.get("bar")),
                threshold: number(b.get("threshold")),
                drain: number(b.get("drain")),
                restore: number(b.get("restore")),
            }),
            targets: def.get("targets").and_then(Value::as_array).unwrap_or(&[]).iter().filter_map(|p| {
                let p = p.as_array()?;
                Some([p.first()?.as_f64()?, p.get(1)?.as_f64()?, p.get(2)?.as_f64()?])
            }).collect(),
            hit_locations: def.get("hitLocations").and_then(Value::as_array).unwrap_or(&[]).iter().map(|s| {
                let list = |key: &str| s.get(key).and_then(Value::as_array).map(|a| a.iter().map(|v| number(Some(v))).collect::<Vec<f64>>()).unwrap_or_default();
                let (size, matrix) = (list("size"), list("matrix"));
                HitLocation {
                    kind: number(s.get("kind")) as u8,
                    size: std::array::from_fn(|i| size.get(i).copied().unwrap_or(0.0)),
                    matrix: std::array::from_fn(|i| matrix.get(i).copied().unwrap_or(if i % 5 == 0 { 1.0 } else { 0.0 })),
                    scale: number(s.get("scale")),
                }
            }).collect(),
        }
    }
}

#[cfg(test)]
mod spot_tests {
    use super::HitLocation;
    use three::Vector3;

    fn placed(kind: u8, size: [f64; 3], at: [f64; 3]) -> HitLocation {
        let mut matrix = [0.0; 16];
        for i in [0, 5, 10, 15] {
            matrix[i] = 1.0;
        }
        matrix[12..15].copy_from_slice(&at);
        HitLocation { kind, size, matrix, scale: 4.0 }
    }

    #[test]
    fn a_strike_counts_on_a_weak_spot_only_within_its_primitive() {
        // A box behind a walker's pelvis, as the AT-ST's crit primitive sits.
        let back = placed(4, [1.2, 0.45, 0.2], [0.0, 5.1, -1.4]);
        assert!(back.contains(&Vector3::new(0.5, 5.2, -1.65)), "on its rear face");
        assert!(!back.contains(&Vector3::new(0.0, 5.1, 1.5)), "the front of the cab");
        assert!(!back.contains(&Vector3::new(0.0, 2.0, -1.4)), "the legs below");
        // A cylinder about its own y axis, and a sphere.
        let tube = placed(2, [0.5, 0.2, 0.0], [0.0, 0.9, -3.85]);
        assert!(tube.contains(&Vector3::new(0.4, 1.0, -3.85)));
        assert!(!tube.contains(&Vector3::new(0.0, 0.9, -3.0)));
        let ball = placed(0, [0.3, 0.0, 0.0], [1.0, 1.0, 1.0]);
        assert!(ball.contains(&Vector3::new(1.3, 1.0, 1.0)) && !ball.contains(&Vector3::new(1.5, 1.0, 1.0)));
    }
}
