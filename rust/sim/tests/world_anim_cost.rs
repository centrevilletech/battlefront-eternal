//! What the world animation runtime costs a tick on each prepared 2005 map,
//! at its most: every group of the map and its mission layers playing at
//! once, a server's step and a client's placing from the clocks. Prints one
//! line a map and the largest.
use bfe_content::world_anim::WorldAnimations;
use bfe_sim::collision::CollisionOwner;
use bfe_sim::space::world_anim::{AnimatedObject, SpaceWorldAnims};
use std::time::Instant;

fn placed(name: &str, prop_instance: usize) -> AnimatedObject {
    let id = three::Matrix4::default().elements;
    AnimatedObject { name: name.into(), prop_instance, base_matrix: id, base_inverse: id, prev_matrix: id,
        live_matrix: id, live_inverse: id, bodies: [None; 3] }
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn world_animation_cost_a_tick_on_every_map() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let mut maps: Vec<_> = std::fs::read_dir(root.join("maps")).unwrap().flatten().map(|e| e.path()).collect();
    maps.sort();
    let mut largest = (0.0, String::new());
    for dir in maps {
        let Ok(text) = std::fs::read_to_string(dir.join("map.json")) else { continue };
        let map = bfe_content::json::parse(&text).unwrap();
        let mut anims = WorldAnimations::from_value_strict(map.get("worldAnimations"), "map").unwrap();
        if let Some(layers) = map.get("layers").and_then(bfe_content::Value::as_object) {
            for (_, layer) in layers.entries() {
                anims.merge(WorldAnimations::from_value_strict(layer.get("worldAnimations"), "layer").unwrap());
            }
        }
        if anims.groups.is_empty() {
            continue;
        }
        anims.check_limits("map").unwrap();
        // One object a name the groups and hierarchies move.
        let mut names: Vec<String> = Vec::new();
        let bound = anims.groups.iter().flat_map(|g| g.bindings.iter().map(|b| b.object.to_ascii_lowercase()));
        let tied = anims.hierarchies.iter().flat_map(|h| std::iter::once(h.parent.to_ascii_lowercase()).chain(h.children.iter().map(|c| c.to_ascii_lowercase())));
        for name in bound.chain(tied) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let objects = names.iter().enumerate().map(|(i, n)| placed(n, i)).collect();
        let mut runtime = SpaceWorldAnims::build(&anims, objects);
        let groups: Vec<String> = runtime.group_names().map(str::to_string).collect();
        for name in &groups {
            runtime.script_play(name);
        }
        let mut coll = CollisionOwner::new();
        let ticks = 3600u32;
        let start = Instant::now();
        for _ in 0..ticks {
            runtime.step(1.0 / 60.0, &mut coll.state);
        }
        let step = start.elapsed().as_secs_f64() * 1e6 / f64::from(ticks);
        let mut clocks = Vec::new();
        runtime.applied_clocks(ticks, &mut clocks);
        let mut client = runtime.clone();
        let start = Instant::now();
        for frame in 0..ticks {
            client.pose_from_clocks(&clocks, f64::from(ticks + frame) + 0.5);
        }
        let pose = start.elapsed().as_secs_f64() * 1e6 / f64::from(ticks);
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        println!("{name}: {} groups, {} clips, {} objects: step {step:.2} us a tick, client placing {pose:.2} us a frame",
            anims.groups.len(), anims.clips.len(), names.len());
        if step > largest.0 {
            largest = (step, name);
        }
    }
    println!("largest: {} at {:.2} us a tick", largest.1, largest.0);
}
