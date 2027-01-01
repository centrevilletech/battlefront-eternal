//! The texture of glyphs drawn when a text first needs them (`bfe_text`), as wgpu holds it:
//! one channel, which the HUD's shader reads as white with that alpha.
use super::materials;
use bfe_text::SIDE;
use wgpu::{Device, Extent3d, Origin3d, Queue, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureFormat, TextureUsages, TextureView};

#[derive(Default)]
pub(super) struct Glyphs {
    pub view: Option<TextureView>,
    seen: u32,
}

impl Glyphs {
    /// Bring the copy up to date before its quads are drawn. True when the view is a new one.
    pub fn update(&mut self, device: &Device, queue: &Queue) -> bool {
        let held = self.view.is_some();
        let view = &mut self.view;
        bfe_text::with_pixels(&mut self.seen, |row, coverage| {
            let view = view.get_or_insert_with(|| {
                let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
                materials::texture(device, "glyphs", [SIDE as u32; 2], TextureFormat::R8Unorm, usage, 1)
                    .create_view(&Default::default())
            });
            queue.write_texture(
                TexelCopyTextureInfo { origin: Origin3d { x: 0, y: row as u32, z: 0 }, ..view.texture().as_image_copy() },
                coverage,
                TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIDE as u32), rows_per_image: None },
                Extent3d { width: SIDE as u32, height: (coverage.len() / SIDE) as u32, depth_or_array_layers: 1 },
            );
        });
        !held && self.view.is_some()
    }
}
