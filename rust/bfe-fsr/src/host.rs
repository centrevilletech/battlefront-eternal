//! A single-view implementation of the FidelityFX host interface. The FSR
//! component selects permutations, allocates histories, stages constants and
//! schedules jobs. Store its plan until we can replay it with the caller's
//! borrowed encoder. SDK resource identifiers are stable within this context.
use bfe_upscale::Frame;
use sp_fidelity::{
    blob_accessors::ffx_get_permutation_blob_by_index,
    error::{FfxErrorCode, FFX_ERROR_INVALID_ARGUMENT, FFX_ERROR_BACKEND_API_ERROR},
    fsr3upscaler::{resources::*, *},
    interface::*,
    types::*,
};
use std::{cell::RefCell, rc::Rc};

pub(super) struct Host {
    context: FfxFsr3UpscalerContext,
    params: FfxFsr3UpscalerDispatchDescription,
    pub plan: Rc<RefCell<Plan>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = ffx_fsr3_upscaler_context_destroy(&mut self.context);
    }
}

fn dimensions([width, height]: [u32; 2]) -> FfxDimensions2D {
    FfxDimensions2D { width, height }
}

fn external(id: u32, size: [u32; 2], format: FfxSurfaceFormat) -> FfxResource {
    let output = id == FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_UPSCALED_OUTPUT;
    FfxResource {
        resource: id as usize,
        description: FfxResourceDescription {
            r#type: FfxResourceType::Texture2D,
            width: size[0],
            height: size[1],
            depth: 1,
            mip_count: 1,
            format,
            usage: if output {
                FFX_RESOURCE_USAGE_UAV
            } else {
                FFX_RESOURCE_USAGE_READ_ONLY
            },
            ..Default::default()
        },
        state: if output {
            FFX_RESOURCE_STATE_UNORDERED_ACCESS
        } else {
            FFX_RESOURCE_STATE_COMPUTE_READ
        },
        ..Default::default()
    }
}

impl Host {
    pub fn new(input: [u32; 2], output: [u32; 2]) -> Result<Self, String> {
        use FfxSurfaceFormat::*;
        let plan = Rc::new(RefCell::new(Plan::default()));
        let mut context = FfxFsr3UpscalerContext::default();
        ffx_fsr3_upscaler_context_create(
            &mut context,
            &FfxFsr3UpscalerContextDescription {
                // Display-referred SDR, finite forward depth and unjittered
                // render-resolution motion. Keep the SDK's unit exposure.
                flags: 0,
                max_render_size: dimensions(input),
                max_upscale_size: dimensions(output),
                fp_message: None,
                backend_interface: plan.clone(),
            },
        )
        .map_err(|code| format!("FSR context creation failed: {code:#x}"))?;
        let shared = ffx_fsr3_upscaler_get_shared_resource_descriptions(&context)
            .map_err(|code| format!("FSR resource query failed: {code:#x}"))?;
        let allocate = |desc: FfxCreateResourceDescription<'_>| {
            plan.borrow_mut().allocate(&desc);
            FfxResource {
                resource: desc.id as usize,
                description: desc.resource_description,
                state: desc.initial_state,
                name: desc.name.into(),
            }
        };
        let params = FfxFsr3UpscalerDispatchDescription {
            command_list: 1,
            color: external(
                FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_COLOR,
                input,
                R8G8B8A8Unorm,
            ),
            depth: external(
                FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_DEPTH,
                input,
                R32Float,
            ),
            motion_vectors: external(
                FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_MOTION_VECTORS,
                input,
                R16G16Float,
            ),
            output: external(
                FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_UPSCALED_OUTPUT,
                output,
                R8G8B8A8Unorm,
            ),
            dilated_depth: allocate(shared.dilated_depth),
            dilated_motion_vectors: allocate(shared.dilated_motion_vectors),
            reconstructed_prev_nearest_depth: allocate(shared.reconstructed_prev_nearest_depth),
            render_size: dimensions(input),
            upscale_size: dimensions(output),
            // Engine motion is current UV minus previous UV. FSR expects
            // current-to-previous displacement measured in render pixels.
            motion_vector_scale: FfxFloatCoords2D {
                x: -(input[0] as f32),
                y: -(input[1] as f32),
            },
            pre_exposure: 1.,
            view_space_to_meters_factor: 1.,
            ..Default::default()
        };
        Ok(Self {
            context,
            params,
            plan,
        })
    }

    pub fn dispatch(&mut self, frame: &Frame<'_>, sharpness: f32) -> Result<(), String> {
        let p = &mut self.params;
        p.jitter_offset = FfxFloatCoords2D {
            x: frame.jitter[0],
            y: frame.jitter[1],
        };
        p.reset = frame.reset;
        p.frame_time_delta = frame.elapsed_ms;
        p.camera_near = frame.near;
        p.camera_far = frame.far;
        p.camera_fov_angle_vertical = frame.fov_y;
        p.enable_sharpening = sharpness > 0.;
        p.sharpness = sharpness;
        self.schedule(frame.reactive.is_some())
    }

    fn schedule(&mut self, reactive: bool) -> Result<(), String> {
        // A null handle asks the SDK for its zero mask. Reassign this on
        // every dispatch so a frame can stop supplying the external view.
        self.params.reactive = if reactive {
            let size = self.params.render_size;
            external(
                FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_REACTIVE_MASK,
                [size.width, size.height],
                FfxSurfaceFormat::R8Unorm,
            )
        } else {
            FfxResource::default()
        };
        self.plan.borrow_mut().jobs.clear();
        ffx_fsr3_upscaler_context_dispatch(&mut self.context, &self.params)
            .map_err(|code| format!("FSR dispatch failed: {code:#x}"))?;
        if self.plan.borrow().jobs.is_empty() {
            return Err("FSR dispatch did not finish scheduling GPU work".into());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub surfaces: Vec<(u32, &'static str, FfxResourceDescription)>,
    pub passes: Vec<(FfxPass, FfxShaderBlob)>,
    pub jobs: Vec<FfxGpuJobDescription>,
    pending: Vec<FfxGpuJobDescription>,
    external: Vec<(usize, FfxResourceDescription, FfxResourceStates)>,
}

impl Plan {
    fn allocate(&mut self, desc: &FfxCreateResourceDescription<'_>) {
        self.surfaces
            .push((desc.id, desc.name, desc.resource_description));
    }
}

fn bindings(table: &[FfxShaderBlobBinding]) -> Vec<FfxResourceBinding> {
    table
        .iter()
        .map(|b| FfxResourceBinding {
            slot_index: b.binding,
            name: b.name.into(),
            ..Default::default()
        })
        .collect()
}

impl FfxInterface for Plan {
    fn device(&self) -> FfxDevice {
        1
    }

    fn get_sdk_version(&mut self) -> FfxVersionNumber {
        ffx_sdk_make_version(
            FFX_SDK_VERSION_MAJOR,
            FFX_SDK_VERSION_MINOR,
            FFX_SDK_VERSION_PATCH,
        )
    }

    fn get_effect_gpu_memory_usage(
        &mut self,
        _: u32,
    ) -> Result<FfxEffectMemoryUsage, FfxErrorCode> {
        Err(FFX_ERROR_BACKEND_API_ERROR)
    }

    fn create_backend_context(
        &mut self,
        effect: FfxEffect,
        _: Option<&FfxEffectBindlessConfig>,
    ) -> Result<u32, FfxErrorCode> {
        if effect != FfxEffect::Fsr3Upscaler {
            return Err(FFX_ERROR_INVALID_ARGUMENT);
        }
        Ok(1)
    }

    fn get_device_capabilities(&mut self) -> Result<FfxDeviceCapabilities, FfxErrorCode> {
        // The portable FP32 permutation uses neither forced waves nor the
        // wave64 Lanczos lookup. The shader evaluates the kernel itself.
        Ok(FfxDeviceCapabilities {
            maximum_supported_shader_model: FfxShaderModel::ShaderModel6_2,
            ..Default::default()
        })
    }

    fn create_resource(
        &mut self,
        desc: &FfxCreateResourceDescription<'_>,
        _: u32,
    ) -> Result<FfxResourceInternal, FfxErrorCode> {
        // wgpu zero-initializes resources. The only nonzero initial upload
        // in this SDK version is the unused wave64 LUT.
        if desc.id != FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_LANCZOS_LUT {
            if desc.init_data.value != 0 || desc.init_data.buffer.iter().any(|&byte| byte != 0) {
                return Err(FFX_ERROR_INVALID_ARGUMENT);
            }
            self.allocate(desc);
        }
        Ok(FfxResourceInternal {
            internal_index: desc.id as i32,
        })
    }

    fn register_resource(
        &mut self,
        r: &FfxResource,
        _: u32,
    ) -> Result<FfxResourceInternal, FfxErrorCode> {
        self.external.push((r.resource, r.description, r.state));
        Ok(FfxResourceInternal {
            internal_index: r.resource as i32,
        })
    }

    fn get_resource(&mut self, r: FfxResourceInternal) -> FfxResource {
        let id = r.internal_index as usize;
        if let Some(&(_, description, state)) = self.external.iter().find(|e| e.0 == id) {
            return FfxResource {
                resource: id,
                description,
                state,
                ..Default::default()
            };
        }
        self.surfaces
            .iter()
            .find(|s| s.0 as usize == id)
            .map_or_else(Default::default, |&(_, _, description)| FfxResource {
                resource: id,
                description,
                ..Default::default()
            })
    }

    fn get_resource_description(&mut self, r: FfxResourceInternal) -> FfxResourceDescription {
        self.get_resource(r).description
    }

    fn unregister_resources(&mut self, _: FfxCommandList, _: u32) -> Result<(), FfxErrorCode> {
        self.external.clear();
        Ok(())
    }

    fn stage_constant_buffer_data_func(
        &mut self,
        data: &[u32],
        cb: &mut FfxConstantBuffer,
    ) -> Result<(), FfxErrorCode> {
        cb.num_32bit_entries = data.len() as u32;
        cb.data.clear();
        cb.data.extend_from_slice(data);
        Ok(())
    }

    fn create_pipeline(
        &mut self,
        effect: FfxEffect,
        pass: FfxPass,
        options: u32,
        desc: &FfxPipelineDescription<'_>,
        _: u32,
    ) -> Result<FfxPipelineState, FfxErrorCode> {
        let blob = self.get_permutation_blob_by_index(effect, pass, desc.stage, options)?;
        self.passes.push((pass, blob));
        Ok(FfxPipelineState {
            pipeline: (pass + 1) as usize,
            pass_id: pass,
            name: desc.name.clone(),
            srv_texture_bindings: bindings(blob.bound_srv_textures),
            uav_texture_bindings: bindings(blob.bound_uav_textures),
            constant_buffer_bindings: bindings(blob.bound_constant_buffers),
            ..Default::default()
        })
    }

    fn get_permutation_blob_by_index(
        &self,
        effect: FfxEffect,
        pass: FfxPass,
        stage: FfxBindStage,
        options: u32,
    ) -> Result<FfxShaderBlob, FfxErrorCode> {
        ffx_get_permutation_blob_by_index(effect, pass, stage, options)
    }

    fn schedule_gpu_job(&mut self, job: &FfxGpuJobDescription) -> Result<(), FfxErrorCode> {
        self.pending.push(job.clone());
        Ok(())
    }

    // Publish the complete batch for immediate encoding after dispatch.
    // There is one command list and one context per view.
    fn execute_gpu_jobs(&mut self, list: FfxCommandList, context: u32) -> Result<(), FfxErrorCode> {
        if list != 1 || context != 1 || !self.jobs.is_empty() {
            return Err(FFX_ERROR_INVALID_ARGUMENT);
        }
        std::mem::swap(&mut self.pending, &mut self.jobs);
        Ok(())
    }

    // These are logical handles. The corresponding wgpu objects are owned
    // by the session and by the device's reusable pipeline cache.
    fn destroy_resource(
        &mut self,
        resource: FfxResourceInternal,
        _: u32,
    ) -> Result<(), FfxErrorCode> {
        self.surfaces
            .retain(|s| s.0 != resource.internal_index as u32);
        Ok(())
    }

    fn destroy_pipeline(
        &mut self,
        state: &mut FfxPipelineState,
        _: u32,
    ) -> Result<(), FfxErrorCode> {
        self.passes.retain(|p| p.0 != state.pass_id);
        Ok(())
    }

    fn destroy_backend_context(&mut self, _: u32) -> Result<(), FfxErrorCode> {
        *self = Self::default();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_host() -> Host {
        let mut host = Host::new([640, 360], [1280, 720]).unwrap();
        host.params.camera_near = 0.1;
        host.params.camera_far = 1000.;
        host.params.camera_fov_angle_vertical = 1.;
        host.params.frame_time_delta = 16.;
        host.params.jitter_offset = FfxFloatCoords2D { x: 0.25, y: -0.125 };
        host
    }

    #[test]
    fn optional_reactive_mask_changes_only_the_sdk_reactive_input() {
        let mut host = test_host();
        let zero = FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INTERNAL_DEFAULT_REACTIVITY;
        let mask = FFX_FSR3UPSCALER_RESOURCE_IDENTIFIER_INPUT_REACTIVE_MASK;
        for enabled in [false, true, true, false] {
            host.schedule(enabled).unwrap();
            if enabled {
                assert_eq!(
                    host.params.reactive,
                    external(mask, [640, 360], FfxSurfaceFormat::R8Unorm)
                );
            } else {
                assert!(ffx_fsr3_upscaler_resource_is_null(&host.params.reactive));
            }
            let plan = host.plan.borrow();
            let mut inputs = Vec::new();
            for command in &plan.jobs {
                let FfxGpuJobDescriptor::Compute(job) = &command.descriptor else {
                    continue;
                };
                for (slot, srv) in job
                    .pipeline
                    .srv_texture_bindings
                    .iter()
                    .zip(&job.srv_textures)
                {
                    if matches!(
                        slot.name.as_str(),
                        "r_reactive_mask" | "r_transparency_and_composition_mask"
                    ) {
                        assert_eq!(
                            job.pipeline.pass_id,
                            FfxFsr3UpscalerPass::PrepareReactivity as u32
                        );
                        inputs.push((slot.slot_index, srv.resource.internal_index as u32));
                    }
                }
            }
            assert_eq!(inputs, [(3, if enabled { mask } else { zero }), (4, zero)]);
        }
    }

    #[test]
    fn dispatch_uses_the_sdk_passes_and_converts_motion_to_previous_uv() {
        use FfxFsr3UpscalerPass::*;
        let mut host = test_host();
        for (sharp, reset, index) in [(false, false, 0.), (true, false, 1.), (false, true, 0.)] {
            host.params.enable_sharpening = sharp;
            host.params.sharpness = if sharp { 0.7 } else { 0. };
            host.params.reset = reset;
            host.schedule(false).unwrap();
            let plan = host.plan.borrow();
            let jobs: Vec<_> = plan
                .jobs
                .iter()
                .filter_map(|j| match &j.descriptor {
                    FfxGpuJobDescriptor::Compute(job) => Some(job.as_ref()),
                    _ => None,
                })
                .collect();
            let mut expected = vec![
                PrepareInputs,
                LumaPyramid,
                ShadingChangePyramid,
                ShadingChange,
                PrepareReactivity,
                LumaInstability,
            ];
            if sharp {
                expected.extend([AccumulateSharpen, Rcas]);
            } else {
                expected.push(Accumulate);
            }
            assert!(jobs
                .iter()
                .map(|job| job.pipeline.pass_id)
                .eq(expected.into_iter().map(|p| p as u32)));
            // Inspect the actual SDK-produced cbFSR3Upscaler, with the layout
            // defined by Fsr3UpscalerConstants::words in the pinned port.
            let words = &jobs[0].cbs[0].data;
            assert_eq!(&words[0..2], &[640, 360]);
            assert_eq!(&words[4..6], &[1280, 720]);
            assert_eq!(
                &words[16..18],
                &[0.25_f32.to_bits(), (-0.125_f32).to_bits()]
            );
            assert_eq!(&words[20..22], &[(-1_f32).to_bits(); 2]);
            assert_eq!(f32::from_bits(words[27]), 32.);
            assert_eq!(f32::from_bits(words[31]), index);
        }
    }
}
