//! Ignored, windowless ocean readbacks. The harness uses only the sea
//! pipelines and a synthetic dome on the same attachment formats as battle.
mod gpu;

use super::{camera, out, tests::look, Frame, Pipelines, Resident, Source, Surface, View};
use crate::graphics::world::IDENTITY;
use gpu::{Gpu, Pixels, EDGE};
use serde_json::json;

fn source(stormy: bool, cell: u32, wind: u32, hole: bool) -> Source {
    let mut mask = vec![255; 16];
    let mut cells = Vec::new();
    for z in 0..4 {
        for x in 0..4 {
            if hole && (x, z) == (2, 1) {
                mask[z * 4 + x] = 0;
            } else {
                cells.push(json!([x, z, (x, z) == (1, 2)]));
            }
        }
    }
    let data = json!({
        "grid": 4, "cell": cell, "offset": [2*cell, 2*cell], "height": 0,
        "cells": cells, "look": {
            "OceanEnable": [1], "OscillationEnable": [0],
            "WindDirection": [1,0], "WindSpeed": [wind],
            "Tile": [2], "Velocity": [0.25,-0.1], "FoamTile": [3,4],
            "RefractionColor": [0,0,0,255], "ReflectionColor": [255,255,255,255]
        }
    });
    Source {
        main: Some(0),
        foam: Some(1),
        surface: Some(Surface::new(4, mask, look(&data, stormy)).unwrap()),
    }
}

fn frame(enhanced: bool, seconds: f64, height: f64) -> Frame {
    let mut view = View {
        values: [0.; camera::LEN],
    };
    view.values[camera::EYE + 1] = height;
    let mut phase = [0.; out::STRIDE];
    phase[out::OCEAN_TIME] = seconds;
    Frame::read(&view, &phase, enhanced, 1).unwrap()
}

fn eye_camera(height: f32, down: bool, near: f32, far: f32) -> [f32; 244] {
    let mut c = [0.; 244];
    let mut p = IDENTITY;
    p[10] = -(far + near) / (far - near);
    p[11] = -1.;
    p[14] = -2. * near * far / (far - near);
    p[15] = 0.;
    c[..16].copy_from_slice(&p);
    let mut v = IDENTITY;
    if down {
        // A negative height looks up at the back of the triangles.
        let s = height.signum();
        v[5] = 0.;
        v[6] = s;
        v[9] = -s;
        v[10] = 0.;
        v[14] = -height.abs();
    } else {
        v[13] = -height;
    }
    c[16..32].copy_from_slice(&v);
    c[camera::EYE + 1] = height;
    c[camera::SUN_DIRECTION + 1] = -1.;
    c[camera::RESOLUTION..camera::RESOLUTION + 2].fill(EDGE as f32);
    c.copy_within(..36, 200);
    c
}

fn at(x: usize, y: usize) -> usize {
    y * EDGE as usize + x
}

fn visible(p: &Pixels) -> usize {
    p.rgba.iter().filter(|color| color[3] > 0.).count()
}

fn changed_depth(a: &Pixels, b: &Pixels) -> usize {
    a.depth
        .iter()
        .zip(&b.depth)
        .filter(|&(x, y)| *x < 1. && *y < 1. && (x - y).abs() > 1e-6)
        .count()
}

fn mean(p: &Pixels, channel: usize) -> f32 {
    p.rgba.iter().map(|pixel| pixel[channel]).sum::<f32>() / p.rgba.len() as f32
}

#[test]
#[ignore = "requires Metal or Vulkan, including software Vulkan"]
fn classic_sea_masks_patches_writes_depth_and_reprojects_asymmetric_eyes() {
    let gpu = Gpu::new();
    assert!(gpu.upload(Source::default()).is_none());
    let mut sea = gpu.upload(source(false, 12, 20, true)).unwrap();
    let start = frame(false, 0., 32.);
    gpu.publish(&mut sea, Some(&start), false, [0.; 4]);
    assert!(sea.active() && !sea.has_spray() && sea.haze().is_none());
    let top = eye_camera(32., true, 1., 512.);
    let a = gpu.render(&sea, &top, false, 1., false);
    assert_eq!(a.draws, 1);
    assert!(visible(&a) > 7_000 && visible(&a) < 11_000);
    let patch = at(52, 76);
    assert!(a.rgba[patch][2] > 0.45 && a.depth[patch] < 1.);
    for dry in [at(76, 52), at(2, 64), at(64, 125)] {
        assert_eq!(a.rgba[dry], [0.; 4]);
        assert_eq!(a.depth[dry], 1.);
        assert_eq!(a.motion[dry], [0.25, -0.5]);
    }
    // Red foam over the blue main map, without sunlight.
    assert!(a.rgba.iter().any(|p| p[0] > 0.10));
    let blocked = gpu.render(&sea, &top, false, 0., false);
    assert_eq!(visible(&blocked), 0);

    for (sign, x, y) in [(1., 56, 56), (-1., 72, 48)] {
        let mut eye = top;
        eye[8] = sign * 0.125;
        eye[9] = sign * 0.0625;
        eye[28] = -sign * 0.032;
        eye[32] = sign * 0.032;
        eye.copy_within(..36, 200);
        eye[208] += 0.25;
        eye[209] -= 0.125;
        let still = gpu.render(&sea, &eye, false, 1., false);
        assert_eq!(still.rgba[at(x - 1, y)][3], 1.);
        assert_eq!(still.rgba[at(x, y)][3], 0.);
        eye[236] = 2. / EDGE as f32;
        let shifted = gpu.render(&sea, &eye, false, 1., false);
        assert_eq!(shifted.rgba[at(x, y)][3], 1.);
        assert_eq!(shifted.rgba[at(x + 1, y)][3], 0.);
        let [vx, vy] = shifted.motion[at(x, y)];
        assert!((vx - 0.125).abs() < 0.0003 && (vy - 0.0625).abs() < 0.0003);
    }

    let mut next = frame(false, 0.125, 32.);
    next.anisotropy = 4;
    gpu.publish(&mut sea, Some(&next), false, [0.; 4]);
    let b = gpu.render(&sea, &top, false, 1., false);
    assert!(changed_depth(&a, &b) > 3_000);
    assert!(b.rgba[patch][2] > 0.45);
    let underside = gpu.render(&sea, &eye_camera(-32., true, 1., 512.), false, 1., false);
    assert!(underside.depth[at(52, 52)] < 1.);
    let mut hdr = top;
    hdr[camera::SUN_COLOR..camera::SUN_COLOR + 3].fill(24.);
    let energy = gpu.render(&sea, &hdr, true, 1., false);
    assert!(energy.rgba.iter().any(|p| p[2] > 1.));
    hdr[camera::FOG_RANGE..camera::FOG_RANGE + 2].copy_from_slice(&[2., 15.]);
    hdr[camera::FOG_COLOR..camera::FOG_COLOR + 3].copy_from_slice(&[0.25, 0.5, 0.75]);
    let fogged = gpu.render(&sea, &hdr, true, 1., false);
    assert_eq!(fogged.rgba[patch], [0.25, 0.5, 0.75, 1.]);

    // A quarter into the fog: the 2004 game's sea eases into it, the 2005 game's does not.
    let mut far = top;
    far[camera::FOG_RANGE..camera::FOG_RANGE + 2].copy_from_slice(&[24., 56.]);
    far[camera::FOG_COLOR..camera::FOG_COLOR + 3].fill(1.);
    let share = |even: bool| {
        let mut water = source(false, 12, 20, true);
        water.surface.as_mut().unwrap().look.params.fog[0] = f32::from(even);
        let mut sea = gpu.upload(water).unwrap();
        gpu.publish(&mut sea, Some(&start), false, [0.; 4]);
        let [clear, fogged] = [&top, &far].map(|eye| gpu.render(&sea, eye, false, 1., false).rgba[patch][0]);
        (fogged - clear) / (1. - clear)
    };
    let (eased, even) = (share(false), share(true));
    assert!((even - 0.25).abs() < 0.06, "{even}");
    let expected = even * even * (3. - 2. * even);
    assert!((eased - expected).abs() < 0.01, "{eased}, not {expected}");

    gpu.publish(&mut sea, None, false, [0.; 4]);
    let off = gpu.render(&sea, &top, false, 1., false);
    assert_eq!((off.draws, visible(&off)), (0, 0));

    // Isolate the material velocity. The two projections, clocks, waves,
    // mask, foam and image IDs are identical between the controls.
    let sample = |moving: bool| {
        let mut stripes = source(false, 12, 20, true);
        stripes.main = Some(3);
        if !moving {
            stripes.surface.as_mut().unwrap().look.params.flow[..2].fill(0.);
        }
        let mut ocean = gpu.upload(stripes).unwrap();
        gpu.publish(&mut ocean, Some(&frame(false, 1., 32.)), false, [0.; 4]);
        gpu.render(&ocean, &top, false, 1., false)
    };
    let moving = sample(true);
    let stationary = sample(false);
    assert_eq!(moving.depth, stationary.depth);
    assert_eq!(moving.motion, stationary.motion);
    let changed = moving
        .rgba
        .iter()
        .zip(&stationary.rgba)
        .filter(|(a, b)| (a[0] - b[0]).abs() > 0.1)
        .count();
    assert!(changed > 800, "no crossed texture drift ({changed} pixels)");
}

#[test]
#[ignore = "requires Metal or Vulkan, including software Vulkan"]
fn enhanced_sea_reflects_the_capture_holds_it_and_moves_both_depth_banks() {
    let gpu = Gpu::new();
    let mut sea = gpu.upload(source(false, 256, 30, false)).unwrap();
    let dome = gpu.dome();
    let mut current = frame(true, 0., 32.);
    current.view.values[camera::AMBIENT] = 1.;
    gpu.publish(&mut sea, Some(&current), false, [0.; 4]);
    assert!(sea.has_spray() && sea.haze().is_none());
    assert_eq!(gpu.capture(&sea, &current, &dome), 6);
    assert_eq!(gpu.capture(&sea, &current, &dome), 0);
    let top = eye_camera(32., true, 1., 512.);
    let a = gpu.render(&sea, &top, false, 1., false);
    assert_eq!(visible(&a), (EDGE * EDGE) as usize);
    assert!(mean(&a, 0) > 0.02 && mean(&a, 2) == 0.);
    current.view.values[camera::AMBIENT] = 0.;
    current.view.values[camera::AMBIENT + 2] = 1.;
    current.seconds = 0.125;
    gpu.publish(&mut sea, Some(&current), false, [0.; 4]);
    assert_eq!(gpu.capture(&sea, &current, &dome), 0);
    let b = gpu.render(&sea, &top, true, 1., false);
    assert!(mean(&b, 0) > 0.02 && mean(&b, 2) == 0.);
    assert!(changed_depth(&a, &b) > 8_000);
    assert!(b.motion.iter().any(|[x, y]| x.abs() + y.abs() > 0.001));
    current.seconds = 1.;
    gpu.publish(&mut sea, Some(&current), false, [0.; 4]);
    assert_eq!(gpu.capture(&sea, &current, &dome), 6);
    let blue = gpu.render(&sea, &top, true, 1., false);
    assert!(mean(&blue, 2) > 0.02 && mean(&blue, 0) == 0.);

    // At 12 m elevation the ray at (64,66) is still 9.5 m above the
    // mean level at 64 m, higher than all five amplitudes combined.
    // It meets the outer rings at roughly 307 m, inside the wet mask.
    current.view.values[camera::EYE + 1] = 12.;
    gpu.publish(&mut sea, Some(&current), false, [0.; 4]);
    assert_eq!(gpu.capture(&sea, &current, &dome), 6);
    let near = gpu.render(&sea, &eye_camera(12., false, 0.3, 64.), false, 1., false);
    let far = gpu.render(&sea, &eye_camera(12., false, 2., 1024.), false, 1., false);
    assert_eq!(near.depth[at(64, 66)], 1.);
    assert!(far.depth[at(64, 66)] < 1.);
    assert!(near.depth[at(64, 100)] < 1.);
    assert!(far.depth[at(64, 100)] < 1.);

    // A live mode transition needs fresh sky data even if the clock
    // paused and the camera remained fixed.
    current.enhanced = false;
    gpu.publish(&mut sea, Some(&current), false, [0.; 4]);
    assert!(sea.dry_probe().is_none());
    current.enhanced = true;
    current.view.values[camera::AMBIENT_TOP] = 1.;
    gpu.publish(&mut sea, Some(&current), false, [0.; 4]);
    assert_eq!(gpu.capture(&sea, &current, &dome), 6);
    let poles = gpu.render(&sea, &eye_camera(12., true, 1., 512.), true, 1., false);
    assert!(mean(&poles, 1) > mean(&poles, 0) + 0.001);
}

#[test]
#[ignore = "requires Metal or Vulkan, including software Vulkan"]
fn storm_sea_uses_panorama_flash_spray_and_mod_owned_sky_fallback() {
    let gpu = Gpu::new();
    let mut sea = gpu.upload(source(true, 256, 30, false)).unwrap();
    let mut current = frame(true, 6.06, 10.);
    let eye = eye_camera(10., false, 0.3, 1024.);
    let strike = [10., 28., -80., 1.];
    gpu.publish(&mut sea, Some(&current), false, strike);
    assert!(sea.stormy() && sea.dry_probe().is_none());
    assert_eq!(sea.haze().unwrap().2, 32 * 22 * 3);
    let fallback = gpu.render(&sea, &eye, false, 1., false);
    gpu.publish(&mut sea, Some(&current), true, [0.; 4]);
    let red = gpu.render(&sea, &eye, false, 1., false);
    assert!(mean(&red, 0) > mean(&fallback, 0) + 0.01);
    gpu.publish(&mut sea, Some(&current), true, strike);
    let flash = gpu.render(&sea, &eye, false, 1., false);
    assert!(mean(&flash, 1) > mean(&red, 1) + 0.005);
    assert_eq!(fallback.depth, flash.depth);
    gpu.publish(&mut sea, Some(&current), false, strike);
    let restored = gpu.render(&sea, &eye, false, 1., false);
    assert_eq!(restored.rgba, fallback.rgba);

    for wide in [false, true] {
        let spray = gpu.render(&sea, &eye, wide, 1., true);
        assert_eq!(spray.draws, 1);
        assert!(visible(&spray) > 0);
        assert!(spray.depth.iter().all(|&d| d == 1.));
        assert!(spray.motion.iter().all(|&m| m == [0.25, -0.5]));
        let mut soft = eye;
        soft[240] = 1.;
        gpu.soft_depth(1.);
        let unobstructed = gpu.render(&sea, &soft, wide, 1., true);
        assert_eq!(unobstructed.rgba, spray.rgba);
        gpu.soft_depth(0.);
        let occluded = gpu.render(&sea, &soft, wide, 1., true);
        assert_eq!(visible(&occluded), 0);
    }

    current.enhanced = false;
    gpu.publish(&mut sea, Some(&current), true, strike);
    assert!(sea.active() && sea.haze().is_none() && !sea.has_spray());
    assert_eq!(gpu.render(&sea, &eye, false, 1., true).draws, 0);
    assert_eq!(gpu.render(&sea, &eye, false, 1., false).draws, 1);
}
