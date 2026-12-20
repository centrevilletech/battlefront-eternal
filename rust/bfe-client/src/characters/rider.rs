//! The hull or turret owns the exposed seat transform and names its pilot pose.
use super::Class;
use crate::online::replicas::Replicas;
use bfe_content_native::{animation2::state::State, BattleContent};
use bfe_presentation::rider_sources::Source;
use three::Matrix4;

pub(super) struct Seat<'a> {
    names: [&'a str; 2],
    nine: bool,
    kind: Kind,
    pub source: Source,
}
#[derive(Clone, Copy)]
enum Kind {
    Pilot,
    Passenger,
    Turret,
}

impl Seat<'_> {
    fn aim(&self, tick: u32, previous: &mut Option<(u32, f64)>) -> (f64, f64) {
        use std::f64::consts::{FRAC_PI_4, PI, TAU};
        let s = &self.source;
        let normalize = |x: f64, [lo, hi]: [f64; 2]| {
            if hi > lo { (2. * (x - lo) / (hi - lo) - 1.).clamp(-1., 1.) } else { 0. }
        };
        // Same pitch convention as the presentation gunner. A pilot turns
        // with the hull, an exposed passenger with the seat's aim.
        let (pitch, heading, rate) = match self.kind {
            Kind::Pilot => (-s.pitch / 0.7, s.hull_yaw, s.hull_yaw_rate),
            Kind::Turret => (-s.pitch / FRAC_PI_4, s.yaw, s.yaw_rate),
            Kind::Passenger => (-normalize(s.pitch, s.pitch_limits), s.yaw, s.yaw_rate),
        };
        let old = previous.replace((tick, heading));
        let turn = if let Some(arc) = s.yaw_limits.filter(|a| a[1] - a[0] < 1.5 * PI) {
            let relative = s.yaw - s.hull_yaw;
            let mut yaw = relative.sin().atan2(relative.cos());
            if s.wrap && yaw < 0. {
                yaw += TAU;
            }
            normalize(yaw, arc)
        } else if s.turn_rate > 0. {
            // Some snapshots carry angles only. Differentiate the shorter
            // arc once per publication, never once per rendered frame.
            let speed = if rate != 0. {
                rate
            } else if let Some((at, yaw)) = old.filter(|(at, _)| *at < tick) {
                let delta = heading - yaw;
                delta.sin().atan2(delta.cos()) * 60. / f64::from(tick - at)
            } else {
                0.
            };
            (speed / s.turn_rate).clamp(-1., 1.)
        } else {
            0.
        };
        (pitch.clamp(-1., 1.), turn)
    }

    pub fn pose(&self, class: &Class, state: &mut State, previous: &mut Option<(u32, f64)>) {
        let Some(id) = self
            .names
            .iter()
            .filter(|s| !s.is_empty())
            .find_map(|s| class.animation.named_clip(s))
        else {
            return;
        };
        let clip = &class.animation.clips[id];
        state.seat_clip = Some(id);
        state.seat_time = if self.nine && clip.frames == 9 && !self.source.animal {
            let (pitch, turn) = self.aim(state.tick, previous);
            state.seat_pitch = pitch;
            (4. + turn) / clip.fps
        } else if self.nine {
            (clip.frames.saturating_sub(1) / 2) as f64 / clip.fps
        } else if clip.duration() > 0. {
            self.source.age.rem_euclid(clip.duration())
        } else {
            0.
        };
    }
}
pub(super) fn seat(
    resources: &Replicas,
    (id, generation, index): (u32, u32, usize),
) -> Option<Seat<'_>> {
    if let Some(rig) = resources.hulls.rig(id.into(), generation.into()) {
        let (clip, anim, nine) = resources.hulls.rider(rig, index)?;
        if clip.is_empty() && anim.is_empty() {
            return None;
        }
        let sources = resources.hulls.owner.sources.borrow();
        let source = sources.get(rig as f64, index as f64, sources.epoch)?;
        return source.shown.then_some(Seat {
            names: [clip, anim],
            nine,
            kind: if index == 0 { Kind::Pilot } else { Kind::Passenger },
            source,
        });
    }
    let turret = resources.turrets.source(id.into(), generation.into())?;
    let (clip, nine) = resources.turrets.rider(turret)?;
    let source = *resources
        .turrets
        .owner
        .sources
        .borrow()
        .turrets
        .get(turret)?;
    source.shown.then_some(Seat {
        names: [clip, ""],
        nine,
        kind: Kind::Turret,
        source,
    })
}

/// An exposed remote turret chair's seat: its placed instance, the
/// `PilotPosition` node in the chair's frame and the `PilotAnimation` name.
pub(crate) struct ChairSeat {
    pub instance: usize,
    pub local: Matrix4,
    pub pose: String,
}

/// The 2005 game draws a chair's operator at the chair's `PilotPosition` in its
/// `PilotAnimation` when `IsPilotExposed` is set, as it does a vehicle's rider.
pub(crate) fn chair_seats(content: &BattleContent) -> Vec<ChairSeat> {
    let battle = &content.content.battle;
    let Some(data) = battle.props.as_ref() else {
        return Vec::new();
    };
    bfe_sim::world::admit::rows::props::live_sources(battle)
        .into_iter()
        .filter_map(|source| {
            let desc = data.get("instances")?.at(source)?;
            let (local, pose) = chair_seat(desc, data.get("models")?)?;
            Some(ChairSeat { instance: source, local, pose })
        })
        .collect()
}

/// A placed remote terminal's exposed seat in its own frame, and its pose name.
fn chair_seat(desc: &bfe_content::Value, models: &bfe_content::Value) -> Option<(Matrix4, String)> {
    use bfe_content::Value;
    if desc.get("base").and_then(Value::as_str) != Some("remoteterminal") {
        return None;
    }
    let settings = desc.get("settings")?;
    let text = |key: &str| settings.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    if bfe_content::odf::num(settings.get("IsPilotExposed"), 0.) == 0. {
        return None;
    }
    let (node, pose) = (text("PilotPosition")?, text("PilotAnimation")?);
    let rig = models.get(desc.get("model").and_then(Value::as_str)?)?;
    let def = bfe_pose::rig::content::hull_records(&Value::Null, rig, &[], vec![], false);
    let mut rig = bfe_pose::rig::hull::HullRig::try_new(&def).ok()?;
    rig.tree.update_matrix_world(rig.root, true);
    let id = rig.named(Some(node))?;
    Some((rig.tree.node(id).matrix_world, pose.to_string()))
}

/// A chair seat's pose for this class: the named clip, else the clip that
/// name takes in one of the class's banks ("perch" in bank "loam_3" is
/// "loam_perch").
pub(super) fn chair_clip(class: &Class, pose: &str) -> Option<usize> {
    class.animation.named_clip(pose).or_else(|| {
        class.animation.banks.iter().find_map(|bank| {
            let base = bank.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('_');
            class.animation.named_clip(&format!("{base}_{pose}"))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::{actor::build_actor, json, zero_hash};
    use bfe_content_native::animation2::{state::Tables, Archive, Character};

    #[test]
    fn an_exposed_chair_seats_its_operator_at_its_pilot_node() {
        let models = json::parse(
            r#"{"stool_rig":{"bones":[
                {"name":"stool_root","parent":-1,"local":[0,0,1,0, 0,1,0,0, -1,0,0,0, 2,0,3,1]},
                {"name":"perch_node","parent":0,"local":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0.8,0.25,1]}]}}"#,
        )
        .unwrap();
        let chair = |base: &str, exposed: &str, pose: &str| {
            json::parse(&format!(
                r#"{{"base":"{base}","model":"stool_rig","settings":{{"PilotPosition":"PERCH_NODE","PilotAnimation":"{pose}","IsPilotExposed":"{exposed}"}}}}"#
            ))
            .unwrap()
        };
        let (local, pose) = chair_seat(&chair("remoteterminal", "1", "perch"), &models).unwrap();
        assert_eq!(pose, "perch");
        let at = [local.elements[12], local.elements[13], local.elements[14]];
        assert!(at.iter().zip([1.75, 0.8, 3.0]).all(|(a, b)| (a - b).abs() < 1e-9), "{at:?}");
        // The seat faces the way the chair does.
        assert!((local.elements[8] + 1.).abs() < 1e-9);
        // A hidden pilot, a chair without a pose and a prop are not seats.
        assert!(chair_seat(&chair("remoteterminal", "0", "perch"), &models).is_none());
        assert!(chair_seat(&chair("remoteterminal", "1", ""), &models).is_none());
        assert!(chair_seat(&chair("prop", "1", "perch"), &models).is_none());
    }

    fn class(bank: &str, clip: &str) -> Class {
        let mesh = json::parse(r#"{"bones":[
            {"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"name":"grip","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}
        ],"parts":[]}"#).unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let frames = 9;
        // Nonlinear keys distinguish blending two rows from scrubbing across row boundaries.
        let samples: Vec<f32> = (0..frames).flat_map(|i| [0f32, 0., 0., 1., 0., (i * i) as f32, 0.]).collect();
        let meta = json::parse(
            &serde_json::json!({"fps":30,"banks":{bank:{"clips":[{"crc":zero_hash::crc_hex(clip),"flags":0,"offset":0,"frames":frames,"tracks":[zero_hash::crc_hex("grip")]}]}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"test"}]}"#).unwrap();
        let animation = Character::bind("sitter", &def, &[bank.into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        Class { side: String::new(), name: "sitter".into(), model: String::new(), animation, tables }
    }

    #[test]
    fn the_gunner_blends_adjacent_sheet_columns_and_rows_in_the_seat_frame() {
        use bfe_content_native::animation2::player::{Arena, Player};
        let class = class("loam", "perch");
        let mut arena = Arena::new(1, 2).unwrap();
        let mut pose = arena.slot(0, 2);
        let mut seat = Seat {
            names: ["perch", ""], nine: true, kind: Kind::Passenger,
            source: Source {
                pitch_limits: [-1., 1.], yaw_limits: Some([-1., 1.]), hull_yaw: 0.3,
                ..Default::default()
            },
        };
        seat.source.frame.make_translation(5., 10., 15.);
        let mut sample = |pitch, yaw| {
            seat.source.pitch = pitch;
            seat.source.yaw = yaw + seat.source.hull_yaw;
            let mut state = State { tick: 1, seat: Some((1, 2, 1)), ..Default::default() };
            seat.pose(&class, &mut state, &mut None);
            let mut player = Player::default();
            player.publish(&class, state, &mut pose);
            player.place_on(&class, 1., seat.source.frame, &mut pose);
            assert_eq!(&pose.world[0].elements[12..15], &[5., 10., 15.]);
            pose.world[1].elements[13] - 10.
        };
        for (i, pitch) in [1., 0., -1.].into_iter().enumerate() {
            for (j, yaw) in [-1., 0., 1.].into_iter().enumerate() {
                let key = (i * 3 + j) as f64;
                assert!((sample(pitch, yaw) - key * key).abs() < 1e-8);
            }
        }
        assert!((sample(-0.5, 0.5) - (16. + 25. + 49. + 64.) / 4.).abs() < 1e-8);
        assert!((sample(2., -2.) - 0.).abs() < 1e-8);
    }

    #[test]
    fn free_turns_follow_the_drum_or_pilot_hull_and_timed_rides_keep_their_clock() {
        let mut seat = Seat {
            names: ["perch", ""], nine: true, kind: Kind::Turret,
            source: Source {
                pitch: std::f64::consts::FRAC_PI_4, yaw_rate: -1., turn_rate: 2.,
                ..Default::default()
            },
        };
        assert_eq!(seat.aim(1, &mut None), (-1., -0.5));
        seat.kind = Kind::Pilot;
        seat.source.pitch = -0.7;
        seat.source.hull_yaw = std::f64::consts::PI - 0.025;
        let mut previous = None;
        assert_eq!(seat.aim(1, &mut previous), (1., 0.));
        seat.source.hull_yaw = -std::f64::consts::PI + 0.025;
        assert!((seat.aim(4, &mut previous).1 - 0.5).abs() < 1e-9);
        seat.kind = Kind::Passenger;
        seat.source.wrap = true;
        seat.source.yaw_limits = Some([2., 4.]);
        seat.source.yaw = seat.source.hull_yaw + 3.5;
        assert!((seat.aim(5, &mut previous).1 - 0.5).abs() < 1e-9);
        seat.nine = false;
        seat.source.age = 10. / 30.;
        seat.source.animal = true;
        let mut state = State::default();
        seat.pose(&class("loam", "perch"), &mut state, &mut previous);
        assert!((state.seat_time - 2. / 30.).abs() < 1e-9);
        assert_eq!(state.seat_pitch, 0.);
    }

    #[test]
    fn a_seat_pose_names_a_clip_of_the_soldiers_bank() {
        assert!(chair_clip(&class("loam_3", "loam_perch"), "perch").is_some());
        assert!(chair_clip(&class("loam", "perch"), "perch").is_some());
        assert!(chair_clip(&class("loam_3", "loam_kneel"), "perch").is_none());
    }
}
