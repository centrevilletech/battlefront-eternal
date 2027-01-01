use super::*;
use bfe_render::interface::{anchor, Font, UV};
use bfe_shell::{
    data::{MovieClip, ScreenMovie},
    movies::{Frame as Decoded, MovieLibrary},
    page::{FrameTexture, Page},
    render::ShellTextures,
    screens::ShellApp,
};

#[test]
fn options_bounds_are_rounded_in_physical_top_down_pixels() {
    assert_eq!(
        blur::panel([-5., 10.25, 60.75, 75.], [80, 60], [160, 120]),
        Some([0, 21, 122, 99])
    );
    for rect in [[80., 0., 90., 30.], [50., 0., 10., 20.], [1., 5., 10., 5.]] {
        assert_eq!(blur::panel(rect, [80, 60], [160, 120]), None);
    }
}

fn media() -> MediaTextures {
    MediaTextures {
        backdrops: [11, 12].map(FrameTexture::new),
        preview: Some(FrameTexture::new(13)),
    }
}

#[test]
fn every_menu_look_publishes_only_the_supported_image_handles() {
    let mut app = ShellApp::new(Default::default(), None);
    app.unlock_gate();
    let mut page = Page::new(Font::default(), Font::default());
    page.media = media();
    page.clock = 4.;
    let mut batch = Batch::new();
    for (look, theme) in ["bf1", "bf2", "eternal"].into_iter().enumerate() {
        page.patterns = [0; 3];
        page.patterns[look] = PATTERN;
        app.settings.menu_theme = theme.into();
        page.draw(&mut batch, &ShellTextures::default(), &app, 1680., 900.);
        let handles: Vec<_> = batch.draws.iter().map(|draw| draw.texture).collect();
        assert_eq!(handles, [1, 11, 12, 1, PATTERN]);
        assert!(batch.draws.iter().all(|draw| draw.mask == 0));
    }
    page.dimmed = Some(true);
    page.wide = true;
    page.depth = Some(3.);
    let before = (batch.position[12], batch.uv[8]);
    for clock in [4., 5.] {
        page.clock = clock;
        page.draw(&mut batch, &ShellTextures::default(), &app, 1680., 900.);
    }
    assert!(batch.position[12] < before.0 && batch.uv[8] > before.1);
    assert_eq!(batch.draws.last().unwrap().texture, 1);
    assert_eq!(batch.tint[(batch.count - 1) * 16 + 3], 0.5);
}

fn fixture() -> (MenuBackdrop, TextureView) {
    let instance = Instance::new(InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            Backends::METAL
        } else {
            Backends::VULKAN
        },
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let texture = materials::texture(
        &device,
        "menu readback",
        [64, 48],
        COLOR,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC,
        1,
    );
    (
        MenuBackdrop::new(&device, &queue),
        texture.create_view(&Default::default()),
    )
}

fn pixels(menu: &MenuBackdrop, target: &TextureView) -> Vec<[u8; 4]> {
    let gpu = &menu.gpu;
    let bytes =
        crate::graphics::capture::rgba(&gpu.device, &gpu.queue, target.texture(), false).unwrap();
    bytes.as_chunks::<4>().0.to_vec()
}

fn check(pixel: [u8; 4], expected: [u8; 3]) {
    assert_eq!(pixel[3], 255);
    assert!(
        pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 3),
        "{pixel:?} vs {expected:?}"
    );
}

fn frame<'a>(batch: &'a Batch, players: &'a [MoviePlayer; 3]) -> Frame<'a> {
    Frame {
        batch,
        players: players.each_ref(),
        sizes: [[32; 2]; 3],
        media: media(),
        solid: 1,
        look: 0,
        layout_size: [32, 24],
        panel: None,
    }
}

// Allocate a real player slot and publish deterministic decoded bytes directly.
// No asset or decoder timing enters the test.
fn layer(player: &mut MoviePlayer, [y, u, v]: [u8; 3]) {
    player.play(
        &MovieLibrary::default(),
        ScreenMovie {
            intro: None,
            loop_clip: Some(MovieClip {
                url: "test.bik".into(),
                fade_in: 0.,
                fade_out: 0.,
            }),
        },
        false,
        0.,
    );
    let new = player.draw_order()[0];
    let layer = player.layers[new].as_mut().unwrap();
    layer.opacity = 1.;
    layer.frame = Some(Decoded {
        width: 17,
        height: 13,
        planes: [vec![y; 17 * 13], vec![u; 9 * 7], vec![v; 9 * 7]],
        ..Default::default()
    });
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn menu_readback_covers_i420_orientation_crossfades_and_live_preview() {
    let (mut menu, target) = fixture();
    let mut players: [MoviePlayer; 3] = Default::default();
    layer(&mut players[0], [235, 128, 128]);
    let top = players[0].layers[0]
        .as_mut()
        .unwrap()
        .frame
        .as_mut()
        .unwrap();
    top.planes[0][17 * 6..].fill(16);
    layer(&mut players[1], [145, 54, 34]);
    layer(&mut players[2], [41, 240, 110]);
    let mut batch = Batch::new();
    for (i, id) in [11, 12, 13].into_iter().enumerate() {
        let x = i as f64 * 1024. / 3.;
        batch.quad(
            anchor(0., 0., false, 48.),
            [x, 0., x + 1024. / 3., 48.],
            id,
            UV,
            [1.; 4],
            0.,
            0,
        );
    }
    menu.draw(&target, frame(&batch, &players));
    let first = pixels(&menu, &target);
    let preview = menu.preview_texture().unwrap().clone();
    check(first[6 * 64 + 10], [255; 3]);
    check(first[40 * 64 + 10], [0; 3]);
    check(first[6 * 64 + 32], [0, 255, 0]);
    check(first[6 * 64 + 54], [0, 0, 255]);

    // The old top/bottom split stays *over* the new red clip as it fades.
    layer(&mut players[0], [81, 90, 240]);
    for (opacity, top, bottom) in [(0.5, 128, 127), (0.25, 64, 191)] {
        players[0].layers[0].as_mut().unwrap().opacity = opacity;
        menu.draw(&target, frame(&batch, &players));
        let image = pixels(&menu, &target);
        check(image[6 * 64 + 10], [255, top, top]);
        check(image[40 * 64 + 10], [bottom, 0, 0]);
        assert_eq!(&preview, menu.preview_texture().unwrap());
    }
    let mut resized = frame(&batch, &players);
    resized.sizes[2] = [23, 14];
    menu.draw(&target, resized);
    let texture = menu.preview_texture().unwrap();
    assert_eq!([texture.width(), texture.height()], [23, 14]);
    assert_ne!(&preview, texture);
    check(pixels(&menu, &target)[6 * 64 + 54], [0, 0, 255]);
    players[2].suspend();
    menu.draw(&target, frame(&batch, &players));
    assert!(menu.preview_texture().is_none());
    check(pixels(&menu, &target)[6 * 64 + 54], [0; 3]);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn menu_readback_keeps_patterns_sharp_and_limits_options_blur_to_the_panel() {
    let (mut menu, target) = fixture();
    let mut batch = Batch::new();
    let players = Default::default();
    let m = anchor(0., 0., false, 48.);
    batch.quad(m, [0., 0., 1024., 48.], PATTERN, UV, [1.; 4], 0., 0);
    for (look, rgb) in [(2, [9; 3]), (1, [13, 15, 18]), (0, [0; 3])] {
        let mut current = frame(&batch, &players);
        current.look = look;
        current.layout_size = [64, 48];
        menu.draw(&target, current);
        let image = pixels(&menu, &target);
        check(image[24 * 64 + 32], rgb);
        check(image[25 * 64 + 33], [0; 3]);
    }

    // The panel is logical, the render target is twice that size.
    batch.begin();
    batch.quad(m, [512., 0., 1024., 48.], 1, UV, [1.; 4], 0., 0);
    let mut current = frame(&batch, &players);
    current.panel = Some(([8., 4., 24., 16.], 4.));
    menu.draw(&target, current);
    let panel = pixels(&menu, &target);
    for y in [7, 32] {
        check(panel[y * 64 + 31], [0; 3]);
        check(panel[y * 64 + 32], [255; 3]);
    }
    for y in [8, 31] {
        assert!((70..125).contains(&panel[y * 64 + 31][0]));
        assert!((130..185).contains(&panel[y * 64 + 32][0]));
    }
    menu.blur(&target, 4.);
    let modal = pixels(&menu, &target);
    assert!(modal[2 * 64 + 31][0] > 70);
    assert!(modal[45 * 64 + 32][0] < 185);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn loading_readback_draws_both_families_and_retires_independent_masks() {
    use bfe_shell::{
        loading::{LookId, TimelineAt},
        render::{draw_loading, draw_loading2, BackdropDraw, BackdropTextures, StageTexture},
    };
    let (mut menu, target) = fixture();
    let mut images = menu.loading_images();
    assert!(images.upload([1; 2], &[0; 3]).is_err());
    assert!(images.upload([0; 2], &[]).is_err());
    let poster = images
        .upload([1, 2], &[255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0])
        .unwrap();
    let mask = images
        .upload([2, 1], &[255, 0, 1, 255, 10, 200, 4, 64])
        .unwrap();
    let mut batch = Batch::new();
    let (_, _, _, fonts) = crate::fallback_font::build_fallback_ascii_font(2);
    let planet = ShellTextures {
        loading_stages: vec![StageTexture {
            texture: poster,
            width: 1.,
            height: 2.,
            target: None,
        }],
        ..Default::default()
    };
    let map = BackdropDraw {
        textures: BackdropTextures {
            solid: 1,
            picture: poster,
            led: mask,
            ..Default::default()
        },
        ..Default::default()
    };
    for old in [true, false] {
        if old {
            draw_loading(
                &mut batch,
                &fonts,
                &planet,
                &TimelineAt::WAIT,
                0.,
                "MAP",
                "LOADING",
                LookId::Bf1,
                800.,
                600.,
            );
        } else {
            draw_loading2(
                &mut batch,
                &fonts,
                &map,
                "MAP",
                "LOADING",
                LookId::Bf2,
                800.,
                600.,
            );
            assert!(batch.draws.iter().any(|d| d.mask == mask));
        }
        menu.draw_loading(&target, &batch, 1, &images);
        let image = pixels(&menu, &target);
        check(image[10 * 64 + 5], [255, 0, 0]);
        check(image[38 * 64 + 5], [0, 0, 255]);
    }

    batch.begin();
    batch.quad(
        anchor(0., 0., false, 48.),
        [0., 0., 1024., 48.],
        poster,
        UV,
        [1., 1., 1., 0.5],
        0.,
        mask,
    );
    menu.draw_loading(&target, &batch, 1, &images);
    let masked = pixels(&menu, &target);
    check(masked[4 * 64 + 4], [128, 0, 0]);
    check(masked[40 * 64 + 60], [0, 0, 32]);
    images.remove(mask);
    menu.draw_loading(&target, &batch, 1, &images);
    assert!(pixels(&menu, &target).iter().all(|p| *p == [0, 0, 0, 255]));
}
