//! The vectorizer on a picture drawn here (no game art): the shapes and the drawn result
//! must be the same bytes on every platform, and the fine details must survive.

use bfe_vectorize::{digest, render, vectorize, Picture};

const W: usize = 48;
const H: usize = 40;

/// A test picture with what HUD art holds: a ring with a sharp outer edge and a soft inner
/// glow, a block with a dark rim and a bright core, a faint one-texel stroke with a one-texel
/// gap, a block with a one-texel notch, and a bar that fades out along its length.
fn picture() -> Vec<u8> {
    let mut rgba = vec![0u8; W * H * 4];
    let mut put = |x: usize, y: usize, p: [u8; 4]| {
        rgba[(y * W + x) * 4..(y * W + x) * 4 + 4].copy_from_slice(&p)
    };
    for y in 0..H {
        for x in 0..W {
            // The ring: centre (12, 12), outer radius 9, glow fading inward over 6 texels.
            let (dx, dy) = (x as f64 + 0.5 - 12., y as f64 + 0.5 - 12.);
            let r = (dx * dx + dy * dy).sqrt();
            if r < 9.5 {
                let edge = if r > 8.5 { 9.5 - r } else { 1. };
                let glow = if r > 7. { 1. } else { (r - 1.).max(0.) / 6. };
                let a = (255. * edge * glow + 0.5) as u8;
                if a > 0 {
                    put(x, y, [255, 255, 255, a]);
                }
            }
            // The rim and core block: x 27..39, y 3..15.
            if (27..39).contains(&x) && (3..15).contains(&y) {
                let core = (29..37).contains(&x) && (5..13).contains(&y);
                put(
                    x,
                    y,
                    if core {
                        [235, 240, 245, 240]
                    } else {
                        [40, 52, 120, 200]
                    },
                );
            }
            // The faint stroke: y 23, x 3..44, gap at x 22.
            if y == 23 && (3..44).contains(&x) && x != 22 {
                put(x, y, [220, 230, 255, 100]);
            }
            // The notched block: x 27..39, y 25..33, notch x 32 for y 25..28.
            if (27..39).contains(&x) && (25..33).contains(&y) && !(x == 32 && y < 28) {
                put(x, y, [250, 250, 250, 230]);
            }
            // The fading bar: y 35..37, x 3..23, alpha 160 down to 10.
            if (35..37).contains(&y) && (3..23).contains(&x) {
                put(x, y, [230, 230, 230, (160 - (x - 3) * 150 / 19) as u8]);
            }
        }
    }
    rgba
}

#[test]
fn same_bytes_on_every_platform() {
    let rgba = picture();
    let vectors = vectorize(&Picture {
        width: W as u32,
        height: H as u32,
        rgba: &rgba,
    })
    .unwrap();
    let shapes = digest(&vectors.to_bytes());
    let drawn = [(48, 40), (120, 100), (192, 160)].map(|(w, h)| digest(&render(&vectors, w, h)));
    let report = format!(
        "shapes {shapes:#010x} drawn {drawn:#010x?} layers {} segments {}",
        vectors.layers.len(),
        vectors.segments()
    );
    assert_eq!(shapes, 0xb529_aa8d, "{report}");
    assert_eq!(drawn, [0xfd7b_c2af, 0x7ba9_4918, 0x454a_0a37], "{report}");
}

#[test]
fn fine_details_survive() {
    let rgba = picture();
    let vectors = vectorize(&Picture {
        width: W as u32,
        height: H as u32,
        rgba: &rgba,
    })
    .unwrap();
    assert_eq!(vectors.layers.len(), 2, "rim and core are two bands");
    // Drawn four times larger.
    let (w, h) = (W * 4, H * 4);
    let drawn = render(&vectors, w as u32, h as u32);
    let alpha = |x: f64, y: f64| drawn[((y * 4.) as usize * w + (x * 4.) as usize) * 4 + 3];
    let rgb = |x: f64, y: f64| {
        let at = ((y * 4.) as usize * w + (x * 4.) as usize) * 4;
        u32::from(drawn[at]) + u32::from(drawn[at + 1]) + u32::from(drawn[at + 2])
    };
    // The faint stroke is there, at its own faintness, and its gap stays open.
    assert!(
        (80..=120).contains(&alpha(10.5, 23.5)),
        "stroke {}",
        alpha(10.5, 23.5)
    );
    assert!(alpha(22.5, 23.5) < 40, "gap {}", alpha(22.5, 23.5));
    // The notch stays open and the block beside it is solid.
    assert!(alpha(32.5, 25.6) < 40, "notch {}", alpha(32.5, 25.6));
    assert!(alpha(30.5, 26.) > 200);
    // The rim is dark, the core bright, with a sharp step: a quarter texel either side of
    // the band edge is already the band's own colour.
    assert!(
        rgb(28., 9.) < 300 && rgb(29.25, 9.) > 650,
        "rim {} core {}",
        rgb(28., 9.),
        rgb(29.25, 9.)
    );
    // The ring's outer edge is sharp, its inner glow soft.
    assert!(
        alpha(12., 3.25) > 230 && alpha(12., 2.75) < 40,
        "outer edge {} {}",
        alpha(12., 3.25),
        alpha(12., 2.75)
    );
    let glow = [alpha(12., 7.5), alpha(12., 8.5), alpha(12., 9.5)];
    assert!(
        glow[0] > glow[1] && glow[1] > glow[2] && glow[2] < 100,
        "glow fades inward {glow:?}"
    );
    // The bar fades out along its length rather than stopping at one level.
    let bar = [alpha(4., 36.), alpha(12., 36.), alpha(19., 36.)];
    assert!(
        bar[0] > bar[1] && bar[1] > bar[2] && bar[2] > 0,
        "bar fades {bar:?}"
    );
}
