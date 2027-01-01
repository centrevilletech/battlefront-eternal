#![forbid(unsafe_code)]
//! Draw pages and compare their pixels for the layout tests. Keep these
//! functions non-generic so the test profile optimizes the loops here,
//! without also optimizing the generated UI or the test harnesses.

use i_slint_renderer_software::MinimalSoftwareWindow;
use slint::platform::WindowAdapter;
use slint::Rgb8Pixel;

/// Draw a fresh frame without advancing any timers.
pub fn render(window: &MinimalSoftwareWindow, w: u32, h: u32) -> Vec<Rgb8Pixel> {
    let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w as usize);
    }));
    pixels
}

/// Inclusive pixel coordinates of the smallest box containing the changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub min_x: u32,
    pub min_y: u32,
    pub max_x: u32,
    pub max_y: u32,
}

pub fn diff_bounds(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32) -> Option<Rect> {
    diff_bounds_edge(a, b, w, w)
}

/// Compare only the first `columns` pixels of each row.
pub fn diff_bounds_edge(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32, columns: u32) -> Option<Rect> {
    bounds(a, b, w, columns.min(w), 0, u32::MAX)
}

/// Compare every column in rows `min_y..=max_y`.
pub fn diff_bounds_in(
    a: &[Rgb8Pixel],
    b: &[Rgb8Pixel],
    w: u32,
    min_y: u32,
    max_y: u32,
) -> Option<Rect> {
    bounds(a, b, w, w, min_y, max_y)
}

fn bounds(
    a: &[Rgb8Pixel],
    b: &[Rgb8Pixel],
    w: u32,
    columns: u32,
    min_y: u32,
    max_y: u32,
) -> Option<Rect> {
    assert_eq!(a.len(), b.len());
    assert!(a.len().is_multiple_of(w as usize));
    let mut changed: Option<Rect> = None;
    let rows = a.chunks_exact(w as usize).zip(b.chunks_exact(w as usize));
    for (y, (a, b)) in rows.enumerate().skip(min_y as usize) {
        let y = y as u32;
        if y > max_y {
            break;
        }
        // Only the first and last changes on a row can extend the box.
        let mut pairs = a[..columns as usize].iter().zip(b).enumerate();
        let Some((first, _)) = pairs.find(|(_, (p, q))| p != q) else {
            continue;
        };
        let last = pairs.rfind(|(_, (p, q))| p != q).map_or(first, |(x, _)| x);
        let rect = changed.get_or_insert(Rect {
            min_x: first as u32,
            min_y: y,
            max_x: last as u32,
            max_y: y,
        });
        rect.min_x = rect.min_x.min(first as u32);
        rect.max_x = rect.max_x.max(last as u32);
        rect.max_y = y;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_on_the_edges_and_in_a_single_pixel() {
        let a = [Rgb8Pixel::default(); 12];
        let mut b = a;
        assert_eq!(diff_bounds(&a, &b, 4), None);
        b[3].r = 1;
        b[5].g = 1;
        b[8].b = 1;
        b[10].r = 1;
        let rect = |min_x, min_y, max_x, max_y| {
            Some(Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            })
        };
        assert_eq!(diff_bounds(&a, &b, 4), rect(0, 0, 3, 2));
        assert_eq!(diff_bounds_edge(&a, &b, 4, 2), rect(0, 1, 1, 2));
        assert_eq!(diff_bounds_edge(&a, &b, 4, 0), None);
        assert_eq!(diff_bounds_in(&a, &b, 4, 1, 1), rect(1, 1, 1, 1));
        assert_eq!(diff_bounds_in(&a, &b, 4, 2, 2), rect(0, 2, 2, 2));
        assert_eq!(diff_bounds_in(&a, &b, 4, 3, 4), None);
    }
}
