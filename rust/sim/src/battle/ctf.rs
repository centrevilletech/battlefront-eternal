//! Capture the Flag as the 2005 game runs it natively: flags lie at home, a
//! soldier on foot takes one by walking onto it, carries it, drops it where he
//! falls, and a dropped flag goes home when its timer runs out or a script
//! sends it home. Named regions report who walks into them while a script
//! keeps them active. Scoring and victory belong to the mode scripts, which
//! listen for these events.
use super::regions::{build_region, in_region};
use super::rules::events::{Event, FlagChange};
use crate::gen::{Built, Character, RegionDesc};
use crate::store::Ref;
use three::Vector3;

/// A dropped flag without a home region goes home after this long (one with a
/// home region after its class's `LifeSpan`).
pub const DROPPED_RETURN: f64 = 60.0;
/// How far above its fallen carrier a dropped flag comes to rest.
pub const DROP_RAISE: f64 = 1.0;
/// A one-flag game sends its flag home when one carrier has held it this long.
pub const ONE_FLAG_HOLD: f64 = 180.0;
/// How near (across the ground) a soldier must come to a lying flag to take it.
pub const PICKUP_REACH: f64 = 1.5;
/// How far above a lying flag a soldier may stand and still take it.
pub const PICKUP_HEIGHT: f64 = 2.0;
/// How far above a soldier's feet a lying flag may hang and still be taken: the
/// flag is an icon a soldier runs through, so its lower edge (0.54 m below its
/// point) need only meet the top of his standing body (2.05 m above his feet).
pub const PICKUP_ABOVE: f64 = 2.59;

/// The flag game a mode script asks for (`SetFlagGameplayType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gameplay {
    #[default]
    None,
    Campaign,
    OneFlag,
    TwoFlag,
}

impl Gameplay {
    pub fn parse(name: &[u8]) -> Self {
        if name.eq_ignore_ascii_case(b"1flag") {
            Gameplay::OneFlag
        } else if name.eq_ignore_ascii_case(b"2flag") {
            Gameplay::TwoFlag
        } else if name.eq_ignore_ascii_case(b"campaign") {
            Gameplay::Campaign
        } else {
            Gameplay::None
        }
    }
}

/// A named world region a script can watch.
pub struct Region {
    pub name: String,
    /// Where it stands (its transform's translation, or its centre).
    pub centre: [f64; 3],
    built: Built,
    active: bool,
    inside: Vec<Ref<Character>>,
}

/// A flag as its map places it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlagHome {
    pub name: String,
    pub team: f64,
    pub home: [f64; 3],
    /// Its class's `LifeSpan`: how long it lies dropped when it has a home region
    /// (none given: it lies until something else sends it home).
    pub life_span: Option<f64>,
    /// Its class's small-map picture and size (`MapTexture`, `MapScale`).
    pub map_icon: Option<String>,
    pub map_scale: Option<f64>,
    /// Its class's models lying and carried (`GeometryName`, `CarriedGeometryName`).
    pub geometry: Option<String>,
    pub carried_geometry: Option<String>,
    /// How far the map places it above its stand (the flag base under it; 0 without one).
    pub stand_rise: f64,
}

/// How far across the ground a flag base may stand from its flag and still be its stand.
pub const STAND_REACH: f64 = 2.5;
/// How high most maps hang a flag over its stand (Mos Eisley, Geonosis, Kashyyyk: 1.0 to 1.1 m).
pub const STAND_HANG: f64 = 1.0;

/// One flag of the battle.
pub struct Flag {
    /// A mission can remove a placed flag without renumbering the other script handles.
    pub(crate) removed: bool,
    pub name: String,
    pub team: f64,
    home: [f64; 3],
    pub position: [f64; 3],
    pub carrier: Option<Ref<Character>>,
    /// Lying where a carrier fell.
    pub dropped: bool,
    /// Seconds until a dropped flag goes home (infinite when it never does).
    pub dropped_left: f64,
    /// Seconds a one-flag carrier may still hold it (infinite otherwise).
    pub hold_left: f64,
    /// Whether the flag's own team may take it (`AllowTeamPickup`).
    pub allow_team_pickup: bool,
    pub home_region: Option<u32>,
    life_span: Option<f64>,
    /// Its small-map picture and size, from its class.
    pub map_icon: Option<std::sync::Arc<str>>,
    pub map_scale: Option<f64>,
    /// Its models lying and carried: its class's, or what a script set.
    pub geometry: Option<std::sync::Arc<str>>,
    pub carried_geometry: Option<std::sync::Arc<str>>,
    /// How far it hangs above its stand at home (see [`FlagHome::stand_rise`]).
    stand_rise: f64,
}

impl Flag {
    pub fn at_home(&self) -> bool {
        self.carrier.is_none() && !self.dropped
    }

    /// Where it lies when it is home.
    pub fn home(&self) -> [f64; 3] {
        self.home
    }
}

/// One flag as a HUD shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FlagSight {
    /// The team it belongs to (0: a one-flag game's neutral flag).
    pub team: u8,
    pub position: [f64; 3],
    /// Who carries it: his place in the battle's character list, and his team.
    pub carrier: Option<(usize, u8)>,
    /// Lying where a carrier fell.
    pub dropped: bool,
    /// Seconds until a dropped flag goes home by itself.
    pub home_in: Option<f64>,
    /// Its small-map picture and size, from its class.
    pub map_icon: Option<std::sync::Arc<str>>,
    pub map_scale: Option<f64>,
    /// The model it shows now: lying (at home or dropped) or carried.
    pub geometry: Option<std::sync::Arc<str>>,
}

/// Where a character is: on his feet, at a craft's controls or seat, or at a gun
/// that is not a craft (a turret).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Seat {
    #[default]
    Foot,
    Craft,
    Turret,
}

/// What the flags and regions need to know of one character this tick.
#[derive(Clone, Copy, Debug)]
pub struct Walker {
    pub character: Ref<Character>,
    pub team: f64,
    /// His own place, or his craft's while he sits in one.
    pub position: [f64; 3],
    pub alive: bool,
    /// Held by something (a grip, a throw): he can take nothing.
    pub held: bool,
    pub seat: Seat,
    /// A flag carried or dropped here must go home from a landing region.
    pub landing: bool,
    /// How near across the ground (or, in a craft, in any direction) he must come to a
    /// lying flag to take it: [`PICKUP_REACH`], plus his craft's bound radius in one.
    pub reach: f64,
}

impl Walker {
    /// Where the flag will be after this step, before any return or pickup.
    pub(super) fn flag_position(&self) -> [f64; 3] {
        let [x, y, z] = self.position;
        if self.alive { self.position } else { [x, y + DROP_RAISE, z] }
    }
}

/// The battle's flags and watchable regions.
#[derive(Default)]
pub struct Ctf {
    pub regions: Vec<Region>,
    /// Short names available to Enhanced scripts, until first requested.
    aliases: Vec<Region>,
    pub flags: Vec<Flag>,
    pub gameplay: Gameplay,
    /// A space battle: a craft takes a flag by touching it.
    pub space: bool,
    pub(crate) report_leaves: bool,
    /// Everyone as the last tick saw them, for the scripts' questions about a character.
    walkers: Vec<Walker>,
}

fn v3(p: [f64; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

impl Ctf {
    /// Regions by name, flags as placed.
    pub fn new(regions: Vec<(String, RegionDesc)>, flags: Vec<FlagHome>) -> Self {
        let regions = regions
            .into_iter()
            .map(|(name, desc)| {
                let centre = match (&desc.matrix, &desc.center) {
                    (Some(m), _) if m.len() >= 16 => [m[12], m[13], m[14]],
                    (_, Some(c)) if c.len() >= 3 => [c[0], c[1], c[2]],
                    _ => [0.0; 3],
                };
                Region { name, centre, built: build_region(&desc), active: false, inside: Vec::new() }
            })
            .collect();
        let flags = flags
            .into_iter()
            .map(|f| Flag {
                removed: false,
                name: f.name,
                team: f.team,
                home: f.home,
                position: f.home,
                carrier: None,
                dropped: false,
                dropped_left: f64::INFINITY,
                hold_left: f64::INFINITY,
                allow_team_pickup: true,
                home_region: None,
                life_span: f.life_span,
                map_icon: f.map_icon.map(std::sync::Arc::from),
                map_scale: f.map_scale,
                geometry: f.geometry.map(std::sync::Arc::from),
                carried_geometry: f.carried_geometry.map(std::sync::Arc::from),
                stand_rise: f.stand_rise.max(0.0),
            })
            .collect();
        Ctf { regions, flags, ..Default::default() }
    }

    /// A character as the last tick saw him.
    pub fn walker(&self, character: Ref<Character>) -> Option<&Walker> {
        self.walkers.iter().find(|w| w.character == character)
    }

    /// Whether a character stands in a region (`IsCharacterInRegion`).
    pub fn character_in(&self, character: Ref<Character>, region: u32) -> bool {
        self.walker(character).is_some_and(|w| w.alive && self.contains(region, w.position))
    }

    /// Whether a character may deliver a flag now (`CanCharacterInteractWithFlag`):
    /// alive and not at a turret; a craft is no bar.
    pub fn can_take_flags(&self, character: Ref<Character>) -> bool {
        self.walker(character).is_some_and(|w| w.alive && w.seat != Seat::Turret)
    }

    /// Whether a character may pick a lying flag up: a soldier of one of the two
    /// armies, alive, not held, not at a turret, on foot except in a space battle
    /// (where a craft takes it), and not already carrying one. A map's locals (its
    /// third and later teams, such as Mos Eisley's Jawas) never take a flag: the
    /// flag game is played between the two armies, and a local holding one would
    /// keep it from them for the rest of the battle.
    fn may_pick_up(&self, w: &Walker) -> bool {
        (w.team == 1.0 || w.team == 2.0)
            && w.alive && !w.held && (w.seat == Seat::Foot || (self.space && w.seat == Seat::Craft))
            && self.carried_by(w.character).is_none()
    }

    pub(crate) fn digest_into(&self, h: &mut crate::battle::script::state::MissionDigest) {
        h.field(&(self.gameplay, self.space));
        for f in &self.flags {
            if f.removed { h.field(&f.name); continue; }
            h.field(&(f.team, f.position, f.carrier, f.dropped, f.dropped_left, f.hold_left, f.allow_team_pickup, f.home_region));
            h.field(&(&f.geometry, &f.carried_geometry));
        }
        for r in &self.regions {
            h.field(&(r.active, &r.inside));
        }
    }

    /// A region by its name, ignoring ASCII case.
    pub fn region(&self, name: &[u8]) -> Option<u32> {
        self.regions.iter().position(|r| r.name.as_bytes().eq_ignore_ascii_case(name)).map(|i| i as u32)
    }

    /// Some flag scripts omit the mode prefix, even before setting the flag
    /// gameplay type. Only offer unambiguous names from the selected mode.
    pub(crate) fn prepare_short_names(&mut self, mode: &str) -> &[Region] {
        let prefix = match mode {
            "ctf" => "2flag",
            "1flag" => "1flag",
            _ => return &[],
        };
        let mut counts = std::collections::BTreeMap::new();
        for r in &self.regions {
            *counts.entry(r.name.to_ascii_lowercase()).or_insert(0) += 1;
        }
        for r in &self.regions {
            let Some((tag, name)) = r.name.split_once('_') else { continue };
            if !tag.eq_ignore_ascii_case(prefix) || name.is_empty()
                || counts[&r.name.to_ascii_lowercase()] != 1 || counts.contains_key(&name.to_ascii_lowercase()) {
                continue;
            }
            self.aliases.push(Region {
                name: name.into(), centre: r.centre, built: r.built.clone(), active: false, inside: Vec::new(),
            });
        }
        self.regions.reserve(self.aliases.len());
        &self.aliases
    }

    /// A listener may compare GetRegionName with its own spelling. Give a
    /// requested short name its own handle, leaving authored handles intact.
    pub(crate) fn script_region(&mut self, name: &[u8]) -> Option<u32> {
        if let Some(index) = self.region(name) { return Some(index); }
        let i = self.aliases.iter().position(|r| r.name.as_bytes().eq_ignore_ascii_case(name))?;
        self.regions.push(self.aliases.swap_remove(i));
        Some((self.regions.len() - 1) as u32)
    }

    /// A flag by its name, ignoring ASCII case.
    pub fn flag(&self, name: &[u8]) -> Option<u32> {
        self.flags.iter().position(|f| !f.removed && f.name.as_bytes().eq_ignore_ascii_case(name)).map(|i| i as u32)
    }

    /// Watch a region (or stop): a region activated again reports everyone in it anew.
    pub fn set_region_active(&mut self, region: u32, active: bool) -> bool {
        let Some(r) = self.regions.get_mut(region as usize) else { return false };
        r.active = active;
        r.inside.clear();
        true
    }

    pub fn region_active(&self, region: u32) -> bool {
        self.regions.get(region as usize).is_some_and(|r| r.active)
    }

    pub fn contains(&self, region: u32, point: [f64; 3]) -> bool {
        self.regions.get(region as usize).is_some_and(|r| in_region(&r.built, &v3(point)))
    }

    /// A space mission can mark a building inside the scoring area. Use that
    /// area's centre only when a single active region outside home contains it.
    pub(super) fn marked_gate(&self, position: [f64; 3]) -> Option<[f64; 3]> {
        let [flag] = self.flags.as_slice() else { return None };
        if flag.removed { return None; }
        let mut gates = self.regions.iter().enumerate().filter(|(i, region)| {
            region.active && Some(*i as u32) != flag.home_region && self.contains(*i as u32, position)
        });
        let (_, gate) = gates.next()?;
        gates.next().is_none().then_some(gate.centre)
    }

    /// The flag a character carries.
    pub fn carried_by(&self, character: Ref<Character>) -> Option<u32> {
        self.flags.iter().position(|f| f.carrier == Some(character)).map(|i| i as u32)
    }

    /// Send a flag home (its timer ran out, a script killed it, its carrier is gone).
    pub fn reset(&mut self, flag: u32, events: &mut Vec<Event>) -> bool {
        let Some(f) = self.flags.get_mut(flag as usize) else { return false };
        f.carrier = None;
        f.position = f.home;
        f.dropped = false;
        f.dropped_left = f64::INFINITY;
        f.hold_left = f64::INFINITY;
        events.push(Event::FlagChanged { flag, change: FlagChange::Reset });
        true
    }

    /// One battle tick: carriers carry, fall or run out of time, lying flags
    /// count down or are taken, then active regions report who came in.
    /// Return a flag brought into a hangar before anyone can take it there.
    pub fn step(&mut self, dt: f64, walkers: &[Walker], events: &mut Vec<Event>) {
        self.walkers.clear();
        self.walkers.extend_from_slice(walkers);
        for index in 0..self.flags.len() {
            let flag = &mut self.flags[index];
            if let Some(carrier) = flag.carrier {
                let walker = walkers.iter().find(|w| w.character == carrier);
                match walker {
                    None => {
                        self.reset(index as u32, events);
                    }
                    Some(w) if !w.alive => {
                        flag.carrier = None;
                        flag.position = w.flag_position();
                        flag.dropped = true;
                        flag.dropped_left = match flag.home_region {
                            Some(_) => flag.life_span.unwrap_or(f64::INFINITY),
                            None => DROPPED_RETURN,
                        };
                        flag.hold_left = f64::INFINITY;
                        events.push(Event::FlagChanged { flag: index as u32, change: FlagChange::Dropped(carrier) });
                    }
                    Some(w) => {
                        flag.position = w.position;
                        if self.gameplay == Gameplay::OneFlag {
                            flag.hold_left -= dt;
                            if flag.hold_left <= 0.0 {
                                self.reset(index as u32, events);
                            }
                        }
                    }
                }
                if walker.is_some_and(|w| w.landing) && !self.flags[index].at_home() {
                    self.reset(index as u32, events);
                }
            } else if flag.dropped && flag.dropped_left != f64::INFINITY {
                flag.dropped_left -= dt;
                if flag.dropped_left <= 0.0 {
                    self.reset(index as u32, events);
                }
            }
        }
        for index in 0..self.flags.len() {
            if self.flags[index].removed || self.flags[index].carrier.is_some() {
                continue;
            }
            let flag = &self.flags[index];
            // At home a flag is taken as though it hung no higher over its stand than most maps hang one.
            let lower = if flag.at_home() { (flag.stand_rise - STAND_HANG).max(0.0) } else { 0.0 };
            let taker = walkers
                .iter()
                .filter(|w| self.may_pick_up(w))
                .filter(|w| flag.team == 0.0 || w.team != flag.team || flag.allow_team_pickup)
                .filter_map(|w| {
                    let d = [0, 1, 2].map(|i| w.position[i] - flag.position[i]);
                    let across = d[0].hypot(d[2]);
                    let near = match w.seat {
                        Seat::Craft => across.hypot(d[1]),
                        _ if (-PICKUP_ABOVE..=PICKUP_HEIGHT).contains(&(d[1] + lower)) => across,
                        _ => return None,
                    };
                    (near <= w.reach).then_some((w, near))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(w, _)| w.character);
            if let Some(character) = taker {
                let one_flag = self.gameplay == Gameplay::OneFlag;
                let flag = &mut self.flags[index];
                flag.carrier = Some(character);
                flag.dropped = false;
                flag.dropped_left = f64::INFINITY;
                flag.hold_left = if one_flag { ONE_FLAG_HOLD } else { f64::INFINITY };
                events.push(Event::FlagChanged { flag: index as u32, change: FlagChange::PickedUp(character) });
            }
        }
        for index in 0..self.regions.len() {
            let region = &mut self.regions[index];
            if !region.active {
                continue;
            }
            region.inside.retain(|c| {
                let Some(w) = walkers.iter().find(|w| w.character == *c && w.alive) else { return false };
                let inside = in_region(&region.built, &v3(w.position));
                if !inside && self.report_leaves {
                    events.push(Event::RegionLeft { region: index as u32, character: *c });
                }
                inside
            });
            for w in walkers {
                if w.alive && !region.inside.contains(&w.character) && in_region(&region.built, &v3(w.position)) {
                    region.inside.push(w.character);
                    events.push(Event::RegionEntered { region: index as u32, character: w.character });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::RegionType;

    fn walker(slot: u32, team: f64, at: [f64; 3]) -> Walker {
        Walker { character: Ref::new(slot, 1), team, position: at, alive: true, held: false, seat: Seat::Foot, landing: false, reach: PICKUP_REACH }
    }

    fn sphere(at: [f64; 3], r: f64) -> RegionDesc {
        RegionDesc { r#type: RegionType::Sphere, matrix: None, center: Some(at.to_vec()), size: vec![r, 0.0, 0.0] }
    }

    fn field() -> Ctf {
        Ctf::new(
            vec![("goal_a".into(), sphere([40.0, 0.0, 0.0], 3.0)), ("home_b".into(), sphere([-40.0, 0.0, 0.0], 3.0))],
            vec![FlagHome { name: "banner".into(), team: 2.0, home: [-40.0, 0.0, 0.0], life_span: Some(9.0), ..Default::default() }],
        )
    }

    #[test]
    fn a_marked_building_identifies_only_a_single_active_flag_gate_outside_home() {
        let mut ctf = field();
        let at = [41., 0., 0.];
        assert_eq!(ctf.marked_gate(at), None);
        ctf.set_region_active(0, true);
        assert_eq!(ctf.marked_gate(at), Some([40., 0., 0.]));
        assert_eq!(ctf.marked_gate([45., 0., 0.]), None);
        ctf.flags[0].home_region = Some(0);
        assert_eq!(ctf.marked_gate(at), None);
        let mut overlap = Ctf::new(
            vec![("left".into(), sphere([40., 0., 0.], 3.)), ("right".into(), sphere([42., 0., 0.], 3.))],
            vec![FlagHome::default()],
        );
        overlap.set_region_active(0, true);
        overlap.set_region_active(1, true);
        assert_eq!(overlap.marked_gate(at), None);
    }

    #[test]
    fn a_soldier_on_foot_takes_a_lying_enemy_flag_but_its_own_team_only_when_allowed() {
        let mut ctf = field();
        ctf.flags[0].allow_team_pickup = false;
        let mut events = Vec::new();
        let friend = walker(1, 2.0, [-40.5, 0.0, 0.0]);
        ctf.step(0.1, &[friend], &mut events);
        assert!(ctf.flags[0].carrier.is_none() && events.is_empty());
        let mut seated = walker(2, 1.0, [-40.0, 0.5, 0.2]);
        seated.seat = Seat::Craft;
        ctf.step(0.1, &[friend, seated], &mut events);
        assert!(ctf.flags[0].carrier.is_none());
        let foe = walker(3, 1.0, [-40.0, 1.0, 1.2]);
        ctf.step(0.1, &[friend, seated, foe], &mut events);
        assert_eq!(ctf.flags[0].carrier, Some(foe.character));
        assert_eq!(events, vec![Event::FlagChanged { flag: 0, change: FlagChange::PickedUp(foe.character) }]);
    }

    #[test]
    fn a_local_walking_over_a_lying_flag_does_not_take_it_in_either_flag_game() {
        for gameplay in [Gameplay::TwoFlag, Gameplay::OneFlag] {
            for (team, home) in [(2.0, [-40.0, 0.0, 0.0]), (0.0, [0.0, 0.0, 0.0])] {
                let mut ctf = Ctf::new(vec![], vec![FlagHome { name: "banner".into(), team, home, ..Default::default() }]);
                ctf.gameplay = gameplay;
                ctf.flags[0].allow_team_pickup = true;
                let mut events = Vec::new();
                // A Jawa (team 3) and a team 4 local stand on the flag, at home and dropped.
                let jawa = walker(1, 3.0, home);
                let other = walker(2, 4.0, [home[0] + 0.5, home[1], home[2]]);
                ctf.step(0.1, &[jawa, other], &mut events);
                assert!(ctf.flags[0].carrier.is_none() && events.is_empty(), "{gameplay:?}, flag team {team}: a local took it at home");
                ctf.flags[0].dropped = true;
                ctf.flags[0].dropped_left = 30.0;
                ctf.step(0.1, &[jawa, other], &mut events);
                assert!(ctf.flags[0].carrier.is_none() && events.is_empty(), "{gameplay:?}, flag team {team}: a local took it dropped");
                // A soldier of the army it is not his own flag for still takes it where the locals stand.
                let soldier = walker(3, 1.0, [home[0], home[1], home[2] + 1.0]);
                ctf.step(0.1, &[jawa, other, soldier], &mut events);
                assert_eq!(ctf.flags[0].carrier, Some(soldier.character), "{gameplay:?}, flag team {team}");
            }
        }
    }

    #[test]
    fn a_soldier_takes_a_flag_hanging_over_his_head_that_his_body_reaches() {
        let mut ctf = field();
        let mut events = Vec::new();
        // The banner's point stands 2.3 m above the floor the soldier stands on.
        ctf.flags[0].position = [-40.0, 2.3, 0.0];
        let tall = walker(7, 1.0, [-40.0, -0.4, 0.3]);
        ctf.step(0.1, &[tall], &mut events);
        assert!(ctf.flags[0].carrier.is_none(), "2.7 m over his feet: out of reach");
        let under = walker(8, 1.0, [-40.3, 0.0, 0.2]);
        ctf.step(0.1, &[tall, under], &mut events);
        assert_eq!(ctf.flags[0].carrier, Some(under.character), "2.3 m over his feet: his body runs through it");
    }

    #[test]
    fn at_home_a_flag_hanging_over_its_stand_is_taken_from_the_stand() {
        // The map places the banner 3.5 m above its flag base (a stand on the floor at y 0).
        let mut ctf = Ctf::new(
            vec![],
            vec![FlagHome { name: "banner".into(), team: 2.0, home: [-40.0, 3.5, 0.0], stand_rise: 3.5, ..Default::default() }],
        );
        let mut events = Vec::new();
        // Counted as hanging 1 m over the stand: a soldier on a floor 2 m below the stand's is out of reach.
        let low = walker(7, 1.0, [-40.0, -2.0, 0.3]);
        ctf.step(0.1, &[low], &mut events);
        assert!(ctf.flags[0].carrier.is_none(), "below the stand's floor: out of reach");
        let at_stand = walker(8, 1.0, [-40.3, 0.0, 0.2]);
        ctf.step(0.1, &[low, at_stand], &mut events);
        assert_eq!(ctf.flags[0].carrier, Some(at_stand.character), "at the stand he takes it");
        // Dropped at the same height away from home, it hangs out of his reach.
        ctf.step(0.1, &[Walker { alive: false, ..at_stand }], &mut events);
        ctf.flags[0].position = [-40.0, 3.5, 0.0];
        let under = walker(9, 1.0, [-40.0, 0.0, 0.0]);
        ctf.step(0.1, &[under], &mut events);
        assert!(ctf.flags[0].dropped && ctf.flags[0].carrier.is_none(), "a dropped flag has no stand");
    }

    #[test]
    fn in_space_a_craft_takes_a_flag_it_touches_and_a_turret_never_does() {
        let mut ctf = field();
        let mut events = Vec::new();
        let craft = |slot, at: [f64; 3], seat| Walker { seat, reach: PICKUP_REACH + 6.0, ..walker(slot, 1.0, at) };
        // 7 m above the flag: out of a soldier's reach, inside the craft's.
        let fighter = craft(4, [-40.0, 7.0, 0.0], Seat::Craft);
        let gun = craft(5, [-40.0, 1.0, 0.0], Seat::Turret);
        ctf.step(0.1, &[fighter, gun], &mut events);
        assert!(ctf.flags[0].carrier.is_none(), "a craft takes nothing outside a space battle");
        assert!(ctf.can_take_flags(fighter.character) && !ctf.can_take_flags(gun.character));
        ctf.space = true;
        ctf.step(0.1, &[gun], &mut events);
        assert!(ctf.flags[0].carrier.is_none(), "never from a turret");
        let far = craft(6, [-40.0, 7.6, 0.0], Seat::Craft);
        ctf.step(0.1, &[gun, far], &mut events);
        assert!(ctf.flags[0].carrier.is_none(), "touching means within the craft's reach");
        ctf.step(0.1, &[gun, far, fighter], &mut events);
        assert_eq!(ctf.flags[0].carrier, Some(fighter.character));
        ctf.step(0.1, &[fighter], &mut events);
        assert_eq!(ctf.flags[0].position, [-40.0, 7.0, 0.0], "the flag rides with the craft");
    }

    #[test]
    fn a_space_flag_stays_with_the_landing_pilot_until_lost_and_can_be_recovered() {
        let mut ctf = field();
        ctf.space = true;
        ctf.gameplay = Gameplay::OneFlag;
        ctf.flags[0].team = 0.0;
        let mut events = Vec::new();
        let mut pilot = Walker {
            seat: Seat::Craft, reach: PICKUP_REACH + 6.0, ..walker(4, 1.0, [-40.0, 7.0, 0.0])
        };
        let mut other = walker(5, 2.0, [0.0; 3]);
        let mut step = |ctf: &mut Ctf, pilot, other| ctf.step(0.5, &[pilot, other], &mut events);
        step(&mut ctf, pilot, other);
        pilot.position = [0.0, 1.0, 0.0];
        step(&mut ctf, pilot, other);
        assert_eq!(ctf.flags[0].position, pilot.position);
        assert_eq!(ctf.flags[0].carrier, Some(pilot.character), "no pickup under a live carrier");

        pilot = walker(4, 1.0, [8.0, 0.0, 0.0]);
        step(&mut ctf, pilot, other);
        assert_eq!(ctf.flags[0].position, pilot.position);
        assert_eq!(ctf.flags[0].hold_left, ONE_FLAG_HOLD - 1.0, "leaving does not restart the hold");
        pilot.alive = false;
        step(&mut ctf, pilot, other);
        assert_eq!(ctf.flags[0].position, [8.0, DROP_RAISE, 0.0]);
        assert_eq!(ctf.flags[0].dropped_left, DROPPED_RETURN);
        other.position = pilot.position;
        step(&mut ctf, pilot, other);
        assert_eq!(ctf.flags[0].carrier, Some(other.character));
        assert!(!ctf.flags[0].dropped);
        assert_eq!(ctf.flags[0].hold_left, ONE_FLAG_HOLD);
    }

    #[test]
    fn a_flag_brought_into_a_hangar_goes_home_whether_its_carrier_lives_or_falls_there() {
        for (alive, seat, dt) in [(true, Seat::Craft, 0.1), (true, Seat::Foot, 0.1), (false, Seat::Foot, 0.1), (true, Seat::Craft, ONE_FLAG_HOLD)] {
            let mut ctf = field();
            (ctf.space, ctf.gameplay) = (true, Gameplay::OneFlag);
            let home = ctf.flags[0].home();
            let mut events = Vec::new();
            let mut pilot = Walker { seat: Seat::Craft, ..walker(4, 1.0, home) };
            ctf.step(0.1, &[pilot], &mut events);
            pilot.position = [0.0, 1.0, 0.0];
            ctf.step(0.1, &[pilot], &mut events);
            assert_eq!(ctf.flags[0].carrier, Some(pilot.character));
            events.clear();
            // Even if the hold runs out on entry, there is only one return.
            ctf.step(dt, &[Walker { alive, seat, landing: true, ..pilot }], &mut events);
            assert!(ctf.flags[0].at_home() && ctf.flags[0].position == home, "alive {alive}, {seat:?}");
            assert_eq!((ctf.flags[0].dropped_left, ctf.flags[0].hold_left), (f64::INFINITY, f64::INFINITY));
            let reset = Event::FlagChanged { flag: 0, change: FlagChange::Reset };
            let dropped = Event::FlagChanged { flag: 0, change: FlagChange::Dropped(pilot.character) };
            assert_eq!(events, if alive { vec![reset] } else { vec![dropped, reset] });
            // The next soldier takes it from its home.
            let other = Walker { seat: Seat::Craft, ..walker(5, 1.0, home) };
            ctf.step(0.1, &[other], &mut events);
            assert_eq!(ctf.flags[0].carrier, Some(other.character));
        }
    }

    #[test]
    fn both_flags_can_return_and_be_taken_again_in_one_tick() {
        let homes = [[-40.0, 0.0, 0.0], [40.0, 0.0, 0.0]];
        let mut ctf = Ctf::new(Vec::new(), vec![
            FlagHome { team: 1.0, home: homes[0], ..Default::default() },
            FlagHome { team: 2.0, home: homes[1], ..Default::default() },
        ]);
        (ctf.space, ctf.gameplay) = (true, Gameplay::TwoFlag);
        let mut events = Vec::new();
        let a = walker(1, 2.0, homes[0]);
        let b = walker(2, 1.0, homes[1]);
        ctf.step(0.1, &[a, b], &mut events);
        let next = [walker(3, 2.0, homes[0]), walker(4, 1.0, homes[1])];
        let bay = |w| Walker { landing: true, position: [0.0; 3], ..w };
        events.clear();
        ctf.step(0.1, &[bay(a), bay(b), next[0], next[1]], &mut events);
        assert_eq!(events.len(), 4);
        for (i, who) in next.iter().enumerate() {
            assert_eq!(events[i], Event::FlagChanged { flag: i as u32, change: FlagChange::Reset });
            assert_eq!(events[i + 2], Event::FlagChanged { flag: i as u32, change: FlagChange::PickedUp(who.character) });
            assert_eq!(ctf.flags[i].carrier, Some(who.character));
        }
    }

    #[test]
    fn a_flag_drops_above_where_its_carrier_falls_and_without_a_home_region_goes_home_after_sixty_seconds() {
        let mut ctf = field();
        let mut events = Vec::new();
        let mut foe = walker(3, 1.0, [-40.0, 0.0, 0.0]);
        ctf.step(0.1, &[foe], &mut events);
        foe.position = [0.0, 0.0, 5.0];
        ctf.step(0.1, &[foe], &mut events);
        assert_eq!(ctf.flags[0].position, [0.0, 0.0, 5.0]);
        foe.alive = false;
        events.clear();
        ctf.step(0.1, &[foe], &mut events);
        assert_eq!(events, vec![Event::FlagChanged { flag: 0, change: FlagChange::Dropped(foe.character) }]);
        assert_eq!((ctf.flags[0].position, ctf.flags[0].dropped_left), ([0.0, DROP_RAISE, 5.0], DROPPED_RETURN));
        events.clear();
        for _ in 0..119 {
            ctf.step(0.5, &[foe], &mut events);
        }
        assert!(events.is_empty() && !ctf.flags[0].at_home());
        ctf.step(0.5, &[foe], &mut events);
        assert_eq!(events, vec![Event::FlagChanged { flag: 0, change: FlagChange::Reset }]);
        assert!(ctf.flags[0].at_home() && ctf.flags[0].position == [-40.0, 0.0, 0.0]);
    }

    #[test]
    fn a_flag_with_a_home_region_lies_dropped_for_its_class_life_span_or_until_sent_home() {
        let mut ctf = field();
        ctf.flags[0].home_region = ctf.region(b"home_b");
        let mut events = Vec::new();
        let mut foe = walker(3, 1.0, [-40.0, 0.0, 0.0]);
        ctf.step(0.5, &[foe], &mut events);
        foe.position = [0.0, 0.0, 5.0];
        ctf.step(0.5, &[foe], &mut events);
        foe.alive = false;
        ctf.step(0.5, &[foe], &mut events);
        assert_eq!(ctf.flags[0].dropped_left, 9.0);
        events.clear();
        for _ in 0..17 {
            ctf.step(0.5, &[foe], &mut events);
        }
        assert!(events.is_empty() && ctf.flags[0].dropped);
        ctf.step(0.5, &[foe], &mut events);
        assert_eq!(events, vec![Event::FlagChanged { flag: 0, change: FlagChange::Reset }]);
        // A class without a life span: the flag lies until a script sends it home.
        let mut ctf = field();
        ctf.flags[0].home_region = ctf.region(b"home_b");
        ctf.flags[0].life_span = None;
        let mut foe = walker(3, 1.0, [-40.0, 0.0, 0.0]);
        ctf.step(0.5, &[foe], &mut events);
        foe.position = [0.0, 0.0, 5.0];
        foe.alive = false;
        ctf.step(0.5, &[foe], &mut events);
        events.clear();
        for _ in 0..1000 {
            ctf.step(0.5, &[foe], &mut events);
        }
        assert!(events.is_empty() && ctf.flags[0].dropped);
        assert!(ctf.reset(0, &mut events) && ctf.flags[0].at_home());
    }

    #[test]
    fn a_one_flag_carrier_loses_the_flag_after_holding_it_three_minutes_and_a_vanished_carrier_resets_it() {
        let mut ctf = field();
        ctf.gameplay = Gameplay::OneFlag;
        ctf.flags[0].team = 0.0;
        let mut events = Vec::new();
        let runner = walker(4, 2.0, [-40.0, 0.0, 0.0]);
        ctf.step(1.0, &[runner], &mut events);
        assert_eq!(ctf.flags[0].hold_left, ONE_FLAG_HOLD);
        events.clear();
        for _ in 0..179 {
            ctf.step(1.0, &[runner], &mut events);
        }
        assert!(events.is_empty());
        ctf.step(1.0, &[runner], &mut events);
        assert_eq!(events[0], Event::FlagChanged { flag: 0, change: FlagChange::Reset });
        // He stands on the home spot, so he takes it straight back.
        assert_eq!(ctf.flags[0].carrier, Some(runner.character));
        events.clear();
        ctf.step(1.0, &[], &mut events);
        assert_eq!(events, vec![Event::FlagChanged { flag: 0, change: FlagChange::Reset }]);
    }

    #[test]
    fn a_watched_exit_requires_a_living_character_crossing_the_boundary() {
        let mut ctf = field();
        ctf.report_leaves = true;
        let goal = ctf.region(b"goal_a").unwrap();
        ctf.set_region_active(goal, true);
        let mut events = Vec::new();
        let mut one = walker(5, 1.0, [40.0, 0.0, 1.0]);
        let mut two = walker(6, 1.0, one.position);
        ctf.step(0.1, &[one, two], &mut events);
        assert_eq!(events.len(), 2);
        events.clear();
        one.position = [10.0, 0.0, 0.0];
        two.alive = false;
        ctf.step(0.1, &[one, two], &mut events);
        ctf.step(0.1, &[one, two], &mut events);
        assert_eq!(events, vec![Event::RegionLeft { region: goal, character: one.character }]);
    }

    #[test]
    fn an_active_region_reports_each_soldier_once_on_entering_and_again_after_reactivation() {
        let mut ctf = field();
        let goal = ctf.region(b"GOAL_A").unwrap();
        let mut events = Vec::new();
        let mut w = walker(5, 1.0, [40.0, 0.0, 1.0]);
        ctf.step(0.1, &[w], &mut events);
        assert!(events.is_empty(), "inactive regions report nothing");
        ctf.set_region_active(goal, true);
        ctf.step(0.1, &[w], &mut events);
        ctf.step(0.1, &[w], &mut events);
        assert_eq!(events, vec![Event::RegionEntered { region: goal, character: w.character }]);
        w.position = [10.0, 0.0, 0.0];
        ctf.step(0.1, &[w], &mut events);
        w.position = [41.0, 0.0, 0.0];
        ctf.step(0.1, &[w], &mut events);
        assert_eq!(events.len(), 2);
        ctf.set_region_active(goal, false);
        ctf.set_region_active(goal, true);
        ctf.step(0.1, &[w], &mut events);
        assert_eq!(events.len(), 3);
    }
}
