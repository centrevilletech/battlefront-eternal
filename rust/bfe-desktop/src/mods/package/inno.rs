//! Legacy Inno packages with one unconditional game-data tree. The reader
//! verifies the solid stream and writes only its allowlisted data types.
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use inno_data::Package;

use super::{nested_layer, Layer, LayerSource};
use crate::mods::archive_io::{
    check_unique_and_bounds, list_source_files, safe_mod_path, SourceListing, CANCELLED_MSG,
};
use crate::mods::installer::{self, InstallerKind};
use crate::mods::{detect, CancelToken, SourceFormat};

const RISING: &str = "RisingSon.exe";
const OLD_PATCH: &str = "SWBF2-v1.3patch r129.exe";
const PATCH_NOTE: &str = "Skipped the separate v1.3 r129 installer bundled with Dark Times II. \
    Use the Unofficial v1.3 Patch ZIP from Featured for the current patch.";
const VARIANTS: &str = "This Inno installer contains alternate files or setup choices. \
    Add the unpacked game data instead. For the Unofficial v1.3 Patch, use the r130 ZIP from Featured.";

/// Dark Times II also ships a second, independent installer. Never layer its
/// older patch over the primary mod or quietly ignore an unknown installer.
pub(super) fn dark_times(candidates: &BTreeSet<String>) -> Result<Option<(&str, bool)>, String> {
    let Some(main) = candidates.iter().find(|name| name.eq_ignore_ascii_case(RISING)) else { return Ok(None) };
    let patch = candidates.iter().any(|name| name.eq_ignore_ascii_case(OLD_PATCH));
    if candidates.len() != 1 + usize::from(patch) {
        return Err("This download includes additional installers or archives. Add RisingSon.exe separately.".into());
    }
    Ok(Some((main.as_str(), patch)))
}

fn read(path: &Path, member: Option<&str>) -> Result<(Package, SourceListing), String> {
    let package = Package::open(path, member).map_err(|e| {
        format!("{} ({e})", installer::not_readable(Some(installer::INNO)))
    })?;
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    let mut total_bytes = 0.;
    let mut kept = BTreeSet::new();
    // Check the full inventory, including rejected program types, so the
    // normal game-executable and library-injection checks still apply.
    for entry in package.entries() {
        if !entry.fields.is_empty() || entry.output.as_ref().is_some_and(|p| p != &entry.path) {
            return Err(VARIANTS.into());
        }
        let path = entry.path.strip_prefix("app").map_err(|_| VARIANTS)?;
        let rel = safe_mod_path(path.to_str().ok_or("Invalid Inno path.")?)?.ok_or("Invalid Inno file.")?;
        check_unique_and_bounds(&rel, entry.size as f64, &mut seen, &mut files, &mut total_bytes)?;
        if entry.output.is_some() {
            if detect::is_program(&rel) {
                return Err("This installer contains a program in its data files.".into());
            }
            kept.insert(rel);
        }
    }
    detect::program_files(&files)?;
    files.retain(|f| kept.contains(&f.rel_path));
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    total_bytes = files.iter().map(|f| f.size_bytes).sum();
    Ok((package, SourceListing { format: SourceFormat::Installer, files, total_bytes }))
}

pub(super) fn layer(path: &Path, name: &str, member: Option<&str>, bytes: f64, patch: bool) -> Result<Layer, String> {
    let (_, listing) = read(path, member)?;
    let source = LayerSource::Inno { archive: path.to_path_buf(), member: member.map(str::to_owned) };
    let mut layer = nested_layer(member.unwrap_or(name), InstallerKind::Inno.id(), member.map(|_| name.to_owned()), bytes, source, listing);
    if patch {
        layer.notes.push(PATCH_NOTE.into());
    }
    Ok(layer)
}

pub(super) fn unpack(
    layer: &Layer,
    work: &Path,
    dest: &Path,
    skip: &BTreeSet<String>,
    cancel: &CancelToken,
    report: &mut dyn FnMut(&str, f64, f64),
) -> Result<(), String> {
    let LayerSource::Inno { archive, member } = &layer.source else { return Err("Expected an Inno package.".into()) };
    let (mut package, listing) = read(archive, member.as_deref())?;
    if listing.files != layer.listing.files {
        return Err("This installer's contents changed after inspection.".into());
    }
    let scratch = work.join(layer.dir_name());
    fs::create_dir_all(work).map_err(|e| format!("Could not create the installer staging folder: {e}"))?;
    let budget = package.entries().iter().filter(|e| e.output.is_some()).map(|e| e.size).sum();
    let result = package.extract_with_progress(&scratch, budget, |done, total| {
        report(&layer.part.file_name, done as f64, total as f64);
        if cancel.is_cancelled() {
            return Err(std::io::Error::other(CANCELLED_MSG));
        }
        Ok(())
    });
    if cancel.is_cancelled() {
        return Err(CANCELLED_MSG.into());
    }
    result.map_err(|e| format!("Could not unpack {}: {e}", layer.part.file_name))?;
    let app = scratch.join("app");
    if list_source_files(&app)?.files != listing.files {
        return Err("The extracted game files do not match the installer's listing.".into());
    }
    for rel in skip {
        fs::remove_file(app.join(rel)).map_err(|e| format!("Could not leave out {rel}: {e}"))?;
    }
    fs::create_dir_all(dest.parent().ok_or("Missing package staging folder.")?)
        .and_then(|_| fs::rename(app, dest))
        .map_err(|e| format!("Could not place the installer's game files: {e}"))
}
