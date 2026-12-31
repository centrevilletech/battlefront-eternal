//! A borrowed presentation sample from a Battlefront II battle, shared by local and online play.

/// Previous and current fixed-tick observations of the same subject.
#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub previous: f32,
    pub current: f32,
}

impl Sample {
    pub fn at(self, fraction: f32) -> f32 {
        let fraction = if fraction.is_finite() {
            fraction.clamp(0., 1.)
        } else {
            0.
        };
        self.previous + (self.current - self.previous) * fraction
    }

    /// Interpolate a heading in radians across its wraparound.
    pub fn angle_at(self, fraction: f32) -> f32 {
        use std::f32::consts::{PI, TAU};
        let delta = (self.current - self.previous + PI).rem_euclid(TAU) - PI;
        Sample {
            previous: 0.,
            current: delta,
        }
        .at(fraction)
            + self.previous
    }

    pub const fn steady(value: f32) -> Self {
        Self {
            previous: value,
            current: value,
        }
    }
}

#[derive(serde::Deserialize, Clone, Copy, Debug, Default)]
pub struct Gauge {
    pub value: Sample,
    pub maximum: f32,
}

impl Gauge {
    pub fn fill(self, fraction: f32) -> f32 {
        if self.maximum > 0. {
            (self.value.at(fraction) / self.maximum).clamp(0., 1.)
        } else {
            0.
        }
    }
}

/// Coordinates in the map image or the drawing viewport, with (0,0) at top left.
pub type Point = [Sample; 2];

#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Subject {
    pub id: u32,
    pub generation: u32,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub enum Caption<'a> {
    /// A localization path or its eight-digit hexadecimal string ID.
    Key(&'a str),
    /// A player name or already localized authority text.
    Literal(&'a str),
}

#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    HeroAssault,
    SpaceAssault,
    /// Capture the Flag with one neutral flag.
    OneFlag,
    Other,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Winner(u8),
    Draw,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Spawn,
    Playing,
    Ended(Outcome),
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Trooper,
    RosterHero,
    AwardedHero,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seat {
    Pilot,
    Gunner,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    None,
    Acquiring,
    Locked,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    Weapon,
    Saber,
    Power,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    All,
    Team(u8),
    Player(u32),
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Team<'a> {
    pub id: u8,
    pub name: Caption<'a>,
    pub icon: &'a str,
    pub score: i32,
    pub target: Option<u32>,
    pub reinforcements: Option<i32>,
    pub show_score: bool,
    /// The team's bleed rate, in reinforcements a second (0 while it is not bleeding): its
    /// counter pulses once every 1 / rate seconds.
    #[serde(default)]
    pub bleed: f32,
}

impl Team<'_> {
    /// The figure beside the team's name on the game's statistics: its points in a mode that
    /// counts them, else its reinforcements.
    pub fn headline(&self) -> i32 {
        if self.show_score {
            self.score
        } else {
            self.reinforcements.unwrap_or(self.score)
        }
    }
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Slot<'a> {
    pub kind: SlotKind,
    pub name: Caption<'a>,
    pub icon: &'a str,
    /// Last change of equipment in this slot, in battle ticks.
    #[serde(default)]
    pub changed_at: Option<u32>,
    /// None for an unlimited weapon, saber or power.
    pub rounds: Option<u32>,
    pub reserve: Option<u32>,
    pub charge: Option<Gauge>,
    pub ready_at: Option<u32>,
    #[serde(default)]
    pub clip: Option<Gauge>,
    #[serde(default)]
    pub heat: Option<Gauge>,
    #[serde(default)]
    pub overheated: bool,
    #[serde(default)]
    pub refire: Option<Gauge>,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Body<'a> {
    pub subject: Subject,
    pub role: Role,
    pub health: Gauge,
    /// Energy against the class's capacity: below nought after an overdraw.
    pub stamina: Gauge,
    /// The overdraw latch: no energy is spent until the bar is back to the class's sprint
    /// threshold.
    #[serde(default)]
    pub exhausted: bool,
    pub blocking: bool,
    pub map: Point,
    pub yaw: Sample,
    /// Currently selected primary and secondary equipment.
    pub slots: [Option<Slot<'a>>; 2],
    pub reticle: &'a str,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
pub struct MapPose {
    pub map: Point,
    pub yaw: Sample,
    /// Half the chart's X and Z extents in metres, for a small map with the same scale
    /// on both axes. None keeps the authored crop.
    #[serde(default)]
    pub reach: Option<[f32; 2]>,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Vehicle<'a> {
    pub subject: Subject,
    pub seat: Seat,
    /// Position and heading of the occupied vehicle on the map.
    #[serde(default)]
    pub map_pose: Option<MapPose>,
    pub hull: Gauge,
    pub speed: Gauge,
    pub boost: Option<Gauge>,
    pub slots: [Option<Slot<'a>>; 2],
    /// A landing zone is in reach (landed, or flying over one): the take-off and landing hints.
    pub landing: Option<Caption<'a>>,
    /// Where a craft is in its flight (none for a ground hull that does not fly).
    #[serde(default)]
    pub flight: Flight,
    /// A ground hull's seat (hover, tread or walker): none for a Space craft.
    #[serde(skip)]
    pub ground: Option<GroundSeat<'a>>,
}

/// A craft's flight as the hints follow it: on its pad, lifting off or setting down, or flying.
#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flight {
    #[default]
    None,
    Landed,
    Lifting,
    Flying,
}

/// Who holds a seat, as the seating chart (`player1vehicleseating`) draws it.
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Occupant {
    Empty,
    /// The player himself.
    Own,
    /// Another player.
    Player,
    /// A bot.
    Ai,
}

/// One seat of a ground hull in the seating chart.
#[derive(Clone, Copy, Debug)]
pub struct SeatRow<'a> {
    /// The seat's position (`common.vehiclepositions.*`): what an empty seat reads.
    pub position: Caption<'a>,
    pub occupant: Occupant,
    /// The occupant's name (an empty seat shows its position instead).
    pub name: Caption<'a>,
}

/// What the 2005 game adds to a craft's instruments for a seat of a ground hull.
#[derive(Clone, Copy, Debug)]
pub struct GroundSeat<'a> {
    /// Every seat of the hull, seat 0 (the driver's) first.
    pub seats: &'a [SeatRow<'a>],
    /// The battle tick the player took this seat: the seating chart shows from it.
    pub seated_at: u32,
    /// The battle tick he entered the hull: the seat-change hint shows from it.
    pub boarded_at: u32,
    /// The seat's primary weapon reticle picture; empty for the definition's own shape.
    pub reticle: &'a str,
}

/// A launcher's lock on its way: the mark that closes on the target while the weapon homes in.
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Homing {
    /// Where the shot would meet the target, as a point of the whole window (0 to 1 across and
    /// down).
    pub at: [f32; 2],
    /// 0 when the weapon starts on the target, 1 once its lock is complete.
    pub progress: f32,
}

fn nobody<'a>() -> Caption<'a> {
    Caption::Literal("")
}

/// Which way a locked target lies from the view.
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Bearing {
    /// Right and down from the centre of the screen, in halves of its width and height. Past 1
    /// it is off the screen; behind the camera it keeps the side the target is on.
    pub at: [f32; 2],
    /// The cosine of the angle between the view and the target: not above 0 behind the camera.
    pub facing: f32,
    /// How far up the view the target lies: the cosine of its angle to straight up.
    pub rise: f32,
    /// Something stands between the view and the target.
    pub covered: bool,
}

impl Bearing {
    /// How far from the centre a lock's corners may go before the arrow at the edge takes over.
    const EDGE: f64 = 0.9;

    /// The arrow's place once the target is off the screen, by the 2005 game's rule: on the line
    /// to the target, at nine tenths of the way to the nearer edge. For a player who is not flying
    /// a craft, a target well to the side or behind is drawn towards the sides, not above or below.
    pub fn arrow(&self, craft: bool) -> Option<[f64; 2]> {
        let [x, mut y] = self.at.map(f64::from);
        let facing = f64::from(self.facing);
        if !craft && facing < 0.2 && y.abs() > 0.3 * x.abs() {
            let level = 0.3 * x.abs();
            let kept = level + (y.abs() - level) * (facing / 0.2).max(0.);
            y = kept.copysign(y);
        }
        let reach = x.abs().max(y.abs());
        if facing > 0. && reach <= Self::EDGE {
            return None;
        }
        // Dead behind, with no side to point to.
        if reach < 1e-6 {
            return Some([0., Self::EDGE]);
        }
        Some([x, y].map(|v| v * Self::EDGE / reach))
    }
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Target<'a> {
    pub subject: Subject,
    pub team: u8,
    pub name: Caption<'a>,
    pub health: Option<Gauge>,
    pub lock: Lock,
    pub progress: Gauge,
    /// Projected left, top, right, bottom in viewport fractions. None behind the camera.
    pub bracket: Option<[Sample; 4]>,
    /// How far the target is from the camera (metres): the lock's corners stand closer around a far one.
    #[serde(default)]
    pub range: f32,
    /// Which way the target lies from the view, on or off the screen. None in a headset, whose
    /// corners follow the target's own bounds.
    #[serde(default)]
    pub bearing: Option<Bearing>,
    /// A soldier, hero or droideka: its lock marks grow with their own, much shorter distances.
    #[serde(default)]
    pub person: bool,
    /// Who sits in a locked craft, under its name (empty when nobody does).
    #[serde(default = "nobody")]
    pub pilot: Caption<'a>,
    /// How far a locked target is from the player (metres), for the lock panel.
    #[serde(default)]
    pub distance: Option<f32>,
    /// The locked target lies well above (true) or below (false) the player.
    #[serde(default)]
    pub above: Option<bool>,
    /// The locked target carries a flag.
    #[serde(default)]
    pub flag: bool,
    /// The target's shield is up: the bar gives the shield, with the game's "Shield" line under it.
    #[serde(default)]
    pub shielded: bool,
    /// How the target's team stands to the player's, by the mission's alliances: an allied
    /// locals team is Friendly though its number differs. None where the producer does not
    /// know it, and the bar then falls back to comparing team numbers.
    #[serde(default)]
    pub relation: AimRelation,
    /// None while the reticle holds the target; once it has left, the panel's opacity as it
    /// fades out (1 to 0).
    #[serde(default)]
    pub fading: Option<f32>,
}


impl Default for Target<'_> {
    fn default() -> Self {
        Self {
            subject: Subject::default(),
            team: 0,
            name: nobody(),
            health: None,
            lock: Lock::None,
            progress: Gauge::default(),
            bracket: None,
            range: 0.,
            bearing: None,
            person: false,
            pilot: nobody(),
            distance: None,
            above: None,
            flag: false,
            shielded: false,
            relation: AimRelation::None,
            fading: None,
        }
    }
}
#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Contact<'a> {
    /// Battlefield heading for an up-pointing icon. Other symbols stay upright.
    #[serde(default)]
    pub yaw: Option<Sample>,
    #[serde(default)]
    pub post_number: Option<u32>,
    /// Team currently taking this post, while its icon pulses toward their colour.
    #[serde(default)]
    pub post_attacker: Option<u8>,
    #[serde(default = "contact_scale")]
    pub icon_scale: f32,
    pub subject: Subject,
    pub team: u8,
    pub map: Point,
    pub icon: &'a str,
}

fn contact_scale() -> f32 {
    1.
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct System<'a> {
    pub subject: Subject,
    pub team: u8,
    pub name: Caption<'a>,
    /// The picture of its mark in the Space Assault group.
    pub icon: &'a str,
    pub hull: Gauge,
    pub shield: Option<Gauge>,
    pub destroyed: bool,
    /// Where the mission puts its mark on its team's ship picture (fractions across and down).
    #[serde(default)]
    pub hud: [f32; 2],
    /// Whether the mission shows its mark (a linked system's other parts show none).
    #[serde(default)]
    pub marker: bool,
    /// Its team's ship picture and the shield picture drawn over it.
    #[serde(default)]
    pub ship: &'a str,
    #[serde(default)]
    pub shield_art: &'a str,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Objective<'a> {
    pub id: u32,
    pub audience: Audience,
    pub text: Caption<'a>,
    pub complete: bool,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Timer<'a> {
    pub name: Caption<'a>,
    pub audience: Audience,
    pub due: u32,
}

/// The countdown to the end of a match one side is about to win, as the player's side sees it.
#[derive(serde::Deserialize, Clone, Copy, Debug)]
pub struct EndTimer {
    /// Whether the player's side is the one about to win.
    pub victory: bool,
    pub due: u32,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub enum Message<'a> {
    Notice(Caption<'a>),
    Kill {
        killer: &'a str,
        victim: &'a str,
        weapon: &'a str,
        /// Display name supplied by the weapon definition when the language lacks its key.
        #[serde(default)]
        weapon_name: Option<&'a str>,
    },
    /// A chat line received online: listed with the kill messages in Classic, as the 2005
    /// game does, and apart from them in Enhanced. A line
    /// without a sender is the server's own.
    Chat {
        sender: Option<&'a str>,
        text: &'a str,
    },
}

/// How long a line stays in the message list (the definition's `DisplayTime`, 15 s), in
/// battle ticks. A line's `until_tick` is the tick it joined the list plus this.
pub const MESSAGE_TICKS: u32 = 15 * 60;
/// How long past its `until_tick` a line can still be wanted by the list, which fades it out
/// and then moves the other lines up.
pub const MESSAGE_LEAVING_TICKS: u32 = 2 * 60;

/// The line a player is typing, as the 2005 game shows it along the top of the screen.
#[derive(Clone, Copy, Debug)]
pub struct ChatEntry<'a> {
    pub team: bool,
    pub draft: &'a str,
    /// The blinking cursor is lit.
    pub cursor: bool,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Event<'a> {
    pub sequence: u32,
    pub until_tick: u32,
    pub audience: Audience,
    pub message: Message<'a>,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct ScoreRow<'a> {
    pub player: u32,
    pub team: u8,
    pub name: &'a str,
    pub score: i32,
    /// Net kills as shown on the boards, including the penalty for friendly fire.
    pub kills: i32,
    pub deaths: u32,
    pub assists: u32,
    pub ping: Option<u16>,
}

/// Stock 2005 Team Stats row order: Player Points descending, kills descending,
/// deaths ascending, local player ahead of tied bots, then slot ascending.
pub fn compare_score_rows(
    a: &ScoreRow<'_>,
    b: &ScoreRow<'_>,
    local: u32,
) -> std::cmp::Ordering {
    b.score
        .cmp(&a.score)
        .then_with(|| b.kills.cmp(&a.kills))
        .then_with(|| a.deaths.cmp(&b.deaths))
        .then_with(|| (b.player == local).cmp(&(a.player == local)))
        .then_with(|| a.player.cmp(&b.player))
}

#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AimRelation {
    #[default]
    None,
    Neutral,
    Friendly,
    Enemy,
}

#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitMarker {
    /// Relation at impact, independent of what the crosshair is over now.
    #[serde(default)]
    pub relation: AimRelation,
    pub tick: u32,
    pub critical: bool,
}

#[derive(serde::Deserialize, Clone, Copy, Debug)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Aim<'a> {
    /// Projected reticle position in viewport fractions `(0..1, 0..1)` with `(0, 0)` at top-left.
    pub position: Option<[f32; 2]>,
    pub visible: bool,
    pub relation: AimRelation,
    pub hit: Option<HitMarker>,
    pub scope: Option<&'a str>,
}

impl Default for Aim<'_> {
    fn default() -> Self {
        Self {
            position: None,
            visible: true,
            relation: AimRelation::None,
            hit: None,
            scope: None,
        }
    }
}

/// A Capture the Flag flag as the HUD shows it.
#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Flag<'a> {
    /// The team it belongs to (0: a one-flag game's neutral flag).
    pub team: u8,
    /// Where it is on the small map.
    pub map: Point,
    /// Its carrier's team, while somebody carries it.
    pub carrier_team: Option<u8>,
    /// The player himself carries it.
    pub carried_by_player: bool,
    /// Lying where a carrier fell.
    pub dropped: bool,
    /// Its class's small-map picture (empty for none) and size.
    pub icon: &'a str,
    pub icon_scale: f32,
    /// Projected viewport position [0..1, 0..1] for the on-screen world marker above a
    /// carrier's head or dropped flag (none when behind the camera or off screen).
    #[serde(default)]
    pub screen: Option<[f32; 2]>,
    /// Camera distance in metres to the flag's 3D marker anchor.
    #[serde(default)]
    pub screen_distance: f32,
    /// Seconds remaining until a dropped flag returns home (none when not dropped or infinite).
    #[serde(default)]
    pub home_in: Option<f32>,
    /// The player carries this neutral flag and the mission marks where he scores with it:
    /// `screen`, `screen_distance` and `bearing` are that zone's.
    #[serde(default)]
    pub goal: bool,
    /// Which way the scoring zone lies from the view (none in a headset, which has no edge
    /// to point from).
    #[serde(default)]
    pub bearing: Option<Bearing>,
}

/// A small-map marker the mission script set, as the player's team sees it.
#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(bound(deserialize = "'de: 'a"))]
pub struct Marker<'a> {
    pub map: Point,
    /// Its picture in the HUD's art.
    pub icon: &'a str,
    /// Its size as the script set it (its scale times 0.3).
    pub size: f32,
    pub color: [f32; 4],
    /// The zone where the player scores with the flag he carries: out of the small map's range
    /// it rests on the rim.
    #[serde(default)]
    pub goal: bool,
}

/// The game's flag marks for one team: how many flags are in each state the HUD shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlagCounts {
    /// Flags that threaten the team: its own flag carried, or a neutral flag an enemy carries.
    pub friend_carried: u32,
    /// Flags that serve it: an enemy flag carried, or a neutral flag a friend carries.
    pub enemy_carried: u32,
    /// Its own flags lying where a carrier fell.
    pub friend_dropped: u32,
    /// Enemy and neutral flags lying where a carrier fell.
    pub enemy_dropped: u32,
    /// The player carries a flag.
    pub player_carried: bool,
}

impl FlagCounts {
    /// Count `flags` for the player of `team` as the game's HUD does.
    pub fn of(flags: &[Flag<'_>], team: u8) -> Self {
        // A team is a friend to itself, neutral to team 0 and an enemy to the others.
        let relation = |other: u8| if other == team { 1 } else if other == 0 { 0 } else { -1 };
        let mut counts = Self::default();
        for f in flags {
            let own = relation(f.team);
            match f.carrier_team {
                None if f.dropped => {
                    if own >= 1 { counts.friend_dropped += 1 } else { counts.enemy_dropped += 1 }
                }
                None => {}
                Some(carrier) => {
                    counts.player_carried |= f.carried_by_player;
                    let threat = own >= 1 || (own == 0 && relation(carrier) < 1);
                    if threat { counts.friend_carried += 1 } else { counts.enemy_carried += 1 }
                }
            }
        }
        counts
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BattleView<'a> {
    pub tick: u32,
    pub phase: Phase,
    pub mode: Mode,
    pub player: u32,
    pub team: u8,
    pub map_name: Caption<'a>,
    pub map_image: &'a str,
    pub teams: [Team<'a>; 2],
    pub body: Option<Body<'a>>,
    /// Tick of the soldier's health sample when it can lag behind the battle clock.
    pub health_tick: Option<u32>,
    /// Tick of the latest confirmed damage to this soldier life, independent of the aim reticle.
    pub hurt_at: Option<u32>,
    pub vehicle: Option<Vehicle<'a>>,
    pub aim: Aim<'a>,
    /// What the reticle is on: the panel at the top centre.
    pub target: Option<Target<'a>>,
    /// The target the player has locked, wherever it is: its corners or edge arrow, and in the air
    /// the panel at the lower right.
    pub locked: Option<Target<'a>>,
    /// The seat's two weapons' homing marks, for launchers on a locked target.
    pub homing: [Option<Homing>; 2],
    /// A homing missile is after the player's craft or gun: how far away it is, in metres.
    pub missile: Option<f32>,
    pub contacts: &'a [Contact<'a>],
    pub systems: &'a [System<'a>],
    pub objectives: &'a [Objective<'a>],
    pub timers: &'a [Timer<'a>],
    pub end_timer: Option<EndTimer>,
    pub events: &'a [Event<'a>],
    pub scores: &'a [ScoreRow<'a>],
    /// What the player controls is outside the battlefield: his leaving countdown runs.
    pub leaving: bool,
    /// Capture the Flag: the battle's flags (none in other modes).
    pub flags: &'a [Flag<'a>],
    /// The mission script's small-map markers the player's team sees.
    pub markers: &'a [Marker<'a>],
    /// The hero offered to the player, while the offer is open.
    pub hero_offer: Option<HeroOffer<'a>>,
    /// The names drawn over other players (Show Player Names, online).
    pub names: &'a [NameTag<'a>],
    /// The on-foot boarding tooltip when a vehicle or turret with a free seat is in reach.
    pub enter_prompt: Option<Caption<'a>>,
    /// The capture icon of the command post the player stands in on foot while his team does not hold it.
    pub capture: Option<Capture>,
    /// The control hint on the tooltip strip (its slot in [`super::tips::DEFS`]) and its opacity.
    pub tooltip: Option<(usize, f32)>,
    /// The jetpack of the player's class, on foot.
    pub jet: Option<JetFuel>,
}

/// A jetpack as the HUD shows it: the fuel left (0 to 1) and the least fuel its class needs to
/// start (`JetFuelMinBorder`, 0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JetFuel {
    pub fuel: f32,
    pub threshold: f32,
}

/// The game's capture icon for the command post the player stands in on foot while his team does not
/// hold it: the post picture grey from its top down to `share`, below that in `team`'s colour (0:
/// grey). An owned post drains its owner's colour as it is neutralised; a neutral post fills from the
/// bottom in the colour of the team taking it. While another team (`contested`) also stands in a
/// neutral post, its colour takes the grey part every other half second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Capture {
    pub share: f32,
    pub team: u8,
    pub contested: Option<u8>,
}

pub use bfe_render::interface::NameTag;

/// The game's fade of a name by its distance from the camera: whole to `near` metres, then
/// 335 - 4 x the whole metres in 255ths (gone from 84 m). The program's `near` is 20 m, 350 m
/// over some craft (soldiers in seats have no name here).
pub fn name_alpha(distance: f64, near: f64) -> f32 {
    if distance <= near {
        return 1.;
    }
    let level = 335 - 4 * (distance.min(1000.) as i32);
    level.clamp(0, 255) as f32 / 255.
}

/// The game's hero offer to the player: the hero's name and the seconds left to take it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeroOffer<'a> {
    pub hero: &'a str,
    pub seconds: f32,
}

impl Audience {
    pub fn includes(self, player: u32, team: u8) -> bool {
        match self {
            Self::All => true,
            Self::Team(id) => team == id,
            Self::Player(id) => player == id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_between_ticks_without_changing_the_observation() {
        let energy = Gauge {
            value: Sample {
                previous: -3.,
                current: 9.,
            },
            maximum: 12.,
        };
        assert_eq!(energy.fill(0.), 0.);
        assert_eq!(energy.fill(0.5), 0.25);
        assert_eq!(energy.fill(4.), 0.75);
        assert_eq!(energy.value.current, 9.);
        assert!(!Audience::Player(15).includes(14, 15));
        assert!(Audience::Team(15).includes(14, 15));
    }

    #[test]
    fn flag_marks_count_threats_and_gains_for_the_players_team() {
        let flag = |team, carrier_team, dropped| Flag { team, carrier_team, dropped, ..Flag::default() };
        // Team 5's own flag carried off, the other team's flag lying out, a neutral flag a friend carries.
        let flags = [flag(5, Some(9), false), flag(9, None, true), flag(0, Some(5), false)];
        assert_eq!(FlagCounts::of(&flags, 5), FlagCounts { friend_carried: 1, enemy_carried: 1, enemy_dropped: 1, ..FlagCounts::default() });
        // The same flags as team 9 sees them.
        assert_eq!(FlagCounts::of(&flags, 9), FlagCounts { enemy_carried: 1, friend_dropped: 1, friend_carried: 1, ..FlagCounts::default() });
        let mine = [Flag { carried_by_player: true, ..flag(9, Some(5), false) }, flag(0, None, false)];
        assert_eq!(FlagCounts::of(&mine, 5), FlagCounts { enemy_carried: 1, player_carried: true, ..FlagCounts::default() });
    }

    #[test]
    fn score_rows_sort_by_points_kills_deaths_local_and_slot() {
        let row = |player, score, kills, deaths| ScoreRow {
            player,
            team: 3,
            name: "Row",
            score,
            kills,
            deaths,
            assists: 0,
            ping: None,
        };
        let mut rows = [
            row(1, 10, 4, 2),
            row(2, 10, 4, 2),
            row(3, 10, 4, 1),
            row(4, 10, 5, 8),
            row(5, 14, 1, 9),
            row(0, 10, 4, 2),
            row(6, 10, -1, 0),
            row(7, 10, 0, 1),
        ];
        rows.sort_unstable_by(|a, b| compare_score_rows(a, b, 2));
        let slots: Vec<u32> = rows.iter().map(|r| r.player).collect();
        assert_eq!(slots, [5, 4, 3, 2, 0, 1, 7, 6]);
    }
}
