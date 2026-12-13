//! Replay the SDK's ordered jobs into the same encoder that drew the world.
use crate::{
    host::{Host, Plan},
    resources::{Resources, CB_SIZE, COUNTER, DEPTH, FRAME_INFO},
    shaders::{Programs, LUMA_TAIL},
};
use bfe_upscale::Frame;
use sp_fidelity::{fsr3upscaler::FfxFsr3UpscalerPass, types::*};
use std::collections::HashMap;
use wgpu::{util::DeviceExt, *};

pub(super) struct Session {
    pub input: [u32; 2],
    pub output: [u32; 2],
    host: Host,
    resources: Resources,
    // FSR alternates two sets of history images, even on camera cuts.
    parity: usize,
    groups: [HashMap<u32, BindGroup>; 2],
    views: Option<[TextureView; 4]>,
    reactive: Option<TextureView>,
}

fn luma_tail(job: &FfxComputeJobDescription) -> bool {
    job.pipeline.pass_id == FfxFsr3UpscalerPass::LumaPyramid as u32
        && job
            .pipeline
            .constant_buffer_bindings
            .iter()
            .zip(&job.cbs)
            .any(|(binding, cb)| binding.name == "cbSPD" && cb.data[0] > 6)
}

impl Session {
    pub fn new(
        device: &Device,
        input: [u32; 2],
        output: [u32; 2],
        host: Host,
        programs: &Programs,
    ) -> Result<Self, String> {
        let resources = Resources::new(device, &host.plan.borrow(), programs, input)?;
        Ok(Self {
            input,
            output,
            host,
            resources,
            parity: 0,
            groups: Default::default(),
            views: None,
            reactive: None,
        })
    }

    pub fn render(
        &mut self,
        frame: Frame<'_>,
        sharpness: f32,
        programs: &Programs,
    ) -> Result<(), String> {
        self.host.dispatch(&frame, sharpness)?;
        let plan = self.host.plan.borrow();
        let views = [frame.color, frame.depth, frame.motion, frame.output];
        if self
            .views
            .as_ref()
            .is_none_or(|last| last.each_ref() != views)
        {
            self.groups.iter_mut().for_each(HashMap::clear);
            self.views = Some(views.map(Clone::clone));
        }
        if self.reactive.as_ref() != frame.reactive {
            // Only PrepareReactivity reads the external mask. Its binding
            // must change in both histories, even if the other views stay put.
            for groups in &mut self.groups {
                groups.remove(&(FfxFsr3UpscalerPass::PrepareReactivity as u32));
            }
            self.reactive = frame.reactive.cloned();
        }
        let groups = &mut self.groups[self.parity];
        // Resolve and validate all bindings before touching the caller's
        // encoder. A rejected frame can still be shown without FSR.
        for command in &plan.jobs {
            if let FfxGpuJobDescriptor::Compute(job) = &command.descriptor {
                let id = job.pipeline.pass_id;
                for key in [Some(id), luma_tail(job).then_some(LUMA_TAIL)]
                    .into_iter()
                    .flatten()
                {
                    if let std::collections::hash_map::Entry::Vacant(entry) = groups.entry(key) {
                        let blob = &plan
                            .passes
                            .iter()
                            .find(|p| p.0 == id)
                            .ok_or("Missing FSR shader")?
                            .1;
                        let pipeline = programs.passes.get(&key).ok_or("Missing FSR pipeline")?;
                        entry.insert(self.resources.group(&frame, pipeline, job, blob)?);
                    }
                }
            }
        }
        let upload = upload_constants(&plan, frame.device, frame.encoder, &self.resources)?;
        for command in &plan.jobs {
            match &command.descriptor {
                FfxGpuJobDescriptor::ClearFloat(clear) => clear_surface(
                    frame.encoder,
                    programs,
                    &self.resources,
                    self.input,
                    &upload,
                    clear,
                ),
                FfxGpuJobDescriptor::Compute(job) => {
                    let id = job.pipeline.pass_id;
                    let [x, y, z] = job.dimensions;
                    let mut pass = frame.encoder.begin_compute_pass(&ComputePassDescriptor {
                        label: Some(&command.job_label),
                        ..Default::default()
                    });
                    pass.set_pipeline(&programs.passes[&id]);
                    pass.set_bind_group(0, &groups[&id], &[]);
                    pass.dispatch_workgroups(x, y, z);
                    if luma_tail(job) {
                        // The tail reads the mip the tiles wrote. Keep a
                        // pass boundary here so wgpu records the initial
                        // write and the later read as separate usages.
                        drop(pass);
                        let mut pass = frame.encoder.begin_compute_pass(&ComputePassDescriptor {
                            label: Some("FSR luma reduction"),
                            ..Default::default()
                        });
                        pass.set_pipeline(&programs.passes[&LUMA_TAIL]);
                        pass.set_bind_group(0, &groups[&LUMA_TAIL], &[]);
                        pass.dispatch_workgroups(1, 1, 1);
                    }
                }
                FfxGpuJobDescriptor::Discard(_) | FfxGpuJobDescriptor::Barrier(_) => {
                    // No aliasing is used. wgpu tracks synchronization.
                }
                FfxGpuJobDescriptor::Copy(_) => return Err("Unexpected FSR copy job".into()),
            }
        }
        self.parity ^= 1;
        Ok(())
    }
}

// All jobs in a standalone FSR dispatch share the frame, SPD and RCAS
// constants. Upload them once, with encoder-ordered copies so multiple
// frames may be recorded before the host submits either one.
const UPLOAD_OFFSETS: [BufferAddress; 4] = [
    0,
    CB_SIZE[0],
    CB_SIZE[0] + CB_SIZE[1],
    CB_SIZE[0] + CB_SIZE[1] + CB_SIZE[2],
];

fn upload_constants(
    plan: &Plan,
    device: &Device,
    encoder: &mut CommandEncoder,
    resources: &Resources,
) -> Result<Buffer, String> {
    let mut bytes = [0; UPLOAD_OFFSETS[3] as usize + 16];
    let mut staged = [false; 3];
    for command in &plan.jobs {
        match &command.descriptor {
            FfxGpuJobDescriptor::Compute(job) => {
                for (binding, cb) in job.pipeline.constant_buffer_bindings.iter().zip(&job.cbs) {
                    let id = binding.resource_identifier as usize;
                    if id >= staged.len() || cb.data.len() * 4 > CB_SIZE[id] as usize {
                        return Err("Invalid FSR constant buffer size".into());
                    }
                    if !staged[id] {
                        for (slot, word) in bytes[UPLOAD_OFFSETS[id] as usize..]
                            .as_chunks_mut::<4>()
                            .0
                            .iter_mut()
                            .zip(&cb.data)
                        {
                            slot.copy_from_slice(&word.to_le_bytes());
                        }
                        staged[id] = true;
                    }
                }
            }
            FfxGpuJobDescriptor::ClearFloat(clear)
                if clear.target.internal_index as u32 == FRAME_INFO =>
            {
                for (slot, value) in bytes[UPLOAD_OFFSETS[3] as usize..]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(clear.color)
                {
                    slot.copy_from_slice(&value.to_le_bytes());
                }
            }
            _ => {}
        }
    }
    let upload = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("FSR frame constants"),
        usage: BufferUsages::COPY_SRC,
        contents: &bytes,
    });
    for (id, buffer) in resources.constants.iter().enumerate() {
        if staged[id] {
            encoder.copy_buffer_to_buffer(&upload, UPLOAD_OFFSETS[id], buffer, 0, buffer.size());
        }
    }
    Ok(upload)
}

fn clear_surface(
    encoder: &mut CommandEncoder,
    programs: &Programs,
    resources: &Resources,
    input: [u32; 2],
    upload: &Buffer,
    clear: &FfxClearFloatJobDescription,
) {
    match clear.target.internal_index as u32 {
        DEPTH => {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("FSR forward depth reset"),
                ..Default::default()
            });
            pass.set_pipeline(&programs.depth_clear);
            pass.set_bind_group(0, &resources.depth_clear, &[]);
            pass.dispatch_workgroups(input[0].div_ceil(16), input[1].div_ceil(16), 1);
        }
        COUNTER => encoder.clear_buffer(&resources.counter, 0, None),
        FRAME_INFO => {
            let texture = resources.first_mip(FRAME_INFO).texture();
            encoder.copy_buffer_to_texture(
                TexelCopyBufferInfo {
                    buffer: upload,
                    layout: TexelCopyBufferLayout {
                        offset: UPLOAD_OFFSETS[3],
                        ..Default::default()
                    },
                },
                texture.as_image_copy(),
                texture.size(),
            );
        }
        id => {
            let [r, g, b, a] = clear.color.map(f64::from);
            let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("FSR clear history"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: resources.first_mip(id),
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color { r, g, b, a }),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
    }
}
