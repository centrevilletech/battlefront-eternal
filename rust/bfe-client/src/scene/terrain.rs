//! Repair truncated terrain paint in the client's copy before either GPU
//! upload. The prepared files and the server's content fingerprint stay intact.

use serde_json::Value;

const SLOTS: usize = 8;

/// An unresolved 2005 terrain detail name leaves the neutral detail
/// sampler bound. A named file in the table must still load successfully.
pub(super) fn detail_path<'a>(
    layers: &'a std::collections::BTreeMap<String, String>,
    name: Option<&str>,
    optional: bool,
) -> Result<Option<&'a str>, &'static str> {
    let Some(name) = name else { return Ok(None) };
    match layers.get(&name.to_lowercase()) {
        Some(path) => Ok(Some(path)),
        None if optional => Ok(None),
        None => Err("missing terrain detail sampler"),
    }
}

/// Legacy maps stored eight paint bytes even for a nine-layer palette.
/// Recovery only applies to an identical image, scale and projection.
/// The original weights sum to 255, so the missing contribution is exact.
/// Leave ambiguous overflows and the all-empty vertex-alpha fallback alone.
pub(super) fn restore_aliased_paint(images: &[usize], record: &Value, weights: &mut [u8]) {
    if images.len() != SLOTS + 1 {
        return;
    }
    let scales = &record["scales"];
    let Some(scale) = scales[SLOTS].as_f64().filter(|&v| v > 0.) else {
        return;
    };
    let Some(slot) = (0..SLOTS).find(|&i| {
        images[i] == images[SLOTS] && scales[i].as_f64() == Some(scale)
            && ["axes", "rotations"].iter().all(|&key| {
                record[key][i].as_f64().unwrap_or(0.) == record[key][SLOTS].as_f64().unwrap_or(0.)
            })
    }) else {
        return;
    };
    if !weights.iter().any(|&w| w != 0) {
        return;
    }
    let (rows, []) = weights.as_chunks_mut::<SLOTS>() else {
        return;
    };
    for row in rows {
        let missing = row.iter().fold(255u8, |left, &w| left.saturating_sub(w));
        row[slot] += missing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const IMAGES: [usize; 9] = [3, 2, 2, 5, 6, 6, 1, 2, 2];

    #[test]
    fn only_optional_detail_can_name_an_absent_texture() {
        let layers = std::collections::BTreeMap::from([("grain".into(), "grain.dds".into())]);
        assert_eq!(detail_path(&layers, Some("Grain"), true), Ok(Some("grain.dds")));
        assert_eq!(detail_path(&layers, Some("missing"), true), Ok(None));
        assert!(detail_path(&layers, Some("missing"), false).is_err());
        assert_eq!(detail_path(&layers, None, false), Ok(None));
    }

    #[test]
    fn recovers_blank_and_mixed_ground_without_changing_complete_rows() {
        let scales = json!({"scales":[12, 12, 24, 12, 32, 32, 16, 32, 32]});
        let mut paint = [
            [0; 8],
            [11, 0, 0, 0, 0, 0, 0, 72],
            [0, 191, 0, 0, 0, 0, 64, 0],
            [255; 8],
        ];
        let expected = [
            [0, 0, 0, 0, 0, 0, 0, 255],
            [11, 0, 0, 0, 0, 0, 0, 244],
            paint[2],
            paint[3],
        ];
        for _ in 0..2 {
            restore_aliased_paint(&IMAGES, &scales, paint.as_flattened_mut());
            assert_eq!(paint, expected);
        }
    }

    #[test]
    fn only_an_unambiguous_alias_can_fill_a_missing_weight() {
        let scales = json!({"scales":[12, 12, 24, 12, 32, 32, 16, 32, 32, 32]});
        let mut other = IMAGES;
        other[SLOTS] = 4;
        let mut paint = [17; 8];
        for ids in [&IMAGES[..8], &other, &[3, 2, 2, 5, 6, 6, 1, 2, 2, 2]] {
            restore_aliased_paint(ids, &scales, &mut paint);
        }
        restore_aliased_paint(
            &IMAGES,
            &json!({"scales":[12, 12, 24, 12, 32, 32, 16, 32, 16]}),
            &mut paint,
        );
        for key in ["axes", "rotations"] {
            let mut record = scales.clone();
            record[key] = json!([0, 0, 0, 0, 0, 0, 0, 0, 1]);
            restore_aliased_paint(&IMAGES, &record, &mut paint);
        }
        restore_aliased_paint(&IMAGES, &Value::Null, &mut paint);
        restore_aliased_paint(&IMAGES, &scales, &mut paint[..7]);
        assert_eq!(paint, [17; 8]);
        let mut empty = [0; 8];
        restore_aliased_paint(&IMAGES, &scales, &mut empty);
        assert_eq!(empty, [0; 8]);
    }
}
