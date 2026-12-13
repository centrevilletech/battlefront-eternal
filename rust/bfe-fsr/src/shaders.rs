//! Assemble the exact FP32, low-resolution-motion permutation selected by
//! AMD's host. Adapt WGSL storage and pointers for wgpu and restore AMD's
//! SDR history clamp. Fail on an unexpected upstream declaration.
use crate::host::Plan;
use sp_fidelity::{
    fsr3upscaler::FfxFsr3UpscalerPass as Pass,
    shaders::{
        ffx_get_upscaler_wgsl_source, FfxWgslSpdPhase as Phase, FfxWgslUpscalerOptions,
        FFX_WGSL_ENTRY_POINT,
    },
    types::FfxShaderBlob,
};
use std::collections::HashMap;
use wgpu::{ComputePipeline, ComputePipelineDescriptor, Device, ShaderModuleDescriptor, ShaderSource};

fn substitute(source: &mut String, old: &str, new: &str) -> Result<(), String> {
    if !source.contains(old) {
        return Err(format!("Unexpected FSR shader source, missing {old:?}"));
    }
    *source = source.replace(old, new);
    Ok(())
}

fn source(
    pass: u32,
    blob: &FfxShaderBlob,
    phase: Option<Phase>,
    narrow: bool,
) -> Result<String, String> {
    let options = FfxWgslUpscalerOptions {
        core_formats: true,
        buffer_atomics: true,
        strict: true,
        no_wave_operations: true,
        spd_phase: phase,
    };
    let mut wgsl = ffx_get_upscaler_wgsl_source(blob, options)
        .ok_or_else(|| format!("Could not assemble {}", blob.shader_name))?;

    if !narrow {
        // Same precision per channel. The unused components are never read.
        for (from, to) in [
            ("r8unorm", "rgba8unorm"),
            ("rg16float", "rgba16float"),
            ("r16float", "rgba16float"),
        ] {
            wgsl = wgsl.replace(
                &format!("texture_storage_2d<{from},"),
                &format!("texture_storage_2d<{to},"),
            );
        }
    }
    if pass == Pass::Accumulate as u32 || pass == Pass::AccumulateSharpen as u32 {
        // The dependency's SDK-P39 targets a linear-HDR artifact and
        // changes SDR too. Restore SDK 1.1.4 RectifyHistory's joint YCoCg
        // ellipsoid for this display-referred permutation.
        let start = wgsl
            .find("// SDK-P39:")
            .ok_or("Missing FSR history rectification")?;
        let end = wgsl[start..]
            .find("var fFinalClampedHistoryColor:")
            .ok_or("Missing FSR clamped history")?
            + start;
        wgsl.replace_range(
            start..end,
            concat!(
                "if (length(fTransformedHistoryColor) > 1.0f) {\n",
                "        let fClampedHistoryColor = normalize(fTransformedHistoryColor);\n        ",
            ),
        );
        // Naga 30's SPIR-V writer cannot pass a pointer to a struct member
        // to a WGSL function. Pass a function-local box to the two helpers
        // and write it back immediately after they finish.
        substitute(
            &mut wgsl,
            "var fSamples: array<FfxFloat32x3, 9>",
            "var clip = (*data).clippingBox;\n    var fSamples: array<FfxFloat32x3, 9>",
        )?;
        substitute(&mut wgsl, "&((*data).clippingBox)", "&clip")?;
        substitute(&mut wgsl, "RectificationBoxComputeVarianceBoxData_RectificationBox(&clip);",
            "RectificationBoxComputeVarianceBoxData_RectificationBox(&clip);\n    (*data).clippingBox = clip;")?;
    }
    if pass == Pass::PrepareReactivity as u32 {
        // PrepareInputs has already written one atomic u32 per pixel. Read
        // these same words in place, retaining the SDK's bounds check.
        substitute(
            &mut wgsl,
            "var r_reconstructed_previous_nearest_depth: texture_2d<FfxUInt32>",
            "var<storage, read> r_reconstructed_previous_nearest_depth: array<FfxUInt32>",
        )?;
        substitute(
            &mut wgsl,
            "textureDimensions(r_reconstructed_previous_nearest_depth)",
            "FfxUInt32x2(MaxRenderSize())",
        )?;
        substitute(&mut wgsl, "textureLoad(r_reconstructed_previous_nearest_depth, iPxPos, 0).x",
            "r_reconstructed_previous_nearest_depth[iPxPos.y * FfxUInt32(MaxRenderSize().x) + iPxPos.x]")?;
    }
    if blob
        .bound_uav_textures
        .iter()
        .any(|b| b.name == "rw_upscaled_output")
    {
        // Only quantize the final display-referred output. Internal color
        // and both temporal histories remain at the SDK's FP16 precision.
        substitute(
            &mut wgsl,
            "var rw_upscaled_output: texture_storage_2d<rgba16float, write>",
            "var rw_upscaled_output: texture_storage_2d<rgba8unorm, write>",
        )?;
    }
    Ok(wgsl)
}

fn compile(device: &Device, label: &str, code: String) -> ComputePipeline {
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(code.into()),
    });
    device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &module,
        entry_point: Some(FFX_WGSL_ENTRY_POINT),
        compilation_options: Default::default(),
        cache: None,
    })
}

pub(super) struct Programs {
    pub passes: HashMap<u32, ComputePipeline>,
    pub depth_clear: ComputePipeline,
    pub narrow: bool,
}

// Outside the SDK's pass range. A dispatch boundary makes all level-five
// tiles visible to the final workgroup of the single pass downsampler.
pub(super) const LUMA_TAIL: u32 = sp_fidelity::fsr3upscaler::FFX_FSR3UPSCALER_PASS_COUNT;

fn assemble(
    plan: &Plan,
    narrow: bool,
    mut emit: impl FnMut(u32, &str, String),
) -> Result<(), String> {
    for &(id, blob) in &plan.passes {
        if id == Pass::GenerateReactive as u32 || id == Pass::DebugView as u32 {
            continue;
        }
        let luma = id == Pass::LumaPyramid as u32;
        let pyramid = luma || id == Pass::ShadingChangePyramid as u32;
        let wgsl = source(id, &blob, pyramid.then_some(Phase::Tiles), narrow)?;
        emit(id, blob.shader_name, wgsl);
        if luma {
            let tail = source(id, &blob, Some(Phase::Tail), narrow)?;
            emit(LUMA_TAIL, "FSR luma reduction", tail);
        }
    }
    Ok(())
}

const CLEAR: &str = include_str!("clear_depth.wgsl");

impl Programs {
    pub fn new(device: &Device, plan: &Plan, narrow: bool) -> Result<Self, String> {
        let mut passes = HashMap::new();
        assemble(plan, narrow, |id, label, wgsl| {
            passes.insert(id, compile(device, label, wgsl));
        })?;
        let depth_clear = compile(device, "FSR clear reconstructed depth", CLEAR.into());
        Ok(Self {
            passes,
            depth_clear,
            narrow,
        })
    }
}

// Exercise the same SPIR-V writer as native wgpu. Merely validating WGSL
// does not catch the nested pointer code-generation failure above.
#[cfg(all(test, any(target_os = "linux", target_os = "windows")))]
#[test]
fn emit_vulkan_shaders_without_a_gpu() {
    use wgpu::naga::{back::spv, front::wgsl, valid::*, ShaderStage};
    fn validate(source: &str) {
        let module = wgsl::parse_str(source).unwrap();
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap();
        let options = spv::PipelineOptions {
            shader_stage: ShaderStage::Compute,
            entry_point: FFX_WGSL_ENTRY_POINT.into(),
        };
        spv::write_vec(&module, &info, &Default::default(), Some(&options)).unwrap();
    }
    let host = crate::host::Host::new([128, 64], [256, 128]).unwrap();
    for narrow in [false, true] {
        let mut count = 0;
        assemble(&host.plan.borrow(), narrow, |_, _, source| {
            validate(&source);
            count += 1;
        })
        .unwrap();
        assert_eq!(count, 10);
    }
    validate(CLEAR);
}
