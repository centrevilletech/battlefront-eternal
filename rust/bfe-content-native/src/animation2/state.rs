//! Numeric movement, weapon and combo choices, resolved at character admission.
use super::{array, field, Character};
use bfe_content::{zero_hash, Value};
use bfe_pose::character::stance::{layers, legs_inherited, stance_chain, RollSlot};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Forward,
    Backward,
    Left,
    Right,
}
/// Two body parts this close (a fraction of the larger) are the game's equal parts for a jump's clip: the float
/// sums of air drag and steering keep a keyboard diagonal's two parts equal only to within rounding.
const JUMP_TIE: f64 = 0.02;
/// The 2005 soldier class defaults for MaxSpeed and MaxStrafeSpeed.
const DEFAULT_MAX_SPEED: f64 = 9.0;
const DEFAULT_MAX_STRAFE: f64 = 7.0;
/// A roll slower than this (m/s) has no way to turn along and keeps its key's quarter turn.
const DIVE_TURN_SPEED: f64 = 0.1;
const DIRECTIONS: [Direction; 4] = [
    Direction::Forward,
    Direction::Backward,
    Direction::Left,
    Direction::Right,
];
impl Direction {
    fn opposite(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
    fn suffix(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Backward => "backward",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
    /// A velocity's parts along the body: forward and to the right (the movement kernel faces +Z at yaw zero;
    /// right is facing cross up).
    pub fn body_parts(velocity: [f64; 3], yaw: f64) -> (f64, f64) {
        let (sin, cos) = yaw.sin_cos();
        (velocity[0] * sin + velocity[2] * cos, velocity[2] * sin - velocity[0] * cos)
    }
    /// The game's choice of a directional jump clip from a forward and a sideways part: forward when the forward
    /// part is the larger, backward when the backward part is, a side otherwise, so two equal parts (two direction
    /// keys held) take the side flip. Parts within a fiftieth of each other count as equal.
    pub fn for_jump(forward: f64, right: f64) -> Self {
        let (along, across) = (forward.abs(), right.abs());
        if across >= along || along - across <= JUMP_TIE * along {
            if right < 0. { Self::Left } else { Self::Right }
        } else if forward < 0. {
            Self::Backward
        } else {
            Self::Forward
        }
    }
    pub fn from_velocity(velocity: [f64; 3], yaw: f64) -> Self {
        let (forward, right) = Self::body_parts(velocity, yaw);
        if right.abs() > forward.abs() {
            if right < 0. {
                Self::Left
            } else {
                Self::Right
            }
        } else if forward < 0. {
            Self::Backward
        } else {
            Self::Forward
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Air {
    #[default]
    Ground,
    Jump,
    Fall,
    Jet,
    Land,
    Thrown,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TumblePhase {
    #[default]
    None,
    Thrown,
    Tumble,
    Landed,
    GetUp,
    Recover,
    RestDead,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TumblePose {
    pub phase: TumblePhase,
    pub front: bool,
    pub bounce: bool,
    pub fly_dir: u8,
    pub elapsed: f64,
    pub angle: f64,
    pub heading: f64,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    #[default]
    None,
    Fire,
    FireSecondary,
    FireSecondary2,
    Throw,
    Reload,
    Hit,
    Death,
}
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub tick: u32,
    pub discontinuity: bool,
    pub position: [f64; 3],
    pub yaw: f64,
    pub pitch: f64,
    /// Direction towards the source of a hit in body space, when published.
    pub impact: Option<Direction>,
    /// A hit can coincide with a weapon action. It has its own clock.
    pub hit_elapsed: Option<f64>,
    /// True when the active hit came from a melee/lightsaber contact rather than a ranged shot.
    pub melee_hit: bool,
    pub hard_landing: bool,
    pub seat: Option<(u32, u32, usize)>,
    pub seat_clip: Option<usize>,
    pub seat_time: f64,
    /// Signed blend from the middle row of a nine-pose sheet to the row above or below.
    #[serde(skip)]
    pub seat_pitch: f64,
    pub choke_clip: Option<usize>,
    pub choke_time: f64,
    pub velocity: [f64; 3],
    pub crouch: bool,
    pub sprint: bool,
    pub roll: Option<Direction>,
    /// The duration of the active roll in the movement profile.
    pub roll_seconds: Option<f64>,
    pub air: Air,
    pub action: Action,
    pub weapon: usize,
    pub combo: Option<usize>,
    pub elapsed: f64,
    pub phase_time: Option<f64>,
    pub anim_time: f64,
    pub blades_off: u8,
    /// Yaw the combo state turns the swing and body by, relative to `yaw`
    /// (radians, positive turns left).
    pub swing_turn: f64,
    pub reaction: u8,
    /// Monotonic jump/double-jump counter for restarting airborne jump clips.
    pub jump_count: u32,
    pub contact_clip: Option<usize>,
    /// The soldier holds its weapon ready: idle, turn, walk and run play
    /// their alert rows where the stance has them.
    pub alert: bool,
    /// This life was awarded as a hero, as opposed to a regular spawn of
    /// the same class in Hero Assault.
    pub awarded_hero: bool,
    #[serde(skip)]
    pub tumble: Option<TumblePose>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Motion {
    Idle,
    Turn,
    Kneel,
    Walk,
    Run,
    Sprint,
    Roll,
    Jump,
    NeutralJump,
    Fall,
    Jet,
    Land,
    HardLand,
    NeutralHit,
    NeutralDeath,
    Fire,
    FireSecondary,
    FireSecondary2,
    Reload,
    Hit,
    Death,
    HeroDefeat,
}
const MOTIONS: [Motion; 22] = [
    Motion::Idle,
    Motion::Turn,
    Motion::Kneel,
    Motion::Walk,
    Motion::Run,
    Motion::Sprint,
    Motion::Roll,
    Motion::Jump,
    Motion::NeutralJump,
    Motion::Fall,
    Motion::Jet,
    Motion::Land,
    Motion::HardLand,
    Motion::NeutralHit,
    Motion::NeutralDeath,
    Motion::Fire,
    Motion::FireSecondary,
    Motion::FireSecondary2,
    Motion::Reload,
    Motion::Hit,
    Motion::Death,
    Motion::HeroDefeat,
];
const PROVISIONAL_BLEND: f64 = 0.1;
const PROVISIONAL_RUN_FRACTION: f64 = 0.6;
/// The game's soldier animator: a standing soldier takes up a stride once his
/// ground speed reaches 0.3 m/s, and a striding one stands again only once it
/// falls under 0.2 m/s (squared speeds).
pub const STRIDE_FROM_STAND_SQ: f64 = 0.09;
pub const STRIDE_HELD_SQ: f64 = 0.04;
/// Whether a soldier who was (or was not) striding strides at this ground velocity.
pub fn strides(velocity: [f64; 3], was_striding: bool) -> bool {
    let speed_sq = velocity[0] * velocity[0] + velocity[2] * velocity[2];
    speed_sq >= if was_striding { STRIDE_HELD_SQ } else { STRIDE_FROM_STAND_SQ }
}
fn number(v: &Value, k: &str) -> Option<f64> {
    let direct = v.get(k).or_else(|| {
        v.as_object()?
            .entries()
            .find(|(key, _)| key.eq_ignore_ascii_case(k))
            .map(|(_, val)| val)
    });
    direct
        .and_then(|n| n.as_f64().or_else(|| n.as_str()?.trim().parse().ok()))
        .filter(|n| n.is_finite())
        .or_else(|| {
            array(v, "properties")
                .iter()
                .rev()
                .filter_map(Value::as_array)
                .find_map(|a| {
                    (a.first()?.as_str()?.eq_ignore_ascii_case(k)).then(|| {
                        let val = a.get(1)?;
                        val.as_f64().or_else(|| val.as_str()?.trim().parse().ok())
                    })?
                })
                .filter(|n| n.is_finite())
        })
}
fn prop<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .or_else(|| {
            v.as_object()?
                .entries()
                .find(|(key, _)| key.eq_ignore_ascii_case(k))
                .and_then(|(_, val)| val.as_str())
        })
        .or_else(|| {
            array(v, "properties")
                .iter()
                .rev()
                .filter_map(Value::as_array)
                .find_map(|a| {
                    (a.first()?.as_str()?.eq_ignore_ascii_case(k))
                        .then(|| a.get(1)?.as_str())
                        .flatten()
                })
        })
}
fn active_combo_binding(w: &Value) -> Option<&Value> {
    let bindings = array(w, "comboBindings");
    bindings
        .iter()
        .find(|b| {
            bfe_pose::character::melee_binding(b)
                && !matches!(b.get("missingMachine"), Some(Value::Bool(true)))
        })
        .or_else(|| {
            bindings
                .iter()
                .find(|b| !matches!(b.get("missingMachine"), Some(Value::Bool(true))))
        })
}
fn weapon_stance(w: &Value) -> Option<&str> {
    prop(w, "AnimationBank")
        .or_else(|| {
            let bank = field(active_combo_binding(w)?, "bank");
            bank.rsplit('_').next()
        })
        .filter(|s| !s.is_empty())
}
fn names(m: Motion, d: Direction, crouch: bool, alert: bool) -> Vec<String> {
    let stance = match (crouch, alert) {
        (false, false) => "stand",
        (true, false) => "crouch",
        (false, true) => "standalert",
        (true, true) => "crouchalert",
    };
    let dir = d.suffix();
    match m {
        Motion::Idle => vec![format!("{stance}_idle_emote"), format!("{stance}_idle")],
        Motion::Turn => vec![format!("{stance}_turn{dir}")],
        Motion::Kneel => vec![format!("{stance}_idle_takeknee")],
        Motion::Walk | Motion::Run => {
            let g = if m == Motion::Walk { "walk" } else { "run" };
            let other = if m == Motion::Walk { "run" } else { "walk" };
            let mut forms = vec![
                format!("{stance}_{g}{dir}"),
                format!("{stance}_{other}{dir}"),
            ];
            if alert {
                let plain = if crouch { "crouch" } else { "stand" };
                forms.extend([format!("{plain}_{g}{dir}"), format!("{plain}_{other}{dir}")]);
            }
            if crouch {
                if alert {
                    forms.extend([
                        format!("standalert_{g}{dir}"),
                        format!("standalert_{other}{dir}"),
                    ]);
                }
                forms.extend([format!("stand_{g}{dir}"), format!("stand_{other}{dir}")]);
            }
            forms
        }
        Motion::Sprint => vec!["sprint".into(), "stand_runforward".into()],
        Motion::Roll => Vec::new(),
        Motion::Jump => vec![format!("jump_{dir}"), "jump".into()],
        Motion::NeutralJump => vec!["jump".into()],
        Motion::Fall => vec!["fall".into()],
        Motion::Jet => vec!["jetpack_hover".into(), "fall".into()],
        Motion::Land => vec!["landsoft".into(), "landhard".into()],
        Motion::HardLand => vec!["landhard".into(), "landsoft".into()],
        Motion::NeutralHit => vec![
            format!("{stance}_hit"),
            "hit".into(),
            "stand_hitfront".into(),
        ],
        Motion::HeroDefeat => vec!["stand_deadhero".into()],
        Motion::NeutralDeath => vec![
            "die".into(),
            format!("{stance}_death"),
            "stand_death_backward".into(),
            "thrown_landbacksoft".into(),
            "thrown_landfrontsoft".into(),
        ],
        Motion::Fire if crouch => vec!["crouch_shoot".into(), "stand_shoot".into()],
        Motion::Fire => vec![format!("{stance}_shoot")],
        // Offhand state 1 plays shoot_secondary (lower underhand throw for mines,
        // detpacks, supplies, dispensers and remotes, or a FireAnim 0 cast/launcher).
        // Offhand state 2 plays shoot_secondary2 (high overhand grenade throw, or a
        // FireAnim 1 cast/launcher). Missing slots mirror the present one in bind_offhand_slots.
        Motion::FireSecondary => {
            let mut forms = vec![format!("{stance}_shoot_secondary")];
            if crouch {
                forms.push("stand_shoot_secondary".into());
            }
            forms
        }
        Motion::FireSecondary2 => {
            let mut forms = vec![format!("{stance}_shoot_secondary2")];
            if crouch {
                forms.push("stand_shoot_secondary2".into());
            }
            forms
        }
        Motion::Reload if crouch => vec!["crouch_reload".into(), "stand_reload".into()],
        Motion::Reload => vec![format!("{stance}_reload")],
        Motion::Hit => {
            let side = match d {
                Direction::Forward => "front",
                Direction::Backward => "back",
                _ => dir,
            };
            vec![
                format!("{stance}_hit{side}"),
                format!("{stance}_hit_{dir}"),
                format!("stand_hit{side}"),
                format!("{stance}_hit"),
            ]
        }
        Motion::Death => vec![
            format!("{stance}_death_{dir}"),
            "stand_death_backward".into(),
            "die".into(),
            // Skeletons without a dedicated death use their own grounded fall.
            "thrown_landbacksoft".into(),
            "thrown_landfrontsoft".into(),
        ],
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AimType {
    None,
    Head,
    #[default]
    Torso,
    FullBody,
}

impl AimType {
    /// Target `[torso, head]` aim pitch weights for this mode.
    pub fn weights(self) -> [f64; 2] {
        match self {
            Self::Torso => [1., 0.],
            Self::Head => [0., 1.],
            Self::None | Self::FullBody => [0., 0.],
        }
    }

    /// Whether this mode locks lower-body yaw to the aim direction.
    pub fn locks_body_yaw(self) -> bool {
        matches!(self, Self::FullBody)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub base: Option<usize>,
    pub lower: Option<usize>,
    pub upper: Option<usize>,
    pub blend_in: f64,
    pub blend_out: f64,
    pub repeats: bool,
    pub attack: bool,
    pub full_body: bool,
    pub aims: bool,
    /// The paired upper must leave the legs to the inherited lower or the gait's own base.
    pub inherited_gait: bool,
    /// An action of the standing stance resolved for a crouched soldier:
    /// it is played over the upper body only.
    pub stood: bool,
    pub turn: f64,
    pub aim_type: AimType,
}
impl Default for Row {
    fn default() -> Self {
        Self {
            base: None,
            lower: None,
            upper: None,
            blend_in: PROVISIONAL_BLEND,
            blend_out: PROVISIONAL_BLEND,
            repeats: false,
            attack: false,
            full_body: false,
            aims: false,
            inherited_gait: false,
            stood: false,
            turn: 0.,
            aim_type: AimType::Torso,
        }
    }
}
impl Row {
    /// Use the same joint ownership for validation and playback.
    pub(super) fn upper_mask(self, c: &Character) -> super::Mask<'_> {
        if self.lower == self.upper {
            // The shared clip is applied only once, in the upper pass.
            super::Mask::All
        } else if self.inherited_gait && c.rig.torso.is_some() {
            super::Mask::Upper(&c.rig.upper)
        } else if let Some(lower) = self.lower {
            super::Mask::Over(&c.clips[lower])
        } else {
            super::Mask::All
        }
    }
    fn exists_stride(self) -> bool {
        self.lower.or(self.base).is_some()
    }
    fn exists(self) -> bool {
        self.base.is_some() || self.lower.is_some() || self.upper.is_some()
    }
}

/// The kneeling pose can supply just the legs. Use the equipped stance's
/// own idle above them, including its raised-weapon variant. Pair the rows
/// after alert fallback so that only the missing half comes from the plain set.
fn bind_idle_uppers(c: &Character, motions: &mut [Row]) {
    for rows in motions.as_chunks_mut::<{ MOTIONS.len() * DIRECTIONS.len() }>().0 {
        let idle = rows[Motion::Idle as usize * DIRECTIONS.len()];
        for (motion, side) in [
            (Motion::Turn, Direction::Left),
            (Motion::Turn, Direction::Right),
            (Motion::Kneel, Direction::Forward),
        ] {
            let row = &mut rows[motion as usize * DIRECTIONS.len() + side as usize];
            let Some(legs) = row.lower.or(row.base) else { continue };
            if !c.clips[legs].binds_legs(&c.rig) {
                *row = Row::default();
            } else if c.rig.torso.is_some() && row.upper.is_none() && row.base.is_none_or(|i| {
                c.clips[i].applied_tracks(super::Mask::Upper(&c.rig.upper)) == 0
            }) {
                row.upper = idle.upper.or(idle.base);
                row.inherited_gait = true;
                row.aim_type = idle.aim_type;
                row.aims = idle.aims;
            }
        }
    }
}

/// If a rig defines only one of shoot_secondary / shoot_secondary2, mirror it
/// into the missing offhand slot so neither offhand action is left blank.
fn bind_offhand_slots(motions: &mut [Row]) {
    for rows in motions.as_chunks_mut::<{ MOTIONS.len() * DIRECTIONS.len() }>().0.iter_mut() {
        let first = Motion::FireSecondary as usize * DIRECTIONS.len();
        let second = Motion::FireSecondary2 as usize * DIRECTIONS.len();
        let (primary, secondary) = (rows[first], rows[second]);
        match (primary.exists(), secondary.exists()) {
            (false, true) => rows[first..first + DIRECTIONS.len()].fill(secondary),
            (true, false) => rows[second..second + DIRECTIONS.len()].fill(primary),
            _ => {}
        }
    }
}
/// The body part a combo action's clip moves: its own `_upper` or `_lower` suffix, else the part
/// the preparation resolved it by (a bank that holds the action only as an upper-body clip).
fn clip_part<'a>(binding: &'a Value, name: &str) -> &'a str {
    if name.ends_with("_lower") {
        "lower"
    } else if name.ends_with("_upper") {
        "upper"
    } else {
        binding
            .get("clipTiming")
            .and_then(|t| t.get(name))
            .and_then(|t| t.get("part"))
            .and_then(Value::as_str)
            .unwrap_or("full")
    }
}
/// Deployment lights the weapon even when the combat idle turns it off as a whole.
fn stowed_blades(state: &Value) -> u8 {
    let mut mask = 0;
    for rule in array(state, "children").iter().filter(|rule| field(rule, "key") == "TurnOffLightsaber") {
        for index in array(rule, "values").iter().filter_map(Value::as_f64) {
            if (0.0..8.0).contains(&index) && index.fract() == 0.0 {
                mask |= 1 << index as u32;
            }
        }
    }
    mask
}

struct Weapon {
    motions: Vec<Row>,
    combo: Vec<(Row, [Option<usize>; 3])>,
    offhand: [Row; 4],
    throw_anim: Row,
    transitions: HashMap<(usize, usize), f64>,
    reaction_tuning: HashMap<usize, (f64, f64)>,
    saber: bool,
    /// A lightsaber or another melee weapon.
    melee: bool,
    has_alert: bool,
    shot_delay: f64,
    /// The weapon's `ReloadTime`: its reload clip plays in exactly this long, as in the 2005 game.
    reload_time: f64,
    offhand_weapon: bool,
    fire_anim: u8,
    instant_anim: bool,
}
#[derive(Clone, Copy, Default)]
struct TumbleRows {
    flying: [Row; 4],
    flail: Row,
    tumble: [Row; 2],
    bounce: [Row; 2],
    land: [Row; 2],
    getup: [Row; 2],
    rest: [Row; 2],
}
pub struct Tables {
    /// Individually stowed emitters of the starting weapon on the deployment screen.
    pub preview_blades_off: u8,
    weapons: Vec<Weapon>,
    tumble: TumbleRows,
    run_speed: f64,
    directional_jumps: bool,
    /// MaxSpeed and MaxStrafeSpeed (class defaults when not given), to read a double jump's keys back from the
    /// speed the game set from them.
    max_speed: f64,
    max_strafe: f64,
    clip_names: Vec<String>,
}
#[derive(Clone, Copy)]
pub struct Sample {
    pub motion: Row,
    pub action: Option<Row>,
    pub motion_time: f64,
    pub rate: f64,
    pub action_time: f64,
    pub travel_yaw: f64,
    pub backward: bool,
    pub(super) gait_clock: bool,
    pub(super) combo_action: bool,
    pub(super) tumble_turn: Option<f64>,
    /// How far a roll's dive turns the whole body off the facing, radians to the left. It
    /// follows the motion, so it stays out of `Row`, whose change starts another clip.
    pub dive_turn: f64,
    /// The hit row, its time and its weight over the current pose.
    pub overlay: Option<(Row, f64, f64)>,
}
/// A hit starts at half weight and fades out over an eighth of a second.
const HIT_OVERLAY_WEIGHT: f64 = 0.5;
pub const HIT_OVERLAY_SECONDS: f64 = 0.125;
/// Weight of a melee hit flinch when layered over an active combo swing.
const MELEE_HIT_COMBO_WEIGHT: f64 = 0.75;
/// The longest of a row's clips, in seconds.
fn row_seconds(c: &Character, row: Row) -> f64 {
    [row.base, row.lower, row.upper].into_iter().flatten().map(|i| c.clips[i].duration()).fold(0., f64::max)
}
/// The duration of the weapon's own reload clip (its upper/base clip when present, else lower).
fn reload_clip_seconds(c: &Character, row: Row) -> f64 {
    row.upper
        .or(row.base)
        .or(row.lower)
        .map_or(0., |i| c.clips[i].duration())
}
pub(super) fn wrapped(angle: f64) -> f64 {
    angle.sin().atan2(angle.cos())
}
/// The mode a block names, or none when it names no mode.
fn aim_type(block: &Value) -> AimType {
    for r in array(block, "children") {
        let key = field(r, "key");
        if key == "AimType" || key == zero_hash::fnv1a_hex("AimType") {
            return match array(r, "values").first().and_then(Value::as_str) {
                Some(v) if v.eq_ignore_ascii_case("Head") => AimType::Head,
                Some(v) if v.eq_ignore_ascii_case("Torso") => AimType::Torso,
                Some(v) if v.eq_ignore_ascii_case("FullBody") => AimType::FullBody,
                _ => AimType::None,
            };
        }
    }
    AimType::None
}
fn tuning(row: &mut Row, block: &Value) {
    row.aim_type = aim_type(block);
    for r in array(block, "children") {
        let key = field(r, "key");
        let val = array(r, "values").first();
        if key == "BlendInTime" || key == zero_hash::fnv1a_hex("BlendInTime") {
            if let Some(n) = val.and_then(Value::as_f64) {
                row.blend_in = n.max(0.);
            }
        }
        if key == "BlendOutTime" || key == zero_hash::fnv1a_hex("BlendOutTime") {
            if let Some(n) = val.and_then(Value::as_f64) {
                row.blend_out = n.max(0.);
            }
        }
        if key == "Loop" || key == zero_hash::fnv1a_hex("Loop") {
            row.repeats = val.is_some_and(|v| v.as_f64() == Some(1.) || v.as_str() == Some("Wrap"));
        }
        if key == "AimType" || key == zero_hash::fnv1a_hex("AimType") {
            row.aims = val
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case("Torso"));
        }
    }
}
fn blend_targets(
    block: &Value,
    source: usize,
    resolve: impl Fn(&str) -> Option<usize>,
    transitions: &mut HashMap<(usize, usize), f64>,
) {
    for entry in array(block, "children") {
        let key = field(entry, "key");
        if key != "BlendTimeTo" && key != zero_hash::fnv1a_hex("BlendTimeTo") {
            continue;
        }
        let values = array(entry, "values");
        if let (Some(target), Some(seconds)) = (
            values.first().and_then(Value::as_str).and_then(&resolve),
            values.get(1).and_then(Value::as_f64),
        ) {
            if seconds.is_finite() && seconds >= 0. {
                transitions.insert((source, target), seconds);
            }
        }
    }
}
impl Tables {
    pub fn new(c: &Character, def: &Value, sets: &Value, machines: &Value) -> Result<Self, String> {
        Self::with_roll_slot(c, def, sets, machines, None)
    }

    pub(super) fn with_roll_slot(
        c: &Character,
        def: &Value,
        sets: &Value,
        machines: &Value,
        profile: Option<RollSlot<'_>>,
    ) -> Result<Self, String> {
        let mut config = HashMap::new();
        for (_, set) in sets.as_object().into_iter().flat_map(|o| o.entries()) {
            for r in set.as_array().unwrap_or(&[]) {
                if let Some(name) = array(r, "values").first().and_then(Value::as_str) {
                    config.insert(name, r);
                }
            }
        }
        let empty = Value::Null;
        let mut preview_blades_off = 0;
        // Character mounts and the battle's registry include the medal replacements
        // after the starting arsenal. Keep the same indices when a slot is upgraded.
        let options = array(def, "weapons").iter().chain(array(def, "awardWeapons"));
        // An ability with no stance leaves a saber wielder in the bound saber stance.
        let saber_weapon = options.clone().find(|w| {
            !array(w, "saberHilts").is_empty()
                || weapon_stance(w).is_some_and(|s| s.to_ascii_lowercase().contains("sabr"))
        });
        let hero = number(def, "FleeLikeAHero")
            .or_else(|| prop(def, "FleeLikeAHero")?.parse().ok())
            .is_some_and(|v| v != 0.);
        let mut weapons = Vec::new();
        let mut tumble_chain: Option<Vec<String>> = None;
        let mut clip_names = vec![String::new(); c.clips.len()];
        let mut record_name = |id: Option<usize>, label: &str| {
            if let Some(i) = id {
                if let Some(slot) = clip_names.get_mut(i) {
                    if slot.is_empty() && !label.is_empty() {
                        *slot = label.to_string();
                    }
                }
            }
        };
        let fallback = options.clone().next().is_none().then_some(&empty);
        for w in options.chain(fallback) {
            let equipped = if weapon_stance(w).is_some() {
                w
            } else {
                saber_weapon.unwrap_or(w)
            };
            let binding = active_combo_binding(equipped);
            let stance = weapon_stance(equipped).unwrap_or("rifle");
            let parent = binding.map(|b| field(b, "mode"));
            let chain = stance_chain(stance, parent);
            if tumble_chain.is_none() {
                tumble_chain = Some(chain.clone());
            }
            let saber =
                !array(w, "saberHilts").is_empty() || stance.to_ascii_lowercase().contains("sabr");
            let melee = saber || chain.iter().any(|s| s == "melee");
            // Combo, saber, tool and melee stances have no alert rows of their own and must
            // stay on their plain rows instead of inheriting a parent stance's alert pose.
            let has_alert = !saber
                && binding.is_none()
                && !matches!(stance.to_ascii_lowercase().as_str(), "tool" | "melee");
            let shot_delay = number(w, "ShotDelay")
                .or_else(|| prop(w, "ShotDelay")?.parse().ok())
                .filter(|v| *v > 0.)
                .unwrap_or(0.);
            let reload_time = number(w, "ReloadTime")
                .or_else(|| prop(w, "ReloadTime")?.parse().ok())
                .filter(|v| v.is_finite() && *v > 0.)
                .unwrap_or(0.);
            let mut motions = Vec::new();
            // All strings and CRC lookups end here. A display sample only indexes rows.
            let mut cache = HashMap::new();
            // The alert half follows the plain half: only stances with alert rows resolve
            // their own idle, turn, walk and run. Other entries repeat their plain row.
            for (alert, posture) in [(false, false), (false, true), (true, false), (true, true)] {
                for m in MOTIONS {
                    for d in DIRECTIONS {
                        let plain = (usize::from(posture) * MOTIONS.len() + m as usize) * 4 + d as usize;
                        let has_variant = matches!(
                            m, Motion::Idle | Motion::Turn | Motion::Kneel | Motion::Walk | Motion::Run
                        );
                        if alert && (!has_alert || !has_variant) {
                            motions.push(motions[plain]);
                            continue;
                        }
                        if (m == Motion::HeroDefeat && (!hero || posture))
                            || (m == Motion::Turn && !matches!(d, Direction::Left | Direction::Right))
                            || (m == Motion::Kneel && (!posture || d != Direction::Forward))
                        {
                            motions.push(Row::default());
                            continue;
                        }
                        let forms = names(m, d, posture, alert);
                        let mut row = Row {
                            repeats: matches!(
                                m,
                                Motion::Idle
                                    | Motion::Kneel
                                    | Motion::Walk
                                    | Motion::Run
                                    | Motion::Sprint
                                    | Motion::Fall
                                    | Motion::Jet
                            ),
                            ..Row::default()
                        };
                        if saber
                            && matches!(
                                m,
                                Motion::Fire
                                    | Motion::FireSecondary
                                    | Motion::FireSecondary2
                                    | Motion::Reload
                            )
                        {
                            motions.push(row);
                            continue;
                        }
                        if m == Motion::Roll {
                            let slot = profile.unwrap_or(RollSlot::Equipped(c, &chain));
                            if let Some(dive) = slot.resolve(d.suffix()) {
                                [row.base, row.lower, row.upper] =
                                    dive.layers.map(|clip| clip.and_then(|k| k.in_rig(c)));
                                for id in [row.base, row.lower, row.upper] {
                                    record_name(id, &dive.form);
                                }
                                if dive.form == "diveforward" {
                                    row.turn = match d {
                                        Direction::Forward => 0.,
                                        Direction::Backward => std::f64::consts::PI,
                                        Direction::Left => std::f64::consts::FRAC_PI_2,
                                        Direction::Right => -std::f64::consts::FRAC_PI_2,
                                    };
                                }
                                if let Some(block) = config
                                    .get(dive.form.as_str())
                                    .or_else(|| config.get(format!("{}_lower", dive.form).as_str()))
                                {
                                    tuning(&mut row, block);
                                }
                            }
                            motions.push(row);
                            continue;
                        }
                        let reaction = matches!(m, Motion::NeutralHit | Motion::Hit);
                        let gait = matches!(m, Motion::Walk | Motion::Run | Motion::Sprint);
                        let mut upper_form: Option<&str> = None;
                        let mut matched_form: Option<&str> = None;
                        for form in &forms {
                            let layers = *cache
                                .entry((form.clone(), reaction, gait))
                                .or_insert_with(|| layers(c, &chain, form, reaction, gait));
                            if gait && row.upper.is_some() && !row.exists_stride() {
                                row.lower = layers[1].or(layers[0]);
                            } else {
                                row.base = layers[0];
                                row.lower = layers[1];
                                row.upper = layers[2];
                                if gait && row.upper.is_some() && !row.exists_stride() {
                                    upper_form = Some(form.as_str());
                                }
                            }
                            if gait && !row.exists_stride() {
                                continue;
                            }
                            // Even an _upper with moving thigh keys must leave a complete
                            // idle or stride alone. Resolve the leg tracks once at admission.
                            row.inherited_gait = if (gait || m == Motion::Idle)
                                && row.lower.is_none()
                                && row.upper.is_some()
                                && c.rig.thighs != [None; 2]
                            {
                                row.base.is_some_and(|i| c.clips[i].binds_legs(&c.rig))
                            } else if gait {
                                row.lower.is_some()
                                    && row.upper.is_some_and(|i| {
                                        c.clips[i].speed <= 1e-4 || !c.clips[i].moves_legs(&c.rig)
                                    })
                            } else {
                                legs_inherited(c, layers)
                            };
                            if row.exists() {
                                matched_form = Some(form.as_str());
                                break;
                            }
                        }
                        if let Some(form) = matched_form {
                            let upper_label = upper_form.unwrap_or(form);
                            record_name(row.base, form);
                            record_name(row.lower, form);
                            record_name(row.upper, upper_label);
                            // A crouched shot, throw, reload or hit borrowing a standing clip
                            // owns only the upper body. The legs stay crouched.
                            row.stood = posture
                                && form.starts_with("stand_")
                                && matches!(
                                    m,
                                    Motion::Fire
                                        | Motion::FireSecondary
                                        | Motion::FireSecondary2
                                        | Motion::Reload
                                        | Motion::Hit
                                        | Motion::NeutralHit
                                );
                            if upper_form.is_some_and(|u| u != form) {
                                if let Some(block) = config
                                    .get(format!("{form}_lower").as_str())
                                    .or_else(|| config.get(form))
                                {
                                    tuning(&mut row, block);
                                }
                                if let Some(block) = config
                                    .get(format!("{upper_label}_upper").as_str())
                                    .or_else(|| config.get(upper_label))
                                {
                                    row.aim_type = aim_type(block);
                                    row.aims = row.aim_type == AimType::Torso;
                                }
                            } else if let Some(block) = config.get(form) {
                                tuning(&mut row, block);
                            } else {
                                let lower_block = config.get(format!("{form}_lower").as_str());
                                let upper_block = config.get(format!("{form}_upper").as_str());
                                if matches!(
                                    m,
                                    Motion::Fire
                                        | Motion::Reload
                                        | Motion::FireSecondary
                                        | Motion::FireSecondary2
                                ) {
                                    if let Some(block) = upper_block.or(lower_block) {
                                        tuning(&mut row, block);
                                    }
                                } else {
                                    if let Some(block) = lower_block {
                                        tuning(&mut row, block);
                                    }
                                    if let Some(block) = upper_block {
                                        row.aim_type = aim_type(block);
                                        row.aims = row.aim_type == AimType::Torso;
                                    }
                                }
                            }
                        } else if let Some(upper_label) = upper_form {
                            record_name(row.upper, upper_label);
                            if let Some(block) = config
                                .get(format!("{upper_label}_upper").as_str())
                                .or_else(|| config.get(upper_label))
                            {
                                row.aim_type = aim_type(block);
                                row.aims = row.aim_type == AimType::Torso;
                            }
                        }
                        if alert && !row.exists() {
                            row = motions[plain];
                        }
                        motions.push(row);
                    }
                }
            }
            bind_idle_uppers(c, &mut motions);
            bind_offhand_slots(&mut motions);
            let mut combo = Vec::new();
            let mut offhand = [Row::default(); 4];
            let mut throw_anim = Row::default();
            let mut transitions = HashMap::new();
            let mut reaction_tuning = HashMap::new();
            if let Some(binding) = binding {
                let machine = machines
                    .get(field(binding, "combo"))
                    .ok_or("missing equipped combo machine")?;
                for state in array(machine, "states") {
                    let label = array(state, "values")
                        .first()
                        .and_then(Value::as_str)
                        .ok_or("unnamed combo state")?;
                    if weapons.is_empty() && label.eq_ignore_ascii_case("idle") {
                        preview_blades_off = stowed_blades(state);
                    }
                    let full_body = array(state, "children").iter().any(|v| {
                        field(v, "key") == "AnimatedMove"
                            && array(v, "values").first().and_then(Value::as_f64) != Some(0.)
                    });
                    let mut row = Row {
                        attack: array(state, "children")
                            .iter()
                            .any(|v| field(v, "key") == "Attack"),
                        full_body,
                        ..Row::default()
                    };
                    let mut reactions = [None; 3];
                    for a in binding
                        .get("stateAnimations")
                        .and_then(|a| a.get(label))
                        .and_then(Value::as_array)
                        .unwrap_or(&[])
                    {
                        let name = field(a, "name");
                        if matches!(
                            binding.get("clipTiming").and_then(|v| v.get(name)),
                            Some(Value::Null)
                        ) {
                            continue;
                        }
                        let id = c
                            .weapon_clip(binding, name)
                            .map_err(|e| format!("combo state {label}: {e}"))?;
                        record_name(Some(id), name);
                        if field(a, "key") == "DeflectAnimation" {
                            if let Some(block) = array(machine, "animations").iter().find(|r| {
                                array(r, "values").first().and_then(Value::as_str) == Some(name)
                            }) {
                                let mut tuned = Row::default();
                                tuning(&mut tuned, block);
                                reaction_tuning.insert(id, (tuned.blend_in, tuned.blend_out));
                                blend_targets(
                                    block,
                                    id,
                                    |target| c.weapon_clip(binding, target).ok(),
                                    &mut transitions,
                                );
                            }
                            let dir = if name.contains("left") {
                                1
                            } else if name.contains("right") {
                                2
                            } else {
                                0
                            };
                            reactions[dir].get_or_insert(id);
                            continue;
                        }
                        if field(a, "key") != "Animation" {
                            continue;
                        }
                        match clip_part(binding, name) {
                            "lower" => row.lower = Some(id),
                            "upper" => row.upper = Some(id),
                            _ => row.base = Some(id),
                        }
                        if let Some(block) = array(machine, "animations").iter().find(|r| {
                            array(r, "values").first().and_then(Value::as_str) == Some(name)
                        }) {
                            tuning(&mut row, block);
                            blend_targets(
                                block,
                                id,
                                |target| c.weapon_clip(binding, target).ok(),
                                &mut transitions,
                            );
                        }
                        row.repeats = field(a, "playback") == "loop";
                    }
                    combo.push((row, reactions));
                }
                let entries = array(machine, "offhandAnimations");
                for entry in entries {
                    let values = array(entry, "values");
                    let Some(name) = values.first().and_then(Value::as_str) else {
                        continue;
                    };
                    let Ok(id) = c.weapon_clip(binding, name) else {
                        continue;
                    };
                    let mut row = Row::default();
                    match clip_part(binding, name) {
                        "lower" => row.lower = Some(id),
                        "upper" => row.upper = Some(id),
                        _ => row.base = Some(id),
                    }
                    if let Some(block) = array(machine, "animations").iter().find(|r| {
                        array(r, "values").first().and_then(Value::as_str) == Some(name)
                    }) {
                        tuning(&mut row, block);
                    }
                    for other in entries {
                        if array(other, "values").first().and_then(Value::as_str) == Some(name)
                            && !array(other, "children").is_empty()
                        {
                            tuning(&mut row, other);
                        }
                    }
                    tuning(&mut row, entry);
                    // Authored offhand slots cascade in order: FIRE fills 0..4,
                    // FIRE2 overrides 1..4, CHARGE overrides 2..4, RELOAD overrides 3.
                    let start = match values.get(1).and_then(Value::as_str) {
                        Some(s) if s.eq_ignore_ascii_case("FIRE2") => 1,
                        Some(s) if s.eq_ignore_ascii_case("CHARGE") => 2,
                        Some(s) if s.eq_ignore_ascii_case("RELOAD") => 3,
                        _ => 0,
                    };
                    for dst in &mut offhand[start..] {
                        *dst = row;
                    }
                }
                if let Some(entry) = array(machine, "throwAnimations").first() {
                    if let Some(name) = array(entry, "values").first().and_then(Value::as_str) {
                        if let Ok(id) = c.weapon_clip(binding, name) {
                            match clip_part(binding, name) {
                                "lower" => throw_anim.lower = Some(id),
                                "upper" => throw_anim.upper = Some(id),
                                _ => throw_anim.base = Some(id),
                            }
                            if let Some(block) = array(machine, "animations").iter().find(|r| {
                                array(r, "values").first().and_then(Value::as_str) == Some(name)
                            }) {
                                tuning(&mut throw_anim, block);
                            }
                            tuning(&mut throw_anim, entry);
                        }
                    }
                }
            }
            let offhand_weapon = number(w, "OffhandWeapon")
                .or_else(|| prop(w, "OffhandWeapon")?.parse().ok())
                .is_some_and(|v| v != 0.);
            let fire_anim = if field(w, "base").eq_ignore_ascii_case("grenade") {
                1
            } else {
                number(w, "FireAnim")
                    .or_else(|| prop(w, "FireAnim")?.parse().ok())
                    .map_or(0, |v| v.clamp(0., 3.) as u8)
            };
            let instant_anim = number(w, "InstantPlayFireAnim")
                .or_else(|| prop(w, "InstantPlayFireAnim")?.parse().ok())
                .is_some_and(|v| v != 0.);
            weapons.push(Weapon {
                motions,
                combo,
                offhand,
                throw_anim,
                transitions,
                reaction_tuning,
                saber,
                melee,
                has_alert,
                shot_delay,
                reload_time,
                offhand_weapon,
                fire_anim,
                instant_anim,
            });
        }
        let tumble_chain = tumble_chain.unwrap_or_else(|| vec!["rifle".to_owned()]);
        let mut resolve_tumble = |form: &str, default_repeats: bool| {
            let [base, lower, upper] = layers(c, &tumble_chain, form, false, false);
            let mut row = Row {
                base,
                lower,
                upper,
                repeats: default_repeats,
                ..Row::default()
            };
            if row.exists() {
                for id in [row.base, row.lower, row.upper] {
                    record_name(id, form);
                }
                if let Some(block) = config.get(form) {
                    tuning(&mut row, block);
                }
            }
            row
        };
        let tumble = TumbleRows {
            flying: [
                resolve_tumble("thrown_flyingfront", false),
                resolve_tumble("thrown_flyingback", false),
                resolve_tumble("thrown_flyingleft", false),
                resolve_tumble("thrown_flyingright", false),
            ],
            flail: resolve_tumble("thrown_flail", true),
            tumble: [
                resolve_tumble("thrown_tumblefront", true),
                resolve_tumble("thrown_tumbleback", true),
            ],
            bounce: [
                resolve_tumble("thrown_bouncefrontsoft", false),
                resolve_tumble("thrown_bouncebacksoft", false),
            ],
            land: [
                resolve_tumble("thrown_landfrontsoft", false),
                resolve_tumble("thrown_landbacksoft", false),
            ],
            getup: [
                resolve_tumble("stand_getupfront", false),
                resolve_tumble("stand_getupback", false),
            ],
            rest: [
                resolve_tumble("thrown_restfrontsoft", false),
                resolve_tumble("thrown_restbacksoft", false),
            ],
        };
        let speed = number(def, "MaxSpeed")
            .or_else(|| prop(def, "MaxSpeed")?.parse().ok())
            .filter(|v| *v > 0.)
            .unwrap_or(1.);
        let directional_jumps = number(def, "UseDirectionalJumps")
            .or_else(|| prop(def, "UseDirectionalJumps")?.parse().ok())
            .is_none_or(|v| v != 0.);
        let class_speed = |key: &str, default: f64| {
            number(def, key).or_else(|| prop(def, key)?.parse().ok()).filter(|v: &f64| *v > 0.).unwrap_or(default)
        };
        Ok(Self {
            preview_blades_off,
            weapons,
            tumble,
            run_speed: speed,
            directional_jumps,
            max_speed: class_speed("MaxSpeed", DEFAULT_MAX_SPEED),
            max_strafe: class_speed("MaxStrafeSpeed", DEFAULT_MAX_STRAFE),
            clip_names,
        })
    }
    /// A Force double jump's keys read back from the planar speed the game set from them (forward times MaxSpeed,
    /// or MaxStrafeSpeed backward; sideways times MaxStrafeSpeed): forward and right, each within -1..1.
    pub(super) fn double_jump_keys(&self, velocity: [f64; 3], yaw: f64) -> (f64, f64) {
        let (along, across) = Direction::body_parts(velocity, yaw);
        (along / if along > 0. { self.max_speed } else { self.max_strafe }, across / self.max_strafe)
    }
    /// The seconds of the reload a selection screen plays on a unit shown with
    /// `weapon`. A lightsaber or another melee weapon plays none.
    pub fn selection_reload(&self, c: &Character, weapon: usize) -> Option<f64> {
        self.weapons.get(weapon).filter(|w| !w.melee)?;
        Some(self.action_duration(c, weapon, false, Action::Reload)).filter(|&seconds| seconds > 0.)
    }
    pub fn clip_name(&self, id: usize) -> &str {
        self.clip_names.get(id).map_or("", String::as_str)
    }
    pub(super) fn directional_jumps(&self) -> bool {
        self.directional_jumps
    }
    pub(super) fn aims(&self, weapon: usize) -> bool {
        !self.weapons.get(weapon).unwrap_or(&self.weapons[0]).saber
    }
    pub fn has_alert(&self, weapon: usize) -> bool {
        self.weapons.get(weapon).is_some_and(|w| w.has_alert)
    }
    pub fn shot_delay(&self, weapon: usize) -> f64 {
        self.weapons.get(weapon).map_or(0., |w| w.shot_delay)
    }
    pub fn offhand_weapon(&self, weapon: usize) -> bool {
        self.weapons.get(weapon).is_some_and(|w| w.offhand_weapon)
    }
    pub fn fire_anim(&self, weapon: usize) -> u8 {
        self.weapons.get(weapon).map_or(0, |w| w.fire_anim)
    }
    pub fn instant_anim(&self, weapon: usize) -> bool {
        self.weapons.get(weapon).is_some_and(|w| w.instant_anim)
    }
    pub fn action_duration(&self, c: &Character, weapon: usize, crouch: bool, action: Action) -> f64 {
        let probe = State {
            weapon,
            crouch,
            action,
            ..Default::default()
        };
        let row = self.sample(c, &probe, 0.).action;
        let clip = row.map_or(0., |row| {
            if action == Action::Reload {
                reload_clip_seconds(c, row)
            } else {
                row_seconds(c, row)
            }
        });
        let reload = self.weapons.get(weapon).unwrap_or(&self.weapons[0]).reload_time;
        if action == Action::Reload && clip > 0. && reload > 0. { reload } else { clip }
    }
    /// Authored duration of the directional (or neutral fallback) hit clip for `weapon`.
    pub fn hit_duration(
        &self,
        c: &Character,
        weapon: usize,
        crouch: bool,
        impact: Option<Direction>,
    ) -> f64 {
        let w = self.weapons.get(weapon).unwrap_or(&self.weapons[0]);
        let directed = |m: Motion, direction: Direction| {
            w.motions[(usize::from(crouch) * MOTIONS.len() + m as usize) * 4 + direction as usize]
        };
        let row = impact.map_or_else(
            || directed(Motion::NeutralHit, Direction::Forward),
            |d| {
                let r = directed(Motion::Hit, d);
                if r.exists() { r } else { directed(Motion::NeutralHit, Direction::Forward) }
            },
        );
        v8math::max(row_seconds(c, row), HIT_OVERLAY_SECONDS)
    }
    /// Apply the same clock to the drawn pose and the clip shown by the animation inspector.
    pub(super) fn reload_rate(&self, c: &Character, weapon: usize, row: Row) -> f64 {
        let reload = self.weapons.get(weapon).unwrap_or(&self.weapons[0]).reload_time;
        let clip = reload_clip_seconds(c, row);
        if reload > 0. && clip > 0. { clip / reload } else { 1. }
    }
    pub(super) fn blend_time(&self, weapon: usize, old: Row, new: Row) -> f64 {
        let transitions = &self
            .weapons
            .get(weapon)
            .unwrap_or(&self.weapons[0])
            .transitions;
        for from in [old.upper, old.base, old.lower].into_iter().flatten() {
            for to in [new.upper, new.base, new.lower].into_iter().flatten() {
                if let Some(time) = transitions.get(&(from, to)) {
                    return *time;
                }
            }
        }
        new.blend_in.min(old.blend_out)
    }
    /// Verify every admitted upper layer, including posture and weapon variants.
    pub fn check_upper_tracks(&self, c: &Character) -> Result<usize, String> {
        let mut total = 0;
        for (weapon, w) in self.weapons.iter().enumerate() {
            for row in w
                .motions
                .iter()
                .chain(w.combo.iter().map(|(row, _)| row))
                .chain(w.offhand.iter())
                .chain(std::iter::once(&w.throw_anim))
            {
                let Some(upper) = row.upper else {
                    continue;
                };
                let mask = row.upper_mask(c);
                let clip = &c.clips[upper];
                if clip.applied_tracks(mask) == 0 {
                    return Err(format!(
                        "weapon {weapon} upper clip {:08x} has no applicable tracks",
                        clip.crc
                    ));
                }
                total += 1;
            }
        }
        Ok(total)
    }
    pub fn combo_states(&self, weapon: usize) -> usize {
        self.weapons.get(weapon).map_or(0, |w| w.combo.len())
    }
    /// Whether combo state `state` plays an active move (attack, deflect, recovery) rather than idle.
    pub fn combo_active(&self, weapon: usize, state: usize) -> bool {
        self.weapons
            .get(weapon)
            .and_then(|w| w.combo.get(state))
            .is_some_and(|(row, _)| row.exists())
    }
    pub fn sample(&self, c: &Character, s: &State, gait_phase: f64) -> Sample {
        self.sample_after(c, s, gait_phase, false, strides(s.velocity, false), None, None)
    }
    fn motion(&self, s: &State, m: Motion, direction: Direction) -> Row {
        let w = self.weapons.get(s.weapon).unwrap_or(&self.weapons[0]);
        let posture = usize::from(s.alert) * 2 + usize::from(s.crouch);
        w.motions[(posture * MOTIONS.len() + m as usize) * 4 + direction as usize]
    }
    pub(super) fn step(&self, c: &Character, s: &State, direction: Direction) -> Option<(Row, f64)> {
        let row = self.motion(s, Motion::Turn, direction);
        let duration = c.clips[row.lower.or(row.base)?].duration();
        (duration > 0.).then_some((row, duration))
    }
    pub(super) fn kneel(&self, s: &State) -> Option<Row> {
        let row = self.motion(s, Motion::Kneel, Direction::Forward);
        row.exists_stride().then_some(row)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sample_after(
        &self,
        c: &Character,
        s: &State,
        gait_phase: f64,
        was_backward: bool,
        striding: bool,
        latched_jump: Option<Option<Direction>>,
        jump_elapsed: Option<f64>,
    ) -> Sample {
        let w = self.weapons.get(s.weapon).unwrap_or(&self.weapons[0]);
        let speed = s.velocity[0].hypot(s.velocity[2]);
        let dir = s
            .roll
            .unwrap_or_else(|| Direction::from_velocity(s.velocity, s.yaw));
        let directed = |m, direction| self.motion(s, m, direction);
        let get = |m| directed(m, dir);
        if let Some(id) = s.seat_clip.filter(|&id| id < c.clips.len()) {
            return Sample {
                motion: Row {
                    base: Some(id),
                    ..Row::default()
                },
                motion_time: s.seat_time,
                action: None,
                action_time: 0.,
                rate: 0.,
                travel_yaw: 0.,
                backward: false,
                gait_clock: false,
                combo_action: false,
                tumble_turn: None,
                dive_turn: 0.,
                overlay: None,
            };
        }
        if s.action != Action::Death {
            if let Some(id) = s.choke_clip.filter(|&id| id < c.clips.len()) {
                return Sample {
                    motion: Row {
                        base: Some(id),
                        repeats: true,
                        blend_in: 0.15,
                        blend_out: 0.15,
                        ..Row::default()
                    },
                    motion_time: s.choke_time,
                    action: None,
                    action_time: 0.,
                    rate: 0.,
                    travel_yaw: 0.,
                    backward: false,
                    gait_clock: false,
                    combo_action: false,
                    tumble_turn: None,
                    dive_turn: 0.,
                    overlay: None,
                };
            }
        }
        if let Some(t) = s.tumble {
            let side = usize::from(!t.front);
            let dead = s.action == Action::Death;
            let pick_thrown = |elapsed: f64, fly_dir: u8| {
                let dir = usize::from(fly_dir.min(3));
                if elapsed <= 0.30 && self.tumble.flying[dir].exists() {
                    self.tumble.flying[dir]
                } else if self.tumble.flail.exists() {
                    self.tumble.flail
                } else if self.tumble.flying[dir].exists() {
                    self.tumble.flying[dir]
                } else {
                    get(Motion::Fall)
                }
            };
            let rest_row = if self.tumble.rest[side].exists() {
                self.tumble.rest[side]
            } else {
                self.tumble.land[side]
            };
            let chosen = match t.phase {
                TumblePhase::Thrown => {
                    let motion = pick_thrown(t.elapsed, t.fly_dir);
                    motion.exists().then_some((motion, t.elapsed, 1., false, 0.))
                }
                TumblePhase::Tumble => {
                    let motion = if self.tumble.tumble[side].exists() {
                        self.tumble.tumble[side]
                    } else if self.tumble.flail.exists() {
                        self.tumble.flail
                    } else {
                        get(Motion::Fall)
                    };
                    let rate = motion
                        .base
                        .or(motion.lower)
                        .map(|i| c.clips[i].speed * c.clips[i].stride_scale)
                        .filter(|stride| stride.is_finite() && *stride > 1e-4)
                        .map_or(1., |stride| speed / stride);
                    motion.exists().then_some((motion, gait_phase, rate, true, t.heading))
                }
                TumblePhase::Landed => {
                    let motion = if t.bounce && self.tumble.bounce[side].exists() {
                        self.tumble.bounce[side]
                    } else if self.tumble.land[side].exists() {
                        self.tumble.land[side]
                    } else if dead {
                        rest_row
                    } else {
                        get(Motion::Idle)
                    };
                    motion.exists().then_some((motion, t.elapsed, 0., false, t.heading))
                }
                TumblePhase::GetUp => {
                    let motion = if dead {
                        rest_row
                    } else if self.tumble.getup[side].exists() {
                        self.tumble.getup[side]
                    } else {
                        get(Motion::Idle)
                    };
                    motion.exists().then_some((motion, t.elapsed, 0., false, t.heading))
                }
                TumblePhase::Recover => {
                    let motion = if dead {
                        if self.tumble.flail.exists() {
                            self.tumble.flail
                        } else {
                            get(Motion::Fall)
                        }
                    } else if get(Motion::Fall).exists() {
                        get(Motion::Fall)
                    } else {
                        self.tumble.flail
                    };
                    motion.exists().then_some((motion, t.elapsed, 1., false, 0.))
                }
                TumblePhase::RestDead => {
                    rest_row.exists().then_some((rest_row, t.elapsed, 0., false, t.heading))
                }
                TumblePhase::None => None,
            };
            if let Some((motion, motion_time, rate, gait_clock, heading)) = chosen {
                return Sample {
                    motion,
                    motion_time,
                    action: None,
                    action_time: 0.,
                    rate,
                    travel_yaw: 0.,
                    backward: false,
                    gait_clock,
                    combo_action: false,
                    tumble_turn: Some(heading),
                    dive_turn: 0.,
                    overlay: None,
                };
            }
        } else if s.air == Air::Thrown {
            let elapsed = s.phase_time.unwrap_or(s.elapsed);
            let fly_dir = match Direction::from_velocity(s.velocity, s.yaw) {
                Direction::Forward => 0,
                Direction::Backward => 1,
                Direction::Left => 2,
                Direction::Right => 3,
            };
            let motion = if elapsed <= 0.30 && self.tumble.flying[fly_dir].exists() {
                self.tumble.flying[fly_dir]
            } else if self.tumble.flail.exists() {
                self.tumble.flail
            } else {
                get(Motion::Fall)
            };
            if motion.exists() {
                return Sample {
                    motion,
                    motion_time: elapsed,
                    action: None,
                    action_time: 0.,
                    rate: 1.,
                    travel_yaw: 0.,
                    backward: false,
                    gait_clock: false,
                    combo_action: false,
                    tumble_turn: Some(0.),
                    dive_turn: 0.,
                    overlay: None,
                };
            }
        }
        let gait = if s.sprint {
            Motion::Sprint
        } else if speed >= self.run_speed * PROVISIONAL_RUN_FRACTION {
            Motion::Run
        } else if striding {
            Motion::Walk
        } else {
            Motion::Idle
        };
        let mut m = if s.roll.is_some() {
            Motion::Roll
        } else {
            match s.air {
                Air::Jump => Motion::Jump,
                Air::Fall | Air::Thrown => Motion::Fall,
                Air::Jet => Motion::Jet,
                Air::Land if s.hard_landing => Motion::HardLand,
                Air::Land => Motion::Land,
                Air::Ground => gait,
            }
        };
        let mut jump_rollover_time = None;
        let special = if m == Motion::Jump {
            let jump_choice = latched_jump.unwrap_or_else(|| {
                (self.directional_jumps && speed >= 2.0).then(|| {
                    let (along, across) = Direction::body_parts(s.velocity, s.yaw);
                    Direction::for_jump(along, across)
                })
            });
            let jump_row = match jump_choice {
                Some(d) => directed(Motion::Jump, d),
                None => {
                    let neutral = directed(Motion::NeutralJump, Direction::Forward);
                    if neutral.exists() {
                        neutral
                    } else {
                        directed(Motion::Jump, Direction::Forward)
                    }
                }
            };
            if jump_row.exists() {
                let elapsed = jump_elapsed.unwrap_or_else(|| s.phase_time.unwrap_or(s.elapsed));
                let duration = [jump_row.base, jump_row.lower, jump_row.upper]
                    .into_iter()
                    .flatten()
                    .map(|i| c.clips[i].duration())
                    .fold(0., f64::max);
                let fall_row = directed(Motion::Fall, Direction::Forward);
                if duration > 0. && elapsed > duration && fall_row.exists() {
                    m = Motion::Fall;
                    jump_rollover_time = Some(elapsed - duration);
                    Some(fall_row)
                } else {
                    jump_rollover_time = Some(elapsed);
                    Some(jump_row)
                }
            } else {
                None
            }
        } else {
            (m != gait).then(|| get(m)).filter(|r| r.exists())
        };
        let gait_clock = special.is_none();
        let m = if gait_clock { gait } else { m };
        let steering = matches!(m, Motion::Walk | Motion::Run | Motion::Sprint);
        let angle = wrapped(s.velocity[0].atan2(s.velocity[2]) - s.yaw);
        // When the bank lacks lateral cycles, the forward/back choice has a
        // wider sector for the gait already playing.
        let limit = if was_backward { 72_f64 } else { 108_f64 }.to_radians();
        let backward = steering && angle.abs() > limit;
        // A stance can supply just the arms for a side step. That does not
        // make it a stride. Use the other side in reverse if it has legs,
        // otherwise steer a forward/backward cycle under the arms.
        let lateral = matches!(m, Motion::Walk | Motion::Run)
            && matches!(dir, Direction::Left | Direction::Right);
        let mut reverse = false;
        let mut axis = if lateral && get(m).exists_stride() {
            dir
        } else if lateral && directed(m, dir.opposite()).exists_stride() {
            reverse = true;
            dir.opposite()
        } else if backward {
            Direction::Backward
        } else {
            Direction::Forward
        };
        let mut motion = special.unwrap_or_else(|| directed(m, axis));
        if steering && !motion.exists_stride() {
            axis = Direction::Forward;
            motion = directed(m, axis);
            reverse = backward;
        }
        if lateral && axis != dir && motion.exists_stride() {
            let side = get(m);
            if let Some(upper) = side.upper {
                motion.lower = motion.lower.or(motion.base.take());
                motion.upper = Some(upper);
                motion.inherited_gait = true;
                if side.aims {
                    motion.aim_type = side.aim_type;
                    motion.aims = true;
                }
            }
        }
        if !motion.exists() {
            motion = get(Motion::Idle);
        }
        // The forward dive serves every side: the game turns the whole body along the way he
        // really moves, so a diagonal roll goes diagonally. A side's own dive (turn 0) stays.
        let along = m == Motion::Roll && (dir == Direction::Forward || motion.turn != 0.) && speed > DIVE_TURN_SPEED;
        let dive_turn = if along { angle } else { motion.turn };
        let mut motion_time = if gait_clock {
            gait_phase
        } else if let Some(t) = jump_rollover_time {
            t
        } else {
            s.phase_time.unwrap_or(s.elapsed)
        };
        // The dive plays at its authored speed: the movement window ends three
        // quarters into it (0.75 x (N - 1) / 30 s), on the rise, and the exit blend
        // takes the body from there (stock rifleman: dive to crouch ~0.73 s, to
        // standing ~0.9 s; stretching the whole clip into the window made it ~1.5x fast).
        if m == Motion::Roll {
            if let Some(id) = motion.base.or(motion.lower).or(motion.upper) {
                motion_time = motion_time.clamp(0., c.clips[id].duration());
            }
        }
        let combo = s
            .combo
            .and_then(|i| w.combo.get(i))
            .map(|&(mut row, reactions)| {
                if let Some(id) = s.contact_clip.filter(|&i| i < c.clips.len()) {
                    row.base = Some(id);
                    row.upper = None;
                    row.lower = None;
                    row.repeats = false;
                    row.full_body = false;
                    if let Some(&(blend_in, blend_out)) = w.reaction_tuning.get(&id) {
                        row.blend_in = blend_in;
                        row.blend_out = blend_out;
                    } else {
                        row.blend_in = v8math::min(row.blend_in, 0.05);
                    }
                } else if let Some(id) = s
                    .reaction
                    .checked_sub(1)
                    .and_then(|i| reactions.get(i as usize))
                    .copied()
                    .flatten()
                {
                    row.base = Some(id);
                    row.repeats = false;
                    row.full_body = false;
                    if let Some(&(blend_in, blend_out)) = w.reaction_tuning.get(&id) {
                        row.blend_in = blend_in;
                        row.blend_out = blend_out;
                    }
                }
                row
            })
            .filter(|r| r.exists());
        let offhand = |slot: usize| {
            if w.saber {
                w.offhand[slot]
            } else if slot == 1 {
                get(Motion::FireSecondary2)
            } else {
                get(Motion::FireSecondary)
            }
        };
        let mut combo_action = false;
        let action = match s.action {
            Action::Death if s.awarded_hero && get(Motion::HeroDefeat).exists() => {
                Some(get(Motion::HeroDefeat))
            }
            Action::Death => Some(s.impact.map_or_else(
                || get(Motion::NeutralDeath),
                |d| directed(Motion::Death, d.opposite()),
            )),
            _ if m == Motion::Roll => None,
            Action::Fire | Action::FireSecondary | Action::FireSecondary2 | Action::Throw
                if m == Motion::Sprint && combo.is_none() => None,
            Action::FireSecondary if offhand(0).exists() => Some(offhand(0)),
            Action::FireSecondary2 if offhand(1).exists() => Some(offhand(1)),
            _ if combo.is_some() => {
                combo_action = true;
                combo
            }
            Action::Fire => Some(get(Motion::Fire)),
            Action::FireSecondary => Some(offhand(0)),
            Action::FireSecondary2 => Some(offhand(1)),
            Action::Throw => Some(w.throw_anim),
            Action::Reload => Some(get(Motion::Reload)),
            _ => None,
        }
        .filter(|r| r.exists());
        combo_action &= action.is_some();
        // An explicit hit sample uses its action clock. Live hits run independently
        // of the weapon, so a shot or reload can continue through the reaction.
        // Melee hits play their full authored hit clip at full weight (blending out
        // smoothly at the tail), while ranged hits stay a brief half-weight flinch.
        let overlay = s.hit_elapsed
            .or((s.action == Action::Hit).then_some(s.elapsed))
            .filter(|&time| s.action != Action::Death && time >= 0.0)
            .and_then(|time| {
                if s.melee_hit {
                    let row = s.impact.map_or_else(
                        || get(Motion::NeutralHit),
                        |d| {
                            let r = directed(Motion::Hit, d);
                            if r.exists() { r } else { get(Motion::NeutralHit) }
                        },
                    );
                    if !row.exists() {
                        return None;
                    }
                    let duration = v8math::max(row_seconds(c, row), HIT_OVERLAY_SECONDS);
                    if time >= duration {
                        return None;
                    }
                    let peak = if combo_action { MELEE_HIT_COMBO_WEIGHT } else { 1.0 };
                    let fade = v8math::min(v8math::max(row.blend_out, 0.1), duration * 0.4);
                    let remaining = duration - time;
                    let weight = if fade > 0. && remaining < fade {
                        peak * (remaining / fade)
                    } else {
                        peak
                    };
                    Some((row, time, weight))
                } else if time < HIT_OVERLAY_SECONDS {
                    let row = s.impact.map_or_else(|| get(Motion::NeutralHit), |d| directed(Motion::Hit, d));
                    row.exists().then_some((row, time, HIT_OVERLAY_WEIGHT * (1. - time / HIT_OVERLAY_SECONDS)))
                } else {
                    None
                }
            });
        let stride = motion.lower.or(motion.base).map(|i| &c.clips[i]);
        let rate = stride
            .map(|clip| clip.speed * clip.stride_scale)
            .filter(|stride| steering && stride.is_finite() && *stride > 1e-4)
            .map_or(1., |stride| speed / stride)
            * if reverse { -1. } else { 1. };
        let travel_yaw = if steering {
            let authored = stride.filter(|k| k.speed > 1e-4).map_or_else(
                || match axis {
                    Direction::Backward => std::f64::consts::PI,
                    Direction::Left => std::f64::consts::FRAC_PI_2,
                    Direction::Right => -std::f64::consts::FRAC_PI_2,
                    _ => 0.,
                },
                |k| k.travel[0].atan2(k.travel[1]),
            );
            wrapped(angle - authored - if reverse { std::f64::consts::PI } else { 0. })
        } else {
            0.
        };
        Sample {
            motion,
            action,
            motion_time,
            rate,
            travel_yaw,
            backward,
            gait_clock,
            combo_action,
            tumble_turn: None,
            dive_turn,
            action_time: if combo_action {
                s.anim_time
            } else if s.action == Action::Reload && w.reload_time > 0. {
                // The clip is played faster or slower to last as long as the weapon's own reload.
                s.elapsed * action.map_or(1., |row| self.reload_rate(c, s.weapon, row))
            } else {
                s.elapsed
            },
            overlay,
        }
    }
}
#[cfg(test)]
pub(super) mod blend_tests {
    use super::*;
    #[test]
    fn a_soldier_strides_from_three_tenths_of_a_metre_a_second_and_stands_again_under_two_tenths() {
        assert!(!strides([0.29, 3.0, 0.0], false), "too slow to take up a stride from a stand");
        assert!(strides([0.0, 0.0, 0.31], false), "strides from a stand");
        assert!(strides([0.15, 0.0, 0.15], true), "keeps striding at 0.21 m/s");
        assert!(!strides([0.19, 0.0, 0.0], true), "stands again under 0.2 m/s");
    }

    #[test]
    fn deployment_lights_the_held_emitters_and_leaves_named_stowed_ones_dark() {
        let rules = bfe_content::json::parse(r#"{"children":[
            {"key":"TurnOffLightsaber"},
            {"key":"TurnOffLightsaber","values":[1,4]},
            {"key":"TurnOffLightsaber","values":[0]}
        ]}"#).unwrap();
        assert_eq!(stowed_blades(&rules), 0b10011);
        let global = bfe_content::json::parse(r#"{"children":[{"key":"TurnOffLightsaber"}]}"#).unwrap();
        assert_eq!(stowed_blades(&global), 0);
    }

    #[test]
    fn a_named_cut_overrides_positive_blend_out_only_for_its_target() {
        let block = bfe_content::json::parse(
            r#"{"children":[{"key":"BlendTimeTo","values":["settle",0]}]}"#,
        )
        .unwrap();
        let mut transitions = HashMap::new();
        blend_targets(
            &block,
            3,
            |s| (s == "settle").then_some(8),
            &mut transitions,
        );
        let tables = Tables {
            preview_blades_off: 0,
            weapons: vec![Weapon {
                motions: vec![],
                combo: vec![],
                offhand: [Row::default(); 4],
                throw_anim: Row::default(),
                transitions,
                reaction_tuning: HashMap::new(),
                saber: false,
                melee: false,
                has_alert: true,
                shot_delay: 0.,
                reload_time: 0.,
                offhand_weapon: false,
                fire_anim: 0,
                instant_anim: false,
            }],
            tumble: TumbleRows::default(),
            run_speed: 1.,
            directional_jumps: true,
            max_speed: DEFAULT_MAX_SPEED,
            max_strafe: DEFAULT_MAX_STRAFE,
            clip_names: vec![],
        };
        let old = Row {
            upper: Some(3),
            blend_out: 0.4,
            ..Row::default()
        };
        for (id, expected) in [(8, 0.), (9, 0.4)] {
            let new = Row {
                base: Some(id),
                blend_in: 0.6,
                ..Row::default()
            };
            assert_eq!(tables.blend_time(0, old, new), expected);
        }
    }

    /// Invented melee rig: a saber stance with an idle, a swing, a hit and casts.
    pub(in crate::animation2) fn melee_fixture() -> (Character, Tables) {
        let (character, tables, _, _) = melee_fixture_parts();
        (character, tables)
    }

    /// The same rig with the class definition and animation sets it was built from.
    fn melee_fixture_parts() -> (Character, Tables, bfe_content::Value, bfe_content::Value) {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"torso","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bone = zero_hash::crc_hex("torso");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (name, y) in [
            ("cedar_sabre_stand_idle", 0.0f32),
            ("cedar_sabre_swing_full", 1.0),
            ("cedar_sabre_stand_hitfront", 5.0),
            ("cedar_sabre_stand_cast_full", 2.0),
            ("cedar_sabre_stand_toss_full", 2.5),
            ("cedar_tool_stand_idle", 0.0),
            ("cedar_tool_stand_shoot_secondary", 3.0),
            ("cedar_tool_stand_shoot_secondary2", 4.0),
        ] {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 4,
                "tracks": [bone]
            }));
            for f in 0..4 {
                samples.extend([0f32, 0., 0., 1., 0., y + f as f32 * 0.25, 0.]);
            }
        }
        let meta = json::parse(
            &j!({
                "fps": 10,
                "banks": {
                    "cedar": {"clips": clips},
                    "cedar_sabre": {"clips": []}
                }
            })
            .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "weapons": [
                    {
                        "AnimationBank": "sabre",
                        "comboBindings": [{
                            "combo": "abcd1234",
                            "bank": "cedar_sabre",
                            "mode": "melee",
                            "stateAnimations": {
                                "IDLE": [],
                                "STRIKE": [{"key": "Animation", "name": "swing", "playback": "once"}]
                            },
                            "clipTiming": {
                                "swing": {"bank": "cedar", "crc": zero_hash::crc_hex("cedar_sabre_swing_full"), "frames": 4, "fps": 10},
                                "stand_cast": {"bank": "cedar", "crc": zero_hash::crc_hex("cedar_sabre_stand_cast_full"), "frames": 4, "fps": 10},
                                "stand_toss": {"bank": "cedar", "crc": zero_hash::crc_hex("cedar_sabre_stand_toss_full"), "frames": 4, "fps": 10}
                            }
                        }]
                    },
                    {
                        "AnimationBank": "pistol",
                        "OffhandWeapon": "0"
                    },
                    {
                        "OffhandWeapon": "1",
                        "FireAnim": "1",
                        "InstantPlayFireAnim": "1"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "abcd1234": {
                    "states": [
                        {"values": ["IDLE"], "children": []},
                        {"values": ["STRIKE"], "children": [{"key": "Attack"}]}
                    ],
                    "animations": [],
                    "offhandAnimations": [
                        {
                            "values": ["stand_cast", "FIRE"],
                            "children": [
                                {"key": "Loop", "values": ["FinalFrame"]},
                                {"key": "AimType", "values": ["Torso"]},
                                {"key": "BlendInTime", "values": [0.15]},
                                {"key": "BlendOutTime", "values": [0.2]}
                            ]
                        },
                        {"values": ["stand_cast", "FIRE2"]}
                    ],
                    "throwAnimations": [
                        {"values": ["stand_toss"]}
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();
        let sets = json::parse(
            &j!({
                "set0": [
                    {
                        "values": ["stand_shoot_secondary2_upper"],
                        "children": [
                            {"key": zero_hash::fnv1a_hex("AimType"), "values": ["Torso"]},
                            {"key": zero_hash::fnv1a_hex("BlendInTime"), "values": [0.15]},
                            {"key": zero_hash::fnv1a_hex("BlendOutTime"), "values": [0.15]}
                        ]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let character = Character::bind("caster", &def, &["cedar".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &sets, &machines).unwrap();
        (character, tables, def, sets)
    }

    #[test]
    fn combo_and_gun_offhand_animations_resolve_tuning_and_slots() {
        use bfe_content::json;
        use serde_json::json as j;
        let (character, tables, def, sets) = melee_fixture_parts();
        // Idle combo state (no clip) lets offhand power animation play.
        let s = State {
            weapon: 0,
            combo: Some(0),
            action: Action::FireSecondary,
            elapsed: 0.2,
            ..Default::default()
        };
        let sample = tables.sample(&character, &s, 0.);
        let row = sample.action.expect("combo offhand row");
        assert_eq!(row.base, character.named_clip("cedar_sabre_stand_cast_full"));
        assert!(!row.repeats && row.aims);
        assert_eq!((row.blend_in, row.blend_out), (0.15, 0.2));
        assert!(!sample.combo_action);
        assert_eq!(sample.action_time, 0.2);
        // Active offhand power animation takes precedence over an active melee combo state.
        let swinging = State { combo: Some(1), anim_time: 0.1, ..s };
        let swing_sample = tables.sample(&character, &swinging, 0.);
        assert!(!swing_sample.combo_action);
        assert_eq!(swing_sample.action.unwrap().base, character.named_clip("cedar_sabre_stand_cast_full"));
        assert_eq!(swing_sample.action_time, 0.2);
        // Without an active offhand action, the melee combo state plays as usual.
        let pure_swing = State { action: Action::None, ..swinging };
        let pure_sample = tables.sample(&character, &pure_swing, 0.);
        assert!(pure_sample.combo_action);
        assert_eq!(pure_sample.action.unwrap().base, character.named_clip("cedar_sabre_swing_full"));
        assert_eq!(pure_sample.action_time, 0.1);
        // An offhand weapon slot without its own stance inherits the saber offhand clip.
        let alt_slot = State { weapon: 2, combo: Some(0), action: Action::FireSecondary2, elapsed: 0.15, ..Default::default() };
        let alt_sample = tables.sample(&character, &alt_slot, 0.);
        assert_eq!(alt_sample.action.unwrap().base, character.named_clip("cedar_sabre_stand_cast_full"));
        // A melee weapon whose combo machine defines no offhand clips falls back to its combo state.
        let no_offhand_machines = json::parse(
            &j!({
                "abcd1234": {
                    "states": [
                        {"values": ["IDLE"], "children": []},
                        {"values": ["STRIKE"], "children": [{"key": "Attack"}]}
                    ],
                    "animations": [],
                    "offhandAnimations": []
                }
            })
            .to_string(),
        )
        .unwrap();
        let no_offhand_tables = Tables::new(&character, &def, &sets, &no_offhand_machines).unwrap();
        let fallback_sample = no_offhand_tables.sample(&character, &swinging, 0.);
        assert!(fallback_sample.combo_action);
        assert_eq!(fallback_sample.action.unwrap().base, character.named_clip("cedar_sabre_swing_full"));
        // Offhand state 1 (mines, detpacks, supplies, FireAnim 0) plays shoot_secondary along
        // pistol -> tool with crouch fallback.
        let gun_low = State { weapon: 1, crouch: true, action: Action::FireSecondary, elapsed: 0.1, ..Default::default() };
        let low_row = tables.sample(&character, &gun_low, 0.).action.expect("gun low throw row");
        assert_eq!(low_row.base, character.named_clip("cedar_tool_stand_shoot_secondary"));
        // Borrowed from the standing stance while crouched: upper body only.
        assert!(low_row.stood);
        let standing_low = tables.sample(&character, &State { crouch: false, ..gun_low }, 0.);
        assert!(!standing_low.action.expect("standing low throw row").stood);
        // Offhand state 2 (standard grenades, FireAnim 1) plays shoot_secondary2 with upper tuning.
        let gun_high = State { action: Action::FireSecondary2, ..gun_low };
        let high_row = tables.sample(&character, &gun_high, 0.).action.expect("gun high throw row");
        assert_eq!(high_row.base, character.named_clip("cedar_tool_stand_shoot_secondary2"));
        assert!(high_row.aims && high_row.blend_in == 0.15 && high_row.blend_out == 0.15);
        assert!(high_row.stood);
        let standing_high = tables.sample(&character, &State { crouch: false, ..gun_high }, 0.);
        assert!(!standing_high.action.expect("standing high throw row").stood);
        assert!(tables.offhand_weapon(2) && tables.fire_anim(2) == 1 && tables.instant_anim(2));
        assert!(!tables.offhand_weapon(1));
        // Throw action resolves the combo machine's throwAnimations clip.
        let toss = State {
            weapon: 0,
            combo: Some(0),
            action: Action::Throw,
            elapsed: 0.1,
            ..Default::default()
        };
        let toss_sample = tables.sample(&character, &toss, 0.);
        assert_eq!(
            toss_sample.action.expect("combo throw row").base,
            character.named_clip("cedar_sabre_stand_toss_full")
        );
        assert!(!toss_sample.combo_action);
    }

    #[test]
    fn blend_time_uses_minimum_of_outgoing_and_incoming_when_no_explicit_override() {
        let tables = Tables {
            preview_blades_off: 0,
            weapons: vec![Weapon {
                motions: vec![],
                combo: vec![],
                offhand: Default::default(),
                throw_anim: Row::default(),
                transitions: HashMap::new(),
                reaction_tuning: HashMap::new(),
                saber: false,
                melee: false,
                has_alert: true,
                shot_delay: 0.,
                reload_time: 0.,
                offhand_weapon: false,
                fire_anim: 0,
                instant_anim: false,
            }],
            run_speed: 1.,
            directional_jumps: true,
            max_speed: DEFAULT_MAX_SPEED,
            max_strafe: DEFAULT_MAX_STRAFE,
            tumble: Default::default(),
            clip_names: vec![],
        };
        let jump = Row {
            base: Some(1),
            blend_in: 0.01,
            blend_out: 1.0,
            ..Row::default()
        };
        let fall = Row {
            base: Some(2),
            blend_in: 1.0,
            blend_out: 0.01,
            ..Row::default()
        };
        let land = Row {
            base: Some(3),
            blend_in: 0.01,
            blend_out: 0.15,
            ..Row::default()
        };
        assert_eq!(tables.blend_time(0, jump, fall), 1.0);
        assert_eq!(tables.blend_time(0, jump, land), 0.01);
        assert_eq!(tables.blend_time(0, fall, land), 0.01);
    }

    #[test]
    fn thrown_flying_switches_to_flail_after_window_and_tumble_rate_scales_unclamped() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"torso","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bone = zero_hash::crc_hex("DummyRoot");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (name, dz) in [
            ("elm_rifle_stand_idle", 0.0f32),
            ("elm_rifle_thrown_flyingfront", 0.0),
            ("elm_rifle_thrown_flyingback", 0.0),
            ("elm_rifle_thrown_flyingleft", 0.0),
            ("elm_rifle_thrown_flyingright", 0.0),
            ("elm_rifle_thrown_flail", 0.0),
            ("elm_rifle_thrown_tumblefront", 0.2),
            ("elm_rifle_thrown_restfrontsoft", 0.0),
            ("elm_rifle_thrown_restbacksoft", 0.0),
        ] {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": if dz > 0.0 { 1 } else { 0 },
                "offset": samples.len(),
                "frames": 2,
                "tracks": [bone]
            }));
            // Stride speed for 2 frames at 10 fps (0.1 s): dz / 0.1 = 2.0 m/s for tumblefront.
            samples.extend([0f32, 0., 0., 1., 0., 1., 0.]);
            samples.extend([0f32, 0., 0., 1., 0., 1., dz]);
        }
        let meta = json::parse(&j!({"fps": 10, "banks": {"elm": {"clips": clips}}}).to_string())
            .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({"MaxSpeed": 5.0, "weapons": [{"AnimationBank": "rifle"}]}).to_string()).unwrap();
        let character = Character::bind("subject", &def, &["elm".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let expected_flying = [
            character.named_clip("elm_rifle_thrown_flyingfront"),
            character.named_clip("elm_rifle_thrown_flyingback"),
            character.named_clip("elm_rifle_thrown_flyingleft"),
            character.named_clip("elm_rifle_thrown_flyingright"),
        ];
        let flail = character.named_clip("elm_rifle_thrown_flail");
        // Within 0.30 s, each of the 4 fly_dir values chooses its distinct thrown_flying clip.
        for (dir, want) in expected_flying.iter().enumerate() {
            let s = State {
                tumble: Some(TumblePose {
                    phase: TumblePhase::Thrown,
                    fly_dir: dir as u8,
                    elapsed: 0.10,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(tables.sample(&character, &s, 0.).motion.base, *want, "fly_dir={dir}");
        }
        // Past 0.30 s, switches to thrown_flail.
        let s_flail = State {
            tumble: Some(TumblePose {
                phase: TumblePhase::Thrown,
                fly_dir: 1,
                elapsed: 0.35,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(tables.sample(&character, &s_flail, 0.).motion.base, flail);
        // Death while airborne Thrown still plays thrown_flying / thrown_flail,
        // ground Tumble keeps rolling, and RestDead settles into thrown_rest{front,back}soft.
        let s_dead_air = State {
            action: Action::Death,
            tumble: Some(TumblePose {
                phase: TumblePhase::Thrown,
                front: false,
                fly_dir: 1,
                elapsed: 0.10,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(tables.sample(&character, &s_dead_air, 0.).motion.base, expected_flying[1]);
        let s_dead_flail = State {
            action: Action::Death,
            tumble: Some(TumblePose {
                phase: TumblePhase::Thrown,
                front: false,
                fly_dir: 1,
                elapsed: 0.35,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(tables.sample(&character, &s_dead_flail, 0.).motion.base, flail);
        let s_dead_tumble = State {
            action: Action::Death,
            velocity: [4.0, 0., 0.],
            tumble: Some(TumblePose {
                phase: TumblePhase::Tumble,
                front: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            tables.sample(&character, &s_dead_tumble, 0.).motion.base,
            character.named_clip("elm_rifle_thrown_tumblefront")
        );
        let s_dead_fallback = State {
            action: Action::Death,
            air: Air::Thrown,
            velocity: [0., 2., -8.],
            elapsed: 0.10,
            ..Default::default()
        };
        assert_eq!(tables.sample(&character, &s_dead_fallback, 0.).motion.base, expected_flying[1]);
        for (front, name) in [(true, "elm_rifle_thrown_restfrontsoft"), (false, "elm_rifle_thrown_restbacksoft")] {
            let s_dead_rest = State {
                action: Action::Death,
                tumble: Some(TumblePose {
                    phase: TumblePhase::RestDead,
                    front,
                    fly_dir: 1,
                    elapsed: 0.10,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(tables.sample(&character, &s_dead_rest, 0.).motion.base, character.named_clip(name));
        }
        // Ground tumble playback rate scales proportionally with speed with no 0.5..2.0 clamp.
        let slow = State {
            velocity: [0.4, 0., 0.],
            tumble: Some(TumblePose { phase: TumblePhase::Tumble, front: true, ..Default::default() }),
            ..Default::default()
        };
        let fast = State {
            velocity: [8.0, 0., 0.],
            tumble: Some(TumblePose { phase: TumblePhase::Tumble, front: true, ..Default::default() }),
            ..Default::default()
        };
        let slow_rate = tables.sample(&character, &slow, 0.).rate;
        let fast_rate = tables.sample(&character, &fast, 0.).rate;
        assert!(slow_rate < 0.3 && slow_rate > 0.1, "unclamped slow tumble rate={slow_rate}");
        assert!(fast_rate > 3.5, "unclamped fast tumble rate={fast_rate}");
    }

    #[test]
    fn a_hit_is_blended_over_a_combo_swing_and_fades_out_in_an_eighth_of_a_second() {
        let (character, tables) = melee_fixture();
        let hit = character.named_clip("cedar_sabre_stand_hitfront");
        let swing = character.named_clip("cedar_sabre_swing_full");
        assert!(hit.is_some() && swing.is_some());
        // Between swings (a combo state with no clip of its own) the hit rides over his stance the same way: a hero
        // under fire never stands in the whole-body flinch, which holds the blade upright like a block.
        let idle = State { weapon: 0, combo: Some(0), action: Action::Hit, elapsed: 0.05, ..Default::default() };
        let between = tables.sample(&character, &idle, 0.);
        assert!(between.action.is_none_or(|a| a.base != hit), "no whole-body flinch between swings");
        let (row, time, weight) = between.overlay.expect("hit overlay over the stance");
        assert_eq!((row.base, time), (hit, 0.05));
        assert!((weight - 0.3).abs() < 1e-12);
        // The same reaction rides over a soldier's stance without taking the action slot.
        let rifleman = tables.sample(&character, &State { combo: None, ..idle }, 0.);
        assert!(rifleman.action.is_none() && !rifleman.combo_action);
        assert_eq!(rifleman.overlay, between.overlay);
        // In a swing the swing keeps playing and the hit rides over it.
        let struck = State { combo: Some(1), anim_time: 0.1, ..idle };
        let over = tables.sample(&character, &struck, 0.);
        assert!(over.combo_action);
        assert_eq!((over.action.unwrap().base, over.action_time), (swing, 0.1));
        let (row, time, weight) = over.overlay.expect("hit overlay");
        assert_eq!((row.base, time), (hit, 0.05));
        assert!((weight - 0.3).abs() < 1e-12);
        let fresh = tables.sample(&character, &State { elapsed: 0., ..struck }, 0.);
        assert_eq!(fresh.overlay.map(|o| o.2), Some(0.5));
        let late = tables.sample(&character, &State { elapsed: 0.125, ..struck }, 0.);
        assert!(late.combo_action && late.overlay.is_none());
    }

    #[test]
    fn stances_without_alert_rows_stay_plain_and_missing_sprint_uses_runforward() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"torso","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bone = zero_hash::crc_hex("DummyRoot");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (name, dz) in [
            ("alder_rifle_stand_idle", 0.0f32),
            ("alder_rifle_standalert_idle", 0.0),
            ("alder_rifle_stand_runforward", 0.4),
            ("alder_rifle_stand_reload", 0.0),
            ("alder_pistol_stand_idle", 0.0),
            ("alder_pistol_standalert_idle", 0.0),
            ("alder_tool_stand_idle", 0.0),
            ("alder_sabre_stand_idle", 0.0),
            ("alder_sabre_stand_runforward", 0.5),
        ] {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": if dz > 0.0 { 1 } else { 0 },
                "offset": samples.len(),
                "frames": 2,
                "tracks": [bone]
            }));
            samples.extend([0f32, 0., 0., 1., 0., 1., 0.]);
            samples.extend([0f32, 0., 0., 1., 0., 1., dz]);
        }
        let meta = json::parse(
            &j!({"fps": 10, "banks": {"alder": {"clips": clips}, "alder_sabre": {"clips": []}}})
                .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "MaxSpeed": 6.0,
                "weapons": [
                    {
                        "AnimationBank": "sabre",
                        "comboBindings": [{
                            "combo": "feedface",
                            "bank": "alder_sabre",
                            "mode": "melee",
                            "stateAnimations": {"IDLE": []},
                            "clipTiming": {}
                        }]
                    },
                    {"AnimationBank": "tool", "ShotDelay": "0.5"},
                    {"AnimationBank": "pistol", "ShotDelay": "0.5"},
                    {"AnimationBank": "rifle", "properties": [["ShotDelay", "0.2"]]},
                    {"OffhandWeapon": "1"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({"feedface": {"states": [{"values": ["IDLE"], "children": []}], "animations": []}})
                .to_string(),
        )
        .unwrap();
        let character =
            Character::bind("warden", &def, &["alder".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &bfe_content::Value::Null, &machines).unwrap();

        assert!(!tables.has_alert(0));
        assert!(!tables.has_alert(1));
        assert!(tables.has_alert(2));
        assert!(tables.has_alert(3));
        assert!(!tables.has_alert(4));
        assert_eq!(tables.shot_delay(0), 0.0);
        assert_eq!(tables.shot_delay(1), 0.5);
        assert_eq!(tables.shot_delay(2), 0.5);
        assert_eq!(tables.shot_delay(3), 0.2);

        // A gun is shown reloading on the selection screen, its own stance falling
        // back to the rifle clip; a saber, held or inherited, never is.
        let reload = character.named_clip("alder_rifle_stand_reload").map(|i| character.clips[i].duration());
        assert!(reload.is_some());
        for (weapon, expected) in [(0, None), (1, reload), (2, reload), (3, reload), (4, None)] {
            assert_eq!(tables.selection_reload(&character, weapon), expected, "weapon {weapon}");
        }

        // Saber, tool and inherited offhand power never fall through to rifle standalert.
        for (weapon, expected) in [
            (0, "alder_sabre_stand_idle"),
            (1, "alder_tool_stand_idle"),
            (2, "alder_pistol_standalert_idle"),
            (3, "alder_rifle_standalert_idle"),
            (4, "alder_sabre_stand_idle"),
        ] {
            let s = State {
                weapon,
                alert: true,
                ..Default::default()
            };
            assert_eq!(
                tables.sample(&character, &s, 0.).motion.base,
                character.named_clip(expected),
                "weapon {weapon}"
            );
        }

        // A rig without a sprint clip falls back to stand_runforward, never stand_idle.
        let sprinting = State {
            weapon: 0,
            sprint: true,
            velocity: [0., 0., 6.],
            ..Default::default()
        };
        assert_eq!(
            tables.sample(&character, &sprinting, 0.).motion.base,
            character.named_clip("alder_sabre_stand_runforward")
        );
    }

    #[test]
    fn a_character_specific_offhand_override_stays_on_its_authored_fire_slot() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let actor = build_actor(&json::parse(r#"{"bones":[],"parts":[]}"#).unwrap(), &[]).unwrap();
        let clip = |name: &str| j!({
            "crc": zero_hash::crc_hex(name), "frames": 30, "flags": 0, "offset": 0, "tracks": []
        });
        let meta = json::parse(&j!({"fps":30,"banks":{
            "elm_0":{"clips":[clip("elm_rifle_stand_shoot_secondary_full")]},
            "elm_1":{"clips":[clip("elm_rifle_stand_shoot_secondary2_full")]},
            "birch":{"clips":[clip("birch_rifle_stand_shoot_secondary_full")]},
            "cedar":{"clips":[clip("cedar_rifle_stand_shoot_secondary2_full")]}
        }}).to_string()).unwrap();
        let archive = Archive::new(&meta, &[]).unwrap();
        for (bank, action, expected) in [
            (None, Action::FireSecondary, "elm_rifle_stand_shoot_secondary_full"),
            (None, Action::FireSecondary2, "elm_rifle_stand_shoot_secondary2_full"),
            (Some("birch"), Action::FireSecondary, "birch_rifle_stand_shoot_secondary_full"),
            (Some("birch"), Action::FireSecondary2, "elm_rifle_stand_shoot_secondary2_full"),
            (Some("cedar"), Action::FireSecondary2, "cedar_rifle_stand_shoot_secondary2_full"),
            (Some("cedar"), Action::FireSecondary, "elm_rifle_stand_shoot_secondary_full"),
        ] {
            let mut banks = vec!["elm_0".into(), "elm_1".into()];
            banks.extend(bank.map(str::to_owned));
            let c = Character::bind("guard", &Value::Null, &banks, &actor, &archive, &archive).unwrap();
            let tables = Tables::new(&c, &Value::Null, &Value::Null, &Value::Null).unwrap();
            for crouch in [false, true] {
                let state = State { action, crouch, alert: true, ..Default::default() };
                let row = tables.sample(&c, &state, 0.).action.unwrap();
                assert_eq!(row.base, c.named_clip(expected));
                assert_eq!(row.stood, crouch);
            }
        }
        // A rig with only one offhand clip mirrors it into the missing slot, and
        // grenades default their FireAnim slot to 1 while dispensers/detonators/remotes stay 0.
        let def = json::parse(r#"{"weapons":[
            {"base":"grenade","OffhandWeapon":1},
            {"base":"dispenser","OffhandWeapon":1},
            {"base":"detonator","OffhandWeapon":1},
            {"base":"remote","OffhandWeapon":1},
            {"base":"dispenser","OffhandWeapon":1,"FireAnim":1}
        ]}"#).unwrap();
        let single = Character::bind("guard", &def, &["elm_0".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&single, &def, &Value::Null, &Value::Null).unwrap();
        for action in [Action::FireSecondary, Action::FireSecondary2] {
            let row = tables.sample(&single, &State { action, ..Default::default() }, 0.).action.unwrap();
            assert_eq!(row.base, single.named_clip("elm_rifle_stand_shoot_secondary_full"));
        }
        assert_eq!(
            [0, 1, 2, 3, 4].map(|w| tables.fire_anim(w)),
            [1, 0, 0, 0, 1]
        );
    }

    #[test]
    fn award_and_starting_guns_keep_their_own_fire_rows_and_crouch_fallback() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let actor = build_actor(&json::parse(r#"{"bones":[],"parts":[]}"#).unwrap(), &[]).unwrap();
        let names = [
            "elm_rifle_stand_shoot_full",
            "elm_rifle_crouch_shoot_full",
            "elm_pistol_stand_shoot",
            "elm_pistol_crouch_shoot",
            "elm_bazooka_stand_shoot_full",
            "elm_tool_stand_shoot_upper",
        ];
        let clips = names.map(|name| j!({
            "crc": zero_hash::crc_hex(name), "frames": 16, "flags": 0, "offset": 0, "tracks": []
        }));
        let meta = json::parse(&j!({"fps": 30, "banks": {"elm": {"clips": clips}}}).to_string()).unwrap();
        let archive = Archive::new(&meta, &[]).unwrap();
        let def = json::parse(r#"{
            "weapons":[{"AnimationBank":"rifle","MaxPressedTime":3}, {"OffhandWeapon":1}],
            "awardWeapons":[{"AnimationBank":"pistol","ShotDelay":0.1}, {"AnimationBank":"bazooka"}]
        }"#).unwrap();
        let c = Character::bind("figure", &def, &["elm".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&c, &def, &Value::Null, &Value::Null).unwrap();
        for (weapon, crouch, index) in [(0, false, 0), (0, true, 1), (2, false, 2), (2, true, 3), (3, false, 4)] {
            let state = State { weapon, crouch, action: Action::Fire, alert: true, ..Default::default() };
            let row = tables.sample(&c, &state, 0.).action.unwrap();
            assert_eq!(row.base, c.named_clip(names[index]));
            assert!(!row.stood);
        }
        assert_eq!(tables.shot_delay(2), 0.1);
        // A smaller bank with only a standing upper-body shot and no rifle parent.
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"tool"}]}"#).unwrap();
        let meta = json::parse(&j!({"fps": 30, "banks": {"elm": {"clips": [clips[5]]}}}).to_string()).unwrap();
        let archive = Archive::new(&meta, &[]).unwrap();
        let c = Character::bind("figure", &def, &["elm".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&c, &def, &Value::Null, &Value::Null).unwrap();
        let state = State { crouch: true, action: Action::Fire, ..Default::default() };
        let row = tables.sample(&c, &state, 0.).action.unwrap();
        assert!(row.stood);
        assert_eq!(row.upper, c.named_clip(names[5]));
    }

    #[test]
    fn sprinting_suppresses_residual_fire_action_without_blocking_reload() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"torso","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bone = zero_hash::crc_hex("DummyRoot");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (name, dz) in [
            ("alder_rifle_stand_idle", 0.0f32),
            ("alder_rifle_stand_runforward", 0.4),
            ("alder_rifle_stand_sprint", 0.6),
            ("alder_rifle_stand_shoot", 0.0),
            ("alder_rifle_stand_reload", 0.0),
        ] {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": if dz > 0.0 { 1 } else { 0 },
                "offset": samples.len(),
                "frames": 2,
                "tracks": [bone]
            }));
            samples.extend([0f32, 0., 0., 1., 0., 1., 0.]);
            samples.extend([0f32, 0., 0., 1., 0., 1., dz]);
        }
        let meta = json::parse(&j!({"fps": 10, "banks": {"alder": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({ "MaxSpeed": 7.0, "weapons": [{ "AnimationBank": "rifle", "ReloadTime": 0.5 }] }).to_string()).unwrap();
        let machines = json::parse("{}").unwrap();
        let character = Character::bind("trooper", &def, &["alder".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &bfe_content::Value::Null, &machines).unwrap();

        // The tenth of a second of reload clip lasts the weapon's half-second reload.
        let reload = State { action: Action::Reload, elapsed: 0.25, ..Default::default() };
        assert!((tables.sample(&character, &reload, 0.).action_time - 0.05).abs() < 1e-9);
        assert_eq!(tables.action_duration(&character, 0, false, Action::Reload), 0.5);

        let running_fire = State {
            weapon: 0,
            velocity: [0., 0., 7.],
            action: Action::Fire,
            ..Default::default()
        };
        assert!(tables.sample(&character, &running_fire, 0.).action.is_some(), "firing while running plays shoot pose");

        let sprinting_fire = State {
            weapon: 0,
            sprint: true,
            velocity: [0., 0., 9.8],
            action: Action::Fire,
            ..Default::default()
        };
        assert!(tables.sample(&character, &sprinting_fire, 0.).action.is_none(), "sprinting must suppress residual shoot pose");

        let sprinting_reload = State {
            weapon: 0,
            sprint: true,
            velocity: [0., 0., 9.8],
            action: Action::Reload,
            ..Default::default()
        };
        assert!(tables.sample(&character, &sprinting_reload, 0.).action.is_some(), "sprinting must still allow reload pose");
    }

    #[test]
    fn combo_bindings_skip_missing_machines_and_null_clip_timing() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"torso","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bone = zero_hash::crc_hex("DummyRoot");
        let clip_name = "alder_melee_stand_idle";
        let clips = vec![j!({
            "crc": zero_hash::crc_hex(clip_name),
            "flags": 0,
            "offset": 0,
            "frames": 2,
            "tracks": [bone]
        })];
        let samples = [0f32, 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 0., 1., 0.];
        let meta = json::parse(&j!({"fps": 10, "banks": {"alder": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "MaxSpeed": 6.0,
                "weapons": [
                    {
                        "AnimationBank": "melee",
                        "comboBindings": [{
                            "combo": "claw_combo",
                            "mode": "melee",
                            "stateAnimations": {
                                "IDLE": [],
                                "ATTACK1": [{ "key": "Animation", "name": "stand_grab", "playback": "once" }]
                            },
                            "clipTiming": { "stand_grab": null }
                        }]
                    },
                    {
                        "AnimationBank": "melee",
                        "comboBindings": [{
                            "combo": "absent_combo",
                            "mode": "melee",
                            "missingMachine": true
                        }]
                    },
                    {
                        "AnimationBank": "melee",
                        "comboBindings": [
                            {
                                "combo": "absent_combo",
                                "mode": "melee",
                                "missingMachine": true
                            },
                            {
                                "combo": "claw_combo",
                                "mode": "melee",
                                "stateAnimations": {
                                    "IDLE": [],
                                    "ATTACK1": [{ "key": "Animation", "name": "stand_grab", "playback": "once" }]
                                },
                                "clipTiming": { "stand_grab": null }
                            }
                        ]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "claw_combo": {
                    "states": [
                        { "values": ["IDLE"], "children": [] },
                        { "values": ["ATTACK1"], "children": [{ "key": "Attack", "values": ["claw"] }] }
                    ],
                    "animations": []
                }
            })
            .to_string(),
        )
        .unwrap();
        let character =
            Character::bind("beast", &def, &["alder".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &bfe_content::Value::Null, &machines).unwrap();
        assert_eq!(tables.weapons.len(), 3);
        assert_eq!(tables.weapons[0].combo.len(), 2);
        assert!(tables.weapons[0].combo[1].0.base.is_none());
        assert!(tables.weapons[1].combo.is_empty());
        assert_eq!(
            tables.weapons[2].combo.len(),
            2,
            "client selects the first non-missing melee binding, matching simulation"
        );
    }

    #[test]
    fn alert_lateral_gait_keeps_lateral_stride_and_alert_aim_type() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let id = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
        let mesh = json::parse(
            &j!({
                "attach": "hp_weapons",
                "bones": [
                    {"name": "DummyRoot", "parent": -1, "local": id},
                    {"name": "bone_l_thigh", "parent": 0, "local": id},
                    {"name": "bone_r_thigh", "parent": 0, "local": id},
                    {"name": "bone_a_spine", "parent": 0, "local": id},
                    {"name": "bone_ribcage", "parent": 3, "local": id},
                    {"name": "bone_head", "parent": 4, "local": id},
                    {"name": "hp_weapons", "parent": 4, "local": id}
                ],
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root = zero_hash::crc_hex("DummyRoot");
        let thigh = zero_hash::crc_hex("bone_l_thigh");
        let spine = zero_hash::crc_hex("bone_a_spine");
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let mut samples = Vec::<f32>::new();
        let mut clips = Vec::new();
        let mut add_stride = |name: &str, dx: f32, dz: f32| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 1,
                "offset": samples.len(),
                "frames": 2,
                "tracks": [&root, &thigh]
            }));
            samples.extend([0., 0., 0., 1., 0., 0., 0.]);
            samples.extend([0., 0., 0., 1., dx, 0., dz]);
            samples.extend([0., 0., 0., 1., 0., 0., 0.]);
            samples.extend([q, 0., 0., q, 0., 0., 0.]);
        };
        add_stride("alder_rifle_stand_idle", 0.0, 0.0);
        add_stride("alder_rifle_stand_walkforward_full", 0.0, 0.4);
        add_stride("alder_rifle_stand_runforward_full", 0.0, 0.6);
        add_stride("alder_rifle_stand_walkleft_full", 0.4, 0.0);
        add_stride("alder_rifle_stand_walkright_full", -0.4, 0.0);
        add_stride("alder_rifle_crouch_walkleft_full", 0.3, 0.0);
        let mut add_upper = |name: &str| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 2,
                "tracks": [&spine]
            }));
            samples.extend([0., 0., 0., 1., 0., 0., 0.]);
            samples.extend([0., q, 0., q, 0., 0., 0.]);
        };
        add_upper("alder_rifle_standalert_walkleft_upper");

        let meta = json::parse(&j!({"fps": 10, "banks": {"alder": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({"MaxSpeed": 6.5, "MaxStrafeSpeed": 4.5, "weapons": [{"AnimationBank": "rifle"}]}).to_string()).unwrap();
        let sets = json::parse(
            &j!({"set": [
                {"values": ["stand_walkleft_lower"], "children": [{"key": "Loop", "values": [1.0]}]},
                {"values": ["stand_walkleft_upper"], "children": [{"key": "AimType", "values": ["Head"]}]},
                {"values": ["standalert_walkleft_upper"], "children": [{"key": "AimType", "values": ["Torso"]}]}
            ]})
            .to_string(),
        )
        .unwrap();
        let character = Character::bind("trooper", &def, &["alder".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &sets, &bfe_content::Value::Null).unwrap();

        let walk_left = character.named_clip("alder_rifle_stand_walkleft_full");
        let walk_right = character.named_clip("alder_rifle_stand_walkright_full");
        let alert_left = character.named_clip("alder_rifle_standalert_walkleft_upper");
        let crouch_left = character.named_clip("alder_rifle_crouch_walkleft_full");

        // Camera-relative lateral movement across arbitrary yaws uses the lateral stride with zero body turn,
        // both when walking slowly and at full strafe speed, and both relaxed and alert.
        for yaw in [0.0_f64, 1.2, -2.1] {
            let (sy, cy) = yaw.sin_cos();
            let left_dir = [cy, 0.0, -sy];
            let right_dir = [-cy, 0.0, sy];
            for speed in [2.0, 4.5] {
                let plain_l = tables.sample(
                    &character,
                    &State { yaw, velocity: left_dir.map(|v| v * speed), ..Default::default() },
                    0.,
                );
                assert_eq!(plain_l.motion.base, walk_left);
                assert!(plain_l.travel_yaw.abs() < 1e-9, "yaw={yaw} speed={speed}");

                let alert_l = tables.sample(
                    &character,
                    &State { yaw, alert: true, velocity: left_dir.map(|v| v * speed), ..Default::default() },
                    0.,
                );
                assert_eq!(alert_l.motion.lower, walk_left, "alert must keep lateral lower stride");
                assert_eq!(alert_l.motion.upper, alert_left, "alert must keep alert upper pose");
                assert!(alert_l.motion.inherited_gait);
                assert_eq!(alert_l.motion.aim_type, AimType::Torso);
                assert!(alert_l.travel_yaw.abs() < 1e-9, "alert lateral travel_yaw must stay zero");

                let alert_r = tables.sample(
                    &character,
                    &State { yaw, alert: true, velocity: right_dir.map(|v| v * speed), ..Default::default() },
                    0.,
                );
                assert_eq!(alert_r.motion.base, walk_right, "missing alert right falls back to plain lateral right");
                assert!(alert_r.travel_yaw.abs() < 1e-9);
            }
            let crouch_l = tables.sample(
                &character,
                &State { yaw, crouch: true, alert: true, velocity: left_dir.map(|v| v * 2.5), ..Default::default() },
                0.,
            );
            assert_eq!(crouch_l.motion.base, crouch_left, "crouched strafe keeps crouched lateral stride");
            assert!(crouch_l.travel_yaw.abs() < 1e-9);
        }
    }

    #[test]
    fn reload_playback_speed_matches_authored_reload_time_and_crouch_fallback() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let id = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
        let mesh = json::parse(
            &j!({
                "bones": [
                    {"name": "DummyRoot", "parent": -1, "local": id},
                    {"name": "bone_l_thigh", "parent": 0, "local": id},
                    {"name": "bone_r_thigh", "parent": 0, "local": id},
                    {"name": "bone_a_spine", "parent": 0, "local": id}
                ],
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let thigh = zero_hash::crc_hex("bone_l_thigh");
        let spine = zero_hash::crc_hex("bone_a_spine");
        let mut samples = Vec::<f32>::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, frames: usize, tracks: &[String]| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": frames,
                "tracks": tracks
            }));
            for _ in 0..(tracks.len() * frames) {
                samples.extend([0f32, 0., 0., 1., 0., 0., 0.]);
            }
        };
        // At 10 fps: 11 frames -> 1.0 s clip; 7 frames -> 0.6 s clip.
        add("alder_rifle_stand_idle", 2, &[thigh.clone(), spine.clone()]);
        add("alder_rifle_stand_reload", 11, &[thigh.clone(), spine.clone()]);
        add("alder_pistol_stand_reload", 7, std::slice::from_ref(&spine));

        let meta = json::parse(&j!({"fps": 10, "banks": {"alder": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "MaxSpeed": 6.0,
                "weapons": [
                    // Child property override (2.0) must override inherited parent property (0.4).
                    {"AnimationBank": "rifle", "properties": [["ReloadTime", "0.4"], ["ReloadTime", "2.0"]]},
                    {"AnimationBank": "rifle", "ReloadTime": 0.5},
                    // Pistol reload (0.6 s upper over 1.0 s rifle legs) scales to its own 0.6 s upper clip.
                    {"AnimationBank": "pistol", "ReloadTime": 1.8}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let character = Character::bind("trooper", &def, &["alder".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();

        // Slower than clip (2.0 s for 1.0 s clip -> 0.5x).
        assert_eq!(tables.action_duration(&character, 0, false, Action::Reload), 2.0);
        let slow = tables.sample(&character, &State { weapon: 0, action: Action::Reload, elapsed: 1.0, ..Default::default() }, 0.);
        assert!((slow.action_time - 0.5).abs() < 1e-9);
        assert!((tables.reload_rate(&character, 0, slow.action.unwrap()) - 0.5).abs() < 1e-9);

        // Faster than clip (0.5 s for 1.0 s clip -> 2.0x).
        assert_eq!(tables.action_duration(&character, 1, false, Action::Reload), 0.5);
        let fast = tables.sample(&character, &State { weapon: 1, action: Action::Reload, elapsed: 0.25, ..Default::default() }, 0.);
        assert!((fast.action_time - 0.5).abs() < 1e-9);
        assert!((tables.reload_rate(&character, 1, fast.action.unwrap()) - 2.0).abs() < 1e-9);

        // Inherited legs with different duration: pistol reload scales its own 0.6 s upper clip across 1.8 s.
        assert_eq!(tables.action_duration(&character, 2, false, Action::Reload), 1.8);
        let pistol = tables.sample(&character, &State { weapon: 2, action: Action::Reload, elapsed: 0.9, ..Default::default() }, 0.);
        assert!((pistol.action_time - 0.3).abs() < 1e-9);
        assert!((tables.reload_rate(&character, 2, pistol.action.unwrap()) - (0.6 / 1.8)).abs() < 1e-9);

        // Crouched reload without crouch_reload borrows stand_reload on upper body only (stood = true).
        let crouched = tables.sample(&character, &State { weapon: 0, crouch: true, action: Action::Reload, elapsed: 1.0, ..Default::default() }, 0.);
        let row = crouched.action.expect("crouched reload falls back to stand_reload");
        assert!(row.stood);
        assert!((crouched.action_time - 0.5).abs() < 1e-9);
        assert_eq!(tables.action_duration(&character, 0, true, Action::Reload), 2.0);
    }

    #[test]
    fn melee_hit_plays_full_authored_clip_and_fades_at_tail_while_ranged_stays_brief() {
        let (character, tables) = melee_fixture();
        // cedar_sabre_stand_hitfront has 4 frames at 10 fps = 0.3 s duration.
        assert!((tables.hit_duration(&character, 0, false, Some(Direction::Forward)) - 0.3).abs() < 1e-9);
        // Missing directional hit falls back to NeutralHit -> stand_hitfront (0.3 s).
        assert!((tables.hit_duration(&character, 0, false, Some(Direction::Left)) - 0.3).abs() < 1e-9);

        let melee_idle = State {
            weapon: 0,
            combo: Some(0),
            hit_elapsed: Some(0.15),
            melee_hit: true,
            impact: Some(Direction::Left),
            ..Default::default()
        };
        let mid = tables.sample(&character, &melee_idle, 0.).overlay.expect("active past 0.125 s");
        assert!((mid.2 - 1.0).abs() < 1e-12, "full weight before tail fade, got {}", mid.2);

        // Tail fade over last 0.1 s (from 0.2 to 0.3): halfway through tail is 0.5.
        let tail = tables
            .sample(&character, &State { hit_elapsed: Some(0.25), ..melee_idle }, 0.)
            .overlay
            .expect("active in tail fade");
        assert!((tail.2 - 0.5).abs() < 1e-9, "expected 0.5 tail fade, got {}", tail.2);
        assert!(
            tables.sample(&character, &State { hit_elapsed: Some(0.30), ..melee_idle }, 0.).overlay.is_none(),
            "ends cleanly at clip duration"
        );

        // Layered over an active combo swing, melee hit uses MELEE_HIT_COMBO_WEIGHT (0.75).
        let over_swing = tables
            .sample(&character, &State { combo: Some(1), anim_time: 0.1, hit_elapsed: Some(0.10), ..melee_idle }, 0.)
            .overlay
            .expect("melee hit over combo swing");
        assert!((over_swing.2 - MELEE_HIT_COMBO_WEIGHT).abs() < 1e-12);

        // Crouched melee hit borrowing stand_hitfront marks row.stood so legs stay crouched.
        let crouched = tables
            .sample(&character, &State { crouch: true, hit_elapsed: Some(0.05), ..melee_idle }, 0.)
            .overlay
            .expect("crouched melee hit");
        assert!(crouched.0.stood);
    }

    #[test]
    fn contact_clip_clears_loop_and_full_body_and_uses_deflect_animation_tuning() {
        use super::super::Archive;
        use bfe_content::{actor::build_actor, json};
        use serde_json::json as j;
        let mesh = json::parse(
            r#"{"bones":[{"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bone = zero_hash::crc_hex("root");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for name in ["cedar_sabre_stand_idle", "cedar_sabre_deflect_loop", "cedar_sabre_deflect_left"] {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 4,
                "tracks": [&bone]
            }));
            for _ in 0..4 {
                samples.extend([0f32, 0., 0., 1., 0., 1., 0.]);
            }
        }
        let meta = json::parse(
            &j!({"fps": 10, "banks": {"cedar": {"clips": clips}, "cedar_sabre": {"clips": []}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "weapons": [{
                    "AnimationBank": "sabre",
                    "comboBindings": [{
                        "combo": "guard1",
                        "bank": "cedar_sabre",
                        "mode": "melee",
                        "stateAnimations": {
                            "DEFLECT": [
                                {"key": "Animation", "name": "deflect_loop", "playback": "loop"},
                                {"key": "DeflectAnimation", "name": "deflect_left"}
                            ]
                        },
                        "clipTiming": {
                            "deflect_loop": {"bank": "cedar", "crc": zero_hash::crc_hex("cedar_sabre_deflect_loop"), "frames": 4, "fps": 10},
                            "deflect_left": {"bank": "cedar", "crc": zero_hash::crc_hex("cedar_sabre_deflect_left"), "frames": 4, "fps": 10}
                        }
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "guard1": {
                    "states": [{
                        "values": ["DEFLECT"],
                        "children": [{"key": "AnimatedMove", "values": [1.0]}]
                    }],
                    "animations": [
                        {"values": ["deflect_loop"], "children": [{"key": "BlendInTime", "values": [0.25]}]},
                        {"values": ["deflect_left"], "children": [{"key": "BlendInTime", "values": [0.04]}, {"key": "BlendOutTime", "values": [0.12]}]}
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();
        let character = Character::bind("duelist", &def, &["cedar".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&character, &def, &bfe_content::Value::Null, &machines).unwrap();
        let react_id = character.named_clip("cedar_sabre_deflect_left").unwrap();

        let idle_guard = tables.sample(&character, &State { combo: Some(0), ..Default::default() }, 0.);
        let guard_row = idle_guard.action.expect("guard loop row");
        assert!(guard_row.repeats && guard_row.full_body);
        assert!((guard_row.blend_in - 0.25).abs() < 1e-9);

        let blocked = tables.sample(
            &character,
            &State { combo: Some(0), contact_clip: Some(react_id), anim_time: 0.05, ..Default::default() },
            0.,
        );
        let react_row = blocked.action.expect("guard reaction row");
        assert_eq!(react_row.base, Some(react_id));
        assert!(!react_row.repeats, "reaction clip must not inherit looping from DEFLECT");
        assert!(!react_row.full_body, "reaction clip must not freeze legs when moving");
        assert!((react_row.blend_in - 0.04).abs() < 1e-9);
        assert!((react_row.blend_out - 0.12).abs() < 1e-9);
    }
}
