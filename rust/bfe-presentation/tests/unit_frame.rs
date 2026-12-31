//! Synthetic coverage of the complete exchange path, including command
//! dispatch, interpolation, LOD, native matrices, skins, and first person.
use bfe_presentation::{
    layout::{
        unit_command as c, unit_command_kind as k, unit_frame as f, unit_header as h,
        unit_input as i, VERSION,
    },
    unit_content::{Bone, ClipInput, FirstPersonInput, Input, TableInput, WalkerInput},
    units::Units,
};
use bfe_presentation::layout::unit_collision_input as ci;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
thread_local! {static TRACK:Cell<bool>=const{Cell::new(false)};static ALLOCS:Cell<usize>=const{Cell::new(0)};}
struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if TRACK.try_with(Cell::get).unwrap_or(false) {
            ALLOCS.with(|n| n.set(n.get() + 1));
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if TRACK.try_with(Cell::get).unwrap_or(false) {
            ALLOCS.with(|n| n.set(n.get() + 1));
        }
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;
fn bone(name: &str, parent: i32) -> Bone {
    Bone {
        name: name.into(),
        parent,
        pose: [0.0, 0.1, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
    }
}
fn clip() -> ClipInput {
    ClipInput {
        frames: 2,
        fps: 30.0,
        root_motion: true,
        tracks: vec![0, 1, 2, 3],
        data: (0..8)
            .flat_map(|_| [0.0, 0.0, 0.0, 1.0, 0.0, 0.1, 0.0])
            .collect(),
        duration: 1.0 / 30.0,
        speed: 2.0,
        idle: false,
    }
}
fn bones() -> Vec<Bone> {
    vec![
        bone("DummyRoot", -1),
        bone("bone_pelvis", 0),
        bone("bone_a_spine", 1),
        bone("bone_ribcage", 2),
    ]
}
fn tables() -> TableInput {
    TableInput {
        sets: [[Some(0); 9]; 3],
        alert: [Some(0); 9],
        transitions: [[Some(0); 3]; 3],
        jump: Some(0),
        fall: Some(0),
        land_soft: Some(0),
        land_hard: Some(0),
        dive: Some(0),
        jet: Some(0),
        thrown: [[Some(0); 4]; 2],
        fling: [Some(0); 7],
        upper: vec![vec![0]],
    }
}
#[test]
fn overfull_counts_and_unknown_ids_never_fail_a_frame() {
    // A menu-sized kernel: one actor and 64 commands. The host claims far
    // more rows, commands and placements than fit, and names actors that
    // were never registered; every phase clamps or skips instead of failing.
    let mut units = Units::preview();
    let content = units.load(Input {
        bones: bones(),
        clips: vec![clip()],
        tables: tables(),
        walker: None,
    });
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    assert_eq!(units.actor(content, &[identity; 4]), 0);
    let input = &mut units.input[f::STRIDE..f::STRIDE + i::STRIDE];
    input[i::ACTOR] = 7.0;
    input[i::PRESENT] = 1.0;
    input[i::GENERATION] = 1.0;
    input[i::ROOT_QUATERNION + 3] = 1.0;
    for at in 0..units.commands.len() / c::STRIDE {
        units.commands[at * c::STRIDE + c::ACTOR] = (at % 3) as f64 * 1e6;
        units.commands[at * c::STRIDE + c::KIND] = if at % 2 == 0 { k::FIRE } else { 999 } as f64;
    }
    units.input[f::VERSION] = VERSION as f64;
    units.input[f::DT] = 1.0 / 60.0;
    units.input[f::FIRST_PERSON] = -1.0;
    for frame in 0..4 {
        units.input[f::FRAME] = frame as f64;
        units.input[f::ACTORS] = 1e9;
        units.input[f::COMMANDS] = 1e12;
        units.input[f::STRIDE + i::ACTOR] = if frame < 2 { 7.0 } else { 0.0 };
        units.pose_frame();
        assert_eq!(units.header[h::STATUS], 0.0);
        units.attachment_frame();
        assert_eq!(units.header[h::STATUS], 0.0);
        units.places[0] = if frame % 2 == 0 { 0 } else { u32::MAX };
        units.place_actors(usize::MAX);
        units.refresh_actor(usize::MAX);
        assert_eq!(units.header[h::STATUS], 0.0);
    }
    // A query prefix clamps its count and skips unknown resource handles.
    // Ordinary frame() must leave even an enabled, stale collision row alone.
    use bfe_presentation::layout::unit_collision_output as co;
    units.collision.input[ci::ENABLED]=1.0;
    units.collision.input[ci::SCALE]=1.0;
    units.collision.input[ci::SOURCE_PROP] = -1.0;
    units.frame();assert_eq!(units.collision.output[co::COUNT],0.0);
    units.collision.actors[0]=u32::MAX;
    units.collision_frame(usize::MAX);assert_eq!(units.collision.output[co::COUNT],0.0);
    units.collision.actors[0]=0;
    units.collision_frame(usize::MAX);assert_eq!(units.collision.output[co::COUNT],2.0);

}
#[test]
fn a_riding_animals_saddle_carries_the_root_and_the_clip_lifts_the_hips() {
    let mut units = Units::new();
    let skeleton = ["DummyRoot", "bone_root", "bone_pelvis", "bone_ribcage"];
    let skeleton = skeleton.iter().enumerate().map(|(k, name)| bone(name, k as i32 - 1)).collect();
    // The riding clip holds bone_root half a metre up.
    let ride = ClipInput { data: (0..8).flat_map(|k| [0.0, 0.0, 0.0, 1.0, 0.0, if k / 2 == 1 { 0.5 } else { 0.1 }, 0.0]).collect(), ..clip() };
    let content = units.load(Input { bones: skeleton, clips: vec![ride], tables: tables(), walker: None });
    let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    assert_eq!(units.actor(content, &[identity; 4]), 0);
    units.input[f::VERSION] = VERSION as f64;
    units.input[f::ACTORS] = 1.0;
    units.input[f::DT] = 1.0 / 60.0;
    units.input[f::FIRST_PERSON] = -1.0;
    let mut hips = [0.0; 2];
    for (animal, hips) in hips.iter_mut().enumerate() {
        let input = &mut units.input[f::STRIDE..f::STRIDE + i::STRIDE];
        for (at, value) in [(i::ID, 7.0), (i::GENERATION, 1.0 + animal as f64), (i::PRESENT, 1.0), (i::ALPHA, 1.0), (i::HELD_CLIP, -1.0),
            (i::OWN, 1.0), (i::ROOT_QUATERNION + 3, 1.0), (i::DIVE_TIME, 0.6), (i::MOUNT_PRESENT, 1.0), (i::MOUNT_ALIVE, 1.0), (i::MOUNT_ID, 37.0), (i::SEAT, 1.0),
            (i::RIDER_KIND, 1.0), (i::RIDER_RESET, 1.0), (i::RIDER, 1.0), (i::RIDER_CLIP, 0.0), (i::RIDER_ANIMAL, animal as f64)] {
            input[at] = value;
        }
        let mut saddle = identity;
        saddle[12..15].copy_from_slice(&[4.0, 2.2, -3.0]);
        input[i::RIDER_MATRIX..i::RIDER_MATRIX + 16].copy_from_slice(&saddle);
        for _ in 0..4 { units.pose_frame(); }
        let (_, rig) = units.rider_source(0).unwrap();
        let root = rig.tree.node(rig.root).position;
        assert_eq!([root.x, root.y, root.z], [4.0, 2.2, -3.0], "animal {animal}");
        *hips = rig.tree.node(rig.bones[2]).matrix_world.elements[13];
    }
    for hips in hips { assert!((hips - 2.9).abs() < 1e-6, "{hips}"); }
}
#[test]
fn leaving_a_seat_gives_the_body_its_own_clips_back() {
    let mut units = Units::new();
    let content = units.load(Input {
        bones: bones(),
        clips: vec![clip()],
        tables: tables(),
        walker: None,
    });
    let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    assert_eq!(units.actor(content, &[identity; 4]), 0);
    units.input[f::VERSION] = VERSION as f64;
    units.input[f::ACTORS] = 1.0;
    units.input[f::DT] = 1.0 / 60.0;
    units.input[f::FIRST_PERSON] = -1.0;
    let at = f::STRIDE;
    let input = &mut units.input[at..at + i::STRIDE];
    input[i::ID] = 7.0;
    input[i::GENERATION] = 1.0;
    input[i::PRESENT] = 1.0;
    input[i::ALPHA] = 1.0;
    input[i::HELD_CLIP] = -1.0;
    input[i::ROOT_QUATERNION + 3] = 1.0;
    input[i::DIVE_TIME] = 0.6;
    // A remote gunner at a turret.
    input[i::MOUNT_PRESENT] = 1.0;
    input[i::MOUNT_ALIVE] = 1.0;
    input[i::MOUNT_ID] = 37.0;
    input[i::SEAT] = 1.0;
    input[i::RIDER_KIND] = 2.0;
    input[i::RIDER_CLIP] = 0.0;
    input[i::RIDER_MATRIX..i::RIDER_MATRIX + 16].copy_from_slice(&identity);
    for _ in 0..10 {
        units.pose_frame();
    }
    assert!(units.actor_animation(0).unwrap().gunning.is_some());
    // He gets out and runs.
    let input = &mut units.input[at..at + i::STRIDE];
    input[i::MOUNT_PRESENT] = 0.0;
    input[i::SEAT] = 0.0;
    input[i::RIDER_KIND] = 0.0;
    input[i::VELOCITY + 2] = 6.0;
    input[i::PREVIOUS_VELOCITY + 2] = 6.0;
    for _ in 0..10 {
        units.pose_frame();
    }
    let animation = units.actor_animation(0).unwrap();
    assert!(animation.gunning.is_none(), "the turret pose outlived the seat");
    assert!(animation.base_layers().count() > 0);
}
#[test]
fn a_distant_soldier_keeps_his_heading_between_animated_frames() {
    let mut units = Units::new();
    let content = units.load(Input { bones: bones(), clips: vec![clip()], tables: tables(), walker: None });
    let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    assert_eq!(units.actor(content, &[identity; 4]), 0);
    units.input[f::VERSION] = VERSION as f64;
    units.input[f::ACTORS] = 1.0;
    units.input[f::DT] = 1.0 / 60.0;
    units.input[f::FIRST_PERSON] = -1.0;
    // He is in the view of a camera 200 m away: animated on every second frame.
    units.input[f::HAS_VIEW] = 1.0;
    units.input[f::CAMERA_POSITION] = 200.0;
    let input = &mut units.input[f::STRIDE..f::STRIDE + i::STRIDE];
    input[i::ID] = 7.0;
    input[i::GENERATION] = 1.0;
    input[i::PRESENT] = 1.0;
    input[i::ALPHA] = 1.0;
    input[i::HELD_CLIP] = -1.0;
    input[i::ROOT_QUATERNION + 3] = 1.0;
    input[i::DIVE_TIME] = 0.6;
    // He spawned facing 2 rad and walks that way.
    input[i::YAW] = 2.0;
    for (axis, speed) in [(0, 3.0 * 2f64.sin()), (2, 3.0 * 2f64.cos())] {
        input[i::VELOCITY + axis] = speed;
        input[i::PREVIOUS_VELOCITY + axis] = speed;
    }
    units.commands[c::KIND] = k::RESET as f64;
    units.commands[c::YAW] = 2.0;
    let mut animated = 0;
    for frame in 0..8 {
        units.input[f::FRAME] = frame as f64;
        units.input[f::COMMANDS] = if frame == 0 { 1.0 } else { 0.0 };
        units.pose_frame();
        // The frames that animate him are the odd ones (frame + id).
        if frame % 2 == 1 {
            animated += 1;
        }
        // Before the first of them there is no heading to keep.
        if animated == 0 {
            continue;
        }
        let animation = units.actor_animation(0).unwrap();
        let body = animation.facing + animation.legs;
        let (_, rig) = units.rider_source(0).unwrap();
        let q = rig.tree.node(rig.root).quaternion;
        let drawn = 2.0 * q.y.atan2(q.w);
        let apart = (drawn - body).sin().atan2((drawn - body).cos()).abs();
        assert!((body - 2.0).abs() < 0.5, "frame {frame}: he should head about where he walks, not {body}");
        assert!(apart < 1e-9, "frame {frame}: the body is drawn facing {drawn}, its heading is {body}");
    }
    assert_eq!(animated, 4);
}

// A droideka's drawn guns start each life on the clip's line, whether the
// life comes as another generation or as the same body alive again (a
// presentation reset): the last life's turn is not carried into it.
#[test]
fn a_droidekas_guns_start_each_life_on_the_clips_line() {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let mut skeleton = bones();
    // A blaster on the ribcage, its barrels (its X) pointing ahead; the
    // clip leaves it alone, so its line is its bind turn.
    skeleton.push(Bone { name: "bone_l_gun".into(), parent: 3, pose: [0.5, 0.0, 0.7, 0.0, -s, 0.0, s, 1.0, 1.0, 1.0] });
    let mut units = Units::new();
    let content = units.load(Input {
        bones: skeleton,
        clips: vec![clip()],
        tables: tables(),
        walker: Some(WalkerInput {
            by_mode: [Some(0); 14],
            pivot: [0.0; 3],
            roll_center: [0.0, 0.5, 0.0],
            blasters: vec![4],
            aimer: [2.0, 1.0, -0.7, 0.7, -0.4, 0.4],
            tips: Vec::new(),
        }),
    });
    let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    assert_eq!(units.actor(content, &[identity; 5]), 0);
    units.input[f::VERSION] = VERSION as f64;
    units.input[f::ACTORS] = 1.0;
    units.input[f::DT] = 1.0 / 60.0;
    units.input[f::FIRST_PERSON] = -1.0;
    let input = &mut units.input[f::STRIDE..f::STRIDE + i::STRIDE];
    input[i::ID] = 3.0;
    input[i::GENERATION] = 1.0;
    input[i::PRESENT] = 1.0;
    input[i::ALPHA] = 1.0;
    input[i::HELD_CLIP] = -1.0;
    input[i::ROOT_QUATERNION + 3] = 1.0;
    // How far (rad) the gun is drawn turned from its line.
    let off = |units: &Units| {
        let (_, rig) = units.rider_source(0).unwrap();
        let q = rig.tree.node(rig.bones[4]).quaternion;
        2.0 * (q.w * s - q.y * s).abs().min(1.0).acos()
    };
    // Each frame the client gives the point its aim is on, ahead and to one side.
    let mut frame = 0.0;
    let mut pose = |units: &mut Units, commands: f64| {
        units.input[f::FRAME] = frame;
        frame += 1.0;
        units.input[f::COMMANDS] = commands;
        units.aim_walker(0, Some([3.0, 1.0, 4.0]), [usize::MAX; 2]);
        units.pose_frame();
        assert_eq!(units.header[h::STATUS], 0.0);
    };
    for _ in 0..30 {
        pose(&mut units, 0.0);
    }
    assert!(off(&units) > 0.3, "the gun turns toward the point: {}", off(&units));
    units.input[f::STRIDE + i::GENERATION] = 2.0;
    pose(&mut units, 0.0);
    assert!(off(&units) < 1e-6, "another generation starts on the line: {}", off(&units));
    for _ in 0..30 {
        pose(&mut units, 0.0);
    }
    assert!(off(&units) > 0.3, "and turns again: {}", off(&units));
    units.commands[c::ACTOR] = 0.0;
    units.commands[c::KIND] = k::PRESENTATION_RESET as f64;
    pose(&mut units, 1.0);
    assert!(off(&units) < 1e-6, "the same body alive again starts on the line: {}", off(&units));
}

// A seat can show its rider and name a pilot animation the banks lack (the
// gunship passenger's `standing`). He stands on the deck: the hull's speed
// is not his to run at, and its turns move neither his feet nor his chest.
#[test]
fn a_rider_without_his_seats_clip_stands_on_the_moving_deck() {
    use bfe_presentation::rider_sources::{Props, Source, Vehicles};
    use std::{cell::RefCell, rc::Rc};
    use three::{Euler, EulerOrder, Matrix4, Quaternion, Vector3};
    // A clip that holds every bone at one turn: idle none, a stride 0.5 rad.
    let held = |turn: f64, idle: bool| ClipInput {
        data: (0..8).flat_map(|_| [(turn / 2.0).sin(), 0.0, 0.0, (turn / 2.0).cos(), 0.0, 0.1, 0.0]).map(|x| x as _).collect(),
        idle,
        ..clip()
    };
    let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    for (own, running) in [(true, true), (true, false), (false, true), (false, false)] {
        let case = format!("own {own}, running {running}");
        let mut units = Units::new();
        let mut table = tables();
        // The idle, then every gait and turn in place.
        table.sets = [[Some(0), Some(1), Some(1), Some(1), Some(1), Some(1), Some(1), Some(1), Some(1)]; 3];
        table.alert = table.sets[0];
        table.upper = vec![vec![0, 1]];
        let content = units.load(Input { bones: bones(), clips: vec![held(0.0, true), held(0.5, false)], tables: table, walker: None });
        assert_eq!(units.actor(content, &[identity; 4]), 0);
        let vehicles = Rc::new(RefCell::new(Vehicles::default()));
        units.rider_sources.bind(&vehicles, &Rc::new(RefCell::new(Props::default())));
        vehicles.borrow_mut().rig(2);
        units.input[f::VERSION] = VERSION as f64;
        units.input[f::ACTORS] = 1.0;
        units.input[f::SOURCES] = 1.0;
        units.input[f::DT] = 1.0 / 60.0;
        units.input[f::FIRST_PERSON] = -1.0;
        let row = f::STRIDE..f::STRIDE + i::STRIDE;
        let input = &mut units.input[row.clone()];
        for (key, value) in [(i::ID, 7.0), (i::GENERATION, 1.0), (i::PRESENT, 1.0), (i::ALPHA, 1.0), (i::HELD_CLIP, -1.0),
            (i::ROOT_QUATERNION + 3, 1.0), (i::DIVE_TIME, 0.6), (i::SOURCE_PROP, -1.0), (i::SOURCE_TURRET, -1.0),
            (i::OWN, f64::from(u8::from(own)))] {
            input[key] = value;
        }
        let walk = |units: &mut Units, yaw: f64, speed: [f64; 2]| {
            let input = &mut units.input[row.clone()];
            input[i::YAW] = yaw;
            for (axis, speed) in [(0, speed[0]), (2, speed[1])] {
                input[i::VELOCITY + axis] = speed;
                input[i::PREVIOUS_VELOCITY + axis] = speed;
            }
        };
        let mount = |units: &mut Units, seat: Option<usize>, clip: f64, reset: bool| {
            let input = &mut units.input[row.clone()];
            let on = f64::from(u8::from(seat.is_some()));
            for key in [i::MOUNT_PRESENT, i::MOUNT_ALIVE, i::SEAT, i::RIDER_KIND] {
                input[key] = on;
            }
            input[i::RIDER] = 0.0;
            input[i::LEASE_FACTS] = 0.0;
            input[i::RIDER_SEAT] = seat.unwrap_or(0) as f64;
            input[i::RIDER_CLIP] = clip;
            input[i::RIDER_TIMED] = 1.0;
            input[i::RIDER_RESET] = f64::from(u8::from(reset));
        };
        let layers = |units: &Units| units.actor_animation(0).unwrap().base_layers().map(|(clip, ..)| clip).collect::<Vec<_>>();
        // On foot: a diagonal run, or at rest.
        walk(&mut units, 0.4, if running { [4.0, 4.0] } else { [0.0; 2] });
        for _ in 0..30 {
            units.frame();
        }
        assert_eq!(layers(&units).contains(&1), running, "{case}");
        // The hull climbs, banks and turns faster than a soldier's feet hold.
        let mut yaw = 0.4;
        let mut fly = |units: &mut Units, seat: usize, clip: f64, frames: usize| {
            for frame in 0..frames {
                yaw += 0.03;
                let mut turn = Quaternion::default();
                turn.set_from_euler(&Euler::new(0.2, yaw, -0.3, EulerOrder::YXZ));
                let mut deck = Matrix4::default();
                deck.compose(&Vector3::new(yaw * 10.0, 40.0, 2.0), &turn, &Vector3::new(1.0, 1.0, 1.0));
                vehicles.borrow_mut().epoch += 1.0;
                vehicles.borrow_mut().publish(0, seat, Source { frame: deck, shown: true, yaw, ..Default::default() });
                walk(units, yaw, [30.0 * yaw.sin(), 30.0 * yaw.cos()]);
                mount(units, Some(seat), clip, frame == 0);
                units.frame();
                if clip >= 0.0 {
                    assert!(units.actor_animation(0).unwrap().gunning.is_some(), "{case}: a seat's own clip still plays");
                    continue;
                }
                assert_eq!(layers(units), [0], "{case}, frame {frame}: he only stands");
                let (_, rig) = units.rider_source(0).unwrap();
                let root = rig.tree.node(rig.root);
                let same = root.quaternion.x * turn.x + root.quaternion.y * turn.y + root.quaternion.z * turn.z + root.quaternion.w * turn.w;
                assert!(same.abs() > 1.0 - 1e-9, "{case}, frame {frame}: he turns with the deck");
                assert!((root.position.x - yaw * 10.0).abs() < 1e-9);
                for &bone in &rig.bones {
                    let q = rig.tree.node(bone).quaternion;
                    assert!(q.w.abs() > 1.0 - 1e-6, "{case}, frame {frame}: a bone left the standing pose: {q:?}");
                }
            }
            yaw
        };
        fly(&mut units, 0, -1.0, 90);
        // To a seat with a clip of its own, and back.
        fly(&mut units, 1, 1.0, 10);
        let deck = fly(&mut units, 0, -1.0, 30);
        if running {
            // He gets out and runs on, his body the way he goes.
            mount(&mut units, None, -1.0, false);
            walk(&mut units, 0.0, [0.0, 6.0]);
            for _ in 0..30 {
                units.frame();
            }
            assert_eq!(layers(&units), [1], "{case}: he runs again");
            let animation = units.actor_animation(0).unwrap();
            assert!(animation.gunning.is_none() && animation.legs.abs() < 1e-6 && animation.facing == 0.0, "{case}");
        } else {
            // Killed aboard: his body keeps the heading it rode at.
            mount(&mut units, None, -1.0, false);
            walk(&mut units, deck + 1.0, [0.0; 2]);
            units.input[f::STRIDE + i::DEAD] = 1.0;
            if own {
                units.input[f::COMMANDS] = 1.0;
                units.commands[c::ACTOR] = 0.0;
                units.commands[c::KIND] = k::DIE as f64;
                units.commands[c::CLIP] = 1.0;
            } else {
                units.input[f::STRIDE + i::DEATH_PENDING] = 1.0;
                units.input[f::STRIDE + i::DEATH_CLIP] = 1.0;
            }
            units.frame();
            let animation = units.actor_animation(0).unwrap();
            assert_eq!(animation.action, bfe_pose::display::Action::Dead, "{case}");
            let off = animation.facing + animation.legs - deck;
            assert!(off.sin().abs() < 1e-6 && off.cos() > 0.0, "{case}: the corpse turned by {off}");
        }
    }
}

#[test]
fn a_thrown_soldier_has_the_wider_sphere_and_poses_every_frame_inside_it() {
    let mut u = Units::new();
    let content = u.load(Input { bones: bones(), clips: vec![clip()], tables: tables(), walker: None });
    let mut m = [0.; 16];
    for i in [0, 5, 10, 15] { m[i] = 1.; }
    let soldier = u.actor(content, &[m; 4]);
    u.input[f::VERSION] = VERSION as f64;
    u.input[f::ACTORS] = 1.;
    u.input[f::HAS_VIEW] = 1.;
    // One plane of the picture's edge: everything with z under 0 is out of it.
    for plane in 0..6 { u.input[f::FRUSTUM + plane * 4 + 3] = 100.; }
    u.input[f::FRUSTUM + 2] = 1.;
    u.input[f::FRUSTUM + 3] = 0.;
    let at = f::STRIDE + soldier * i::STRIDE;
    u.input[at + i::PRESENT] = 1.;
    u.input[at + i::GENERATION] = 1.;
    u.input[at + i::ALPHA] = 1.;
    u.input[at + i::HELD_CLIP] = -1.;
    u.input[at + i::ROOT_QUATERNION + 3] = 1.;
    u.input[f::FIRST_PERSON] = -1.;
    u.input[f::DT] = 1. / 60.;
    let posed = |u: &mut Units, air: f64, z: f64| {
        u.input[at + i::AIR] = air;
        for key in [i::POSITION, i::PREVIOUS_POSITION, i::AUTHORITATIVE_POSITION] { u.input[at + key + 2] = z; }
        for _ in 0..12 { u.frame(); }
        let clock = |u: &Units| u.actor_animation(soldier).unwrap().action_time;
        let start = clock(u);
        for _ in 0..3 { u.frame(); }
        clock(u) - start
    };
    // Before his body is measured, and in every ordinary state after, the sphere is the usual one.
    posed(&mut u, 3., 5.);
    assert_eq!(u.body_radius(soldier), 2.2);
    u.set_thrown_radius(content, 3.4);
    assert_eq!(u.body_radius(soldier), 3.4);
    // 3 m out of the picture a hand or a foot of his may still be in it.
    assert!((posed(&mut u, 3., -3.) - 3. / 60.).abs() < 1e-9);
    assert!((posed(&mut u, 3., -4.) - 3. / 60.).abs() > 1e-3);
    for air in [0., 1., 2.] {
        posed(&mut u, air, -3.);
        assert_eq!(u.body_radius(soldier), 2.2, "air {air}");
    }
}
