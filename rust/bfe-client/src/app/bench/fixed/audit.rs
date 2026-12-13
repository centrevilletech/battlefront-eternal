//! A publication is evidence of submitted work, not of visible pixels.
//! Render counterfactual frames and a final repeat of the unchanged scene
//! so offscreen, occluded or absent effects can be distinguished from noise.
use crate::{
    graphics::Context,
    scene::{Scene, View},
};
use bfe_render::{cameras::layout::shader_frame as frame, effects as fx};
use serde_json::{json, Value};
use std::path::Path;

fn difference(original: &[u8], test: &[u8]) -> Result<Value, String> {
    if original.len() != test.len() || !test.len().is_multiple_of(4) {
        return Err("diagnostic frame size changed".into());
    }
    let (mut changed, mut visible, mut max) = (0, 0, 0u8);
    let mut sum = 0usize;
    for (a, b) in original
        .as_chunks::<4>()
        .0
        .iter()
        .zip(test.as_chunks::<4>().0)
    {
        let mut peak = 0;
        for channel in 0..3 {
            let delta = a[channel].abs_diff(b[channel]);
            peak = peak.max(delta);
            sum = sum
                .checked_add(usize::from(delta))
                .ok_or("diagnostic color sum overflow")?;
        }
        if peak > 0 {
            changed += 1;
        }
        if peak >= 4 {
            visible += 1;
        }
        max = max.max(peak);
    }
    Ok(json!({"pixels": changed, "pixelsAtLeast4": visible, "maxChannel": max, "sumRgb": sum}))
}

pub(super) fn record(
    graphics: &Context,
    scene: &mut Scene,
    view: &View,
    out: &Path,
    original: &[u8],
    spec: &str,
) -> Result<(), String> {
    let bridge = &scene.bridge;
    let input = &bridge.r.effects.input;
    let mut kinds = [0usize; 5];
    for row in input[fx::DRAW_AT..]
        .as_chunks::<{ fx::DRAW_STRIDE }>()
        .0
        .iter()
        .take(input[fx::IN_DRAWS] as usize)
    {
        if let Some(count) = kinds.get_mut(row[0] as usize) {
            *count += 1;
        }
    }
    let [batches, meshes, models, copies, targets] = kinds;
    let camera = &view.values;
    let [width, height] = scene.size.map(|s| s as u32);
    let mut evidence = json!({
        "presentation": scene.presentation(graphics.id()).map(|status| status.to_string()),
        "renderer": graphics.id(), "draws": scene.draws, "size": [width,height],
        "shared": {"batches": batches, "meshes": meshes, "models": models, "copies": copies, "targets": targets},
        "modern": scene.modern.as_ref().map(|w| w.audit(&bridge.actors)),
        "sunDirection": &camera[frame::SUN_DIRECTION..frame::SUN_DIRECTION+3],
        "sunColor": &camera[frame::SUN_COLOR..frame::SUN_COLOR+3],
        "farFog": &camera[frame::FOG_RANGE..frame::FOG_RANGE+2],
        "sceneryFade": &camera[frame::FADE..frame::FADE+2],
        "localLights": camera[frame::LIGHT_COUNT] as usize,
        "differences": {},
    });
    if spec == "fallback" {
        // The ordinary capture already proved the modern renderer drew the
        // battle. Now exercise the one-way transition used after an upload
        // failure, including first-use allocation and a second normal draw.
        if scene.modern.is_none() {
            return Err("fallback probe needs a wgpu world".into());
        }
        scene.draw_gl_fallback(view)?;
        scene.canvas.show();
        let first = scene.pixels()?;
        scene.draw(view)?;
        scene.canvas.show();
        let repeat = scene.pixels()?;
        evidence["differences"]["fallback"] = difference(original, &first)?;
        evidence["differences"]["fallbackRepeat"] = difference(&first, &repeat)?;
        for (name, pixels) in [("fallback.png", &first), ("fallback-repeat.png", &repeat)] {
            crate::app::script::write_png(&out.join(name), width, height, pixels)?;
        }
    } else if spec != "1" {
        for layer in spec.split(',').chain(std::iter::once("repeat")) {
            let mut eye = *view;
            if layer != "repeat" {
                scene
                    .modern
                    .as_mut()
                    .ok_or("layer probes need wgpu")?
                    .omit_once(layer, &mut eye)?;
            }
            super::super::draw_capture(graphics, scene, &eye)?;
            scene.canvas.show();
            let pixels = scene.pixels()?;
            let result = difference(original, &pixels)?;
            if result["pixels"] != 0 {
                let name = if layer == "repeat" {
                    "repeat.png".to_owned()
                } else {
                    format!("without-{layer}.png")
                };
                crate::app::script::write_png(&out.join(name), width, height, &pixels)?;
            }
            evidence["differences"][layer] = result;
        }
    }
    let bytes = serde_json::to_vec_pretty(&evidence).map_err(|e| e.to_string())?;
    std::fs::write(out.join("audit.json"), bytes).map_err(|e| e.to_string())
}

#[test]
fn comparisons_ignore_alpha_and_measure_rgb_deltas() {
    let a = [10, 50, 150, 255, 1, 2, 3, 4, 4, 4, 4, 0];
    let b = [10, 50, 150, 0, 1, 4, 9, 4, 4, 4, 5, 0];
    assert_eq!(
        difference(&a, &b).unwrap(),
        json!({"pixels":2,"pixelsAtLeast4":1,"maxChannel":6,"sumRgb":9})
    );
    assert!(difference(&a, &b[1..]).is_err());
}
