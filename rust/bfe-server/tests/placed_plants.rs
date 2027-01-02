//! A battle change on a server whose rotation has a map with many placed plants, which only the
//! renderer reads. In a test binary of its own: it counts what the whole process does.
#![forbid(unsafe_code)]
mod common;

use bfe_server::{config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer};
use bfe_test_alloc::measure_all;
use std::fs;

#[global_allocator]
static ALLOCATOR: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();

const PLANTS: usize = 10_000;

#[test]
fn a_battle_starts_without_building_the_plants_of_its_map() {
    let dir = std::env::temp_dir().join(format!("bfe-server-test-plants-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = common::minimal_content_dir(&dir);
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".into(), "swbf1/nab2:cis:conquest".into()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let start = || measure_all(|| LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap().fingerprint.clone());
    let (plain, without) = start();

    let path = root.join("maps/nab2/map.json");
    let mut map: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let plant = serde_json::json!({"class": "grass", "matrix": [0.9983783946654609, 0.056926101791861916, 0.0, 0.0, -0.056889752148445105, 0.9977408892417832,
        -0.03573057563914103, 0.0, -0.002034002385915564, 0.03567263474707845, 0.9993614591150171, 0.0, -1013.030719947815, -116.67350941958075, 1022.7677263975144, 1.0]});
    map["foliage"] = serde_json::json!({"classes": {"grass": {"base": "grasspatch"}}, "instances": vec![plant; PLANTS]});
    fs::write(&path, serde_json::to_vec(&map).unwrap()).unwrap();
    let digests = bfe_content_admission::fingerprint::file_digests();
    let (planted, with) = start();
    let extra = with.allocations.saturating_sub(without.allocations) as usize;
    assert!(extra < PLANTS, "{extra} more allocations for {PLANTS} plants");
    assert_ne!(planted, plain, "the released fingerprint covers the whole file");
    assert_eq!(start().0, planted);
    assert_eq!(bfe_content_admission::fingerprint::file_digests() - digests, 1, "the file is digested once, for this battle and the next on its map");

    // The same plants moved are other contents.
    fs::write(&path, serde_json::to_vec(&map).unwrap().into_iter().map(|b| if b == b'7' { b'8' } else { b }).collect::<Vec<_>>()).unwrap();
    assert_ne!(start().0, planted);
    let _ = fs::remove_dir_all(&dir);
}
