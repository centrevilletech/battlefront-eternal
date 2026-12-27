//! A prepared 2005 soldier's throw on his real clips: the throwing hand goes over his head.
use bfe_content_native::{
    animation2::{
        self,
        player::{Arena, Player},
        state::{Action, State},
    },
    GameFamily, Loader,
};

/// The highest the left hand comes above the head (metres) over a second and a half of `action`, standing or
/// crouched, and when.
fn hand_peak(class: &animation2::Class, action: Action, crouch: bool) -> (f64, f64) {
    let rig = &class.animation.rig;
    let (hand, head) = (rig.joint("bone_l_hand").unwrap(), rig.joint("bone_head").unwrap());
    let mut arena = Arena::new(1, rig.joints.len()).unwrap();
    let mut player = Player::default();
    let mut peak = (f64::NEG_INFINITY, 0.);
    for tick in 0..100u32 {
        let mut s = State { tick, crouch, ..State::default() };
        if tick >= 10 {
            s.action = action;
            s.elapsed = f64::from(tick - 10) / 60.;
        }
        let mut pose = arena.slot(0, rig.joints.len());
        player.publish(class, s, &mut pose);
        player.place_at(class, f64::from(tick) - 0.5, false, &mut pose);
        let above = pose.world[hand].elements[13] - pose.world[head].elements[13];
        if tick >= 10 && above > peak.0 {
            peak = (above, s.elapsed);
        }
    }
    peak
}

#[test]
#[ignore = "requires a prepared 2005 soldier class and mission"]
fn a_prepared_soldiers_grenade_throw_is_overhand() {
    let root = std::env::var("BFE_SWBF2_CONTENT").unwrap();
    let query = std::env::var("BFE_MOTION_MISSION").unwrap();
    let name = std::env::var("BFE_MOTION_CLASS").unwrap();
    let map = bfe_content::mission::Query::parse(&query);
    let mut loader = Loader::detect(&root);
    loader.compressed = false;
    let battle = loader.load_for_family(GameFamily::Swbf2, map.get("map"), &query).unwrap();
    let class = animation2::admit(&battle).unwrap().into_iter().find(|c| c.name == name).unwrap();
    for crouch in [false, true] {
        // Standard 2005 grenade (state 2 -> FireSecondary2 -> shoot_secondary2):
        // overhand throw, free hand rises over the head about half a second in.
        let (above, at) = hand_peak(&class, Action::FireSecondary2, crouch);
        println!("{name} high throw crouch={crouch}: hand {above:+.2} m above the head at {at:.2} s");
        assert!(above > 0. && (0.4..0.65).contains(&at), "{name} crouch={crouch}: {above} at {at}");
        // Heavy mines, detpacks, supplies and FireAnim 0 offhand (state 1 -> FireSecondary -> shoot_secondary):
        // lower underhand throw keeps the hand below the head.
        let (above, _) = hand_peak(&class, Action::FireSecondary, crouch);
        assert!(above < 0., "{name} crouch={crouch} low throw: {above}");
    }
}
