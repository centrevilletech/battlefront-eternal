use super::*;
use crate::{
    graphics::world::{visibility, IDENTITY},
    online::fountains::Publication,
};
use bfe_render::{effect_layout as layout, effects as fx, fountain_resources};
use publication::{Centres, JET_WORDS, SPRAY_WORDS, WATER_WORDS};

mod readback;

const AT: usize = 7;
const WATER: usize = AT + JET_WORDS + 3;
const SPRAY: usize = WATER + WATER_WORDS;
const SPLASH: usize = SPRAY + SPLASHES * 4;
const DUMMY: [f64; 4] = [1e6, 1e6, 1e6, 0.];
const POOLS: Centres = [[0., -3.2, -12., 6.2], DUMMY, DUMMY, DUMMY, DUMMY];
const OWNER: Publication<'_> = Publication {
    at: AT,
    jets: [40, 41, 42, 43, 44, 45, 46, 47, 48, 49],
    behind: 93,
    target: 96,
    composite: 50,
    basins: [40, 41], // Model and batch handles have independent namespaces.
    centres: &POOLS,
    splashes: 51,
};

struct Packet {
    input: Vec<f64>,
    data: Vec<f32>,
}

impl Packet {
    fn row(&mut self, words: [f64; 6]) {
        self.input[fx::IN_DRAWS] += 1.;
        let mut row = [0.; fx::DRAW_STRIDE];
        row[..6].copy_from_slice(&words);
        self.input.extend(row);
    }

    // Reproduce Fountains::frame's exact offsets. The odd window size in
    // the packet is deliberately different from either readback target.
    fn new(time: f32) -> Self {
        let mut packet = Self {
            input: vec![0.; fx::DRAW_AT],
            data: vec![0.; SPLASH + SPRAY_WORDS],
        };
        let source = [0., -3., -12., 1.];
        let v = &mut packet.data[AT..WATER];
        v[0] = time;
        v[17..21].copy_from_slice(&source);
        v[25] = -2.403;
        v[30] = -3.25;
        v[31] = 4.;
        v[36..].copy_from_slice(&[
            1.,
            1.,
            1279.,
            721.,
            1279. / 640.,
            721. / 361.,
            640.,
            361.,
            1.,
        ]);

        let v = &mut packet.data[WATER..SPRAY];
        v[..14].copy_from_slice(&[
            time + 2.,
            0.62,
            0.76,
            0.88,
            1279.,
            721.,
            0.3,
            100.,
            0.,
            -0.8,
            -0.6,
            1.,
            0.93,
            0.78,
        ]);
        for wake in v[14..46].as_chunks_mut::<4>().0 {
            wake[3] = -100.;
        }
        v[78..98].copy_from_slice(POOLS.map(|b| b.map(|n| n as f32)).as_flattened());
        v[98..].fill(1.);

        let mut state = 137u32;
        for (i, seed) in packet.data[SPRAY..SPLASH]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            seed[0] = (i / 24) as f32;
            for n in &mut seed[1..] {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                *n = (f64::from(state) / 4294967296.) as f32;
            }
        }
        let v = &mut packet.data[SPLASH..];
        v[0] = time + 3.;
        v[17..21].copy_from_slice(&source);
        for wake in v[21..53].as_chunks_mut::<4>().0 {
            wake[3] = -100.;
        }
        v[85] = 1.;
        for (i, model) in OWNER.basins.into_iter().enumerate() {
            packet.row([
                fx::KIND_MODEL as f64,
                f64::from(model),
                (i * 16) as f64,
                WATER as f64,
                0.,
                0.,
            ]);
        }
        packet.row([fx::KIND_BATCH as f64, 51., 192., 0., SPRAY as f64, 192.]);
        packet.row([fx::KIND_COPY as f64, 93., 1279., 721., 0., 0.]);
        for (layer, batch) in LAYERS.into_iter().zip(OWNER.jets) {
            if layer.soft() {
                packet.row([
                    fx::KIND_INTO as f64,
                    f64::from(batch),
                    1.,
                    AT as f64,
                    96.,
                    640. * 65536. + 361.,
                ]);
                packet.row([
                    fx::KIND_BATCH as f64,
                    50.,
                    1.,
                    0.,
                    (AT + JET_WORDS) as f64,
                    1.,
                ]);
            } else {
                packet.row([
                    fx::KIND_BATCH as f64,
                    f64::from(batch),
                    1.,
                    0.,
                    AT as f64,
                    1048576.,
                ]);
            }
        }
        packet
    }

    fn wade(&mut self, age: f32) {
        for (base, wake, motion) in [(WATER, 14, 46), (SPLASH, 21, 53)] {
            let v = &mut self.data[base..];
            let t = v[0] - age;
            v[wake + 28..wake + 32].copy_from_slice(&[1., -2.5, -9., t]);
            v[motion + 28..motion + 32].copy_from_slice(&[1., 0., 2., 0.95]);
        }
    }

    fn publish(&self, frame: &mut Frame) {
        frame.read(&OWNER, &self.input, &self.data);
    }
}

fn camera() -> [f32; 244] {
    let mut view = [0.; 244];
    view[..16].copy_from_slice(&[
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1.006018, -1., 0., 0., -0.6018054, 0.,
    ]);
    view[16..32].copy_from_slice(&IDENTITY);
    view[36..39].copy_from_slice(&[0., -0.8, -0.6]);
    view[40..43].copy_from_slice(&[1., 0.93, 0.78]);
    view[44..47].fill(0.35);
    view[48..51].copy_from_slice(&[0.35, 0.45, 0.6]);
    view[52..55].copy_from_slice(&[0.35, 0.3, 0.23]);
    view[64..68].copy_from_slice(&[80., 100., 128., 96.]);
    view
}

#[test]
fn publication_keeps_the_original_slot_clocks_and_wake_seeds() {
    let mut frame = Frame {
        foam: Some(17),
        ..Default::default()
    };
    let mut packet = Packet::new(2.);
    packet.wade(0.25);
    packet.publish(&mut frame);
    assert_eq!(frame.counts(), [2, 1, 10, 192]);
    let data = frame.data.as_deref().unwrap();
    let v = &data.values;
    assert_eq!(v.clocks, [2., 4., 5., 1.]);
    assert_eq!(v.sources[0], [0., -3., -12., 1.]);
    assert_eq!(v.levels[0], [-2.403, -3.25, 4., 0.]);
    assert_eq!(v.sources[1], [0.; 4]);
    assert_eq!(v.sky_tier, [0.62, 0.76, 0.88, 1.]);
    assert_eq!(v.basins[0], [0., -3.2, -12., 6.2]);
    assert_eq!(v.wakes[7], [1., -2.5, -9., 3.75]);
    assert_eq!(v.spray_wakes[7], [1., -2.5, -9., 4.75]);
    assert_eq!(v.motion[7], [1., 0., 2., 0.95]);
    assert_eq!(v.spray_motion, v.motion);
    assert_eq!(v.spray_sources[4], v.sources[0]);
    assert_eq!(data.seeds[191][0], 7.);
    assert_eq!(data.seeds[191][3], packet.data[SPLASH - 1]);
    let mut bounds = Bounds::default();
    let eye = visibility::camera(&camera());
    let (plan, activity) = bfe_test_alloc::measure_thread_activity(|| {
        frame.publish(None, &packet.input, &packet.data, 4);
        assert_eq!(frame.counts(), [0; 4]);
        packet.publish(&mut frame);
        bounds.update(frame.data.as_deref().unwrap(), frame.draws);
        bounds.plan(frame.draws, &eye)
    });
    assert_eq!(activity, 0);
    assert_eq!(
        plan,
        Plan {
            basins: true,
            jets: true,
            splashes: true
        }
    );
    assert_eq!(frame.foam, Some(17));
    assert_eq!(frame.anisotropy, 4);
}

#[test]
fn multiple_visible_slots_keep_the_producer_order_and_independent_levels() {
    let mut frame = Frame::default();
    let mut packet = Packet::new(3.);
    packet.data[AT + 5..AT + 9].copy_from_slice(&[-3., 0., -16., 1.]);
    packet.data[AT + 22] = 0.7;
    packet.data[AT + 27] = -0.1;
    packet.data[AT + 32] = 1.;
    for row in packet.input[fx::DRAW_AT..]
        .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
        .0
    {
        if row[0] == fx::KIND_INTO as f64
            || (row[0] == fx::KIND_BATCH as f64 && row[4] == AT as f64)
        {
            row[2] = 2.;
        }
    }
    packet.publish(&mut frame);
    assert_eq!(frame.counts(), [2, 2, 10, 192]);
    let v = &frame.data.as_deref().unwrap().values;
    assert_eq!(v.sources[0], [0., -3., -12., 1.]);
    assert_eq!(v.sources[1], [-3., 0., -16., 1.]);
    assert_eq!(v.levels[1], [0.7, -0.1, 1., 0.]);
    packet.data.swap(AT + 31, AT + 32);
    packet.publish(&mut frame);
    assert_eq!(frame.data.as_deref().unwrap().values.levels[1][2], 4.);
    packet.data[AT + 32] = 1.;
    packet.publish(&mut frame);
    assert_eq!(frame.counts(), [2, 0, 0, 192]);
}

#[test]
fn clipped_composites_missing_copies_and_wrong_kinds_never_replay_old_data() {
    let mut frame = Frame::default();
    let mut packet = Packet::new(1.);
    let mutate = |frame: &mut Frame, packet: &mut Packet, i, k, value| {
        let word = fx::DRAW_AT + i * fx::DRAW_STRIDE + k;
        let original = packet.input[word];
        packet.input[word] = value;
        packet.publish(frame);
        packet.input[word] = original;
    };
    mutate(&mut frame, &mut packet, 3, 1, 94.);
    assert_eq!(frame.counts(), [2, 0, 0, 192]);
    mutate(&mut frame, &mut packet, 1, 0, fx::KIND_BATCH as f64);
    assert_eq!(frame.counts(), [1, 1, 10, 192]);
    for (i, k, bad) in [(6, 4, 83.), (6, 3, 8.), (6, 5, 1.), (7, 1, 25.), (7, 4, 3.)] {
        mutate(&mut frame, &mut packet, i, k, bad);
        assert_eq!(frame.counts(), [2, 1, 9, 192]);
        assert!(!frame.draws.jets[2]);
        assert!(frame.draws.jets[9]);
    }
    for (count, expected) in [(15., 9), (8., 3), (7., 2), (6., 2), (4., 0)] {
        packet.input[fx::IN_DRAWS] = count;
        packet.publish(&mut frame);
        assert_eq!(frame.counts()[2], expected);
    }
    // Remove the first composite and the second INTO. Never associate
    // the leftover halves just because the composite handle is shared.
    packet.input[fx::IN_DRAWS] = 16.;
    for i in [7, 14] {
        packet.input[fx::DRAW_AT + i * fx::DRAW_STRIDE + 1] = 123.;
    }
    packet.publish(&mut frame);
    assert_eq!(frame.counts(), [2, 1, 8, 192]);
    packet.input[fx::IN_DRAWS] = 0.;
    packet.publish(&mut frame);
    assert_eq!(frame.counts(), [0; 4]);
    frame.read(&OWNER, &[], &packet.data);
    assert_eq!(frame.counts(), [0; 4]);
}

#[test]
fn corrupt_values_and_truncated_writes_are_bounded_per_publication() {
    let mut frame = Frame::default();
    let mut packet = Packet::new(1.);
    for (field, wrong, expected) in [
        (AT + 31, 5., [2, 0, 0, 192]),
        (AT + 31, 1.5, [2, 0, 0, 192]),
        (AT + 17, f32::NAN, [2, 0, 0, 192]),
        (AT + JET_WORDS + 2, 0., [2, 1, 8, 192]),
        (AT + JET_WORDS + 2, f32::INFINITY, [2, 1, 8, 192]),
        (WATER, f32::INFINITY, [0, 1, 10, 0]),
        (SPRAY + 4, 8., [2, 1, 10, 0]),
        (SPRAY + 7, -1., [2, 1, 10, 0]),
        (SPLASH - 4, 0.5, [2, 1, 10, 0]),
    ] {
        let original = packet.data[field];
        packet.data[field] = wrong;
        packet.publish(&mut frame);
        assert_eq!(frame.counts(), expected, "word {field}");
        packet.data[field] = original;
    }
    for (end, expected) in [
        (SPLASH + SPRAY_WORDS - 1, [2, 1, 10, 0]),
        (SPRAY - 1, [0, 1, 10, 0]),
        (WATER - 1, [0, 1, 8, 0]),
        (AT + JET_WORDS - 1, [0; 4]),
        (0, [0; 4]),
    ] {
        frame.read(&OWNER, &packet.input, &packet.data[..end]);
        assert_eq!(frame.counts(), expected);
    }
}

#[test]
fn each_eye_culls_its_own_nozzles_pools_and_wading_splashes() {
    let mut frame = Frame::default();
    let mut bounds = Bounds::default();
    let mut packet = Packet::new(3.);
    let eye = visibility::camera(&camera());
    for (age, active) in [
        (0.2, true),
        (0.71, false),
        (-1., false),
        (0., false),
        (0.1, true),
    ] {
        packet.wade(age);
        packet.publish(&mut frame);
        bounds.update(frame.data.as_deref().unwrap(), frame.draws);
        assert_eq!(bounds.plan(frame.draws, &eye).splashes, active);
    }
    let mut left = camera();
    left[28] = -26.;
    let mut right = left;
    right[8] = -0.25;
    assert!(!bounds
        .plan(frame.draws, &visibility::camera(&left))
        .active());
    assert!(bounds.plan(frame.draws, &visibility::camera(&right)).jets);
    frame.clear();
    assert!(!bounds.plan(frame.draws, &eye).active());
}

#[test]
fn native_discs_and_generator_banks_keep_their_topology_and_draw_half() {
    let (outer, index) = geometry::pool(&POOLS, false);
    assert_eq!((outer.len(), index.len()), (34 * 3, 32 * 3));
    assert_eq!(outer[..6], [0., -3.19, -12., 6.2, -3.19, -12.]);
    assert_eq!(index[..3], [0, 2, 1]);
    assert_eq!(index[index.len() - 3..], [0, 33, 32]);
    let (tier, index) = geometry::pool(&POOLS, true);
    assert_eq!((tier.len(), index.len()), (14 * 3, 12 * 3));
    assert_eq!(tier[..6], [0., -2.403, -12., 4., -2.403, -12.]);
    let counts = [152, 1, 1304, 358, 1408, 1, 1408, 1, 358, 1304];
    for (layer, n) in LAYERS.into_iter().zip(counts) {
        let (kind, variant) = layer.descriptor();
        let original = fountain_resources::geometry(kind, variant).unwrap();
        assert_eq!(original.per, n);
        if let Some((seeds, per)) = geometry::seeds(layer) {
            assert_eq!(per as usize, n);
            assert_eq!(seeds.len(), n * 5);
            let stride = original.rows.len() / seeds.len();
            for (i, (packed, expected)) in seeds
                .iter()
                .zip(original.rows.chunks_exact(stride))
                .enumerate()
            {
                assert_eq!(&packed[..stride], expected);
                assert_eq!(packed[3] as usize, i / n + 5 * (variant as usize & 1));
            }
        } else {
            assert!(matches!(layer, Layer::Film(_) | Layer::Core));
        }
    }
    assert_eq!(targets::half_size([1279, 721]), [640, 361]);
    assert_eq!(targets::half_size([1, 2]), [1, 1]);
}

#[test]
fn packets_use_the_owners_layout_and_uniform_alignment() {
    use std::mem::{offset_of, size_of};
    let width = |fields: &[(&str, u32)]| fields.iter().map(|(_, n)| *n as usize).sum::<usize>();
    for (kind, stride, size) in [
        (layout::JET_PARTICLES, 3, JET_WORDS),
        (layout::JET_ROPES, 1, JET_WORDS),
        (layout::JET_FILM, 0, JET_WORDS),
        (layout::JET_CORE, 0, JET_WORDS),
        (layout::JET_COMPOSITE, 0, 3),
        (layout::FOUNTAIN_WATER, 0, WATER_WORDS),
        (layout::SPRAY, 4, SPRAY_WORDS),
    ] {
        let (attributes, values) = layout::PRODUCERS[kind];
        assert_eq!((width(attributes), width(values)), (stride, size));
    }
    assert_eq!(offset_of!(Values, sources), 4 * 16);
    assert_eq!(offset_of!(Values, basins), 14 * 16);
    assert_eq!(offset_of!(Values, wakes), 19 * 16);
    assert_eq!(offset_of!(Values, spray_sources), 35 * 16);
    assert_eq!(offset_of!(Values, spray_motion), 48 * 16);
    assert_eq!(size_of::<Values>(), 56 * 16);
}

#[test]
fn all_shader_stages_validate_and_mist_never_reads_its_color_attachment() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        TypeInner,
    };
    for source in [pipelines::SHADER, pipelines::MIP_SHADER] {
        let module =
            wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        for (i, entry) in module.entry_points.iter().enumerate() {
            let mut scene = 0;
            for (handle, global) in module.global_variables.iter() {
                let Some(binding) = global.binding else {
                    continue;
                };
                if info.get_entry_point(i)[handle].is_empty() {
                    continue;
                }
                if binding.group == 2 {
                    scene |= 1 << binding.binding;
                } else if binding.group == 1 && binding.binding == 0 {
                    let TypeInner::Struct { span, .. } = &module.types[global.ty].inner else {
                        panic!("fountain uniforms");
                    };
                    assert_eq!(*span as usize, size_of::<Values>());
                }
            }
            let expected = match entry.name.as_str() {
                "mist" | "splash" => 0b10,
                "basin" | "rope" | "film" | "column" | "particle" | "composite" => 0b11,
                _ => 0,
            };
            assert_eq!(scene, expected, "{}", entry.name);
            #[cfg(any(target_os = "linux", windows))]
            {
                use wgpu::naga::back::spv;
                let options = spv::PipelineOptions {
                    shader_stage: entry.stage,
                    entry_point: entry.name.clone(),
                };
                spv::write_vec(&module, &info, &Default::default(), Some(&options)).unwrap();
            }
        }
    }
}
