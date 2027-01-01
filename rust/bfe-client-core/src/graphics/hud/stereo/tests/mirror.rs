//! Exercise the desktop mirror and screenshot writer with an asymmetric
//! projection, non-square eye texture, top-down world and bottom-up HUD.
use super::*;
use crate::graphics::{
    capture::{rgba, Capture},
    composite,
    eye_hud::panel,
};
use bfe_render::cameras::layout::shader_frame as frame;

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn mirrored_instruments_are_round_and_screenshots_match_the_window() {
    let (device, queue) = gpu();
    let eyes = views(0., [0.; 3], 0.);
    let mirror = Located::new(eyes, Sight::default(), 1.).mirror().unwrap();
    let [cx, cy] = expected(&eyes[0], [0., 0., -panel::DISTANCE]);
    let p = &eyes[0].values[frame::PROJECTION..];
    let mut composite = Composite::new(&device);
    let (w, h) = (437, 391);
    composite.upload(&device, [w, h]);
    let scene = materials::texture(
        &device,
        "mirror world",
        [w, h],
        materials::COLOR,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        1,
    );
    let mut world = Vec::new();
    let mut hud = vec![0; (w * h * 4) as usize];
    // A sphere-like marker at the center and a square map at the upper right.
    for y in 0..h {
        for x in 0..w {
            let a = 2. * ((f64::from(x) + 0.5) / f64::from(w) - cx) / p[0];
            let b = 2. * (cy - (f64::from(y) + 0.5) / f64::from(h)) / p[5];
            world.extend_from_slice(if a * a + b * b < 0.01 {
                &[255, 0, 0, 255]
            } else {
                &[0, 42, 0, 255]
            });
            if (a - 0.41).abs() < 0.09 && (b - 0.32).abs() < 0.09 {
                let offset = (((h - y - 1) * w + x) * 4) as usize;
                hud[offset..offset + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
    }
    materials::write(&queue, &scene, &world);
    materials::write(&queue, &composite.overlay, &hud);
    let image = scene.create_view(&Default::default());
    let overlay = composite.view.clone();
    // The mirror transform must not overwrite the grade, and the capture
    // needs the same grade even though it owns a separate compositor.
    let mut chain = bfe_render::post_chain::PostChain::default();
    chain.set_picture(0.75, 1.);
    composite.set_grade(&queue, chain.scene_grade());
    let capture = Capture::new(
        &device,
        &queue,
        &image,
        &composite,
        Some(overlay.clone()),
        Some(mirror),
    );
    for size in [[606, 337], [277, 512], [769, 192], [320, 320]] {
        let output = materials::texture(
            &device,
            "spectator window",
            size,
            materials::COLOR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        );
        composite.compose(
            &device,
            &queue,
            Some(&image),
            &output.create_view(&Default::default()),
            materials::COLOR,
            None,
            Some(composite::Stereo::Mirror(&overlay, &mirror)),
        );
        let pixels = rgba(&device, &queue, &output, true).unwrap();
        let shot = capture
            .pixels(size, || panic!("unexpected desktop GL fallback"))
            .unwrap();
        assert_eq!(pixels.len(), shot.len());
        assert!(pixels == shot);
        assert_eq!(pixels.as_chunks::<4>().0.iter().map(|p| p[0]).max(), Some(191));
        assert_eq!(pixels.as_chunks::<4>().0.iter().map(|p| p[2]).max(), Some(255));
        for channel in [0, 2] {
            let mut lo = size;
            let mut hi = [0; 2];
            for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                if pixel[channel] > 127 {
                    let point = [i as u32 % size[0], i as u32 / size[0]];
                    for k in 0..2 {
                        lo[k] = lo[k].min(point[k]);
                        hi[k] = hi[k].max(point[k]);
                    }
                }
            }
            let [dx, dy] = [0, 1].map(|k| hi[k].saturating_sub(lo[k]));
            assert!(
                dx > 12 && dx.abs_diff(dy) <= 2,
                "{size:?} {channel} {lo:?} {hi:?}"
            );
            for k in 0..2 {
                if channel == 0 {
                    assert!((lo[k] + hi[k] + 1).abs_diff(size[k]) <= 2);
                } else {
                    assert!(lo[k] > size[k] / 2 && hi[k] < size[k] - 1);
                }
            }
        }
        if size[0] == 769 || size[0] == 277 {
            assert_eq!(&pixels[..4], &[0, 0, 0, 255]);
        }
    }
}
