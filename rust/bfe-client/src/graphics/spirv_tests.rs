//! Check VUID-StandaloneSpirv-None-10684 through the same writer as wgpu-hal.
use spirv::{Decoration, Op, StorageClass};
use std::collections::HashSet;
use wgpu::naga::{back::spv, front::wgsl, valid, ShaderStage};

fn fragment(source: &str, entry: &str) -> Vec<u32> {
    let module = wgsl::parse_str(source).unwrap();
    let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::all())
        .validate(&module)
        .unwrap();
    let opts = spv::Options {
        lang_version: (1, 6),
        ..Default::default()
    };
    let pipeline = spv::PipelineOptions {
        shader_stage: ShaderStage::Fragment,
        entry_point: entry.into(),
    };
    spv::write_vec(&module, &info, &opts, Some(&pipeline)).unwrap()
}

fn instructions(words: &[u32]) -> impl Iterator<Item = (Op, &[u32])> {
    let mut code = &words[5..];
    std::iter::from_fn(move || {
        let &head = code.first()?;
        let (instruction, rest) = code.split_at((head >> 16) as usize);
        code = rest;
        Some((Op::from_u32(head & 0xffff).unwrap(), &instruction[1..]))
    })
}

#[test]
fn local_matrices_and_arrays_have_no_layout_and_nested_buffer_offsets_survive() {
    let code = fragment(
        r#"
        struct Palette { basis: mat4x4f, colors: array<vec4f, 3> }
        struct Input { tint: vec4f, palette: Palette }
        @group(0) @binding(0) var<storage, read> data: array<Input>;
        struct Local { color: vec4f, matrix: mat3x3f, weights: array<f32, 4> }
        @fragment fn pixel(@builtin(position) p: vec4f) -> @location(0) vec4f {
            var scratch: Local;
            scratch.weights[0] = p.z;
            scratch.matrix[0] = p.xyz;
            scratch.color = data[0].tint;
            return data[0].palette.basis * data[0].palette.colors[1] +
                scratch.color * scratch.weights[u32(p.x) % 4u] + vec4f(scratch.matrix[0], 0.);
        }"#,
        "pixel",
    );
    let mut offsets = Vec::new();
    let mut strides = Vec::new();
    let mut matrices = Vec::new();
    for (op, a) in instructions(&code) {
        match op {
            Op::Decorate if a[1] == Decoration::ArrayStride as u32 => strides.push(a[2]),
            Op::MemberDecorate if a[2] == Decoration::Offset as u32 => offsets.push(a[3]),
            Op::MemberDecorate if a[2] == Decoration::MatrixStride as u32 => matrices.push(a[3]),
            _ => {}
        }
    }
    offsets.sort_unstable();
    strides.sort_unstable();
    // The storage array has a one-member block wrapper at offset zero.
    assert_eq!(offsets, [0, 0, 0, 16, 64]);
    assert_eq!(strides, [16, 128]);
    assert_eq!(matrices, [16]);
}

#[test]
fn shield_hits_stay_in_the_storage_buffer_on_both_faces() {
    let source = concat!(
        include_str!("camera.wgsl"),
        include_str!("world/shields.wgsl")
    );
    for entry in ["interior", "exterior"] {
        let code = fragment(source, entry);
        let mut arrays = HashSet::new();
        for (op, a) in instructions(&code) {
            match op {
                Op::Decorate if a[1] == Decoration::ArrayStride as u32 => {
                    arrays.insert(a[0]);
                }
                Op::TypePointer if a[1] == StorageClass::Function as u32 => {
                    assert!(
                        !arrays.contains(&a[2]),
                        "{entry} spills an explicitly laid-out array"
                    );
                }
                _ => {}
            }
        }
        assert!(arrays.len() >= 3);
    }
}
