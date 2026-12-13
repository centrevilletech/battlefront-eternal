//! Resolve FSR resource handles to wgpu bindings for this render size.
use crate::{checked, host::Plan, shaders::Programs};
use bfe_upscale::Frame;
use sp_fidelity::{
    fsr3upscaler::resources::*,
    shaders::{
        FFX_WGSL_BINDING_OFFSET_CBV, FFX_WGSL_BINDING_OFFSET_SAMPLER, FFX_WGSL_BINDING_OFFSET_SRV,
        FFX_WGSL_BINDING_OFFSET_UAV,
    },
    types::*,
};
use std::collections::HashMap;
use wgpu::*;

pub(super) const DEPTH: u32 =
    FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_RECONSTRUCTED_PREVIOUS_NEAREST_DEPTH;
pub(super) const COUNTER: u32 = FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_SPD_ATOMIC_COUNT;
pub(super) const FRAME_INFO: u32 = FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_FRAME_INFO;

// Uniform block sizes rounded to the WGSL struct alignment.
pub(super) const CB_SIZE: [BufferAddress; 3] = [160, 32, 16];

struct Image {
    sampled: TextureView,
    mips: Vec<TextureView>,
}

impl Image {
    fn new(
        device: &Device,
        id: u32,
        name: &str,
        desc: FfxResourceDescription,
        narrow: bool,
    ) -> Result<Self, String> {
        use FfxSurfaceFormat as F;
        use TextureFormat as T;
        let mut size = Extent3d {
            width: desc.width,
            height: desc.height,
            depth_or_array_layers: 1,
        };
        let format = match desc.format {
            F::R8Unorm if id == FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_NEW_LOCKS => T::R32Float,
            F::R8Unorm if narrow || desc.usage & FFX_RESOURCE_USAGE_UAV == 0 => T::R8Unorm,
            F::R8Unorm | F::R8G8B8A8Unorm => T::Rgba8Unorm,
            F::R16Float if narrow => T::R16Float,
            F::R16G16Float if narrow => T::Rg16Float,
            F::R16Float | F::R16G16Float | F::R16G16B16A16Float => T::Rgba16Float,
            F::R32Float => T::R32Float,
            F::R32G32Float => T::Rg32Float,
            F::R32G32B32A32Float if id == FRAME_INFO => {
                // FFX_WGSL_CORE_FORMATS stores one channel per R32F texel.
                size.width = 4;
                T::R32Float
            }
            _ => {
                return Err(format!(
                    "Unsupported FSR format {:?} for {name}",
                    desc.format
                ))
            }
        };
        let mut usage = TextureUsages::TEXTURE_BINDING;
        if desc.usage & FFX_RESOURCE_USAGE_UAV != 0 {
            usage |= TextureUsages::STORAGE_BINDING;
        }
        if id == FRAME_INFO {
            usage |= TextureUsages::COPY_DST;
        } else if matches!(
            id,
            FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_ACCUMULATION_1
                | FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_ACCUMULATION_2
                | FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_LUMA_1
                | FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_LUMA_2
                | FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_SPD_MIPS
        ) {
            usage |= TextureUsages::RENDER_ATTACHMENT;
        }
        let texture = |size: Extent3d, mip_level_count| {
            device.create_texture(&TextureDescriptor {
                label: Some(name),
                size,
                mip_level_count,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let pyramid = id == FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_SPD_MIPS;
        let levels = if pyramid {
            size.max_mips(TextureDimension::D2)
        } else {
            1
        };
        let image = texture(size, levels);
        let sampled = image.create_view(&Default::default());
        let mut mips = Vec::new();
        if pyramid {
            // SPD binds six distinct UAVs. The shader skips nonexistent
            // levels on very small images. Do not alias their bindings.
            for mip in 0..6 {
                let view = if mip < levels {
                    image.create_view(&TextureViewDescriptor {
                        base_mip_level: mip,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                } else {
                    texture(Extent3d::default(), 1).create_view(&Default::default())
                };
                mips.push(view);
            }
        }
        Ok(Self { sampled, mips })
    }

    fn view(&self, mip: Option<u32>) -> &TextureView {
        match mip {
            Some(i) if !self.mips.is_empty() => &self.mips[i as usize],
            _ => &self.sampled,
        }
    }
}

pub(super) struct Resources {
    images: HashMap<u32, Image>,
    depth: Buffer,
    pub counter: Buffer,
    pub constants: [Buffer; 3],
    pub depth_clear: BindGroup,
    linear: Sampler,
}

impl Resources {
    pub fn new(
        device: &Device,
        plan: &Plan,
        programs: &Programs,
        input: [u32; 2],
    ) -> Result<Self, String> {
        let mut images = HashMap::new();
        for &(id, name, desc) in &plan.surfaces {
            if id != DEPTH && id != COUNTER {
                images.insert(id, Image::new(device, id, name, desc, programs.narrow)?);
            }
        }
        let buffer = |label, size, usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let depth = buffer(
            "FSR reconstructed depth",
            BufferAddress::from(input[0]) * BufferAddress::from(input[1]) * 4,
            BufferUsages::STORAGE,
        );
        let counter = buffer(
            "FSR SPD counter",
            4,
            BufferUsages::STORAGE | BufferUsages::COPY_DST,
        );
        let constants = CB_SIZE.map(|size| {
            buffer(
                "FSR constants",
                size,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            )
        });
        let depth_clear = device.create_bind_group(&BindGroupDescriptor {
            label: Some("FSR forward depth reset"),
            layout: &programs.depth_clear.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: depth.as_entire_binding(),
            }],
        });
        let linear = device.create_sampler(&SamplerDescriptor {
            label: Some("FSR linear clamp"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            images,
            depth,
            counter,
            constants,
            depth_clear,
            linear,
        })
    }

    pub fn first_mip(&self, id: u32) -> &TextureView {
        self.images[&id].view(Some(0))
    }

    fn binding<'a>(
        &'a self,
        frame: &'a Frame<'_>,
        resource: FfxResourceInternal,
        mip: Option<u32>,
    ) -> Result<BindingResource<'a>, String> {
        let id = resource.internal_index as u32;
        let view = match id {
            FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_COLOR => frame.color,
            FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_DEPTH => frame.depth,
            FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_MOTION_VECTORS => frame.motion,
            FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_REACTIVE_MASK => {
                frame.reactive.ok_or("Missing FSR reactive mask")?
            }
            FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_UPSCALED_OUTPUT => frame.output,
            DEPTH => return Ok(self.depth.as_entire_binding()),
            COUNTER => return Ok(self.counter.as_entire_binding()),
            _ => self
                .images
                .get(&id)
                .ok_or_else(|| format!("Unknown FSR resource {id}"))?
                .view(mip),
        };
        Ok(BindingResource::TextureView(view))
    }

    pub fn group(
        &self,
        frame: &Frame<'_>,
        pipeline: &ComputePipeline,
        job: &FfxComputeJobDescription,
        blob: &FfxShaderBlob,
    ) -> Result<BindGroup, String> {
        let state = &job.pipeline;
        let mut entries = Vec::new();
        for (slot, srv) in state.srv_texture_bindings.iter().zip(&job.srv_textures) {
            entries.push(BindGroupEntry {
                binding: FFX_WGSL_BINDING_OFFSET_SRV + slot.slot_index,
                resource: self.binding(frame, srv.resource, None)?,
            });
        }
        for (slot, uav) in state.uav_texture_bindings.iter().zip(&job.uav_textures) {
            entries.push(BindGroupEntry {
                binding: FFX_WGSL_BINDING_OFFSET_UAV + slot.slot_index,
                resource: self.binding(frame, uav.resource, Some(uav.mip))?,
            });
        }
        for slot in &state.constant_buffer_bindings {
            entries.push(BindGroupEntry {
                binding: FFX_WGSL_BINDING_OFFSET_CBV + slot.slot_index,
                resource: self.constants[slot.resource_identifier as usize].as_entire_binding(),
            });
        }
        for slot in blob.bound_samplers {
            entries.push(BindGroupEntry {
                binding: FFX_WGSL_BINDING_OFFSET_SAMPLER + slot.binding,
                resource: BindingResource::Sampler(&self.linear),
            });
        }
        checked(frame.device, || {
            Ok(frame.device.create_bind_group(&BindGroupDescriptor {
                label: Some(&state.name),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            }))
        })
    }
}
