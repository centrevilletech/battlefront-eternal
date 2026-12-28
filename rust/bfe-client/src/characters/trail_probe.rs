//! The slash of a hero's saber in a real battle: whether the trail is drawn on a swing, on a strike at a parked
//! vehicle, and on a throw out and back, from the prepared model with its own mounts and blades.
//!
//! BFE_SWBF2_PREPARED=<root>/swbf2/.content cargo test -p bfe-client --lib slash_shows -- --ignored --nocapture
use super::{probe, BladeShown};
use crate::generated_input::{ClientAction, ClientHeld};
use bfe_sim::units::infantry::contact::{Cause, LifeId, Outcome};
use bfe_sim::battle::rules::hero_award::{HeroAssign, HeroSettings, HeroUnlock};
use bfe_sim::world::{admit::mission::{MissionPreferences, MissionSelection}, owner::World};

/// A battle with one hero on foot and everyone who draws him.
pub(crate) trait Stage {
    /// One tick with the hero's keys, and his first blade as each viewer draws it.
    fn step(&mut self, held: u32, actions: u32) -> Vec<Option<BladeShown>>;
    fn world<T>(&mut self, read: impl FnOnce(&mut World) -> T) -> T;
    /// The hero's slot in the battle.
    fn hero(&self) -> u32;
    /// Asks for the player's next life as `class`.
    fn deploy(&mut self, class: &str);
}

/// The player takes his team's hero when it is offered, and comes back as him. Returns the hero's class.
fn take_hero(stage: &mut impl Stage, player: &str) -> String {
    let mut hero = None;
    for tick in 0..3600 {
        stage.step(0, 0);
        let (offered, life) = stage.world(|w| {
            let Some(place) = w.probe_place_named(player) else { return (None, None) };
            let mut offers = Vec::new();
            w.hero_offers(&mut offers);
            let offer = offers.into_iter().find(|o| o.place == place);
            if offer.as_ref().is_some_and(|o| !o.taken) { assert!(w.accept_hero_offer(place)); }
            (offer.map(|o| o.class), w.probe_soldier(place).filter(|s| s.alive).map(|s| s.class))
        });
        if let Some(class) = offered {
            if tick % 30 == 0 { stage.deploy(&class); }
            hero = Some(class);
        } else if let Some(class) = life.filter(|class| hero.as_ref() == Some(class)) {
            for _ in 0..60 { stage.step(0, 0); }
            return class;
        }
    }
    panic!("{player} never came as the hero {hero:?}");
}

/// What one viewer drew of one take.
#[derive(Clone, Copy, Debug, Default)]
struct Drawn {
    /// Frames with the blade in an attack or in flight, and how many of them drew its trail.
    active: u32,
    trails: u32,
}

/// The blade's contacts with vehicles and buildings: in the hand, on the way out, on the way back.
type Bodies = [u32; 3];

fn take<S: Stage>(stage: &mut S, at: [f64; 3], yaw: f64, keys: &[(u32, ClientHeld)], flying: bool) -> (Vec<Drawn>, Bodies) {
    let hero = stage.hero();
    for tick in 0..90 {
        // He stands there before he settles, with no push of an earlier take left.
        if tick < 30 { stage.world(|w| w.probe_stand(hero, at, yaw, 0, Some(1e5))); }
        stage.step(0, 0);
    }
    let mut cursor = stage.world(|w| w.infantry_contacts().map_or(0, |c| c.latest));
    let (mut drawn, mut bodies) = (Vec::new(), Bodies::default());
    for tick in 0..130 {
        let held = keys.iter().filter(|(at, _)| (*at..*at + 3).contains(&tick)).fold(0, |held, (_, key)| held | 1 << *key as u8);
        let seen = stage.step(held, 0);
        drawn.resize(seen.len(), Drawn::default());
        for (out, blade) in drawn.iter_mut().zip(seen) {
            let Some(blade) = blade.filter(|b| if flying { b.flying } else { b.attacking && !b.flying }) else { continue };
            out.active += 1;
            out.trails += u32::from(blade.trail.is_some_and(|reach| reach > 0.05));
        }
        stage.world(|w| for c in w.infantry_contacts().unwrap().since(cursor) {
            cursor = c.sequence;
            let kind = match c.cause { Cause::Saber { .. } => 0, Cause::Throw { returning, .. } => 1 + usize::from(returning), _ => continue };
            if c.outcome == Outcome::Hit && c.target == LifeId::default() && c.source.is_some_and(|s| s.slot == hero) { bodies[kind] += 1; }
        });
    }
    (drawn, bodies)
}

/// The attack's frames draw the trail, but for the first ones, which have nothing behind them yet.
fn assert_drawn(case: &str, drawn: &[Drawn], least: u32) {
    println!("SLASH {case}: {drawn:?}");
    for d in drawn {
        assert!(d.active >= least && 4 * d.trails >= 3 * d.active, "{case}: {drawn:?}");
    }
}

/// The hero swings and throws in the open and at parked vehicles, and each viewer draws the slash each time.
pub(crate) fn the_slash_shows(place: &str, player: &str, stage: &mut impl Stage) {
    const SWINGS: [(u32, ClientHeld); 3] = [(0, ClientHeld::Primary), (17, ClientHeld::Primary), (34, ClientHeld::Primary)];
    const THROW: [(u32, ClientHeld); 1] = [(0, ClientHeld::Secondary)];
    let name = format!("{place} {}", take_hero(stage, player));
    let hero = stage.hero();
    let home = stage.world(|w| w.probe_feet(hero)).unwrap();
    let (drawn, _) = take(stage, home, 0., &SWINGS, false);
    assert_drawn(&format!("{name}, swing"), &drawn, 15);
    // His second weapon may not be the throw yet, and a wall near him cuts a throw short.
    let mut thrown = Vec::new();
    for turn in 0..8 {
        thrown = take(stage, home, f64::from(turn) * std::f64::consts::FRAC_PI_4, &THROW, true).0;
        if thrown.iter().all(|d| d.active >= 15) { break; }
        if thrown.iter().all(|d| d.active == 0) { stage.step(0, 1 << ClientAction::NextSecondary as u8); }
    }
    assert_drawn(&format!("{name}, throw"), &thrown, 15);
    let mut hulls = Vec::new();
    stage.world(|w| w.vehicle_positions(|slot, class, alive, at, _| if alive { hulls.push((slot, String::from_utf16_lossy(class), at)); }));
    // A throw from too near is over before the hero's own client hears of it.
    for (case, keys, far, least) in [("swing", &SWINGS[..], [1.5, 2.5, 3.5, 4.5], 15), ("throw", &THROW[..], [11., 9.5, 8., 6.5], 4)] {
        let spots = far.into_iter().flat_map(|far| (0..4).map(move |side| (far, f64::from(side) * std::f64::consts::FRAC_PI_2)));
        let met = hulls.iter().flat_map(|h| spots.clone().map(move |s| (h, s))).find_map(|((slot, class, at), (far, yaw))| {
            let feet = [at[0] - far * yaw.sin(), at[1] + 0.1, at[2] - far * yaw.cos()];
            let (drawn, bodies) = take(stage, feet, yaw, keys, case == "throw");
            (bodies.iter().sum::<u32>() > 0).then(|| (format!("{name}, {case} at {class} {slot} from {far} m, contacts {bodies:?}"), drawn))
        });
        let (told, drawn) = met.unwrap_or_else(|| panic!("{name}: no {case} reached a vehicle"));
        assert_drawn(&told, &drawn, least);
    }
}

impl Stage for probe::Battle {
    fn step(&mut self, held: u32, actions: u32) -> Vec<Option<BladeShown>> {
        self.step(held, actions).unwrap();
        let own = (self.receiver.own.id as u32, self.receiver.own.generation as u32);
        // Classic's shorter trail last: Enhanced keeps every frame Classic has.
        [true, false].map(|enhanced| self.characters.blade_shown(own, enhanced)).to_vec()
    }
    fn world<T>(&mut self, read: impl FnOnce(&mut World) -> T) -> T { self.world.owned(read).unwrap() }
    fn hero(&self) -> u32 { self.receiver.own.id as u32 }
    fn deploy(&mut self, class: &str) { self.rt.spawn_human(self.receiver.own.team, class, "").unwrap(); }
}

#[test]
#[ignore = "needs prepared 2005 content (BFE_SWBF2_PREPARED)"]
fn slash_shows_offline() {
    for side in ["all", "imp"] {
        let selection = MissionSelection { family: bfe_family::GameFamily::Swbf2, map: "hot1".into(), mode: "con".into(), era: "gcw".into(), seed: 5 };
        // The hero is his after a second of battle.
        let heroes = HeroSettings { unlock: HeroUnlock::Seconds(1), assign: HeroAssign::Best, respawn: None };
        let preferences = MissionPreferences { bots_per_team: Some(0), direct_spawn: true, heroes: Some(heroes), ..Default::default() };
        let mut battle = probe::open_in(selection, side.into(), None, preferences).unwrap();
        the_slash_shows("offline", "Player", &mut battle);
    }
}
