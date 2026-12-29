//! A map that places many plants, which only the renderer reads: its fingerprints are what
//! they always were, and taking them builds no value of a plant.
#![forbid(unsafe_code)]
use bfe_content::files::DirFiles;
use bfe_content::GameFamily;
use bfe_content_native::fingerprint;
use bfe_test_alloc::{measure_thread, measure_thread_peak};

#[global_allocator]
static ALLOCATOR: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();

const PLANTS: usize = 8_000;
const QUERY: &str = "?map=dune&side=blue";

fn dune(root: &std::path::Path) -> usize {
    let instances: Vec<serde_json::Value> = (0..PLANTS).map(|i| {
        let at = |k: usize| (i * 16 + k + 1) as f64 / 7. - 9_000.;
        serde_json::json!({"class": "grass", "terrain": true, "distance": 160.0, "tint": [0.9085996273048066, 0.5, 1.0],
            "matrix": (0..16).map(|k| if k % 4 == 3 { 0. } else { at(k) / 11. }).collect::<Vec<_>>()})
    }).collect();
    let map = serde_json::json!({"name": "dune", "mission": {"name": "dune_b", "sides": ["blue"]}, "spawns": [{"at": [1.0, 2.5, 3.0]}],
        "foliage": {"classes": {"grass": {"base": "grasspatch", "Texture": "grass"}}, "instances": instances}, "meshes": []});
    let text = serde_json::to_vec(&map).unwrap();
    std::fs::create_dir_all(root.join("maps/dune")).unwrap();
    std::fs::write(root.join("maps/dune/map.json"), &text).unwrap();
    text.len()
}

#[test]
fn a_map_of_many_plants_is_fingerprinted_without_building_them() {
    let root = std::env::temp_dir().join(format!("bfe-placed-plants-{}", std::process::id()));
    let size = dune(&root);
    let (((released, play), peak, _), calls) = measure_thread(|| measure_thread_peak(|| {
        let files = DirFiles::from_resolved_root(&root, GameFamily::Swbf1);
        (fingerprint::hash(&files, QUERY).unwrap(), fingerprint::play::hash(&files, QUERY).unwrap())
    }));
    let _ = std::fs::remove_dir_all(&root);
    // Both as every released version takes them.
    assert_eq!(released, "bfe-content-sha256-a1e38ad283d3d9ccf578dcbcda038c1abe9de5deb2ff79049ae08fcabe9581c3");
    assert_eq!(play, "bfe-play2-sha256-61eca4495495d494591218831da0eb4b808f9a0cf4df6df51759ad472ee6be4f");
    assert!((calls as usize) < PLANTS, "{calls} allocations for {PLANTS} plants");
    assert!((peak as usize) < size * 4, "{peak} bytes at once for a file of {size}");
}
