//! Spawn map icon, label, and hit-target sizing rule (label places: `map_labels`).
//!
//! Computes physical and logical sizes from the window dimensions, active interface
//! scale, and map slot so command post icons, selection rings, labels, and click/pad
//! hit targets stay readable and reachable from small windows up to 13" HiDPI laptops
//! (2560x1600 at 1x/1.5x/2x) and 4K panels, while keeping 4:3 and 16:9 1080p balanced.

/// Default `MapScale` of a standard command post (`com_bldg_controlzone` in both games).
pub const DEFAULT_POST_MAP_SCALE: f64 = 2.5;

/// Physical minimum and maximum pixel bounds for spawn map elements.
pub const MIN_ICON_PHYS: f64 = 18.0;
pub const MAX_ICON_PHYS: f64 = 64.0;
pub const MIN_RING_PHYS: f64 = 30.0;
pub const MAX_RING_PHYS: f64 = 104.0;
pub const MIN_LABEL_FONT_PHYS: f64 = 12.0;
pub const MAX_LABEL_FONT_PHYS: f64 = 38.0;
pub const MIN_HIT_PHYS: f64 = 28.0;
pub const MAX_HIT_PHYS: f64 = 96.0;
pub const MIN_HIT_LOGICAL: f64 = 28.0;

/// Resolved spawn map dimensions in both physical pixels and logical UI pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnMapMetrics {
    /// Active UI scale factor (physical pixels per logical UI pixel).
    pub scale: f64,
    /// Command post icon diameter in physical pixels.
    pub icon_phys: f64,
    /// Command post icon diameter in logical UI pixels.
    pub icon_logical: f64,
    /// Selected command post highlight ring diameter in physical pixels.
    pub selected_ring_phys: f64,
    /// Selected command post highlight ring diameter in logical UI pixels.
    pub selected_ring_logical: f64,
    /// Command post label font size in physical pixels.
    pub label_font_phys: f64,
    /// Command post label font size in logical UI pixels.
    pub label_font_logical: f64,
    /// Clickable and controller-pointer hit target diameter in physical pixels.
    pub hit_diameter_phys: f64,
    /// Clickable and controller-pointer hit target diameter in logical UI pixels.
    pub hit_diameter_logical: f64,
    /// Icon diameter inside the 360-unit hologram map texture.
    pub holo_icon_units: f64,
    /// Scale multiplier for the 3D hologram pin dot and selection ring.
    pub pin_scale: f64,
}

/// Computes spawn map icon, ring, label, and hit-target sizes from physical window
/// size, effective UI scale, and logical map slot `[x0, y0, x1, y1]`.
pub fn spawn_map_metrics(
    window_phys: [f64; 2],
    ui_scale: f64,
    map_rect_logical: [f64; 4],
) -> SpawnMapMetrics {
    let phys_w = if window_phys[0].is_finite() && window_phys[0] > 0.0 {
        window_phys[0]
    } else {
        1920.0
    };
    let phys_h = if window_phys[1].is_finite() && window_phys[1] > 0.0 {
        window_phys[1]
    } else {
        1080.0
    };
    let scale = if ui_scale.is_finite() && ui_scale > 0.0 {
        ui_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let logical_h = (phys_h / scale).max(1.0);

    // Stock 2005 reference: CP icon key is 4.62% of viewport height (selected ring ~4.4%,
    // unselected icon ~2.5%, crisp label ~1.5% of viewport height).
    let icon_phys = (phys_h * 0.025).clamp(MIN_ICON_PHYS, MAX_ICON_PHYS);
    let icon_logical = icon_phys / scale;

    let selected_ring_phys = (phys_h * 0.044).clamp(MIN_RING_PHYS, MAX_RING_PHYS);
    let selected_ring_logical = selected_ring_phys / scale;

    // Labels scale with both logical height (following interface scale) and physical height
    // so they remain readable on high-density panels even when manual scale is 100%.
    let logical_target = (logical_h * 0.015).clamp(12.0, 18.0);
    let phys_from_logical = logical_target * scale;
    let phys_floor = (phys_h * 0.0135).clamp(MIN_LABEL_FONT_PHYS, 32.0);
    let label_font_phys = phys_from_logical
        .max(phys_floor)
        .clamp(MIN_LABEL_FONT_PHYS, MAX_LABEL_FONT_PHYS);
    let label_font_logical = label_font_phys / scale;

    let hit_diameter_phys = (icon_phys * 1.5).clamp(MIN_HIT_PHYS, MAX_HIT_PHYS);
    let hit_diameter_logical = (hit_diameter_phys / scale).max(MIN_HIT_LOGICAL);
    let hit_diameter_phys = hit_diameter_logical * scale;

    let map_w_logical = (map_rect_logical[2] - map_rect_logical[0]).abs();
    let map_h_logical = (map_rect_logical[3] - map_rect_logical[1]).abs();
    let map_span_phys = if map_w_logical > 1.0 && map_h_logical > 1.0 {
        (map_w_logical.min(map_h_logical) * scale * 0.85).max(120.0)
    } else {
        (phys_h * 0.42).max(120.0)
    };
    let holo_icon_units = (icon_phys / map_span_phys * 360.0).clamp(18.0, 34.0);
    let pin_scale = (holo_icon_units / 15.0).clamp(1.0, 2.0);

    let _ = phys_w;
    SpawnMapMetrics {
        scale,
        icon_phys,
        icon_logical,
        selected_ring_phys,
        selected_ring_logical,
        label_font_phys,
        label_font_logical,
        hit_diameter_phys,
        hit_diameter_logical,
        holo_icon_units,
        pin_scale,
    }
}

/// Computes Classic 2004 spawn map icon diameter, hit target diameter, and label font
/// scale in `1024xH` interface units so high-density and small windows stay readable
/// while 1080p keeps the classic proportion.
pub fn classic_map_metrics(
    window_phys: [f64; 2],
    base_map_scale: f64,
    font_line_height: f64,
) -> (f64, f64, f64) {
    let phys_w = if window_phys[0].is_finite() && window_phys[0] > 0.0 {
        window_phys[0]
    } else {
        1920.0
    };
    let phys_h = if window_phys[1].is_finite() && window_phys[1] > 0.0 {
        window_phys[1]
    } else {
        1080.0
    };
    let px_per_unit = (phys_w / 1024.0).max(0.25);
    let map_scale = if base_map_scale.is_finite() && base_map_scale > 0.0 {
        base_map_scale
    } else {
        DEFAULT_POST_MAP_SCALE
    };
    let authored_icon = 6.0 * map_scale;
    let min_icon_phys = (phys_h * 0.022).clamp(16.0, 56.0);
    let icon_units = authored_icon.max(min_icon_phys / px_per_unit).min(38.0);

    let min_hit_phys = (phys_h * 0.035).clamp(MIN_HIT_PHYS, MAX_HIT_PHYS);
    let hit_units = (min_hit_phys / px_per_unit).max(icon_units * 1.25);

    let fh = if font_line_height.is_finite() && font_line_height > 0.0 {
        font_line_height
    } else {
        16.0
    };
    let desired_label_phys = (phys_h * 0.0145).clamp(MIN_LABEL_FONT_PHYS, 34.0);
    let label_scale = (desired_label_phys / (fh * px_per_unit)).clamp(0.55, 1.35);

    (icon_units, hit_units, label_scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_rule_scales_across_window_sizes_and_display_scales_with_bounds() {
        let cases = [
            // (phys_w, phys_h, ui_scale, map_w_log, map_h_log)
            (640.0, 480.0, 1.0, 200.0, 180.0),
            (1280.0, 720.0, 1.0, 360.0, 340.0),
            (1440.0, 1080.0, 1.0, 440.0, 420.0),
            (1920.0, 1080.0, 1.0, 550.0, 500.0),
            (2560.0, 1600.0, 1.4815, 550.0, 500.0),
            (2560.0, 1600.0, 1.5, 540.0, 490.0),
            (2560.0, 1600.0, 2.0, 400.0, 370.0),
            (3840.0, 2160.0, 2.0, 550.0, 500.0),
            (7680.0, 4320.0, 4.0, 550.0, 500.0),
        ];
        for (w, h, s, mw, mh) in cases {
            let m = spawn_map_metrics([w, h], s, [100.0, 100.0, 100.0 + mw, 100.0 + mh]);
            assert!(
                m.icon_phys >= MIN_ICON_PHYS && m.icon_phys <= MAX_ICON_PHYS,
                "icon_phys out of bounds for {w}x{h}@{s}: {}",
                m.icon_phys
            );
            assert!(
                m.selected_ring_phys >= MIN_RING_PHYS && m.selected_ring_phys <= MAX_RING_PHYS,
                "ring out of bounds for {w}x{h}@{s}: {}",
                m.selected_ring_phys
            );
            assert!(
                m.label_font_phys >= MIN_LABEL_FONT_PHYS && m.label_font_phys <= MAX_LABEL_FONT_PHYS,
                "label out of bounds for {w}x{h}@{s}: {}",
                m.label_font_phys
            );
            assert!(
                m.hit_diameter_logical >= MIN_HIT_LOGICAL,
                "hit logical too small for {w}x{h}@{s}: {}",
                m.hit_diameter_logical
            );
            assert!(
                m.hit_diameter_phys >= MIN_HIT_PHYS,
                "hit phys too small for {w}x{h}@{s}: {}",
                m.hit_diameter_phys
            );
            assert!(m.holo_icon_units >= 18.0 && m.holo_icon_units <= 34.0);
        }

        // High-density 2560x1600 stays consistent in physical pixels across 1x/1.5x/2x scale.
        let m1 = spawn_map_metrics([2560.0, 1600.0], 1.4815, [0.0, 0.0, 550.0, 500.0]);
        let m15 = spawn_map_metrics([2560.0, 1600.0], 1.5, [0.0, 0.0, 540.0, 490.0]);
        let m2 = spawn_map_metrics([2560.0, 1600.0], 2.0, [0.0, 0.0, 400.0, 370.0]);
        assert!((m1.icon_phys - 40.0).abs() < 1e-6);
        assert!((m15.icon_phys - 40.0).abs() < 1e-6);
        assert!((m2.icon_phys - 40.0).abs() < 1e-6);
        assert!(m1.label_font_phys >= 21.0 && m15.label_font_phys >= 21.0 && m2.label_font_phys >= 21.0);

        // Monotonic physical growth from 720p -> 1080p -> 1600p -> 4K.
        let p720 = spawn_map_metrics([1280.0, 720.0], 1.0, [0.0, 0.0, 360.0, 340.0]);
        let p1080 = spawn_map_metrics([1920.0, 1080.0], 1.0, [0.0, 0.0, 550.0, 500.0]);
        let p1600 = spawn_map_metrics([2560.0, 1600.0], 2.0, [0.0, 0.0, 400.0, 370.0]);
        let p4k = spawn_map_metrics([3840.0, 2160.0], 2.0, [0.0, 0.0, 550.0, 500.0]);
        assert!(p720.icon_phys < p1080.icon_phys);
        assert!(p1080.icon_phys < p1600.icon_phys);
        assert!(p1600.icon_phys < p4k.icon_phys);
        assert!(p720.label_font_phys < p1080.label_font_phys);
        assert!(p1080.label_font_phys < p1600.label_font_phys);
        assert!(p1600.label_font_phys < p4k.label_font_phys);
    }

    #[test]
    fn classic_rule_preserves_1080p_icon_and_lifts_tiny_windows() {
        let (icon_1080, hit_1080, lbl_1080) = classic_map_metrics([1920.0, 1080.0], 2.5, 16.0);
        assert!((icon_1080 - 15.0).abs() < 1e-6);
        assert!(hit_1080 >= 18.75);
        assert!(lbl_1080 >= 0.55);

        let (icon_small, hit_small, lbl_small) = classic_map_metrics([640.0, 480.0], 2.5, 16.0);
        assert!(icon_small * (640.0 / 1024.0) >= 16.0 - 1e-6);
        assert!(hit_small * (640.0 / 1024.0) >= MIN_HIT_PHYS - 1e-6);
        assert!(lbl_small * 16.0 * (640.0 / 1024.0) >= MIN_LABEL_FONT_PHYS - 1e-6);
    }
}
