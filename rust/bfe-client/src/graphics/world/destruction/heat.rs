//! Actor instances are already posed in world space. Slot zero keeps the
//! identity used by ordinary actors and shadow casters. A hot chunk instead
//! supplies its inverse transform and the nine live HEATED values.
use bfe_render::instances as draw;
use wgpu::*;

const WORDS: usize = 21;
const STRIDE: BufferAddress = std::mem::size_of::<[f32; WORDS]>() as BufferAddress;

pub(in crate::graphics) const LAYOUT: VertexBufferLayout<'static> = VertexBufferLayout {
    array_stride: STRIDE,
    step_mode: VertexStepMode::Instance,
    // Location 10 is the previous world-space position.
    attributes: &vertex_attr_array![
        6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4,
        11 => Float32x4, 12 => Float32
    ],
};

pub(in crate::graphics) fn buffer(device: &Device, queue: &Queue) -> Buffer {
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("actor identity and heated pieces"),
        size: (1 + draw::MAX_RECORDS) as BufferAddress * STRIDE,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut plain = [0.; WORDS];
    plain[..16].copy_from_slice(&super::super::IDENTITY);
    plain[20] = -1.; // No dissolve or heat. The caster reads just the matrix.
    queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&plain));
    buffer
}

#[derive(Default)]
pub(crate) struct Pieces {
    programs: Vec<u32>,
    live: Vec<[f32; WORDS]>,
}

impl Pieces {
    /// Only program handles returned for a real HEATED twin qualify. Other
    /// materials use the exact same slots for specular or shock parameters.
    pub(crate) fn admit(&mut self, program: u32) {
        if !self.programs.contains(&program) {
            self.programs.push(program);
        }
    }

    pub(in crate::graphics) fn clear(&mut self) {
        self.live.clear();
    }

    pub(in crate::graphics) fn append(&mut self, row: &[f64; draw::REC_STRIDE]) -> u32 {
        if !self
            .programs
            .iter()
            .any(|&id| row[draw::REC_PROGRAM] == f64::from(id))
            || self.live.len() == draw::MAX_RECORDS
        {
            return 0;
        }
        // Model::append_look sets this to the inverse chunk matrix. Take
        // affine rows so the shader can recover the torn point's local frame.
        let inverse = &row[draw::REC_BIND_INVERSE..];
        let extra = &row[draw::REC_EXTRA + 4..];
        let mut values = [0.; WORDS];
        for (i, word) in values[..12].iter_mut().enumerate() {
            *word = inverse[i / 4 + i % 4 * 4] as f32;
        }
        for (word, &value) in values[12..].iter_mut().zip(extra) {
            *word = value as f32;
        }
        if !values.iter().all(|v| v.is_finite()) {
            return 0;
        }
        if self.live.is_empty() {
            self.live.reserve_exact(draw::MAX_RECORDS);
        }
        self.live.push(values);
        self.live.len() as u32
    }

    pub(in crate::graphics) fn upload(&self, queue: &Queue, buffer: &Buffer) {
        if !self.live.is_empty() {
            queue.write_buffer(buffer, STRIDE, bytemuck::cast_slice(&self.live));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_heated_programs_get_a_local_frame_and_live_material() {
        let mut pieces = Pieces::default();
        let mut row = [0.; draw::REC_STRIDE];
        row[draw::REC_PROGRAM] = 17.;
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&[
            0., 1., 0., 0., -1., 0., 0., 0., 0., 0., 1., 0., 2., 3., 4., 1.,
        ]);
        row[draw::REC_EXTRA + 4..draw::REC_EXTRA + 13]
            .copy_from_slice(&[1., 0., 1., 0.25, 2., 3., 4., 0.5, 0.125]);
        pieces.admit(11);
        assert_eq!(pieces.append(&row), 0);
        assert!(pieces.live.is_empty());
        pieces.admit(17);
        row[draw::REC_PROGRAM] = 17.5;
        assert_eq!(pieces.append(&row), 0);
        row[draw::REC_PROGRAM] = 17.;
        assert_eq!(pieces.append(&row), 1);
        assert_eq!(
            pieces.live[0],
            [
                0., -1., 0., 2., 1., 0., 0., 3., 0., 0., 1., 4., 1., 0., 1., 0.25, 2., 3., 4., 0.5,
                0.125,
            ]
        );
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            pieces.clear();
            row[draw::REC_EXTRA + 12] = 0.875;
            assert_eq!(pieces.append(&row), 1);
            row[draw::REC_EXTRA + 4] = f64::NAN;
            assert_eq!(pieces.append(&row), 0);
        });
        assert_eq!(allocations, 0);
        assert_eq!(pieces.live[0][20], 0.875);
    }
}
