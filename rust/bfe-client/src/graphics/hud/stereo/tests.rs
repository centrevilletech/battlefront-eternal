mod mirror;
use super::*;
use crate::graphics::{
    composite::Composite,
    eye_hud::{
        tests::{camera, expected, views},
        Frame as Located, Sight,
    },
};
use bfe_render::interface::{anchor, Batch as Geometry, UV};

const AIM: [f64; 3] = [1., 0.875, -8.];
const LOCK: [f64; 3] = [-0.72, -0.35, -2.];
const FLAG: [f32; 3] = [3.7, 0.25, -4.];
const CANVAS: [u32; 2] = [1024, 768];
const SIZES: [[u32; 2]; 2] = [[192, 155], [229, 181]];

fn geometry(yaw: f64, center: [f64; 3]) -> (Located, Geometry) {
    let mut frame = Located::new(
        views(yaw, center, 0.),
        Sight {
            aim: Some(AIM),
            lock: Some(LOCK),
        },
        1.,
    );
    let (flag, _) = frame.flag(FLAG).unwrap();
    let flag = flag.map(f64::from);
    let mut geometry = Geometry::new();
    geometry.track_anchors = true;
    geometry.begin();
    for (at, rgb, tag) in [
        ([0.22, 0.17], [0., 0., 1.], None),
        ([0.5, 0.44], [1., 0., 0.], Some(Anchor::Aim([0.5, 0.44]))),
        (flag, [0., 1., 0.], Some(Anchor::Flag(0, flag))),
        ([0.35, 0.5], [1., 1., 0.], Some(Anchor::Lock([0.35, 0.5]))),
    ] {
        let first = geometry.count;
        geometry.quad(
            anchor(at[0], at[1], false, 768.),
            [-26., -26., 26., 26.],
            5,
            UV,
            [rgb[0], rgb[1], rgb[2], 1.],
            0.,
            3,
        );
        if let Some(tag) = tag {
            geometry.mark(first, tag);
        }
    }
    assert_eq!(geometry.draws.len(), 1, "tagging must not split a draw");
    (frame, geometry)
}

fn input() -> Vec<f64> {
    let mut input = vec![0.; hud::IN_FIRST_GROUP];
    input[hud::IN_GROUPS] = 1.;
    input[hud::IN_VIEWPORT..hud::IN_FIRST_GROUP].copy_from_slice(&CANVAS.map(f64::from));
    for (i, m) in camera().into_iter().enumerate() {
        let at = hud::IN_CAMERA + i * UNIFORM;
        input[at] = i as f64;
        input[at + 1] = f64::from(TYPE_MAT4);
        input[at + 2..at + 18].copy_from_slice(&m.map(f64::from));
    }
    input.extend_from_slice(&[0., 24., 5., 3., 1.]);
    input
}

fn batch<'a>(data: &'a [f64], geometry: &'a Geometry) -> Batch<'a> {
    Batch {
        input: data,
        streams: [
            &geometry.position,
            &geometry.uv,
            &geometry.mask_uv,
            &geometry.tint,
        ],
    }
}

#[test]
fn tracking_preserves_classic_vertices_draws_and_scope_hit_and_lock_order() {
    use bfe_render::hud_model::{
        layout::{HudCommand as C, HudFrame as H, HudWeapon as W},
        HudModel, HIT, SOLID, WEAPONS,
    };
    let publish = |tracked| {
        let mut model = HudModel::new();
        model.batch.track_anchors = tracked;
        model.assets[26].ready = true;
        let w = WEAPONS + 2 * W::WORDS;
        model.input[H::HEIGHT] = 768.;
        model.input[H::FOV] = 48.;
        model.input[H::ASPECT] = 4. / 3.;
        model.input[H::SCOPE] = 25.;
        model.input[H::RETICLE] = 1.;
        model.input[H::RETICLE_X] = 0.48;
        model.input[H::RETICLE_Y] = 0.42;
        model.input[H::MARKER] = 1.;
        model.input[H::MARKER_X] = 0.7;
        model.input[H::MARKER_Y] = 0.6;
        model.input[w + W::ID] = 1.;
        model.input[w + W::RETICLE] = 26.;
        model.input[w + W::LOCK_OFF_ANGLE] = 3.;
        model.event(C::HIT, 2., 0., 0., 0.);
        model.build(0);
        model.batch
    };
    let (flat, tracked) = (publish(false), publish(true));
    assert!(flat.anchors.is_empty());
    assert_eq!(
        tracked.anchors,
        [
            (0..4, Anchor::Aim([0.5; 2])),
            (4..14, Anchor::Aim([0.48, 0.42])),
            (14..18, Anchor::Lock([0.7, 0.6])),
        ]
    );
    // Scope, reticle, eight acquisition ticks, hit ring, target diamond.
    assert!(flat.draws.iter().map(|d| (d.texture, d.count / 6)).eq([
        (25, 4),
        (26, 1),
        (SOLID, 8),
        (HIT, 1),
        (SOLID, 4)
    ]));
    assert_eq!(flat.draws, tracked.draws);
    assert_eq!(flat.position, tracked.position);
    assert_eq!(flat.uv, tracked.uv);
    assert_eq!(flat.mask_uv, tracked.mask_uv);
    assert_eq!(flat.tint, tracked.tint);
}

#[test]
fn a_name_and_flag_countdown_in_one_text_run_can_belong_to_opposite_eyes() {
    use bfe_battle_ui::battle2::{BattleView, Caption, Flag, NameTag, Phase, Screens, Team};
    let mut frame = Located::new(views(0., [0.; 3], 0.), Sight::default(), 1.);
    // Invisible name tags are filtered. The flag list keeps every slot.
    assert!(frame.name([0., 0., 1.]).is_none());
    assert!(frame.flag([0., 0., 1.]).is_none());
    let name = frame.name(FLAG).unwrap();
    let (flag, distance) = frame.flag([-3.7, 0.25, -4.]).unwrap();
    let blank = Caption::Literal("");
    let teams = [1, 2].map(|id| Team {
        id,
        name: blank,
        icon: "",
        score: 0,
        target: None,
        reinforcements: None,
        show_score: false,
        bleed: 0.,
    });
    let mut view = BattleView::for_hero_assault(1, Phase::Playing, (1, 1), blank, "", teams);
    let names = [NameTag {
        name: "A",
        pinned: false,
        at: name,
        friendly: true,
        alpha: 1.,
    }];
    let flags = [
        Flag::default(),
        Flag {
            dropped: true,
            screen: Some(flag),
            screen_distance: distance as f32,
            home_in: Some(3.),
            ..Default::default()
        },
    ];
    view.names = &names;
    view.flags = &flags;
    let canvas = [1600, 900];
    let mut surface = bfe_battle_ui::OwnedUiSurface::new(canvas[0], canvas[1]);
    surface.batch.track_anchors = true;
    Screens::new(Default::default()).draw(&mut surface, &view, canvas.map(f64::from), 0.);
    let batch = &surface.batch;
    // The chevron, shadow and shade move together with the name. The two
    // captions still merge into a single run after the solid geometry.
    assert_eq!(batch.draws.len(), 2);
    assert_eq!(
        batch.anchors,
        [
            (0..9, Anchor::Name(0, name.map(f64::from))),
            (9..11, Anchor::Flag(1, flag.map(f64::from))),
        ]
    );
    let panels = Panel::pair(&frame, camera(), canvas).unwrap();
    for (eye, panel) in panels.iter().enumerate() {
        let mut vertices = batch.position.as_chunks::<3>().0[..batch.count * 4].to_vec();
        place(&mut vertices, &batch.anchors, &frame, panel, eye);
        for (quad, group) in vertices.as_chunks::<4>().0.iter().enumerate() {
            let visible_eye = if quad < 9 { 1 } else { 0 };
            assert_eq!(group[0] != group[3], eye == visible_eye);
        }
    }
}

#[test]
fn an_eye_can_hide_one_marker_in_a_merged_run_without_changing_the_batch() {
    let (frame, mut geometry) = geometry(0., [0.; 3]);
    let source = &geometry.position.as_chunks::<3>().0[..16];
    let panels = Panel::pair(&frame, camera(), CANVAS).unwrap();
    let mut eyes = [source.to_vec(), source.to_vec()];
    for (i, eye) in eyes.iter_mut().enumerate() {
        place(eye, &geometry.anchors, &frame, &panels[i], i);
        assert_eq!(&eye[..4], &source[..4]);
        assert_ne!(&eye[4..8], &source[4..8]);
        assert_ne!(&eye[12..16], &source[12..16]);
        assert_eq!(eye[8] == eye[11], i == 0);
    }
    assert_ne!(&eyes[0][4..8], &eyes[1][4..8]);
    assert_ne!(source[8], source[11]);
    let missing = Located::new(frame.views, Sight::default(), 1.);
    let mut prefix = source[..8].to_vec();
    place(&mut prefix, &geometry.anchors, &missing, &panels[0], 0);
    assert_eq!(prefix, source[..8], "no fabricated aim point");
    geometry.begin();
    assert!(geometry.anchors.is_empty());
    geometry.track_anchors = false;
    geometry.quad(
        anchor(0.5, 0.5, false, 768.),
        [-2., -2., 2., 2.],
        5,
        UV,
        [1.; 4],
        0.,
        0,
    );
    geometry.mark(0, Anchor::Aim([0.5; 2]));
    assert!(geometry.anchors.is_empty());
}

// Exercise the actual bottom-up overlay and top-down composition, including
// a source whose dimensions are different from both eye targets.
fn read(device: &Device, queue: &Queue, composite: &mut Composite, hud: &TextureView) -> Vec<u8> {
    read_over(device, queue, composite, hud, 0, true)
}

fn read_over(
    device: &Device,
    queue: &Queue,
    composite: &mut Composite,
    hud: &TextureView,
    background: u8,
    tracked: bool,
) -> Vec<u8> {
    let size = [hud.texture().width(), hud.texture().height()];
    let scene = materials::texture(
        device,
        "uniform scene",
        size,
        materials::COLOR,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        1,
    );
    materials::write(
        queue,
        &scene,
        &vec![background; (size[0] * size[1] * 4) as usize],
    );
    let output = materials::texture(
        device,
        "eye HUD readback",
        size,
        materials::COLOR,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    );
    composite.compose(
        device,
        queue,
        Some(&scene.create_view(&Default::default())),
        &output.create_view(&Default::default()),
        materials::COLOR,
        None,
        tracked.then_some(crate::graphics::composite::Stereo::Eye(hud)),
    );
    let row = (size[0] * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("eye HUD readback"),
        size: BufferAddress::from(row) * BufferAddress::from(size[1]),
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(row),
                ..Default::default()
            },
        },
        output.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(MapMode::Read, |result| result.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    let mut pixels = Vec::new();
    for line in mapped.chunks_exact(row as usize) {
        pixels.extend_from_slice(&line[..(size[0] * 4) as usize]);
    }
    pixels
}

fn check_center(pixels: &[u8], size: [u32; 2], color: [u8; 3], point: Option<[f64; 2]>) {
    let mut count = 0;
    let mut sum = [0.; 2];
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel.iter().zip(color).all(|(&a, b)| a.abs_diff(b) <= 1) {
            count += 1;
            sum[0] += (i % size[0] as usize) as f64 + 0.5;
            sum[1] += (i / size[0] as usize) as f64 + 0.5;
        }
    }
    let Some(point) = point else {
        assert_eq!(count, 0, "a hidden marker left pixels of {color:?}");
        return;
    };
    assert!(count >= 6, "{color:?} had only {count} pixels");
    for i in 0..2 {
        let actual = sum[i] / f64::from(count);
        let want = point[i] * f64::from(size[i]);
        assert!(
            (actual - want).abs() <= 0.75,
            "{color:?} axis {i}: {actual} vs {want}"
        );
    }
}

fn check_pair(
    device: &Device,
    queue: &Queue,
    composite: &mut Composite,
    stereo: &Stereo,
    tracked: &Located,
    frame: &Located,
) {
    for (i, size) in SIZES.into_iter().enumerate() {
        let view = &tracked.views[i];
        let hud = stereo.view(i).unwrap();
        assert_eq!([hud.texture().width(), hud.texture().height()], size);
        let pixels = read(device, queue, composite, hud);
        check_center(&pixels, size, [192, 0, 0], Some(expected(view, AIM)));
        check_center(&pixels, size, [192, 192, 0], Some(expected(view, LOCK)));
        let at = expected(view, FLAG.map(f64::from));
        check_center(
            &pixels,
            size,
            [0, 192, 0],
            at.iter().all(|v| (0. ..=1.).contains(v)).then_some(at),
        );
        // The 4:3 canvas fits a 1.8 by 1.35 metre plane at 1.5 metres.
        let local = [(0.22 - 0.5) * 1.8, (0.5 - 0.17) * 1.35, -1.5];
        let flat = expected(&frame.views[i], local);
        check_center(&pixels, size, [0, 0, 192], Some(flat));
    }
}

// Provide the same bottom-up, premultiplied RGBA source as the interface
// canvas without requiring a second, window-system GL context in this test.
struct SourceCanvas<'a> {
    raw: Vec<f64>,
    geometry: Geometry,
    pipeline: &'a Pipeline,
    images: Images,
    resident: Resident,
    passes: usize,
    fail_at: Option<usize>,
}

impl replay::Canvas for SourceCanvas<'_> {
    fn geometry(&mut self) -> (&mut [f64], &mut [f32], &Spans) {
        (
            &mut self.raw,
            &mut self.geometry.position,
            &self.geometry.anchors,
        )
    }

    fn paint(
        &mut self,
        (device, queue): (&Device, &Queue),
        composite: &mut Composite,
    ) -> Result<(), String> {
        self.passes += 1;
        self.raw[hud::IN_UPLOAD + 1] = (hud::QUADS * 4) as f64;
        if self.fail_at == Some(self.passes) {
            return Err("injected canvas error".into());
        }
        composite.upload(device, CANVAS);
        assert!(self.resident.draw_batch(
            device,
            queue,
            self.pipeline,
            batch(&self.raw, &self.geometry),
            &mut self.images,
            &composite.view
        ));
        Ok(())
    }
}

fn gpu() -> (Device, Queue) {
    let instance = Instance::new(InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            Backends::METAL
        } else {
            Backends::VULKAN
        },
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    pollster::block_on(adapter.request_device(&Default::default())).unwrap()
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn picture_controls_adjust_only_the_world_on_desktop_and_in_each_eye() {
    let (device, queue) = gpu();
    let mut composite = Composite::new(&device);
    composite.upload(&device, [32, 32]);
    let hud = composite.view.clone();
    let mut chain = bfe_render::post_chain::PostChain::default();
    for (brightness, contrast, expected) in [
        (1., 1., 32_u8),
        (0.5, 1., 16),
        (1., 1.5, 0),
        (1.5, 0.5, 120),
        (1., 1., 32),
    ] {
        chain.set_picture(brightness, contrast);
        composite.set_grade(&queue, chain.scene_grade());
        for tracked in [false, true] {
            for overlay in [[0; 4], [8, 24, 64, 128], [31, 79, 214, 255]] {
                materials::write(&queue, &composite.overlay, &overlay.repeat(32 * 32));
                let pixels = read_over(&device, &queue, &mut composite, &hud, 32, tracked);
                let background = (f32::from(expected) * (1. - f32::from(overlay[3]) / 255.)).round() as u8;
                let [r, g, b, _] = overlay;
                let want = [r + background, g + background, b + background, 255];
                assert_eq!(pixels[..4], want, "{brightness} {contrast} {tracked} {overlay:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn only_a_headset_adds_contrast_around_translucent_instruments_over_snow() {
    let (device, queue) = gpu();
    let mut composite = Composite::new(&device);
    composite.upload(&device, [32, 32]);
    let hud = composite.view.clone();
    let mut pixels = vec![0; 32 * 32 * 4];
    let render = |c: &mut Composite, stereo| read_over(&device, &queue, c, &hud, 255, stereo);
    for y in 0..32 {
        for x in 12..20 {
            let at = (y * 32 + x) * 4;
            pixels[at..at + 4].copy_from_slice(&[0, 64, 128, 128]);
        }
    }
    materials::write(&queue, &composite.overlay, &pixels);
    let desktop = render(&mut composite, false);
    let visor = render(&mut composite, true);
    for (x, (a, b)) in desktop
        .as_chunks::<4>()
        .0
        .iter()
        .zip(visor.as_chunks::<4>().0)
        .enumerate()
    {
        if matches!(x % 32, 11 | 20) {
            assert_eq!(*a, [255; 4]);
            assert!((165..=175).contains(&b[0]) && b[0] == b[1] && b[1] == b[2]);
        } else {
            assert_eq!(a, b);
        }
    }
    for fill in [[0; 4], [4, 8, 12, 84], [38, 67, 120, 255]] {
        materials::write(&queue, &composite.overlay, &fill.repeat(32 * 32));
        assert_eq!(render(&mut composite, true), render(&mut composite, false));
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn asymmetric_eyes_reproject_aim_flag_and_lock_preserve_flat_labels_and_clear_together() {
    let (device, queue) = gpu();
    let mut composite = Composite::new(&device);
    let pipeline = Pipeline::new(&device);
    let mut resident = Resident::default();
    let mut stereo = Stereo::default();
    let mut images = Images::default();
    images.enable();
    images.insert_clamped(5, 1, 1, &[255; 4]);
    let mut data = input();
    let mut draw = |stereo: &mut Stereo,
                    images: &mut Images,
                    data: &[f64],
                    g: &Geometry,
                    f: &Located,
                    sizes| {
        stereo.draw_batch(
            (&device, &queue),
            &pipeline,
            &mut resident,
            batch(data, g),
            images,
            &g.anchors,
            f,
            sizes,
        )
    };
    let (frame, g) = geometry(0., [0.; 3]);
    assert!(!draw(&mut stereo, &mut images, &data, &g, &frame, SIZES));
    assert!(stereo.view(0).is_none() && stereo.view(1).is_none());
    images.insert_clamped(3, 1, 1, &[255, 255, 255, 192]);
    // The same merged run can contain a fixed map and a world reticle.
    // Resize the former live. The sight must not follow the slider.
    let (mut resized, mut icons) = geometry(0., [0.; 3]);
    icons.anchors.insert(
        0,
        (
            0..1,
            Anchor::Instrument(
                bfe_render::interface::Instrument::Radar,
                CANVAS.map(f64::from),
            ),
        ),
    );
    for scale in [0.8, 1., 1.2] {
        resized.instrument_scale = scale;
        assert!(draw(
            &mut stereo,
            &mut images,
            &data,
            &icons,
            &resized,
            SIZES
        ));
        for (i, size) in SIZES.into_iter().enumerate() {
            let pixels = read(&device, &queue, &mut composite, stereo.view(i).unwrap());
            let width = ((1. - 0.18) * 1.5 / 1.04 - 0.032) * scale / (0.65 * 1.2);
            let map = expected(&frame.views[i], [0.444 * width, 0.316 * width, -1.5]);
            check_center(&pixels, size, [0, 0, 192], Some(map));
            check_center(
                &pixels,
                size,
                [192, 0, 0],
                Some(expected(&frame.views[i], AIM)),
            );
        }
    }
    for (yaw, center) in [(0., [0.; 3]), (-0.16, [0.14, 0.05, -0.12])] {
        let (tracked, g) = geometry(yaw, center);
        assert!(draw(&mut stereo, &mut images, &data, &g, &tracked, SIZES));
        check_pair(&device, &queue, &mut composite, &stereo, &tracked, &frame);
    }
    // A later canvas blends exactly once, above both eye-specific layers.
    let curtain = materials::texture(
        &device,
        "test curtain",
        [1, 1],
        materials::COLOR,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        1,
    );
    materials::write(&queue, &curtain, &[0, 0, 0, 128]);
    stereo.canvas(&device, &queue, &curtain.create_view(&Default::default()));
    for i in 0..2 {
        let pixels = read(&device, &queue, &mut composite, stereo.view(i).unwrap());
        let red = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .max()
            .unwrap();
        assert!(red.abs_diff(96) <= 1, "half-opacity curtain left red={red}");
    }
    // A failed replacement must not show the last good pair.
    images.insert_clamped(3, 1, 1, &[]);
    assert!(!draw(&mut stereo, &mut images, &data, &g, &frame, SIZES));
    assert!(stereo.view(0).is_none() && stereo.view(1).is_none());
    // The interface still has both textures, including the failed mask.
    let mut source = SourceCanvas {
        raw: data.clone(),
        geometry: geometry(0., [0.; 3]).1,
        pipeline: &pipeline,
        images: Images::default(),
        resident: Resident::default(),
        passes: 0,
        fail_at: None,
    };
    source.images.enable();
    source.images.insert_clamped(5, 1, 1, &[255; 4]);
    source.images.insert_clamped(3, 1, 1, &[255, 255, 255, 192]);
    // Uniform slots are independent of their order in the publication.
    source.raw[hud::IN_CAMERA..hud::IN_SLOTS].rotate_left(UNIFORM);
    let original = source.raw.clone();
    assert!(stereo
        .replay_pair(
            (&device, &queue),
            &pipeline,
            &mut composite,
            &mut source,
            &frame,
            SIZES
        )
        .unwrap());
    assert_eq!(source.raw, original);
    assert_eq!(source.geometry.position, g.position);
    check_pair(&device, &queue, &mut composite, &stereo, &frame, &frame);
    source.fail_at = Some(4);
    let failed = stereo.replay_pair(
        (&device, &queue),
        &pipeline,
        &mut composite,
        &mut source,
        &frame,
        SIZES,
    );
    assert_eq!(failed, Err("injected canvas error".into()));
    assert!(stereo.view(0).is_none() && stereo.view(1).is_none());
    assert_eq!(source.raw, original);
    assert_eq!(source.geometry.position, g.position);
    data[hud::IN_GROUPS] = 0.;
    let resized = [SIZES[0], [128, 96]];
    assert!(draw(&mut stereo, &mut images, &data, &g, &frame, resized));
    for (i, size) in resized.into_iter().enumerate() {
        let hud = stereo.view(i).unwrap();
        assert_eq!([hud.texture().width(), hud.texture().height()], size);
        let pixels = read(&device, &queue, &mut composite, hud);
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 0, 0, 255]));
    }
    stereo.reset();
    assert!(stereo.view(0).is_none() && stereo.view(1).is_none());
}
