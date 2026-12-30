//! What a map's damage regions reach, in a whole battle's own ticks.
use super::*;
use crate::gen::{Posture, UnitBody};
use crate::world::admit::mission::*;

#[test]
fn a_damage_region_takes_a_soldier_by_the_sphere_about_his_middle() {
    let (files, options, selection) = flat_files(FlatMission::invented(), 31, false);
    let mut w = Root::new();
    let preferences = MissionPreferences { bots_per_team: Some(1), direct_spawn: true, ..Default::default() };
    let (admitted, _, _) = admit_developer_mission(&mut w, &files, &options, &selection, preferences).unwrap();
    w.step_init(&admitted.setup);
    let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
    for tick in 1..=60 { flat_step(&mut w, admitted.units, &mut clock, tick); }
    let me = w.sim.store.unit.iter().find(|(_, u)| u.human && u.alive).expect("the player stands").0;

    // A deep region whose top lies under his feet, or a high one whose bottom lies over them.
    let mut tick = 60;
    let mut hurt = |edge: f64, below: bool| {
        let unit = w.sim.store.unit.get(me).unwrap();
        let (feet, before) = (unit.position(), unit.combat.health);
        let middle = feet.y + if below { edge - 50. } else { edge + 50. };
        let region = format!(r#"{{"damageRegions":[{{"name":"damageregion damagerate=60 personscale=1",
            "type":"box","size":[50,50,50],"center":[{},{middle},{}]}}]}}"#, feet.x, feet.z);
        let rules = bfe_content::json::parse(&region).unwrap();
        w.fleet.map = Some(crate::vehicles::native::MapRules::from_json(&rules, -110.));
        tick += 1;
        flat_step(&mut w, admitted.units, &mut clock, tick);
        w.sim.store.unit.get(me).unwrap().combat.health < before
    };
    assert!(hurt(-0.40, true), "close under his feet");
    assert!(!hurt(-0.52, true), "a floor half a metre thick keeps him from it");
    assert!(hurt(2.40, false), "close over his head");
    assert!(!hurt(2.52, false), "a ceiling clear of him");

    let unit = w.sim.store.unit.get_mut(me).unwrap();
    let UnitBody::Soldier(body) = &mut unit.soldier else { panic!("a soldier") };
    body.posture = Posture::Crouch;
    let (height, radius) = unit.hazard_sphere().unwrap();
    assert!((height - radius + 0.352).abs() < 0.001 && (height + radius - 1.852).abs() < 0.001);
}
