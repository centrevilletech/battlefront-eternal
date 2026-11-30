//! Spawn map icon, label, and hit-target sizing rule plus collision-free label placement.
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

/// Input description for one command post label to place on the spawn map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelInput {
    /// Post icon center `[x, y]` in map overlay coordinates.
    pub anchor: [f64; 2],
    /// Label bounding box `[width, height]` in the same coordinate space.
    pub size: [f64; 2],
    /// Post icon exclusion radius around `anchor` (labels stay clear of all icons).
    pub icon_radius: f64,
    /// True for the currently selected spawn point (highest placement priority).
    pub selected: bool,
    /// True for posts owned/selectable by the player's team (prioritized above enemy posts).
    pub eligible: bool,
}

/// Output placement for one command post label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedLabel {
    /// Index into the caller's input slice.
    pub index: usize,
    /// Final label rectangle `[x0, y0, x1, y1]`.
    pub rect: [f64; 4],
    /// True when the label was nudged far enough from its anchor to merit a thin tether line.
    pub leader: bool,
    /// False only if a non-selected label in an extreme cluster had no non-overlapping space.
    pub visible: bool,
}

fn rect_overlap_area(a: [f64; 4], b: [f64; 4]) -> f64 {
    let dx = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let dy = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    dx * dy
}

fn pad_rect(r: [f64; 4], pad: f64) -> [f64; 4] {
    [r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad]
}

fn clamp_rect_to_bounds(r: [f64; 4], bounds: [f64; 4]) -> [f64; 4] {
    let w = r[2] - r[0];
    let h = r[3] - r[1];
    let max_x = (bounds[2] - w).max(bounds[0]);
    let max_y = (bounds[3] - h).max(bounds[1]);
    let x0 = r[0].clamp(bounds[0], max_x);
    let y0 = r[1].clamp(bounds[1], max_y);
    [x0, y0, x0 + w, y0 + h]
}

fn rect_center(r: [f64; 4]) -> [f64; 2] {
    [(r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5]
}

fn rect_distance_to_point(r: [f64; 4], p: [f64; 2]) -> f64 {
    let dx = if p[0] < r[0] {
        r[0] - p[0]
    } else if p[0] > r[2] {
        p[0] - r[2]
    } else {
        0.0
    };
    let dy = if p[1] < r[1] {
        r[1] - p[1]
    } else if p[1] > r[3] {
        p[1] - r[3]
    } else {
        0.0
    };
    dx.hypot(dy)
}

/// Places command post labels around their icons without overlapping each other or
/// any post icon, prioritizing the selected post and posts nearest to it.
///
/// Output vector matches `inputs.len()` and is ordered by `input` index.
pub fn place_spawn_labels(
    inputs: &[LabelInput],
    bounds: [f64; 4],
    gap: f64,
) -> Vec<PlacedLabel> {
    if inputs.is_empty() {
        return Vec::new();
    }
    let gap = gap.max(1.0);
    let selected_anchor = inputs
        .iter()
        .find(|p| p.selected)
        .map(|p| p.anchor)
        .unwrap_or_else(|| {
            let mut sx = 0.0;
            let mut sy = 0.0;
            for p in inputs {
                sx += p.anchor[0];
                sy += p.anchor[1];
            }
            [sx / inputs.len() as f64, sy / inputs.len() as f64]
        });

    let mut order: Vec<usize> = (0..inputs.len()).collect();
    order.sort_by(|&a, &b| {
        let ia = inputs[a];
        let ib = inputs[b];
        ib.selected
            .cmp(&ia.selected)
            .then_with(|| ib.eligible.cmp(&ia.eligible))
            .then_with(|| {
                let da = (ia.anchor[0] - selected_anchor[0]).hypot(ia.anchor[1] - selected_anchor[1]);
                let db = (ib.anchor[0] - selected_anchor[0]).hypot(ib.anchor[1] - selected_anchor[1]);
                da.total_cmp(&db)
            })
            .then_with(|| a.cmp(&b))
    });

    let icon_boxes: Vec<[f64; 4]> = inputs
        .iter()
        .map(|p| {
            let r = p.icon_radius.max(2.0);
            [
                p.anchor[0] - r,
                p.anchor[1] - r,
                p.anchor[0] + r,
                p.anchor[1] + r,
            ]
        })
        .collect();

    let mut placed_rects: Vec<[f64; 4]> = Vec::with_capacity(inputs.len());
    let mut results = vec![
        PlacedLabel {
            index: 0,
            rect: [0.0; 4],
            leader: false,
            visible: false,
        };
        inputs.len()
    ];

    for &idx in &order {
        let item = inputs[idx];
        let w = item.size[0].max(1.0);
        let h = item.size[1].max(1.0);
        let [ax, ay] = item.anchor;
        let r = item.icon_radius.max(2.0);

        let mut best_rect = clamp_rect_to_bounds(
            [ax - w * 0.5, ay + r + gap, ax + w * 0.5, ay + r + gap + h],
            bounds,
        );
        let mut best_cost = f64::INFINITY;
        let mut best_overlap = f64::INFINITY;

        // Evaluate concentric rings around the anchor: below, above, right, left, and diagonals.
        for &mult in &[1.0, 1.8, 2.7] {
            let d = r + gap * mult + (mult - 1.0) * h * 0.55;
            let diag = d * 0.78;
            let candidates = [
                [ax - w * 0.5, ay + d],                 // below
                [ax - w * 0.5, ay - d - h],             // above
                [ax + d, ay - h * 0.5],                 // right
                [ax - d - w, ay - h * 0.5],             // left
                [ax + diag, ay + diag],                 // bottom-right
                [ax - diag - w, ay + diag],             // bottom-left
                [ax + diag, ay - diag - h],             // top-right
                [ax - diag - w, ay - diag - h],         // top-left
            ];
            for (rank, [x0, y0]) in candidates.into_iter().enumerate() {
                let rect = clamp_rect_to_bounds([x0, y0, x0 + w, y0 + h], bounds);
                let padded = pad_rect(rect, gap * 0.5);
                let mut label_ov = 0.0;
                for &other in &placed_rects {
                    label_ov += rect_overlap_area(padded, pad_rect(other, gap * 0.5));
                }
                let mut icon_ov = 0.0;
                for &icon in &icon_boxes {
                    icon_ov += rect_overlap_area(padded, pad_rect(icon, gap * 0.25));
                }
                let dist = rect_distance_to_point(rect, item.anchor);
                let overlap = label_ov + icon_ov;
                let cost = label_ov * 1000.0 + icon_ov * 600.0 + dist * 0.5 + rank as f64 * 0.05;
                if cost < best_cost {
                    best_cost = cost;
                    best_rect = rect;
                    best_overlap = overlap;
                }
            }
            if best_overlap <= 1e-6 {
                break;
            }
        }

        // Brief iterative separation nudge if a dense cluster still has residual overlap.
        if best_overlap > 1e-6 {
            let mut cur = best_rect;
            for _ in 0..6 {
                let mut push = [0.0, 0.0];
                let c = rect_center(cur);
                let padded = pad_rect(cur, gap * 0.5);
                for &other in placed_rects.iter().chain(icon_boxes.iter()) {
                    let op = pad_rect(other, gap * 0.35);
                    if rect_overlap_area(padded, op) > 0.0 {
                        let oc = rect_center(op);
                        let mut dx = c[0] - oc[0];
                        let mut dy = c[1] - oc[1];
                        let len = dx.hypot(dy);
                        if len < 1e-4 {
                            dx = 0.0;
                            dy = 1.0;
                        } else {
                            dx /= len;
                            dy /= len;
                        }
                        let step = (h * 0.5).max(gap * 2.0);
                        push[0] += dx * step;
                        push[1] += dy * step;
                    }
                }
                if push[0].abs() < 1e-4 && push[1].abs() < 1e-4 {
                    break;
                }
                cur = clamp_rect_to_bounds(
                    [cur[0] + push[0], cur[1] + push[1], cur[2] + push[0], cur[3] + push[1]],
                    bounds,
                );
            }
            let padded = pad_rect(cur, gap * 0.5);
            let mut ov = 0.0;
            for &other in &placed_rects {
                ov += rect_overlap_area(padded, pad_rect(other, gap * 0.5));
            }
            for &icon in &icon_boxes {
                ov += rect_overlap_area(padded, pad_rect(icon, gap * 0.25));
            }
            if ov < best_overlap {
                best_rect = cur;
            }
        }

        let label_collision = placed_rects
            .iter()
            .any(|&other| rect_overlap_area(best_rect, other) > 1.0);
        let visible = item.selected || !label_collision;
        let dist = rect_distance_to_point(best_rect, item.anchor);
        let leader = visible && dist > r + gap * 2.5;

        if visible {
            placed_rects.push(best_rect);
        }
        results[idx] = PlacedLabel {
            index: idx,
            rect: best_rect,
            leader,
            visible,
        };
    }

    results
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

    #[test]
    fn declutter_separates_clustered_posts_and_avoids_icons() {
        let bounds = [0.0, 0.0, 400.0, 400.0];
        let posts = vec![
            LabelInput {
                anchor: [200.0, 200.0],
                size: [76.0, 18.0],
                icon_radius: 12.0,
                selected: true,
                eligible: true,
            },
            LabelInput {
                anchor: [216.0, 204.0],
                size: [72.0, 18.0],
                icon_radius: 12.0,
                selected: false,
                eligible: true,
            },
            LabelInput {
                anchor: [188.0, 212.0],
                size: [68.0, 18.0],
                icon_radius: 12.0,
                selected: false,
                eligible: false,
            },
            LabelInput {
                anchor: [205.0, 186.0],
                size: [64.0, 18.0],
                icon_radius: 12.0,
                selected: false,
                eligible: true,
            },
        ];
        let placed = place_spawn_labels(&posts, bounds, 4.0);
        assert_eq!(placed.len(), posts.len());
        assert!(placed[0].visible, "selected post label must always be visible");

        // All visible labels stay inside bounds and do not overlap one another.
        for i in 0..placed.len() {
            if !placed[i].visible {
                continue;
            }
            let r = placed[i].rect;
            assert!(r[0] >= bounds[0] - 1e-6 && r[2] <= bounds[2] + 1e-6);
            assert!(r[1] >= bounds[1] - 1e-6 && r[3] <= bounds[3] + 1e-6);
            for (j, other) in placed.iter().enumerate().skip(i + 1) {
                if !other.visible {
                    continue;
                }
                assert!(
                    rect_overlap_area(r, other.rect) <= 1.0,
                    "labels {i} and {j} overlap: {:?} vs {:?}",
                    r,
                    other.rect
                );
            }
        }
    }

    #[test]
    fn declutter_clamps_edge_posts_and_prioritizes_selected_in_tiny_box() {
        let bounds = [10.0, 10.0, 110.0, 50.0];
        let posts = vec![
            LabelInput {
                anchor: [12.0, 12.0],
                size: [80.0, 18.0],
                icon_radius: 10.0,
                selected: false,
                eligible: false,
            },
            LabelInput {
                anchor: [14.0, 14.0],
                size: [80.0, 18.0],
                icon_radius: 10.0,
                selected: true,
                eligible: true,
            },
            LabelInput {
                anchor: [16.0, 16.0],
                size: [80.0, 18.0],
                icon_radius: 10.0,
                selected: false,
                eligible: false,
            },
        ];
        let placed = place_spawn_labels(&posts, bounds, 3.0);
        assert!(placed[1].visible, "selected label keeps priority");
        let r = placed[1].rect;
        assert!(r[0] >= bounds[0] - 1e-6 && r[2] <= bounds[2] + 1e-6);
        assert!(r[1] >= bounds[1] - 1e-6 && r[3] <= bounds[3] + 1e-6);
        // Any other visible label must not collide with the selected label.
        for (i, p) in placed.iter().enumerate() {
            if i != 1 && p.visible {
                assert!(rect_overlap_area(r, p.rect) <= 1.0);
            }
        }
    }
}
