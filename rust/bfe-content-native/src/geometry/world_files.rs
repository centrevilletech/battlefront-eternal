//! World meshes use byte offsets into two files. Keep both handles open and
//! read only the validated spans into the mesh's final buffers.
use super::Geometry;
use crate::textures::Library;
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const BUFFER_LIMIT: u32 = 512 * 1024 * 1024;

pub(crate) struct WorldFiles {
    vertices: File,
    indices: File,
    vertex_bytes: usize,
    index_bytes: usize,
    remaining: usize,
    buffer_limit: usize,
}

impl WorldFiles {
    pub(crate) fn open(library: &Library, map: &str) -> Result<Self, String> {
        Self::with_limit(library, map, BUFFER_LIMIT)
    }

    fn with_limit(library: &Library, map: &str, buffer_limit: u32) -> Result<Self, String> {
        // Keep the combined budget of the two former whole-file reads.
        // A map can spend more of it on vertices than on indices.
        let budget = buffer_limit.checked_mul(2).ok_or("world geometry budget overflow")?;
        let open = |file, limit| {
            let name = format!("{map}/{file}");
            bfe_content::files::open_regular(&library.path(&name)?, limit)
                .map_err(|error| format!("asset {name}: {error}"))
        };
        let (vertices, vertex_bytes) = open("geom.bin", budget)?;
        let (indices, index_bytes) = open("index.bin", budget - vertex_bytes)?;
        Ok(Self {
            vertices,
            indices,
            vertex_bytes: vertex_bytes as usize,
            index_bytes: index_bytes as usize,
            remaining: budget as usize,
            buffer_limit: buffer_limit as usize,
        })
    }

    pub(crate) fn mesh(&mut self, record: &Value) -> Result<Geometry, String> {
        Geometry::world_from(record, self.vertex_bytes, self.index_bytes, |v, i| {
            // Charge repeated or overlapping spans every time they are copied.
            if v.len() > self.buffer_limit || i.len() > self.buffer_limit {
                return Err("world mesh exceeds the buffer limit".into());
            }
            self.remaining = self.remaining.checked_sub(v.len() + i.len())
                .ok_or("world meshes exceed the geometry budget")?;
            // Both offsets have been checked against the open files' u32 lengths.
            let error = |err| format!("world mesh read: {err}");
            self.vertices.seek(SeekFrom::Start((v.start as u32).into())).map_err(error)?;
            let mut vertices = vec![0; v.len()];
            self.vertices.read_exact(&mut vertices).map_err(error)?;
            self.indices.seek(SeekFrom::Start((i.start as u32).into())).map_err(error)?;
            let mut indices = Vec::with_capacity(i.len() / 4);
            let mut scratch = [0; 16 * 1024];
            let mut left = i.len();
            while left > 0 {
                let n = left.min(scratch.len());
                self.indices.read_exact(&mut scratch[..n]).map_err(error)?;
                indices.extend(scratch[..n].as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)));
                left -= n;
            }
            Ok((vertices, indices))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn fixture(vertices: &[u8], indices: &[u8]) -> Library {
        let dir = std::env::temp_dir().join(format!(
            "bfe-world-files-{}-{:?}", std::process::id(), std::thread::current().id()
        ));
        fs::create_dir_all(dir.join("yard")).unwrap();
        fs::write(dir.join("yard/geom.bin"), vertices).unwrap();
        fs::write(dir.join("yard/index.bin"), indices).unwrap();
        Library::new(dir, false, 4096, 0).unwrap()
    }

    fn triangle(n: u32) -> Value {
        json!({
            "vertexOffset": n * 36, "vertexCount": 3, "stride": 3,
            "indexOffset": n * 12, "indexCount": 3, "attributes": ["position"]
        })
    }

    #[test]
    fn a_large_vertex_file_streams_individual_meshes_in_authored_order() {
        let vertices: Vec<u8> = (0..72).collect();
        let indices: Vec<u8> = [2u32, 0, 1, 1, 0, 2].into_iter().flat_map(u32::to_le_bytes).collect();
        let library = fixture(&vertices, &indices);
        // A 48-byte buffer limit admits two 36-byte meshes with local indices.
        // The ordinary whole-file reader still refuses their combined vertex file.
        assert!(bfe_content::files::read_file(&library.path("yard/geom.bin").unwrap(), 48).is_err());
        assert!(WorldFiles::with_limit(&library, "yard", 47).is_err());
        let mut files = WorldFiles::with_limit(&library, "yard", 48).unwrap();
        let mut too_large = triangle(0);
        too_large["vertexCount"] = json!(6);
        assert!(files.mesh(&too_large).unwrap_err().contains("buffer limit"));
        for n in [1, 0] {
            let record = triangle(n);
            let loaded = files.mesh(&record).unwrap();
            let reference = Geometry::world(&record, &vertices, &indices).unwrap();
            assert_eq!(loaded.buffers, reference.buffers);
            assert_eq!(loaded.indices, reference.indices);
            assert_eq!(loaded.vertices, reference.vertices);
        }
        assert!(files.mesh(&triangle(0)).unwrap_err().contains("geometry budget"));
        drop(files);
        fs::remove_dir_all(library.root()).unwrap();
    }

    #[test]
    fn streamed_geometry_checks_spans_indices_and_truncated_files() {
        let library = fixture(&[0; 36], &[0; 12]);
        let mut files = WorldFiles::open(&library, "yard").unwrap();
        for (key, offset) in [("vertexOffset", 1), ("indexOffset", 4)] {
            let mut record = triangle(0);
            record[key] = json!(offset);
            assert!(files.mesh(&record).unwrap_err().contains(key));
        }
        fs::write(library.root().join("yard/index.bin"), [3u32.to_le_bytes(); 3].concat()).unwrap();
        assert!(files.mesh(&triangle(0)).unwrap_err().contains("index exceeds"));
        fs::write(library.root().join("yard/geom.bin"), [0; 32]).unwrap();
        assert!(files.mesh(&triangle(0)).unwrap_err().contains("world mesh read"));
        drop(files);
        fs::remove_dir_all(library.root()).unwrap();
    }
}
