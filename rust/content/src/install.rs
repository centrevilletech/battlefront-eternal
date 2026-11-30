//! A battle's collision world in the collision kernel's state: the
//! terrain's grid, the buildings' tree and the terrain's tree over the
//! content's corners (one copy of each corner array), the world, and the
//! buildings as its fixed set for gathers. The trees keep three-mesh-bvh's
//! layout (packed nodes and indirect buffers); `read_trees` reads them from a
//! trees file (`BFEC`, version 1).

use crate::collision::{MapCollision, TriangleGrid};

/// A MeshBVH (indirect) as ray-kernel.js copies one: its roots' packed node
/// words and its indirect buffer.
#[derive(Clone, Debug, Default)]
pub struct BvhTree {
    pub roots: Vec<Vec<u32>>,
    pub indirect: Vec<u32>,
}

/// The ids the world was made with, in the kernel's state.
#[derive(Clone, Copy, Debug)]
pub struct Installed {
    pub world: u32,
    pub grid: i32,
    pub buildings: u32,
    pub terrain: i32,
    pub statics: u32,
}

/// The collision kernel's constructors, as ray-kernel.js calls them.
pub trait CollisionKernel {
    /// positions_new and its copy: f32 corners kept as f32. Returns its id.
    fn positions(&mut self, data: &[f32]) -> usize;
    /// grid_new over `positions`: the grid's index, cells, starts, numbers
    /// and `triangles` stamps.
    fn grid(&mut self, positions: usize, index: &[u32], grid: &TriangleGrid, triangles: usize) -> i32;
    /// tree_new over `positions` with its index (empty: none), indirect
    /// buffer and roots.
    fn tree(&mut self, positions: usize, index: &[u32], tree: &BvhTree) -> u32;
    /// Per-triangle collision masks (bfe_content::collision::mask) on a tree.
    fn tree_masks(&mut self, _tree: u32, _masks: &[u8]) {}
    /// world_new(tree, terrain, grid).
    fn world(&mut self, tree: u32, terrain: i32, grid: i32) -> u32;
    /// set_new and its bounds and polygon numbers.
    fn fixed_set(&mut self, tree: u32, bounds: &[f32], polygons: &[u32], offset: f64) -> u32;
    /// world_statics(world, set).
    fn world_statics(&mut self, world: u32, set: u32);
}

/// 160-165 through ray-kernel.js: the grid (the terrain's
/// corners copied), then the buildings' tree and the terrain's (over the
/// same terrain copy), the world, and the buildings' fixed set.
pub fn install(k: &mut dyn CollisionKernel, col: &MapCollision, buildings: &BvhTree, terrain: Option<&BvhTree>) -> Result<Installed, String> {
    use std::future::Future as _;
    // The same calls straight through: the pause between them never waits.
    let installing = std::pin::pin!(install_stepped(k, col, buildings, terrain, || std::future::ready(())));
    match installing.poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(installed) => installed,
        std::task::Poll::Pending => Err("collision install paused with nothing to resume it".into()),
    }
}

/// `install`, one kernel call at a time: `pause` runs between the calls (a
/// client's loading screen draws there). The calls, their order and the
/// errors are `install`'s.
pub async fn install_stepped<F: std::future::Future>(
    k: &mut dyn CollisionKernel,
    col: &MapCollision,
    buildings: &BvhTree,
    terrain: Option<&BvhTree>,
    mut pause: impl FnMut() -> F,
) -> Result<Installed, String> {
    let mut terrain_positions: Option<usize> = None;
    let grid = match &col.grid {
        Some(g) => {
            let p = k.positions(&col.terrain_positions);
            terrain_positions = Some(p);
            pause().await;
            k.grid(p, &col.terrain_indices, g, col.terrain_indices.len() / 3)
        }
        None => -1,
    };
    pause().await;
    let building_positions = k.positions(&col.positions);
    pause().await;
    let buildings_tree = k.tree(building_positions, &col.indices, buildings);
    if !col.masks.is_empty() {
        k.tree_masks(buildings_tree, &col.masks);
    }
    pause().await;
    let terrain_tree = match (terrain, col.terrain_indices.is_empty()) {
        (Some(t), false) => {
            let p = match terrain_positions {
                Some(p) => p,
                None => k.positions(&col.terrain_positions),
            };
            pause().await;
            k.tree(p, &col.terrain_indices, t) as i32
        }
        (None, false) => return Err("the terrain has triangles but no tree".into()),
        _ => -1,
    };
    pause().await;
    let world = k.world(buildings_tree, terrain_tree, grid);
    // fixedSet(staticSet, bvh).
    let count = col.tri_bounds.len() / 6;
    if col.polygons.len() < count {
        return Err("A fixed triangle has no polygon number".into());
    }
    pause().await;
    let statics = k.fixed_set(buildings_tree, &col.tri_bounds, &col.polygons[..count], 0.0);
    k.world_statics(world, statics);
    Ok(Installed { world, grid, buildings: buildings_tree, terrain: terrain_tree, statics })
}

/// A cast the JavaScript answered.
#[derive(Clone, Copy, Debug)]
pub struct Cast {
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    pub far: f64,
    /// -2 miss, -3 terrain, -1 the buildings (the kernel's MISS, TERRAIN, STATIC).
    pub code: i32,
    /// distance, point, normal.
    pub hit: [f64; 7],
}

/// Little-endian reads through a file's bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let slice = self.bytes.get(self.at..self.at + n).ok_or("trees file ends early")?;
        self.at += n;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }

    fn f64s<const N: usize>(&mut self) -> Result<[f64; N], String> {
        let mut out = [0.0; N];
        for slot in &mut out {
            let b = self.take(8)?;
            *slot = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        }
        Ok(out)
    }

    fn words(&mut self) -> Result<Vec<u32>, String> {
        let n = self.u32()? as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.u32()?);
        }
        Ok(out)
    }

    fn tree(&mut self) -> Result<BvhTree, String> {
        let n = self.u32()? as usize;
        let mut roots = Vec::with_capacity(n);
        for _ in 0..n {
            roots.push(self.words()?);
        }
        Ok(BvhTree { roots, indirect: self.words()? })
    }
}

/// The trees file tools/collision-trees.mjs writes: the buildings' tree,
/// the terrain's, and the casts.
pub fn read_trees(bytes: &[u8]) -> Result<(BvhTree, Option<BvhTree>, Vec<Cast>), String> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4)? != b"BFEC" {
        return Err("not a trees file".into());
    }
    if r.u32()? != 1 {
        return Err("trees file version".into());
    }
    let buildings = r.tree()?;
    let terrain = if r.u32()? == 1 { Some(r.tree()?) } else { None };
    let n = r.u32()? as usize;
    let mut casts = Vec::with_capacity(n);
    for _ in 0..n {
        let ray: [f64; 7] = r.f64s()?;
        let code = r.i32()?;
        let hit: [f64; 7] = r.f64s()?;
        casts.push(Cast { origin: [ray[0], ray[1], ray[2]], direction: [ray[3], ray[4], ray[5]], far: ray[6], code, hit });
    }
    Ok((buildings, terrain, casts))
}

#[cfg(test)]
mod stepped_tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    /// A kernel that writes down every call in a log the pauses write to too.
    struct Recorder(Rc<RefCell<Vec<String>>>, u32);
    impl Recorder {
        fn note(&mut self, call: String) -> u32 {
            self.1 += 1;
            self.0.borrow_mut().push(format!("{call} -> {}", self.1));
            self.1
        }
    }
    impl CollisionKernel for Recorder {
        fn positions(&mut self, data: &[f32]) -> usize {
            self.note(format!("positions {}", data.len())) as usize
        }
        fn grid(&mut self, positions: usize, index: &[u32], grid: &TriangleGrid, triangles: usize) -> i32 {
            self.note(format!("grid {positions} {} {} {triangles}", index.len(), grid.cells.len())) as i32
        }
        fn tree(&mut self, positions: usize, index: &[u32], tree: &BvhTree) -> u32 {
            self.note(format!("tree {positions} {} {}", index.len(), tree.indirect.len()))
        }
        fn tree_masks(&mut self, tree: u32, masks: &[u8]) {
            self.note(format!("masks {tree} {}", masks.len()));
        }
        fn world(&mut self, tree: u32, terrain: i32, grid: i32) -> u32 {
            self.note(format!("world {tree} {terrain} {grid}"))
        }
        fn fixed_set(&mut self, tree: u32, bounds: &[f32], polygons: &[u32], offset: f64) -> u32 {
            self.note(format!("set {tree} {} {} {offset}", bounds.len(), polygons.len()))
        }
        fn world_statics(&mut self, world: u32, set: u32) {
            self.note(format!("statics {world} {set}"));
        }
    }

    fn map(terrain: bool) -> MapCollision {
        MapCollision {
            positions: vec![0.; 9].into(),
            indices: vec![0, 1, 2].into(),
            polygons: vec![7].into(),
            masks: vec![].into(),
            terrain_positions: if terrain { vec![0.; 12].into() } else { vec![].into() },
            terrain_indices: if terrain { vec![0, 1, 2, 1, 2, 3].into() } else { vec![].into() },
            has_terrain: terrain,
            tri_bounds: vec![0.; 6],
            grid: terrain.then(|| TriangleGrid {
                min_x: 0., min_z: 0., max_x: 1., max_z: 1., size: 1., nx: 1., nz: 1., cells: vec![0, 1], start: vec![0, 2],
            }),
            kill_y: crate::collision::KILL_Y,
        }
    }

    #[test]
    fn the_stepped_install_makes_installs_calls_in_its_order_with_a_pause_between() {
        for terrain in [true, false] {
            let col = map(terrain);
            let tree = BvhTree::default();
            let straight = Rc::new(RefCell::new(Vec::new()));
            let installed = install(&mut Recorder(Rc::clone(&straight), 0), &col, &tree, terrain.then_some(&tree)).unwrap();
            let stepped = Rc::new(RefCell::new(Vec::new()));
            let log = Rc::clone(&stepped);
            let mut kernel = Recorder(Rc::clone(&stepped), 0);
            let pause = move || {
                log.borrow_mut().push("pause".into());
                std::future::ready(())
            };
            let mut future = std::pin::pin!(install_stepped(&mut kernel, &col, &tree, terrain.then_some(&tree), pause));
            let std::task::Poll::Ready(again) = std::future::Future::poll(future.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())) else {
                panic!("a pause that never waits finishes in one poll");
            };
            let again = again.unwrap();
            assert_eq!((installed.world, installed.grid, installed.buildings, installed.terrain, installed.statics),
                (again.world, again.grid, again.buildings, again.terrain, again.statics));
            let calls: Vec<String> = stepped.borrow().iter().filter(|c| *c != "pause").cloned().collect();
            assert_eq!(calls, *straight.borrow(), "terrain {terrain}");
            // No two kernel calls without a pause between them, except a
            // positions copy and the grid or tree that reads it.
            let log = stepped.borrow();
            for pair in log.windows(2) {
                let both = pair.iter().all(|c| c != "pause");
                assert!(!both || pair[0].starts_with("positions") || pair[1].starts_with("statics"), "{pair:?}");
            }
            assert!(log.iter().filter(|c| *c == "pause").count() >= if terrain { 6 } else { 4 });
        }
    }

    #[test]
    fn a_terrain_without_its_tree_fails_the_same_way_stepped() {
        let col = map(true);
        let tree = BvhTree::default();
        let log = Rc::new(RefCell::new(Vec::new()));
        let straight = install(&mut Recorder(Rc::clone(&log), 0), &col, &tree, None).err();
        let mut kernel = Recorder(Rc::new(RefCell::new(Vec::new())), 0);
        let mut future = std::pin::pin!(install_stepped(&mut kernel, &col, &tree, None, || std::future::ready(())));
        let std::task::Poll::Ready(stepped) = std::future::Future::poll(future.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())) else {
            panic!("no pause waits");
        };
        assert_eq!(straight.as_deref(), Some("the terrain has triangles but no tree"));
        assert_eq!(stepped.err(), straight);
    }

    #[test]
    fn non_empty_collision_masks_are_installed_on_the_buildings_tree() {
        let mut col = map(false);
        col.masks = vec![crate::collision::mask::VEHICLE].into();
        let tree = BvhTree::default();
        let log = Rc::new(RefCell::new(Vec::new()));
        let installed = install(&mut Recorder(Rc::clone(&log), 0), &col, &tree, None).unwrap();
        assert!(log.borrow().iter().any(|c| c.starts_with(&format!("masks {} 1", installed.buildings))), "{:?}", log.borrow());
    }
}
