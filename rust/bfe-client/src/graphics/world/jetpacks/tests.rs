use super::*;
use bfe_presentation::{
    unit_effects::jetpack::Jetpack,
    visual_effects_layout::{jet_frame as j, volume_frame as v, wake_frame as w},
};

const FLAME: u32 = 7;
const POOLS: [u32; 3] = [11, 13, 15];
const SOURCE: Option<Handles> = Some((FLAME, POOLS));
const LIMITS: [usize; 3] = [lim::WAKE_COMBUSTION, lim::WAKE_SMOKE, lim::WAKE_EMBERS];
const DRAG: [f32; 3] = [7., 3., 1.8];

// Reproduce Jetpacks::finish's planar publication from the owner's packed
// rows without creating a GL context, and leave cold pool slots unreferenced.
struct Batches {
    input: Vec<f64>,
    data: Vec<f32>,
}

impl Batches {
    fn new() -> Self {
        Self {
            input: vec![0.; fx::DRAW_AT],
            data: Vec::new(),
        }
    }

    fn add(&mut self, handle: u32, source: &[f32], params: [f32; 3]) {
        if source.is_empty() {
            return;
        }
        let fields: &[usize] = if handle == FLAME {
            &[3, 3, 3, 1, 1]
        } else {
            &[4, 4, 4, 2]
        };
        let stride = fields.iter().sum::<usize>();
        let count = (source.len() / stride) as f64;
        let mut row = [0.; fx::DRAW_STRIDE];
        row[..6].copy_from_slice(&[
            fx::KIND_BATCH as f64,
            handle as f64,
            count,
            0.,
            self.data.len() as f64,
            count,
        ]);
        self.input[fx::IN_DRAWS] += 1.;
        self.input.extend_from_slice(&row);
        let mut first = 0;
        for &width in fields {
            for particle in source.chunks_exact(stride) {
                self.data.extend_from_slice(&particle[first..first + width]);
            }
            first += width;
        }
        self.data.extend_from_slice(&params);
    }

    fn from_pack(owner: &Jetpack) -> Self {
        let mut rows = Self::new();
        let volume = &owner.volume;
        let count = volume.input[v::COUNT] as usize;
        rows.add(
            FLAME,
            &volume.arrays[..count * volume_nozzle::STRIDE],
            [
                volume.input[v::TIME] as f32,
                volume.input[v::POWER] as f32,
                1.,
            ],
        );
        let wake = &owner.wake;
        let mut first = 0;
        for i in 0..3 {
            let count = wake.input[w::COUNTS + i] as usize;
            // The host may reserve much more space than it actually publishes.
            rows.data.extend_from_slice(&[f32::NAN; 5]);
            rows.add(
                POOLS[i],
                &wake.particles[first..first + count * wake_particle::STRIDE],
                [wake.input[w::TIME] as f32, i as f32, DRAG[i]],
            );
            first += LIMITS[i] * wake_particle::STRIDE;
        }
        rows
    }
}

#[test]
fn moving_nozzles_keep_their_bends_and_smoke_survives_cutoff() {
    let mut owner = Jetpack::new(Vec::new());
    owner.input[j::DT] = 0.1;
    owner.input[j::ACTIVE] = 1.;
    owner.input[j::ENHANCED] = 1.;
    owner.input[j::QUATERNION + 3] = 1.;
    for _ in 0..4 {
        owner.input[j::POSITION + 1] += 0.12;
        owner.frame(&mut || 0.5);
    }
    assert_ne!(owner.volume.arrays[volume_nozzle::BEND + 1], 0.);
    let rows = Batches::from_pack(&owner);
    let mut frame = Frame::default();
    frame.publish(SOURCE, &rows.input, &rows.data);
    let [combustion, smoke, embers] =
        std::array::from_fn(|i| owner.wake.input[w::COUNTS + i] as u32);
    assert!(combustion > 1 && smoke > 1 && embers > 0);
    assert_eq!(frame.counts(), [2, combustion, smoke, embers]);
    assert_eq!(
        frame.offsets(),
        [0, smoke, smoke + 2, smoke + 2 + combustion + embers]
    );
    for i in 0..2 {
        let row = &frame.instances[smoke as usize + i];
        assert_eq!(&row[..11], &owner.volume.arrays[11 * i..11 * i + 11]);
        assert_eq!(
            &row[11..14],
            &[
                owner.volume.input[v::TIME] as f32,
                owner.volume.input[v::POWER] as f32,
                1.
            ]
        );
    }
    let mut first = 0;
    for (i, start) in [smoke + 2, 0, smoke + 2 + combustion]
        .into_iter()
        .enumerate()
    {
        for index in 0..owner.wake.input[w::COUNTS + i] as usize {
            let row = &frame.instances[start as usize + index];
            let at = first + index * wake_particle::STRIDE;
            assert_eq!(&row[..14], &owner.wake.particles[at..at + 14]);
            assert_eq!(
                &row[14..],
                &[owner.wake.input[w::TIME] as f32, i as f32, DRAG[i]]
            );
        }
        first += LIMITS[i] * wake_particle::STRIDE;
    }

    owner.input[j::ACTIVE] = 0.;
    for _ in 0..4 {
        owner.frame(&mut || 0.5);
    }
    let rows = Batches::from_pack(&owner);
    frame.publish(SOURCE, &rows.input, &rows.data);
    let n = owner.wake.input[w::COUNTS + 1] as u32;
    assert!(n > 0);
    assert_eq!(frame.offsets(), [0, n, n, n]);
    frame.publish(None, &rows.input, &rows.data);
    assert!(frame.instances.is_empty());
    assert_eq!(frame.offsets(), [0; 4]);
}

#[test]
fn independent_pack_clocks_and_full_pools_reuse_one_upload() {
    let mut rows = Batches::new();
    let mut frame = Frame::default();
    rows.add(FLAME, &[1.; 11], [0.25, 1., 0.]);
    frame.publish(SOURCE, &rows.input, &rows.data);
    assert_eq!(frame.offsets(), [0, 0, 1, 1]);

    let mut rows = Batches::new();
    for pack in 0..PACKS {
        let t = pack as f32 + 0.5;
        rows.add(
            FLAME,
            &[1.; lim::NOZZLES * volume_nozzle::STRIDE],
            [t, 1., 0.],
        );
        for i in 0..3 {
            rows.add(
                POOLS[i],
                &vec![1.; LIMITS[i] * wake_particle::STRIDE],
                [t, i as f32, DRAG[i]],
            );
        }
    }
    assert_eq!(rows.data.len(), FLOATS);
    // Even repeated, well-formed records must not exceed the reserved pool.
    rows.add(FLAME, &[1.; 11], [99., 1., 0.]);
    rows.add(POOLS[1], &[1.; 14], [99., 1., 3.]);
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        frame.publish(SOURCE, &[], &[]);
        frame.publish(SOURCE, &rows.input, &rows.data);
    });
    assert_eq!(allocations, 0);
    assert_eq!(frame.instances.len(), MAX_INSTANCES);
    let smoke = PACKS * lim::WAKE_SMOKE;
    let fire = smoke + PACKS * lim::NOZZLES;
    let embers = fire + PACKS * lim::WAKE_COMBUSTION;
    assert_eq!(frame.instances.len(), embers + PACKS * lim::WAKE_EMBERS);
    for pack in 0..PACKS {
        let t = pack as f32 + 0.5;
        assert_eq!(frame.instances[pack * lim::WAKE_SMOKE][14], t);
        assert_eq!(frame.instances[smoke + pack * lim::NOZZLES][11], t);
        assert_eq!(frame.instances[fire + pack * lim::WAKE_COMBUSTION][14], t);
        assert_eq!(frame.instances[embers + pack * lim::WAKE_EMBERS][14], t);
    }
}

#[test]
fn unrelated_partial_and_invalid_draws_cannot_replay_cold_data() {
    let mut rows = Batches::new();
    rows.add(FLAME, &[1.; 11], [0.4, 1., 1.]);
    let mut frame = Frame::default();
    for (field, bad) in [
        (0, fx::KIND_MESH as f64),
        (1, 99.),
        (2, 0.),
        (2, 1.5),
        (2, (lim::NOZZLES + 1) as f64),
        (3, 1.),
        (4, -1.),
        (4, f64::NAN),
        (4, f64::MAX),
    ] {
        let mut input = rows.input.clone();
        input[fx::DRAW_AT + field] = bad;
        frame.publish(SOURCE, &input, &rows.data);
        assert!(frame.instances.is_empty());
    }
    frame.publish(SOURCE, &rows.input, &rows.data[..13]);
    assert!(frame.instances.is_empty());
    rows.data[11] = f32::NAN;
    rows.add(POOLS[0], &[1.; 14], [1., 1., 7.]); // wrong pool tag
    rows.add(POOLS[2], &[1.; 14], [1., 2., 0.]); // zero drag
    frame.publish(SOURCE, &rows.input, &rows.data);
    assert_eq!(frame.instances.capacity(), 0);
    rows.add(POOLS[2], &[1.; 14], [1., 2., 1.8]);
    frame.publish(SOURCE, &rows.input, &rows.data);
    assert_eq!(frame.offsets(), [0, 0, 0, 1]);
    rows.input[fx::IN_DRAWS] = 0.;
    frame.publish(SOURCE, &rows.input, &rows.data);
    assert!(frame.instances.is_empty());
    assert_eq!(frame.offsets(), [0; 4]);
}
