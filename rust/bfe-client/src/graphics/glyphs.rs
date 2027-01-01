//! The texture of glyphs drawn when a text first needs them (`bfe_text`), as wgpu holds it.
use super::materials;
use wgpu::{Device, Extent3d, Origin3d, Queue, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureUsages, TextureView};

#[derive(Default)]
pub(super) struct Glyphs {
    pub view: Option<TextureView>,
    seen: u32,
}

impl Glyphs {
    /// Bring the copy up to date before its quads are drawn. True when the view is a new one.
    pub fn update(&mut self, device: &Device, queue: &Queue) -> bool {
        let (shown, view) = (self.seen, &mut self.view);
        let mut renewed = false;
        bfe_text::with_pixels(&mut self.seen, |side, pixels, bands| {
            renewed = view.as_ref().is_none_or(|v| v.texture().width() as usize != side);
            if renewed {
                let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
                let texture = materials::texture(device, "glyphs", [side as u32; 2], materials::COLOR, usage, 1);
                *view = Some(texture.create_view(&Default::default()));
            }
            let Some(texture) = view.as_ref().map(TextureView::texture) else { return };
            for (row, count) in bfe_text::band(bands, if renewed { 0 } else { shown }) {
                let alpha = &pixels[row * side..(row + count) * side];
                let rgba: Vec<u8> = alpha.iter().flat_map(|&a| [255, 255, 255, a]).collect();
                queue.write_texture(
                    TexelCopyTextureInfo { origin: Origin3d { x: 0, y: row as u32, z: 0 }, ..texture.as_image_copy() },
                    &rgba,
                    TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(side as u32 * 4), rows_per_image: None },
                    Extent3d { width: side as u32, height: count as u32, depth_or_array_layers: 1 },
                );
            }
        });
        renewed
    }
}
