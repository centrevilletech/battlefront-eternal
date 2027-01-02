//! Read only the retained CPU streams of the game’s authored effect shapes.
use bfe_render::actor_resources::{Geometry, Stream};

// The beam and square store separate streams, the authored logos use
// interleaved position, normal and UV data. Offsets and strides are bytes.
pub(super) fn attribute<const N: usize>(source: &Geometry, name: &str) -> Option<Vec<[f32; N]>> {
    let attr = source.attributes.iter().find(|a| a.name == name)?;
    let Stream::Float(values) = source.streams.get(attr.stream)? else {
        return None;
    };
    let stride = if attr.stride == 0 {
        N
    } else {
        attr.stride as usize / 4
    };
    if attr.size as usize != N || stride < N {
        return None;
    }
    values
        .get(attr.offset as usize / 4..)?
        .chunks(stride)
        .take(source.facts.count)
        .map(|v| v.first_chunk::<N>().copied())
        .collect()
}
