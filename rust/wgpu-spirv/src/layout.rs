//! Operate on the trusted output of Naga, before shader module creation.
//! Leave any type reachable from a host buffer intact, including nested
//! structs and matrices. A dynamic array shared with a buffer must be
//! indexed in place in WGSL (see shields.wgsl).
use alloc::{vec, vec::Vec};
use spirv::{Decoration, Op, StorageClass};

const LOCAL: u8 = 1;
const KEEP: u8 = 2;

pub(super) fn fix(words: &mut Vec<u32>) {
    // The fourth header word bounds type IDs. Only the declarations matter.
    let mut usage = vec![0u8; words[3] as usize];
    let mut composites = Vec::new();
    let mut layout = Vec::new();
    let mut start = 5;
    while start < words.len() {
        let header = words[start];
        let end = start + (header >> 16) as usize;
        let args = &words[start + 1..end];
        match Op::from_u32(header & 0xffff) {
            Some(Op::Function) => break,
            Some(Op::TypePointer) => {
                let class = StorageClass::from_u32(args[1]);
                usage[args[2] as usize] |= match class {
                    Some(
                        StorageClass::Function | StorageClass::Private | StorageClass::Workgroup,
                    ) => LOCAL,
                    _ => KEEP,
                };
            }
            Some(Op::TypeStruct) => composites.push(args),
            Some(Op::TypeArray | Op::TypeRuntimeArray) => composites.push(&args[..2]),
            Some(Op::Decorate) => match Decoration::from_u32(args[1]) {
                Some(Decoration::Block | Decoration::BufferBlock) => {
                    usage[args[0] as usize] |= KEEP
                }
                Some(Decoration::ArrayStride) => layout.push((start..end, args[0])),
                _ => {}
            },
            Some(Op::MemberDecorate) => {
                if matches!(
                    Decoration::from_u32(args[2]),
                    Some(
                        Decoration::Offset
                            | Decoration::MatrixStride
                            | Decoration::ColMajor
                            | Decoration::RowMajor
                    )
                ) {
                    layout.push((start..end, args[0]));
                }
            }
            _ => {}
        }
        start = end;
    }

    // SPIR-V declares member types before their parents. One reverse
    // pass propagates all pointer uses down the aggregate type graph.
    for fields in composites.into_iter().rev() {
        let flags = usage[fields[0] as usize];
        for &child in &fields[1..] {
            usage[child as usize] |= flags;
        }
    }

    // Compact only the affected words. Preserve instruction order, IDs,
    // block byte offsets, source locations and every executable instruction.
    let mut read = 0;
    let mut write = 0;
    for (range, ty) in layout {
        if usage[ty as usize] == LOCAL {
            if read != write {
                words.copy_within(read..range.start, write);
            }
            write += range.start - read;
            read = range.end;
        }
    }
    if read != write {
        words.copy_within(read.., write);
        words.truncate(write + words.len() - read);
    }
}
