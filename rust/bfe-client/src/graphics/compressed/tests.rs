//! Exercise the same Basis transcodes as a live map using the synthetic
//! renderer fixtures. No game installation or graphics context is required.
use super::*;
use bfe_render::texture_format::{choose, Capabilities};

pub(super) const CASES: [(u32, &str, Format); 7] = [
    (S3TC, "opaque", Format::Bc1),
    (S3TC, "alpha", Format::Bc3),
    (BC7, "alpha", Format::Bc7),
    (ASTC, "alpha", Format::Astc),
    (ETC1, "opaque", Format::Etc1),
    (ETC2, "opaque", Format::Etc2Rgb),
    (ETC2, "alpha", Format::Etc2Rgba),
];

pub(super) fn fixture(name: &str, bits: u32) -> textures::Image {
    // Keep GPU test executables portable to machines without this checkout.
    macro_rules! ktx {
        ($file:literal) => {
            include_bytes!(concat!(
                "../../../../../tests/fixtures/renderer-textures/",
                $file,
                ".ktx2"
            ))
        };
    }
    let data: &[u8] = match name {
        "opaque" => ktx!("opaque"),
        "alpha" => ktx!("alpha"),
        "alpha-odd" => ktx!("alpha-odd"),
        "alpha-etc1s" => ktx!("alpha-etc1s"),
        "opaque-etc1s" => ktx!("opaque-etc1s"),
        _ => panic!("unknown texture fixture {name}"),
    };
    transcode(data, bits)
}

fn transcode(data: &[u8], bits: u32) -> textures::Image {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("textures")).unwrap();
    std::fs::write(dir.path().join("textures/probe.ktx2"), data).unwrap();
    let mut library = textures::Library::new(dir.path(), false, 16, bits).unwrap();
    let id = library.load("textures/probe.ktx2").unwrap();
    library.images.swap_remove(id)
}

#[test]
fn admission_requires_enabled_features_filtered_sampling_and_copy_destination() {
    let bc = Features::TEXTURE_COMPRESSION_BC;
    let all = bc | Features::TEXTURE_COMPRESSION_ETC2 | Features::TEXTURE_COMPRESSION_ASTC;
    let query = |format: TextureFormat| format.guaranteed_format_features(all);
    assert_eq!(
        supported(Features::empty(), |_| panic!("queried disabled family")),
        0
    );
    assert_eq!(supported(bc, query), S3TC | BC7);
    let mask = supported(all, query);
    assert_eq!(mask, S3TC | BC7 | ETC1 | ETC2 | ASTC);
    let reduced = supported(all, |format| {
        let mut properties = query(format);
        match format {
            TextureFormat::Bc3RgbaUnorm => properties
                .flags
                .remove(TextureFormatFeatureFlags::FILTERABLE),
            TextureFormat::Etc2Rgba8Unorm => {
                properties.allowed_usages.remove(TextureUsages::COPY_DST)
            }
            TextureFormat::Astc { .. } => properties
                .allowed_usages
                .remove(TextureUsages::TEXTURE_BINDING),
            _ => (),
        }
        properties
    });
    assert_eq!(reduced, BC7 | ETC1);
    assert_eq!(intersection(0, mask), 0);
    assert_eq!(intersection(S3TC | BC7, 0), 0);
    assert_eq!(intersection(S3TC | BC7 | EMULATED_BC7, mask), S3TC);
    assert_eq!(intersection(BC7 | EMULATED_BC7, mask), 0);
    assert_eq!(intersection(32, mask), 0);
    assert_eq!(intersection(ETC2, reduced), 0);
    let pick = |gl, alpha| {
        choose(
            Capabilities::from_bits(intersection(gl, mask)),
            true,
            alpha,
            16,
            8,
            false,
        )
    };
    assert_eq!(pick(BC7 | ASTC | S3TC, false), Format::Bc7);
    assert_eq!(pick(BC7 | EMULATED_BC7 | S3TC, true), Format::Bc3);
    assert_eq!(pick(BC7 | EMULATED_BC7 | S3TC, false), Format::Bc1);
    assert_eq!(pick(0, true), Format::Rgba);
}

#[test]
fn every_shared_linear_target_preserves_authored_block_bytes() {
    for (bits, name, format) in CASES {
        let source = fixture(name, bits);
        assert_eq!(source.format, format);
        let image = Image::read(&source).unwrap();
        assert!(!image.format.is_srgb());
        assert_eq!(image.format.block_dimensions(), (4, 4));
        assert_eq!(image.bytes(), source.data.len());
        let block = format.bytes(1, 1);
        assert_eq!(image.bytes(), 13 * block);
        assert_eq!(image.mips.len(), 4);
        assert_eq!(image.mips[3].len(), block);
        let bytes = std::iter::once(&image.base)
            .chain(&image.mips)
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(bytes, source.data);
    }
}

#[test]
fn odd_bases_and_incomplete_chains_need_rgba_before_admission() {
    for name in ["alpha-odd", "alpha-etc1s", "opaque-etc1s"] {
        let source = fixture(name, BC7);
        assert_eq!(source.format, Format::Bc7);
        assert!(Image::read(&source).is_err());
        let shared = fixture(name, BC7 | textures::BLOCK_ALIGNED_MIPS);
        assert_eq!(shared.format, Format::Rgba);
        let rgba = Image::read(&shared).unwrap();
        assert_eq!((rgba.width, rgba.height), (13, 7));
        assert_eq!(rgba.base.len(), 364);
        assert_eq!(
            rgba.mips.iter().map(Vec::len).collect::<Vec<_>>(),
            [72, 12, 4]
        );
    }
    let aligned = fixture("alpha", BC7 | textures::BLOCK_ALIGNED_MIPS);
    assert_eq!(aligned.format, Format::Bc7);
    // Limit the KTX2 level index to the first two original entries. The
    // shared consumer needs a renderable image to generate the last three.
    let mut partial =
        include_bytes!("../../../../../tests/fixtures/renderer-textures/alpha.ktx2").to_vec();
    partial[40..44].copy_from_slice(&2u32.to_le_bytes());
    let gl = transcode(&partial, S3TC);
    assert_eq!(gl.format, Format::Bc3);
    assert!(Image::read(&gl).is_err());
    let shared = transcode(&partial, S3TC | textures::BLOCK_ALIGNED_MIPS);
    assert_eq!(shared.format, Format::Rgba);
    let image = Image::read(&shared).unwrap();
    let original = Image::read(&fixture("alpha", 0)).unwrap();
    assert_eq!(image.base, original.base);
    assert_eq!(image.mips, original.mips[..1]);
    for name in ["opaque", "alpha"] {
        assert!(Image::read(&fixture(name, 32)).is_err());
    }
}

#[test]
fn logical_sizes_and_physical_copy_rows_diverge_below_the_base() {
    let layout = Layout::new(12, 20, TextureFormat::Bc1RgbaUnorm, 5).unwrap();
    for (i, expected) in [
        (12, 20, 12, 20, 24, 120),
        (6, 10, 8, 12, 16, 48),
        (3, 5, 4, 8, 8, 16),
        (1, 2, 4, 4, 8, 8),
        (1, 1, 4, 4, 8, 8),
    ]
    .into_iter()
    .enumerate()
    {
        let level = layout.level(i as u32);
        assert_eq!(
            (
                level.logical.width,
                level.logical.height,
                level.physical.width,
                level.physical.height,
                level.pitch,
                level.bytes
            ),
            expected
        );
    }
    assert!(Layout::new(4, 2, TextureFormat::Bc3RgbaUnorm, 3).is_err());
    assert!(Layout::new(2, 4, TextureFormat::Bc7RgbaUnorm, 3).is_err());
    assert!(Layout::new(u32::MAX, 1, TextureFormat::Rgba8Unorm, 1).is_err());
    assert!(Layout::new(u32::MAX - 3, 4, TextureFormat::Bc7RgbaUnorm, 32).is_err());
}

#[test]
fn reordered_mips_with_a_nonzero_base_offset_are_read_by_level() {
    for bits in [0, BC7, S3TC] {
        let mut source = fixture("alpha", bits);
        let original = Image::read(&source).unwrap();
        let mut data = vec![0xcd; 19];
        source.mips.reverse();
        for mip in &mut source.mips {
            let offset = data.len();
            data.extend_from_slice(&source.data[mip.offset..mip.offset + mip.length]);
            mip.offset = offset;
            data.extend_from_slice(&[0xee; 5]);
        }
        source.data = data;
        let image = Image::read(&source).unwrap();
        assert_eq!(image.base, original.base);
        assert_eq!(image.mips, original.mips);
        assert_eq!(image.bytes(), original.bytes());
    }
}

#[test]
fn corrupt_metadata_never_reaches_upload() {
    let mut source = fixture("alpha", BC7);
    let mutations: &[fn(&mut textures::Image)] = &[
        |s| s.width = 0,
        |s| s.height = u32::MAX,
        |s| s.mips[1].layer = 1,
        |s| s.mips[0].face = 1,
        |s| s.mips[2].level = 1,
        |s| s.mips[2].level = u32::MAX,
        |s| s.mips[3].width = 4,
        |s| s.mips[3].height = 4,
        |s| s.mips[1].length -= 1,
        |s| s.mips[4].offset = usize::MAX,
        |s| s.mips[4].offset = 0,
        |s| s.mips[2].offset += 1,
        |s| s.mips.push(s.mips[0].clone()),
        |s| {
            s.data.pop();
        },
    ];
    for (i, mutate) in mutations.iter().enumerate() {
        let old = (
            source.width,
            source.height,
            source.mips.clone(),
            source.data.clone(),
        );
        mutate(&mut source);
        assert!(Image::read(&source).is_err(), "mutation {i}");
        (source.width, source.height, source.mips, source.data) = old;
    }
    let mut plain = fixture("opaque", 0);
    plain.data.truncate(plain.mips[0].length);
    plain.mips.clear();
    assert_eq!(Image::read(&plain).unwrap().base, plain.data);
    plain.data.pop();
    assert!(Image::read(&plain).is_err());
}
