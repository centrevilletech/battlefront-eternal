//! One immutable source buffer and one retained selection bank per map.
//! Toggling lamps binds an empty table without discarding the live one.
use super::{Emitter, Frame, Rows, Selection, ACTORS, STATIC};
use std::mem::size_of;
use wgpu::{util::DeviceExt, *};

const STRIDE: BufferAddress = size_of::<Selection>() as BufferAddress;

pub(super) fn fits(limits: &Limits, sources: usize, placements: usize) -> bool {
    let limit = limits
        .max_buffer_size
        .min(limits.max_storage_buffer_binding_size);
    sources <= (limit / size_of::<Emitter>() as BufferAddress) as usize
        && placements.saturating_add(STATIC) <= (limit / STRIDE) as usize
}

pub(in crate::graphics::world) struct Bindings {
    pub(in crate::graphics::world) layout: BindGroupLayout,
    empty: BindGroup,
}

impl Bindings {
    pub(in crate::graphics::world) fn new(device: &Device) -> Self {
        let entries = [0, 1].map(|binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("reconstructed lamps"),
            entries: &entries,
        });
        // Runtime arrays require one element even when no lamps are live.
        let zero = device.create_buffer(&BufferDescriptor {
            label: Some("disabled lamp table"),
            size: STRIDE,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let empty = bind(device, &layout, &zero, &zero);
        Self { layout, empty }
    }
}

fn bind(device: &Device, layout: &BindGroupLayout, sources: &Buffer, rows: &Buffer) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("reconstructed lamps"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: sources.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: rows.as_entire_binding(),
            },
        ],
    })
}

struct Bank {
    group: BindGroup,
    rows: Buffer,
    // Mirror the prefix actually uploaded. Stationary objects usually keep
    // their selections even when their skin or camera changes every frame.
    uploaded: Vec<Selection>,
}

#[derive(Default)]
pub(in crate::graphics::world) struct Resident {
    bank: Option<Bank>,
    enabled: bool,
}

impl Resident {
    pub(in crate::graphics::world) fn group<'a>(&'a self, bindings: &'a Bindings) -> &'a BindGroup {
        match &self.bank {
            Some(bank) if self.enabled => &bank.group,
            _ => &bindings.empty,
        }
    }

    pub(in crate::graphics::world) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        bindings: &Bindings,
        frame: &mut Frame,
        actors: &Rows,
    ) -> Result<(), String> {
        self.enabled = frame.enabled;
        if !self.enabled {
            return Ok(());
        }
        let bank = match &mut self.bank {
            Some(bank) => bank,
            slot => {
                let count = frame.selected.len();
                if !fits(&device.limits(), frame.sources.len(), count) {
                    return Err("reconstructed lamps exceed the device buffer limits".into());
                }
                let sources = device.create_buffer_init(&util::BufferInitDescriptor {
                    label: Some("lamp sources"),
                    contents: bytemuck::cast_slice(&frame.sources),
                    usage: BufferUsages::STORAGE,
                });
                let rows = device.create_buffer(&BufferDescriptor {
                    label: Some("per-object lamp selections"),
                    size: (STATIC + count) as BufferAddress * STRIDE,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let group = bind(device, &bindings.layout, &sources, &rows);
                frame.dirty = (count > 0).then_some(0..count);
                slot.insert(Bank {
                    group,
                    rows,
                    uploaded: Vec::with_capacity(ACTORS),
                })
            }
        };
        if let Some(range) = frame.dirty.take() {
            queue.write_buffer(
                &bank.rows,
                (STATIC + range.start) as BufferAddress * STRIDE,
                bytemuck::cast_slice(&frame.selected[range]),
            );
        }
        // Only posed vertices reference this compact prefix. Shorter frames
        // never refer to the previous suffix, even on a live settings change.
        if bank.uploaded.get(..actors.selected.len()) != Some(actors.selected.as_slice()) {
            queue.write_buffer(&bank.rows, STRIDE, bytemuck::cast_slice(&actors.selected));
            bank.uploaded.clear();
            bank.uploaded.extend_from_slice(&actors.selected);
        }
        Ok(())
    }
}
