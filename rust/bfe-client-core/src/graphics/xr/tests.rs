use super::*;

#[test]
fn local_changes_apply_at_display_time_and_survive_frames_without_world_views() {
    use xr::ReferenceSpaceType as Space;
    let at = xr::Time::from_nanos;
    let mut changes = LocalChanges::default();
    changes.schedule(Space::VIEW, at(10));
    changes.schedule(Space::STAGE, at(10));
    changes.schedule(Space::LOCAL, at(30));
    changes.schedule(Space::LOCAL, at(20));
    changes.advance(at(19));
    assert!(!changes.take_reset());
    changes.advance(at(20));
    assert!(changes.take_reset());
    assert!(!changes.take_reset());
    changes.advance(at(29));
    assert!(!changes.take_reset());

    // A skipped frame and a view-locked menu advance the runtime clock.
    changes.advance(at(31));
    changes.advance(at(32));
    changes.advance(at(33));
    assert!(changes.take_reset());
    changes.advance(at(34));
    assert!(!changes.take_reset());

    // A new READY session must also reset even without a LOCAL event.
    changes.reset = true;
    changes.advance(at(35));
    assert!(changes.take_reset());
    assert!(!changes.take_reset());
}

#[test]
fn invalid_local_pose_preserves_the_menu_deadline_but_never_a_world_pair() {
    let gap = Pending::Untracked(xr::Time::from_nanos(17));
    assert_eq!(gap.time().unwrap().as_nanos(), 17);
    assert!(gap.eyes().is_none());
    assert!(Pending::Skipped.time().is_none());
    assert!(Pending::Idle.eyes().is_none());
}

#[test]
fn tracking_must_supply_both_poses_and_preserve_asymmetric_optics() {
    let p = xr::ViewStateFlags::POSITION_VALID;
    let q = xr::ViewStateFlags::ORIENTATION_VALID;
    let mut views = [xr::View::default(); 2];
    views[0].pose.position.x = -0.032;
    views[1].pose.position.x = 0.032;
    views[0].pose.orientation = xr::Quaternionf::IDENTITY;
    views[0].fov = xr::Fovf {
        angle_left: -1.,
        angle_right: 0.7,
        angle_up: 0.9,
        angle_down: -0.8,
    };
    assert!(stereo_views(p, &views).is_none());
    assert!(stereo_views(q, &views).is_none());
    assert!(stereo_views(p | q, &views[..1]).is_none());
    let eyes = stereo_views(p | q, &views).unwrap().map(Eye::from);
    assert_eq!(eyes[0].orientation, [0., 0., 0., 1.]);
    assert_eq!(eyes[0].fov, [-1., 0.7, 0.9, -0.8]);
    assert_eq!(eyes[1].position[0] - eyes[0].position[0], 0.064);
}

fn menu_eyes() -> [Eye; 2] {
    [-0.032, 0.032].map(|x| Eye {
        position: [x, 0., 0.],
        orientation: [0., 0., 0., 1.],
        fov: if x < 0. {
            [-0.9, 0.6, 0.7, -0.8]
        } else {
            [-0.6, 0.9, 0.7, -0.8]
        },
    })
}

#[test]
fn menu_fits_the_view_at_wide_and_tall_aspects() {
    use crate::graphics::stereo::menu_extent;
    for aspect in [21. / 9., 16. / 9., 4. / 3., 9. / 16.] {
        for pair in [Some(menu_eyes()), None] {
            let [w, h] = menu_extent(aspect, pair);
            assert!(w > 0. && h > 0. && w <= 2.1 && h <= 1.351);
            assert!((w / h - aspect).abs() < 1e-5);
        }
    }
    let mut invalid = menu_eyes();
    invalid[1].orientation = [0.; 4];
    assert_eq!(menu_extent(1., Some(invalid)), menu_extent(1., None));
    assert_eq!(menu_extent(f32::NAN, None), menu_extent(1., None));
}

#[test]
fn menu_is_bounded_by_the_inward_edge_of_either_canted_eye() {
    use crate::graphics::stereo::menu_extent;
    for (index, sign) in [(0, 1.), (1, -1.)] {
        for angle in [0., 0.11_f32] {
            let mut eyes = menu_eyes();
            let (sin, cos) = (angle * sign * 0.5).sin_cos();
            eyes[index].orientation = [0., sin, 0., cos];
            let [width, _] = menu_extent(16. / 9., Some(eyes));
            let edge = 1.5 * (0.6 - angle).tan() - 0.032;
            assert!((width * 0.5 - edge).abs() < 1e-5);
        }
    }
    let mut eyes = menu_eyes();
    eyes[1].fov[2] = 0.29;
    eyes[1].position[1] = -0.012;
    let [_, height] = menu_extent(9. / 16., Some(eyes));
    assert!((height * 0.5 - (1.5 * 0.29_f32.tan() - 0.012)).abs() < 1e-5);
}

/// Exercise the complete native path with the selected OpenXR simulator.
/// Its mirror or frame capture should see red on the left, blue on the right.
#[test]
#[ignore = "requires an active stereo OpenXR simulator with Vulkan support"]
fn submit_native_stereo_frames() -> Result<(), String> {
    use std::time::{Duration, Instant};
    let (_instance, _adapter, device, queue, mut headset) = Xr::new()?;
    let sizes = headset.sizes();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut frame = 0;
    while frame < 10 {
        if Instant::now() >= deadline {
            return Err("Timed out waiting for stereo tracking from the simulator".into());
        }
        // A menu acquires its own frame without first locating a world.
        let prediction = if frame >= 3 {
            let eyes = headset.predict()?;
            eyes.zip(headset.pending.time())
        } else {
            None
        };
        if frame != 1 && frame != 4 {
            let Some(eyes) = headset.begin()? else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            assert_ne!(eyes[0].position, eyes[1].position);
            if let Some((expected, time)) = prediction {
                assert_eq!(headset.pending.time().unwrap().as_nanos(), time.as_nanos());
                for (early, late) in expected.into_iter().zip(eyes) {
                    assert_eq!(early.position, late.position);
                    assert_eq!(early.orientation, late.orientation);
                    assert_eq!(early.fov, late.fov);
                }
            }
        }
        let mut drawn = Vec::new();
        let draw = |eye: usize, view: &wgpu::TextureView, format, size| {
            assert_eq!(size, sizes[eye]);
            assert_eq!(format, view.texture().format());
            assert_eq!([view.texture().width(), view.texture().height()], size);
            let mut encoder = device.create_command_encoder(&Default::default());
            let color = [wgpu::Color::RED, wgpu::Color::BLUE][eye];
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            queue.submit([encoder.finish()]);
            drawn.push(eye);
            Ok(())
        };
        match frame {
            0 => headset.cancel()?,
            1 | 4 => {
                headset.submit_ui(draw, 16. / 9.)?;
                if drawn.is_empty() {
                    continue;
                }
                assert_eq!(drawn, [0]);
            }
            2 => assert_eq!(
                headset.submit(|_, _, _, _| Err("injected draw failure".into())),
                Err("injected draw failure".into())
            ),
            _ => {
                headset.submit(draw)?;
                assert_eq!(drawn, [0, 1]);
            }
        }
        assert!(matches!(headset.pending, Pending::Idle));
        frame += 1;
    }
    Ok(())
}
