//! Same world-space publication for CPU checks and the stereo readback.
use super::*;
use crate::graphics::{
    map::{Image, Map},
    particles,
};
use bfe_render::effect_layout as layout;
use serde_json::json;

const HANDLE: u32 = 7;
const START: usize = 21;

impl World {
    /// Install on the two-wall fixture before its first prepare. The batch
    /// and mesh deliberately collide numerically, as their tables can in play.
    pub(crate) fn test_shaft_rows(&mut self) -> (Vec<f64>, Vec<f32>) {
        // The shaft samples the opaque center. Its flare stretches the
        // image across the full quad, exposing transparent edge texels.
        let images = &mut self.pending.as_mut().unwrap().textures;
        let beam_image = images.len();
        images.push(Image::rgba(
            5,
            1,
            [0, 255, 255, 255, 0]
                .into_iter()
                .flat_map(|alpha| [255, 255, 255, alpha])
                .collect(),
        ));
        self.particles = Some(Box::new(particles::Frame::new(true, &[])));
        self.register_shafts(
            Some((HANDLE, START, 1)),
            Some(HANDLE),
            &json!({"lightBeamImage": beam_image, "spaceDustImage": 0}),
        );
        let mut rows = vec![0.; fx::DRAW_AT + 2 * fx::DRAW_STRIDE];
        rows[fx::IN_DRAWS] = 2.;
        let packets = [
            ([fx::KIND_BATCH as f64, 7., 1., 0., 0., 1.], 10.),
            ([fx::KIND_MESH as f64, 7., 13., 30., START as f64, 0.], 5.),
        ];
        for (row, (packet, order)) in rows[fx::DRAW_AT..]
            .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
            .0
            .iter_mut()
            .zip(packets)
        {
            row[..6].copy_from_slice(&packet);
            row[fx::DRAW_KEY + 1] = order;
            row[fx::DRAW_KEY + 5] = packet[1];
        }
        let mut data = vec![
            5., 0., -8., 1., 1., 1., 1., 0.5, 0., 2., 1., 1., 0., 0., 1., 0., 0., 0., 0., 1., 1.,
        ];
        for y in [-3., 0., 3.] {
            for x in [-2., 0., 2.] {
                data.extend([x, y, -8.]);
            }
        }
        for y in [-4., -2.] {
            for x in [-2., 2.] {
                data.extend([x, y, -8.]);
            }
        }
        data.extend([0.5; 18]);
        data.extend([0., 0., 1., 0., 0., 1., 1., 1.]);
        for a in [
            0., 0.75, 0., 0., 0.75, 0., 0., 0., 0., 0.25, 0.25, 0.25, 0.25,
        ] {
            data.extend([0.5, 1., 0.25, a]);
        }
        data.extend(
            MissionEffects::beam_topology()
                .1
                .iter()
                .copied()
                .map(f32::from_bits),
        );
        (rows, data)
    }
}

fn scene() -> World {
    World::new(Map {
        textures: vec![Image::rgba(1, 1, vec![255; 4])],
        ..Default::default()
    })
}

#[test]
fn live_streak_and_mesh_with_the_same_number_stay_independent() {
    let mut world = scene();
    let (mut rows, data) = world.test_shaft_rows();
    assert_eq!(data.len(), START + WORDS);
    assert_eq!(world.shafts.source.unwrap().image, 1);
    let mesh = fx::DRAW_AT + fx::DRAW_STRIDE;
    for (n, sprites, lights) in [(2., 1, 1), (1., 1, 0), (0., 0, 0), (2., 1, 1)] {
        rows[fx::IN_DRAWS] = n;
        world.set_shafts(&rows, &data);
        let particles = world.particles.as_mut().unwrap();
        particles.publish(&rows, &data);
        assert_eq!(particles.counts(), [sprites, 0]);
        assert_eq!(world.shafts.count(), lights);
        if lights > 0 {
            assert_eq!(world.shafts.words, &data[START..]);
        }
    }
    rows[fx::DRAW_AT + 1] += 1.;
    world.set_shafts(&rows, &data);
    let particles = world.particles.as_mut().unwrap();
    particles.publish(&rows, &data);
    assert_eq!(particles.counts(), [0, 0]);
    assert_eq!(world.shafts.count(), 1);
    rows[mesh + 1] += 1.;
    world.set_shafts(&rows, &data);
    assert_eq!(world.shafts.count(), 0);
}

#[test]
fn gl_streams_match_streak_and_ribbon_inputs() {
    let (dust, values) = layout::PRODUCERS[layout::CPU];
    assert_eq!(dust.iter().map(|f| f.1 as usize).sum::<usize>(), START);
    assert_eq!(
        dust.iter().map(|f| f.1).collect::<Vec<_>>(),
        [3, 4, 4, 3, 3, 4]
    );
    assert!(values.is_empty());
    let (mesh, values) = layout::PRODUCERS[layout::LIGHTNING];
    assert_eq!(mesh, &[("position", 3), ("uv", 2), ("color", 4)]);
    assert!(values.is_empty());
}

#[test]
fn missing_effects_or_images_never_fall_back_to_an_untextured_quad() {
    let (rows, data) = scene().test_shaft_rows();
    let beam = Some((HANDLE, START, 1));
    let dust = Some(HANDLE);
    let both = json!({"lightBeamImage": 0, "spaceDustImage": 0});
    for (source, batch, map, lights, motes) in [
        (beam, dust, json!({}), 0, 0),
        (
            beam,
            dust,
            json!({"lightBeamImage": 0, "spaceDustImage": 1}),
            1,
            0,
        ),
        (
            beam,
            dust,
            json!({"lightBeamImage": -1, "spaceDustImage": 0}),
            0,
            1,
        ),
        (None, dust, both.clone(), 0, 1),
        (beam, None, both.clone(), 1, 0),
        (None, None, both, 0, 0),
    ] {
        let mut world = scene();
        world.particles = Some(Box::new(particles::Frame::new(true, &[])));
        world.register_shafts(source, batch, &map);
        world.set_shafts(&rows, &data);
        let particles = world.particles.as_mut().unwrap();
        particles.publish(&rows, &data);
        assert_eq!(particles.counts(), [motes, 0]);
        assert_eq!(world.shafts.count(), lights);
    }
}

#[test]
fn a_clipped_or_invalid_mesh_never_replays_the_last_visible_one() {
    let mut world = scene();
    let (rows, mut data) = world.test_shaft_rows();
    let row = fx::DRAW_AT + fx::DRAW_STRIDE;
    for (field, value) in [
        (fx::IN_DRAWS, 1.5),
        (fx::IN_DRAWS, f64::NAN),
        (row, fx::KIND_BATCH as f64),
        (row + 1, HANDLE as f64 + 0.5),
        (row + 2, 0.),
        (row + 2, 13.5),
        (row + 2, f64::MAX),
        (row + 3, 29.),
        (row + 3, f64::INFINITY),
        (row + 4, (START - 1) as f64),
        (row + 4, -1.),
    ] {
        world.set_shafts(&rows, &data);
        assert_eq!(world.shafts.count(), 1);
        let mut bad = rows.clone();
        bad[field] = value;
        world.set_shafts(&bad, &data);
        assert_eq!(world.shafts.count(), 0);
    }
    world.set_shafts(&rows, &data[..data.len() - 1]);
    assert_eq!(world.shafts.count(), 0);
    world.set_shafts(&rows[..rows.len() - 1], &data);
    assert_eq!(world.shafts.count(), 0);
    world.set_shafts(&[], &[]);
    assert_eq!(world.shafts.count(), 0);
    let mut clipped = vec![0.; fx::INPUT_LEN + fx::DRAW_STRIDE];
    clipped[fx::IN_DRAWS] = (fx::MAX_DRAWS + 1) as f64;
    clipped[fx::INPUT_LEN..].copy_from_slice(&rows[row..]);
    world.set_shafts(&clipped, &data);
    assert_eq!(world.shafts.count(), 0);
    for i in [START, START + 3 * VERTICES, START + 5 * VERTICES] {
        let old = data[i];
        data[i] = f32::NAN;
        world.set_shafts(&rows, &data);
        assert_eq!(world.shafts.count(), 0);
        data[i] = old;
    }
    world.set_shafts(&rows, &data);
    assert_eq!(world.shafts.count(), 1);
}

#[test]
fn live_plane_lengths_and_packed_indices_follow_visible_count_without_reallocation() {
    let mut world = scene();
    let (mut rows, first) = world.test_shaft_rows();
    let mesh = fx::DRAW_AT + fx::DRAW_STRIDE;
    let map = json!({"lightBeamImage": 0});
    for cap in [0, MAX_LIGHTS + 1] {
        world.register_shafts(Some((HANDLE, START, cap)), None, &map);
        assert!(world.shafts.source.is_none());
    }
    world.register_shafts(Some((HANDLE, START, MAX_LIGHTS)), None, &map);
    world.set_shafts(&rows, &first);
    assert_eq!(world.shafts.count(), 1);
    assert_eq!(offsets(1), [156, 260, 468, 588]);

    let mut all = vec![0.; START + MAX_LIGHTS * WORDS];
    let vertices = MAX_LIGHTS * VERTICES;
    let indices = MAX_LIGHTS * INDICES;
    let index_start = START + MAX_LIGHTS * ATTRIBUTES;
    all[START + vertices * 3] = 0.375;
    all[START + vertices * 5] = 0.625;
    all[index_start] = f32::from_bits(u32::MAX);
    all[index_start + 1] = f32::from_bits(17);
    all[index_start + indices - 1] = f32::from_bits((vertices - 2) as u32);
    rows[mesh + 2] = vertices as f64;
    rows[mesh + 3] = indices as f64;
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        world.set_shafts(&[], &[]);
        world.set_shafts(&rows, &all);
    });
    assert_eq!(calls, 0);
    let frame = &world.shafts;
    assert_eq!(frame.count(), MAX_LIGHTS);
    let [uv, color, index, end] = offsets(frame.count()).map(|bytes| bytes as usize / 4);
    assert_eq!(frame.words[uv], 0.375);
    assert_eq!(frame.words[color], 0.625);
    assert_eq!(frame.words[index].to_bits(), vertices as u32 - 1);
    assert_eq!(frame.words[index + 1].to_bits(), 17);
    assert_eq!(frame.words[end - 1].to_bits(), vertices as u32 - 2);
    assert_eq!(end, frame.words.len());

    // A smaller registration must reject an otherwise valid larger span.
    world.register_shafts(Some((HANDLE, START, MAX_LIGHTS - 1)), None, &map);
    world.set_shafts(&rows, &all);
    assert_eq!(world.shafts.count(), 0);
}
