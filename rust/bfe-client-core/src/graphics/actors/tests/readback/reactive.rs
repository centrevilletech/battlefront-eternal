//! Exercise mask generation through the battle pass, including the
//! different raster conventions required by temporal backends.
use super::*;
use crate::{graphics::particles::Frame, online::particles::Recipe};
use bfe_upscale::MaskGrid;
use bfe_render::{effects as fx, post_chain::layout::facts as f};

fn values(device: &Device, queue: &Queue, target: &Target) -> Vec<u8> {
    let view = target.reactive_mask().unwrap();
    assert_eq!(view.texture().format(), TextureFormat::R8Unorm);
    read_pixels(device, queue, view.texture())
        .as_chunks::<{ 4 * SIZE as usize }>()
        .0
        .iter()
        .flat_map(|row| row[..SIZE as usize].iter().copied())
        .collect()
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn blended_mask_tracks_the_visible_sprite_across_eyes_looks_and_foreground() {
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let (mut world, mut actors, mut record) = actor_scene();
    let mut bank = input(&[]);
    bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    let mut view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[1., 10.]);
    let mut sprites = Frame::new(false, &[0.; 64 * 4]);
    sprites.register(
        0,
        Recipe {
            image: 0,
            analytic: false,
            bolt: false,
            additive: false,
        },
    );
    world.particles = Some(Box::new(sprites));
    let mut rows = [0.; fx::INPUT_LEN];
    rows[fx::IN_DRAWS] = 1.;
    rows[fx::DRAW_AT..fx::DRAW_AT + 6].copy_from_slice(&[0., 0., 1., 0., 12., 1.]);
    let mut data = [0.; 12 + 21];
    data[15..19].fill(1.);
    data[19] = 0.25;
    data[31..33].fill(1.);
    let mut facts = [0.; f::LEN];
    facts[f::HDR] = 1.;
    facts[f::HDR_THRESHOLD] = 0.5;
    facts[f::HDR_FACTOR] = 1.;
    facts[f::HDR_PASSES] = 2.;
    facts[f::HDR_WEIGHT] = 1.;
    let mut eyes = [0, 1].map(|_| {
        let mut t = Target::new(&device, [SIZE; 2]);
        t.post_view.output = [SIZE; 2];
        t.post_view.temporal = true;
        assert!(t.reactive_mask().is_none());
        t.track_effects(&device, Some(MaskGrid::Raster));
        t
    });
    let first = eyes[0].reactive_mask().unwrap().clone();
    assert_ne!(Some(&first), eyes[1].reactive_mask());
    let mut render = |target: &Target, x: f32, z: f32, hdr: bool, shift: [f32; 2], hand: bool| {
        data[12] = x;
        data[14] = z;
        world.particles.as_mut().unwrap().publish(&rows, &data);
        world.set_post(hdr, 1., false, 0.25, &facts);
        actors.pose(&bank, &[], 0..0);
        if hand {
            record[draw::REC_WORLD + 14] = -5.;
            let bones = [IDENTITY.map(|v| v as f32); 2];
            actors.append_view(&input(&[record]), bones.as_flattened(), 1, Arms { scale: 5., ..Arms::OWN });
        }
        let resident = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        let (encoder, _) = pipe.encode(
            &device,
            &queue,
            resident,
            Sample {
                view: &view,
                previous: &view,
                offset: [shift[0] / 32., -shift[1] / 32., 0.],
                headset: false,
            },
            target,
        );
        queue.submit([encoder.finish()]);
        read_pixels(&device, &queue, &target.color)
    };
    let base = render(&eyes[0], 0., 0.5, false, [0.; 2], false);
    let mask = values(&device, &queue, &eyes[0]);
    let center = 32 * 64 + 32;
    let full = mask[center];
    assert!((229..=230).contains(&full), "{full}");
    for (p, &v) in base.as_chunks::<4>().0.iter().zip(&mask) {
        assert_eq!(v, if p[0] > 0 { full } else { 0 });
    }
    assert_eq!(mask.iter().filter(|&&v| v > 0).count(), 256);
    render(&eyes[1], -0.5, 0.5, true, [0.; 2], false);
    assert_eq!(values(&device, &queue, &eyes[1])[center - 16], full);
    assert_eq!(values(&device, &queue, &eyes[0]), mask);
    for hdr in [true, false] {
        render(&eyes[0], 0., 0.5, hdr, [0.; 2], false);
        assert_eq!(values(&device, &queue, &eyes[0]), mask);
        render(&eyes[0], 0., 0.9, hdr, [0.; 2], false);
        assert!(values(&device, &queue, &eyes[0]).iter().all(|&p| p == 0));
    }
    // Red hand against red sprite. Only the foreground depth identifies it.
    render(&eyes[0], 0., 0.5, false, [0.; 2], true);
    let arm = values(&device, &queue, &eyes[0]);
    assert_eq!(arm[center], 0);
    assert_eq!(arm[center - 7], full);

    let jitter = [0.375, -0.25];
    render(&eyes[0], 0., 0.5, false, jitter, false);
    assert_eq!(values(&device, &queue, &eyes[0]), mask);
    eyes[0].track_effects(&device, Some(MaskGrid::Stable));
    render(&eyes[0], 0., 0.5, false, jitter, false);
    let stable = values(&device, &queue, &eyes[0]);
    assert_eq!(stable[center], full);
    assert!(stable[center - 9].abs_diff(86) <= 1);
    assert!(stable[center + 8 * 64].abs_diff(57) <= 1);
    assert_eq!(stable[center + 8], 0);
    assert_eq!(stable[center - 9 * 64], 0);
    assert_eq!(eyes[0].reactive_mask(), Some(&first));
    eyes[0].track_effects(&device, None);
    assert!(eyes[0].reactive_mask().is_none());
    assert_eq!(render(&eyes[0], 0., 0.5, false, [0.; 2], false), base);
    eyes[1].resize(&device, [63, 45]);
    assert!(eyes[1].reactive_mask().is_none());
}
