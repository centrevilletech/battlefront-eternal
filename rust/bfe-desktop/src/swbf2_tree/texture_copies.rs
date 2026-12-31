//! The KTX2 copies of a 2005 library's textures that no row of its record lists yet.
//!
//! The tools' `textures` step makes them after the core and lists them with the step that wrote the
//! PNGs once it ends (tools/zero_textures2.py), so one stopped before that leaves them unlisted. The
//! game loads the PNGs without them. The tools' side is `texture_copies` and `unproven_lists` in
//! tools/zero_outputs2.py: one rule on both sides.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use sha1::Sha1;

use super::{io_failure, read_object, Checked, Kind, Ops};

/// Whether an unlisted file is a copy of a listed texture of a map, army, effect pack or the shared
/// step: a `.ktx2` beside its PNG, which only a list makes the game read, or a list that is right.
pub(super) fn texture_copy(ops: &Ops, root: &Path, path: &str, listed: &BTreeSet<&str>) -> Checked<bool> {
    let Some((folder, name)) = path.rsplit_once('/') else { return Ok(false) };
    if !folder.ends_with("/textures") || !["maps/", "sides/", "common/"].iter().any(|top| folder.starts_with(top)) {
        return Ok(false);
    }
    if name != "ktx2.json" {
        return Ok(path.strip_suffix(".ktx2").is_some_and(|stem| listed.contains(format!("{stem}.png").as_str())));
    }
    let inside = format!("{folder}/");
    let textures = listed
        .range(inside.as_str()..)
        .take_while(|rel| rel.starts_with(&inside))
        .any(|rel| rel.ends_with(".png") && !rel[inside.len()..].contains('/'));
    if !textures {
        return Ok(false);
    }
    let Some(record) = read_object(ops, &root.join(path))? else { return Ok(false) };
    let (Some(files), Some(skipped)) = (record["files"].as_object(), record["skipped"].as_object()) else {
        return Ok(false);
    };
    if record["version"] != 1 {
        return Ok(false);
    }
    for (png, why) in skipped {
        if files.contains_key(png) || !left_out(ops, root, folder, png, why, listed)? {
            return Ok(false);
        }
    }
    for (png, copy) in files {
        if !copy_of(ops, root, folder, png, copy, listed)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `why`, a list's reason for the texture `png` to have no copy, is true of that PNG
/// (`left_out` in tools/ktx2.py). A failed encode is tried again whatever the PNG.
fn left_out(ops: &Ops, root: &Path, folder: &str, png: &str, why: &Value, listed: &BTreeSet<&str>) -> Checked<bool> {
    let source = format!("{folder}/{png}");
    let Some(why) = why.as_str() else { return Ok(false) };
    if png.contains('/') || !png.ends_with(".png") || !listed.contains(source.as_str()) {
        return Ok(false);
    }
    if why.starts_with("encode failed") {
        return Ok(true);
    }
    let source = root.join(source);
    let head = ops.head(&source, 24).map_err(io_failure("read", &source))?;
    let word = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    if head.len() < 24 || !head.starts_with(b"\x89PNG\r\n\x1a\n") || &head[12..16] != b"IHDR" {
        return Ok(why == "not a PNG");
    }
    let (width, height) = (word(16), word(20));
    Ok((width % 4 != 0 || height % 4 != 0) && why.starts_with(&format!("{width}x{height}: ")))
}

/// Whether `copy`, a list's entry of the texture `png`, names a whole KTX2 made from that PNG as it is.
fn copy_of(ops: &Ops, root: &Path, folder: &str, png: &str, copy: &Value, listed: &BTreeSet<&str>) -> Checked<bool> {
    let number = |field: &str| copy[field].as_u64().and_then(|n| u32::try_from(n).ok());
    let (Some(stem), Some(bytes), Some(width), Some(height), Some(sha1)) =
        (png.strip_suffix(".png"), number("bytes"), number("width"), number("height"), copy["sha1"].as_str())
    else {
        return Ok(false);
    };
    let source = format!("{folder}/{png}");
    if png.contains('/') || !listed.contains(source.as_str()) || copy["ktx2"].as_str() != Some(&format!("{stem}.ktx2")) {
        return Ok(false);
    }
    let twin = root.join(format!("{folder}/{stem}.ktx2"));
    match ops.stat(&twin).map_err(io_failure("look up", &twin))? {
        Some((Kind::File, len)) if u32::try_from(len) == Ok(bytes) => {}
        _ => return Ok(false),
    }
    let head = ops.head(&twin, 80 + 24 * 32).map_err(io_failure("read", &twin))?;
    if !texture_whole(&head, bytes, width, height) {
        return Ok(false);
    }
    let source = root.join(source);
    match ops.stat(&source).map_err(io_failure("look up", &source))? {
        Some((Kind::File, _)) => Ok(ops.hash::<Sha1>(&source).map_err(io_failure("read", &source))? == sha1),
        _ => Ok(false),
    }
}

/// Whether a KTX2 of `size` bytes that starts with `head` holds every level of a `width` x `height`
/// texture (`whole` in tools/ktx2.py).
fn texture_whole(head: &[u8], size: u32, width: u32, height: u32) -> bool {
    let word = |at: usize| head.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    // An offset or a length of the level index: eight bytes, more than any file here needs.
    let long = |at: usize| word(at).filter(|_| word(at + 4) == Some(0));
    let levels = match word(40) {
        Some(levels @ 1..=32) => levels,
        _ => return false,
    };
    let data = 80 + 24 * levels;
    head.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n")
        && [word(12), word(20), word(24), word(28), word(36)] == [Some(0), Some(width), Some(height), Some(0), Some(1)]
        && matches!(word(32), Some(0 | 1))
        && (80..data as usize).step_by(24).all(|at| match (long(at), long(at + 8)) {
            (Some(offset), Some(length)) => {
                length > 0 && offset >= data && offset.checked_add(length).is_some_and(|end| end <= size)
            }
            _ => false,
        })
}
