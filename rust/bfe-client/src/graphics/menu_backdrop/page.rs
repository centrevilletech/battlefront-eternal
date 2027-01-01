//! Shared draw path for Page::draw, draw_loading and draw_loading2.
use super::*;
use bfe_render::interface::QUADS;
use std::collections::HashMap;
use wgpu::util::DeviceExt;

/// Owned by the shell so the lifetime of a map picture follows its map.
/// Texture uploads happen while admitting the image, before its first draw.
pub(crate) struct LoadingImages {
    gpu: Gpu,
    bindings: HashMap<u32, BindGroup>,
    next: u32,
    glyphs: super::super::glyphs::Glyphs,
}

impl LoadingImages {
    pub(super) fn new(gpu: &Gpu) -> Self {
        // Match ShellHost's fallback glyphs. Handle 0 is absent and 1 is white.
        let (rgba, w, h, _) = crate::fallback_font::build_fallback_ascii_font(2);
        Self {
            gpu: gpu.clone(),
            bindings: HashMap::from([(2, gpu.rgba([w, h], &rgba))]),
            // ShellHost reserves 3, 4 and 5 for the movies on the page, then the glyphs.
            next: crate::glyph_page::SHELL + 1,
            glyphs: Default::default(),
        }
    }

    pub(crate) fn upload(&mut self, size: [u32; 2], rgba: &[u8]) -> Result<u32, String> {
        let [w, h] = size;
        if size.contains(&0) || w.max(h) > self.gpu.max_edge {
            return Err("invalid loading image dimensions".into());
        }
        // TextureLibrary can include smaller mips after the full-size level.
        let rgba = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .and_then(|len| rgba.get(..len as usize))
            .ok_or("incomplete loading image")?;
        let id = self.next;
        self.next = id.checked_add(1).ok_or("loading image handles exhausted")?;
        self.bindings.insert(id, self.gpu.rgba(size, rgba));
        Ok(id)
    }

    pub(crate) fn update_glyphs(&mut self) {
        if self.glyphs.update(&self.gpu.device, &self.gpu.queue) {
            if let Some(view) = &self.glyphs.view {
                self.bindings.insert(crate::glyph_page::SHELL, self.gpu.bind_image(view));
            }
        }
    }

    pub(crate) fn remove(&mut self, id: u32) {
        self.bindings.remove(&id);
    }

    pub(super) fn get(&self, id: u32) -> Option<&BindGroup> {
        self.bindings.get(&id)
    }
}

const FORMATS: [VertexFormat; 4] = [
    VertexFormat::Float32x3,
    VertexFormat::Float32x2,
    VertexFormat::Float32x2,
    VertexFormat::Float32x4,
];

pub(super) struct Pipeline {
    render: RenderPipeline,
    white: BindGroup,
    streams: [Buffer; 4],
    indices: Buffer,
}

impl Pipeline {
    pub(super) fn new(gpu: &Gpu) -> Self {
        let device = &gpu.device;
        let module = device.create_shader_module(include_wgsl!("page.wgsl"));
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("shell image and optional mask"),
            bind_group_layouts: &[Some(&gpu.image), Some(&gpu.image)],
            immediate_size: 0,
        });
        let attrs: [_; 4] = std::array::from_fn(|i| VertexAttribute {
            format: FORMATS[i],
            offset: 0,
            shader_location: i as u32,
        });
        let streams = FORMATS.map(|format| {
            device.create_buffer(&BufferDescriptor {
                label: Some("shell quad stream"),
                size: (QUADS * 4) as BufferAddress * format.size(),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let render = pipeline(
            device,
            &module,
            "shell",
            Some(&layout),
            &attrs.each_ref().map(|attr| {
                Some(VertexBufferLayout {
                    array_stride: attr.format.size(),
                    step_mode: VertexStepMode::Vertex,
                    attributes: std::slice::from_ref(attr),
                })
            }),
            Some(BlendState::ALPHA_BLENDING),
        );
        let quads: Vec<_> = (0..QUADS as u16)
            .flat_map(|quad| {
                let i = quad * 4;
                [i, i + 1, i + 2, i + 2, i + 1, i + 3]
            })
            .collect();
        let indices = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("shell quad indices"),
            contents: bytemuck::cast_slice(&quads),
            usage: BufferUsages::INDEX,
        });
        Self {
            render,
            white: gpu.rgba([1; 2], &[255; 4]),
            streams,
            indices,
        }
    }

    pub(super) fn draw<'a>(
        &self,
        gpu: &Gpu,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        batch: &Batch,
        solid: u32,
        image: impl Fn(u32) -> Option<&'a BindGroup>,
    ) {
        let mut render = pass(encoder, target, "shell page", LoadOp::Clear(Color::BLACK));
        if batch.count == 0 {
            return;
        }
        render.set_pipeline(&self.render);
        render.set_index_buffer(self.indices.slice(..), IndexFormat::Uint16);
        // The page and both loading screens can alternate. A batch's dirty
        // span describes its own last frame, so upload the whole active prefix.
        let values = [&batch.position, &batch.uv, &batch.mask_uv, &batch.tint];
        for (i, data) in values.into_iter().enumerate() {
            let bytes = batch.count * 4 * FORMATS[i].size() as usize;
            gpu.queue
                .write_buffer(&self.streams[i], 0, &bytemuck::cast_slice(data)[..bytes]);
            render.set_vertex_buffer(i as u32, self.streams[i].slice(..));
        }
        for draw in &batch.draws {
            let picture = if draw.texture == solid {
                Some(&self.white)
            } else {
                image(draw.texture)
            };
            let mask = if draw.mask == 0 || draw.mask == solid {
                Some(&self.white)
            } else {
                image(draw.mask)
            };
            let (Some(picture), Some(mask)) = (picture, mask) else {
                continue;
            };
            render.set_bind_group(0, picture, &[]);
            render.set_bind_group(1, mask, &[]);
            let start = draw.first as u32;
            let glyphs = u32::from(draw.texture == crate::glyph_page::SHELL);
            let flags = u32::from(draw.mask != 0) | glyphs << 1;
            render.draw_indexed(start..start + draw.count as u32, 0, flags..flags + 1);
        }
    }
}
