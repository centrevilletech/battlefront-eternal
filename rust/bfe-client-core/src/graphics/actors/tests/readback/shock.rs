//! The overlay uses existing, globally indexed actor geometry. Put an
//! unrelated part first to catch accidental zero-based vertex addressing.
use super::*;
use crate::online::lightning::ShockOverlay;

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn shocks_follow_bones_in_both_eyes_reject_cover_and_clear_with_the_owner() {
    use bfe_render::post_chain::layout::facts as f;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, body) = actor_scene();
    let mut facts = [0.; f::LEN];
    facts[f::HDR] = 1.;
    facts[f::HDR_THRESHOLD] = 0.5;
    facts[f::HDR_FACTOR] = 1.;
    facts[f::HDR_PASSES] = 2.;
    facts[f::HDR_WEIGHT] = 1.;
    let mut left = body;
    left[draw::REC_WORLD + 12] = -0.5;
    let mut right = body;
    right[draw::REC_WORLD] = -1.;
    right[draw::REC_WORLD + 12] = 0.5;
    // Keep a finite view direction at the projected center. At z = 0 the
    // side triangles would be seen edge-on under this identity projection.
    let hit = ShockOverlay {
        time: 0.15,
        intensity: 1.,
        seed: 2.,
        color: [0.1, 0.45, 3.],
    };
    for (visible, depth, hdr, raised) in [
        (false, -0.75, false, false),
        (true, -0.75, false, false),
        (true, -0.75, false, true),
        (true, 0.95, false, true),
        (true, -0.75, true, true),
        (false, -0.75, false, true),
    ] {
        world.set_post(hdr, 1., false, 0.25, &facts);
        left[draw::REC_WORLD + 14] = depth;
        right[draw::REC_WORLD + 14] = depth;
        let mut bone = IDENTITY.map(|v| v as f32);
        bone[13] = if raised { 0.25 } else { 0. };
        let mut bank = input(&[body, left, right]);
        bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
        actors.shocks.begin();
        if visible {
            actors.shocks.body(1..3, || Some(hit));
        }
        actors.pose(&bank, [bone; 2].as_flattened(), 0..3);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        for dx in [-4, 4] {
            let mut view = View {
                values: bank[..frame::LEN].try_into().unwrap(),
            };
            view.values[frame::VIEW + 12] = f64::from(dx) / 32.;
            let sample = Sample {
                view: &view,
                previous: &view,
                offset: [0.; 3],
                headset: true,
            };
            let (encoder, _) = pipeline.encode(&device, &queue, resident, sample, &target);
            queue.submit([encoder.finish()]);
            let pixels = read_pixels(&device, &queue, &target.color);
            let data = pixels.as_chunks::<4>().0;
            let y = if raised { 24 } else { 32 };
            let at = |x: i32, y: usize| data[y * SIZE as usize + (x + dx) as usize];
            let live = visible && depth < 0.8;
            for x in [16, 48] {
                let center = at(x, y);
                assert_eq!(
                    center[2] > 80,
                    live,
                    "eye {dx} x {x} hdr {hdr} raised {raised} color {center:?}"
                );
                if !hdr {
                    assert_eq!(at(x, if raised { 32 } else { 24 })[2], 0);
                }
            }
            if !hdr {
                assert_eq!(at(32, y), [255, 0, 0, 255]);
                if !live {
                    assert!(data.iter().all(|p| p[2] == 0));
                }
            }
        }
    }
}
