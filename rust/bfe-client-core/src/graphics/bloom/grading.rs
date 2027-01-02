//! The prepared 2005 Shader Patch preset. The table already contains the
//! chosen tone mapper, channel mix and film curve. See post_chain::look_steps.
use super::{
    binding, dimensions, draw, f, finish, group, image, pipeline, sampler, texture, uniform, COLOR,
    WIDE,
};
use crate::look::TABLE_SIDE;
use std::cell::OnceCell;
use wgpu::{util::DeviceExt, *};

/// The red coordinate varies fastest. Decode sRGB *before* trilinear
/// interpolation, as the GL sampler3D does, then encode the graded result.
pub(in crate::graphics) fn upload_table(
    device: &Device,
    queue: &Queue,
    bytes: &[u8],
) -> Option<TextureView> {
    if bytes.len() != TABLE_SIDE.pow(3) * 4 {
        return None;
    }
    let side = TABLE_SIDE as u32;
    let table = device.create_texture_with_data(
        queue,
        &TextureDescriptor {
            label: Some("2005 grading table"),
            size: Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: side,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        util::TextureDataOrder::LayerMajor,
        bytes,
    );
    Some(table.create_view(&Default::default()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bloom {
    threshold: f32,
    blend: f32,
    scale: [f32; 3],
    levels: [[f32; 3]; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Look {
    bloom: Option<Bloom>,
    exposure: f32,
    pub finish: finish::Settings,
}

impl Look {
    pub(super) fn from_facts(facts: &[f64]) -> Option<Self> {
        if facts.len() <= f::LOOK_SHARPEN || facts[f::LOOK] == 0. {
            return None;
        }
        // Look::facts has already multiplied in level A and, for additive
        // bloom, applied the authored scale a second time.
        let rgb = |base: usize| std::array::from_fn(|i| facts[base + i] as f32);
        let bloom = (facts[f::LOOK_BLOOM] != 0.).then(|| Bloom {
            threshold: facts[f::LOOK_THRESHOLD] as f32,
            blend: facts[f::LOOK_BLEND] as f32,
            scale: rgb(f::LOOK_SCALE),
            levels: std::array::from_fn(|i| rgb(f::LOOK_LEVELS + 3 * i)),
        });
        Some(Self {
            bloom,
            exposure: facts[f::LOOK_EXPOSURE] as f32,
            finish: finish::Settings::from_facts(facts),
        })
    }

    fn combine(self) -> [[f32; 4]; 2] {
        let mut params = [[0.; 4]; 2];
        params[0][3] = self.exposure;
        if let Some(bloom) = self.bloom {
            params[0][..3].copy_from_slice(&bloom.scale);
            params[1][0] = if bloom.threshold >= 0. { 2. } else { 1. };
            params[1][1] = bloom.blend;
        }
        params
    }
}

pub(super) struct Pipelines {
    module: ShaderModule,
    bloom: OnceCell<BloomPipelines>,
    grade: RenderPipeline,
    finish: RenderPipeline,
}

struct BloomPipelines {
    first: RenderPipeline,
    down: RenderPipeline,
    up: RenderPipeline,
}

impl Pipelines {
    fn new(device: &Device) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("2005 look"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("shared.wgsl"),
                    include_str!("grading.wgsl"),
                    include_str!("finish.wgsl")
                )
                .into(),
            ),
        });
        Self {
            grade: pipeline(device, &module, "look_combine", COLOR.into()),
            finish: pipeline(device, &module, "look_finish", COLOR.into()),
            bloom: OnceCell::new(),
            module,
        }
    }
}

impl BloomPipelines {
    fn new(device: &Device, module: &ShaderModule) -> Self {
        // Add the smaller image directly to the next larger attachment.
        // This avoids four extra float textures and never samples the target.
        let add = ColorTargetState {
            format: WIDE,
            blend: Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::One,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            }),
            write_mask: ColorWrites::ALL,
        };
        Self {
            first: pipeline(device, module, "look_first", WIDE.into()),
            down: pipeline(device, module, "look_down", WIDE.into()),
            up: pipeline(device, module, "look_up", add),
        }
    }
}

struct Pass {
    pipe: RenderPipeline,
    group: BindGroup,
    dest: TextureView,
    load: LoadOp<Color>,
}

impl Pass {
    fn new(pipe: &RenderPipeline, group: BindGroup, dest: &TextureView) -> Self {
        Self {
            pipe: pipe.clone(),
            group,
            dest: dest.clone(),
            load: LoadOp::Clear(Color::BLACK),
        }
    }
}

pub(super) struct Chain {
    pub table: TextureView,
    pub temporal: Option<finish::Temporal>,
    passes: Vec<Pass>,
}

impl Chain {
    pub(super) fn new(
        device: &Device,
        pipes: &super::Pipelines,
        chain: &super::Chain,
        blurred: &TextureView,
        look: Look,
        table: &TextureView,
    ) -> Self {
        let programs = pipes.grading.get_or_init(|| Pipelines::new(device));
        let mut passes = Vec::with_capacity(if look.bloom.is_some() { 11 } else { 2 });
        let glow = look.bloom.map(|bloom| {
            let filters = programs
                .bloom
                .get_or_init(|| BloomPipelines::new(device, &programs.module));
            bloom.pyramid(device, filters, &pipes.sampler, chain, &mut passes)
        });
        let graded = if chain.view.temporal {
            chain.output.clone()
        } else {
            image(device, "graded scene", dimensions(&chain.output), COLOR)
        };
        let params = uniform(device, "look bloom and exposure", &look.combine());
        let inputs = group(
            device,
            &programs.grade,
            &[
                texture(0, glow.as_ref().unwrap_or(&chain.scene)),
                texture(1, &chain.scene),
                sampler(&pipes.sampler),
                texture(4, blurred),
                binding(5, &chain.mix),
                texture(6, table),
                binding(7, &params),
            ],
        );
        passes.push(Pass::new(&programs.grade, inputs, &graded));
        let temporal = if chain.view.temporal {
            Some(finish::Temporal::new(&programs.finish, look.finish))
        } else {
            let inputs = look.finish.bind(device, &programs.finish, &graded, None);
            passes.push(Pass::new(&programs.finish, inputs, &chain.output));
            None
        };
        Self {
            table: table.clone(),
            temporal,
            passes,
        }
    }

    pub(super) fn encode(&self, encoder: &mut CommandEncoder) {
        for pass in &self.passes {
            draw(encoder, &pass.pipe, &pass.group, &pass.dest, pass.load);
        }
    }
}

fn level_size(grid: [u32; 2], index: usize) -> [u32; 2] {
    grid.map(|n| (n >> (index + 1)).max(1))
}

impl Bloom {
    fn pyramid(
        self,
        device: &Device,
        programs: &BloomPipelines,
        linear: &Sampler,
        chain: &super::Chain,
        passes: &mut Vec<Pass>,
    ) -> TextureView {
        let grid = chain.view.output;
        let levels: [_; 5] =
            std::array::from_fn(|i| image(device, "look bloom level", level_size(grid, i), WIDE));
        let first = [grid[0] as f32, grid[1] as f32, self.threshold, 0.];
        let params = uniform(device, "look window and threshold", &first);
        let inputs = group(
            device,
            &programs.first,
            &[
                texture(0, &chain.scene),
                sampler(linear),
                binding(3, &params),
            ],
        );
        passes.push(Pass::new(&programs.first, inputs, &levels[0]));
        for pair in levels.windows(2) {
            let inputs = group(
                device,
                &programs.down,
                &[texture(0, &pair[0]), sampler(linear)],
            );
            passes.push(Pass::new(&programs.down, inputs, &pair[1]));
        }
        for (pair, [r, g, b]) in levels.windows(2).zip(self.levels).rev() {
            let scale = uniform(device, "look level tint", &[r, g, b, 0.]);
            let inputs = group(
                device,
                &programs.up,
                &[texture(0, &pair[1]), sampler(linear), binding(3, &scale)],
            );
            let mut pass = Pass::new(&programs.up, inputs, &pair[0]);
            pass.load = LoadOp::Load;
            passes.push(pass);
        }
        levels[0].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_prepared_look_facts_enable_grading() {
        let mut facts = [0.; f::LEN];
        facts[f::LOOK_EXPOSURE] = 0.8;
        facts[f::LOOK_SHARPEN] = -1.;
        facts[f::LOOK_TABLE] = 42.;
        assert_eq!(Look::from_facts(&facts), None);
        facts[f::LOOK] = 1.;
        assert_eq!(Look::from_facts(&facts[..f::LOOK_SHARPEN]), None);
        let plain = Look::from_facts(&facts).unwrap();
        assert_eq!(plain.combine(), [[0., 0., 0., 0.8], [0.; 4]]);
        facts[f::LOOK_BLOOM] = 1.;
        facts[f::LOOK_THRESHOLD] = -1.;
        facts[f::LOOK_SCALE..][..3].copy_from_slice(&[0.2, 0.4, 1.2]);
        facts[f::LOOK_BLEND] = 0.25;
        for (i, v) in facts[f::LOOK_LEVELS..][..12].iter_mut().enumerate() {
            *v = i as f64;
        }
        let blended = Look::from_facts(&facts).unwrap();
        assert_eq!(
            blended.combine(),
            [[0.2, 0.4, 1.2, 0.8], [1., 0.25, 0., 0.]]
        );
        assert_eq!(blended.bloom.unwrap().levels[3], [9., 10., 11.]);
        facts[f::LOOK_THRESHOLD] = 0.;
        let thresholded = Look::from_facts(&facts).unwrap();
        assert_eq!(thresholded.combine()[1][0], 2.);
    }

    #[test]
    fn levels_halve_the_display_grid_without_rounding_up() {
        assert_eq!(level_size([1921, 1081], 0), [960, 540]);
        assert_eq!(level_size([1921, 1081], 3), [120, 67]);
        assert_eq!(level_size([1921, 1081], 4), [60, 33]);
        assert_eq!(level_size([1, 17], 4), [1, 1]);
    }
}
