//! Screenshots are the only time the wgpu world is copied to host memory.
//! Match the existing bottom-up canvas convention even for unaligned widths.
use super::{
    antialias::Filter,
    composite::{Composite, Stereo},
    eye_hud::Mirror,
    materials,
};
use wgpu::*;

pub(super) struct Capture {
    device: Device,
    queue: Queue,
    color: TextureView,
    hud: Option<TextureView>,
    mirror: Option<Mirror>,
    antialias: Filter,
    grade: [f32; 2],
}

impl Capture {
    pub(super) fn attach_overlay(&mut self, view: &TextureView) {
        self.hud = Some(view.clone());
    }

    pub fn new(
        device: &Device,
        queue: &Queue,
        color: &TextureView,
        composite: &Composite,
        hud: Option<TextureView>,
        mirror: Option<Mirror>,
    ) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            color: color.clone(),
            hud,
            mirror,
            antialias: composite.antialias,
            grade: composite.grade(),
        }
    }

    pub fn pixels(
        &self,
        size: [u32; 2],
        overlay: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, String> {
        let Self {
            device,
            queue,
            color,
            hud,
            mirror,
            antialias,
            grade,
        } = self;
        let output = materials::texture(
            device,
            "screenshot",
            size,
            materials::COLOR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        );
        let mut composite = Composite::new(device);
        composite.antialias = *antialias;
        composite.set_grade(queue, *grade);
        if let Some(view) = hud {
            composite.view = view.clone();
        } else {
            composite.upload(device, size);
            materials::write(queue, &composite.overlay, &overlay()?);
        }
        composite.compose(
            device,
            queue,
            Some(color),
            &output.create_view(&Default::default()),
            materials::COLOR,
            None,
            hud.as_ref()
                .zip(mirror.as_ref())
                .map(|(view, projection)| Stereo::Mirror(view, projection)),
        );
        rgba(device, queue, &output, true)
    }
}

/// All screenshot callers expect bottom-up pixels. The world is top-down,
/// while the interface overlay already has the screenshot row order.
pub(super) fn rgba(
    device: &Device,
    queue: &Queue,
    output: &Texture,
    flip: bool,
) -> Result<Vec<u8>, String> {
    let size = [output.width(), output.height()];
    let row = 4 * size[0];
    let pitch = row.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("screenshot readback"),
        size: BufferAddress::from(pitch) * BufferAddress::from(size[1]),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(pitch),
                ..Default::default()
            },
        },
        output.size(),
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let data = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(row as usize * size[1] as usize);
    for i in 0..size[1] {
        let y = if flip { size[1] - i - 1 } else { i };
        let begin = y as usize * pitch as usize;
        bytes.extend_from_slice(&data[begin..begin + row as usize]);
    }
    Ok(bytes)
}
