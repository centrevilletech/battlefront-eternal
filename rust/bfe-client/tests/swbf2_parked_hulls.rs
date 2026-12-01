//! Every empty hull of a headless 2005 battle with no bots, after it has settled: its class, where it is, its tilt,
//! roll and how far its up points up. A parked hull should stand upright on its pad; one line per hull,
//! `HULL {json}`, and a `PARKED {json}` summary with the hulls more than 30 degrees off upright.
//!
//! `BFE_SWBF2_PREPARED` names the prepared 2005 content (`<content>/swbf2/.content`), `BFE_PARKED_MISSION` the
//! mission (`map:era:mode`), `BFE_PARKED_TICKS` (default 600) how long it runs.

use bfe_client::local::{launch::Prepared, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::{
    abi::context::Context,
    units::infantry::Controls,
    world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    },
};

#[test]
#[ignore = "requires prepared 2005 content (BFE_SWBF2_PREPARED) and a mission (BFE_PARKED_MISSION)"]
fn every_parked_hull_stands_upright() {
    let (Some(root), Ok(mission)) = (std::env::var_os("BFE_SWBF2_PREPARED"), std::env::var("BFE_PARKED_MISSION")) else { return };
    let ticks: u32 = std::env::var("BFE_PARKED_TICKS").ok().and_then(|v| v.parse().ok()).unwrap_or(600);
    let mut m = mission.split(':');
    let (map, era, mode) = (m.next().unwrap(), m.next().unwrap(), m.next().unwrap());
    let options = Options {
        family: bfe_content::GameFamily::Swbf2, map: map.into(), mode: mode.into(),
        side: if era == "cw" { "rep" } else { "all" }.into(), unit: None, seed: 1,
        bots: Bots::read("classic", "medium", "full"), ..Default::default()
    };
    let selection = MissionSelection { family: options.family, map: map.into(), era: era.into(), mode: mode.into(), seed: 1 };
    let preferences = MissionPreferences { bots_per_team: Some(0), ..Default::default() };
    let context = Context::new();
    let (prepared, _) = Prepared::developer_mission_in(context.clone(), std::path::Path::new(&root), &options, &selection, preferences)
        .unwrap_or_else(|e| panic!("admission: {e}"));
    let mut slot = PublicationSlot::new_preallocated();
    let mut runtime = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).unwrap();
    for _ in 0..ticks {
        let next = runtime.tick() + 1.;
        runtime.infantry_input(next, Controls::default()).unwrap();
        runtime.step_into_slot(&mut slot).unwrap();
    }
    let mut lines = Vec::new();
    let mut tipped = Vec::new();
    let mut count = 0;
    context.owned(|w| {
        w.vehicle_attitudes(|hull, name, alive, crewed, at, tilt, roll, up| {
            if !alive || crewed {
                return;
            }
            count += 1;
            let name = String::from_utf16_lossy(name);
            // How far its up leans from straight up, by its tilt and roll; and by its quaternion.
            let off = (tilt.cos() * roll.cos()).clamp(-1., 1.).acos().to_degrees();
            let turned = up.clamp(-1., 1.).acos().to_degrees();
            lines.push(format!(
                "HULL {{\"mission\":\"{mission}\",\"hull\":{hull},\"class\":\"{name}\",\"at\":[{:.1},{:.1},{:.1}],\"tilt\":{:.1},\"roll\":{:.1},\"off\":{off:.1},\"turned\":{turned:.1}}}",
                at[0], at[1], at[2], tilt.to_degrees(), roll.to_degrees()
            ));
            if off > 30. {
                tipped.push(format!("\"{name}#{hull}:{off:.0}\""));
            }
        });
    })
    .unwrap();
    for line in &lines {
        println!("{line}");
    }
    println!("PARKED {{\"mission\":\"{mission}\",\"ticks\":{ticks},\"empty\":{count},\"tipped\":[{}]}}", tipped.join(","));
}
