//! Changing topology and live positions for pooled actor meshes. A static
//! mesh compacts its vertices by first use, but a pool must preserve the
//! producer's original vertex numbers through every change of occupant.
use super::{source::Source, Actors, Geometry, Surface, Vertex};

impl Actors {
    /// Reserve once at admission. A pool's zero-filled initial state is
    /// storage capacity only and must never produce visible triangles.
    pub(crate) fn admit_stream(&mut self, id: u32, mesh: &Geometry, surface: Surface) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        let source = Source {
            vertices: Vec::with_capacity(mesh.vertices),
            skin: Vec::new(),
            indices: Vec::with_capacity(mesh.indices.len()),
            groups: Vec::with_capacity(1),
            sleeve: None,
            surface,
        };
        if catalog.geometry.insert(id, source).is_some() {
            self.reset_motion();
        }
    }

    /// An update replaces the entire active index range. A shorter skirt
    /// must never inherit the last triangles of a longer cape in its slot.
    pub(crate) fn stream_indices(&mut self, id: u32, indices: &[u32]) {
        let Some(mesh) = self.catalog.as_mut().and_then(|c| c.geometry.get_mut(&id)) else {
            return;
        };
        mesh.indices.clear();
        mesh.groups.clear();
        if indices.len() <= mesh.indices.capacity() && indices.len().is_multiple_of(3) {
            mesh.indices.extend_from_slice(indices);
            mesh.groups.push(0..indices.len());
        }
    }

    /// Share the simulated position, normal and UV stream with the ordinary
    /// actor pass. It provides world transforms, motion, lighting and shadows.
    pub(crate) fn stream_vertices(&mut self, id: u32, data: &[[f32; 8]], tint: [u8; 4]) {
        let Some(mesh) = self.catalog.as_mut().and_then(|c| c.geometry.get_mut(&id)) else {
            return;
        };
        mesh.vertices.clear();
        if data.len() > mesh.vertices.capacity()
            || mesh.indices.iter().any(|&i| i as usize >= data.len())
        {
            mesh.indices.clear();
            mesh.groups.clear();
            return;
        }
        let color = tint.map(|v| f32::from(v) / 255.);
        mesh.vertices.extend(data.iter().map(|v| Vertex {
            position: [v[0], v[1], v[2]],
            normal: [v[3], v[4], v[5]],
            uv: [v[6], v[7]],
            color,
            ..Vertex::default()
        }));
    }
}
