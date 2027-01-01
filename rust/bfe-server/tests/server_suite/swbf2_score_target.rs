//! Hosted 2005 battles report each mode's score target and reject offline selections.
use bfe_family::GameFamily;
use bfe_server::world_worker::NativeWorldHost;
use bfe_sim::world::admit::{
    mission::{MissionPreferences, MissionSelection},
    Options,
};

#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn hosted_2005_modes_report_their_own_score_targets() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED"));
    let cases = [
        ("tat2", "gcw", "hunt", "all", Some(50), [true, true]),
        ("kas2", "cw", "ctf", "rep", Some(5), [true, true]),
        ("spa6", "cw", "1flag", "rep", Some(5), [true, true]),
        ("kas2", "cw", "con", "rep", None, [false, false]),
        ("geo1", "cw", "xl", "rep", Some(350), [true, true]),
        ("tat2", "gcw", "eli", "all", Some(180), [true, true]),
        ("spa6", "cw", "ass", "rep", Some(180), [true, true]),
    ];
    for (map, era, mode, side, want_target, want_shown) in cases {
        let selection = MissionSelection {
            family: GameFamily::Swbf2,
            map: map.into(),
            era: era.into(),
            mode: mode.into(),
            seed: 1,
        };
        let options = Options {
            family: GameFamily::Swbf2,
            map: map.into(),
            side: side.into(),
            mode: mode.into(),
            seed: 1,
            ..Default::default()
        };
        let host = NativeWorldHost::developer_mission(&root, &options, &selection, MissionPreferences::default(), 1);
        if mode == "xl" {
            assert!(host.err().unwrap().contains("multiplayer"), "stock XL is offline only");
            continue;
        }
        let mut host = host.unwrap_or_else(|e| panic!("load {map}:{era}:{mode}: {e}"));
        host.step(1000. + 1000. / 60., 1_700_000_001_000).unwrap();
        let (target, shown) = host
            .context
            .owned(|w| {
                let view = w.mission_view().expect("mission view");
                (
                    view.score().target,
                    [view.host.team_points_visible[1], view.host.team_points_visible[2]],
                )
            })
            .unwrap();
        assert_eq!((target, shown), (want_target, want_shown), "mission {map}:{era}:{mode}");
        println!("hosted {map}:{era}:{mode} -> target={target:?} shown={shown:?}");
    }
}
