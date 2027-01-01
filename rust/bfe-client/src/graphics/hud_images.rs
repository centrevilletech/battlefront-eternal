//! A battle owns its HUD image handles. Keep newly decoded pixels only until
//! their first native draw, and borrow uploaded map textures by image index.
use super::map::Image;
use std::collections::HashMap;
use wgpu::TextureView;

enum Source {
    Pixels { image: Option<Image>, clamp: bool },
    Material { index: usize, clamp: bool },
    Shared { view: TextureView, clamp: bool },
    /// Glyphs drawn when a text first needs them, copied straight from `bfe_text`.
    Glyphs(super::glyphs::Glyphs),
}

#[derive(Default)]
pub(crate) struct Images {
    enabled: bool,
    entries: HashMap<i32, Source>,
    pending: Vec<i32>,
    replaced: Vec<i32>,
    glyphs: Option<i32>,
}

impl Images {
    pub(crate) fn enable(&mut self) {
        self.enabled = true;
    }

    fn register(&mut self, handle: i32, source: Source) {
        if self.entries.insert(handle, source).is_some() {
            self.replaced.push(handle);
        }
    }

    /// Borrows an uploaded map texture; `clamp` samples it to its edges instead of repeating.
    pub(crate) fn material(&mut self, handle: i32, index: usize, clamp: bool) {
        if self.enabled && handle >= 0 {
            self.register(handle, Source::Material { index, clamp });
            self.pending.push(handle);
        }
    }

    pub(crate) fn glyphs(&mut self, handle: i32) {
        if self.enabled && handle >= 0 {
            self.register(handle, Source::Glyphs(Default::default()));
            self.glyphs = Some(handle);
        }
    }

    /// Bring the glyph texture up to date before its quads are drawn.
    pub(super) fn upload_glyphs(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(handle) = self.glyphs else { return };
        if let Some(Source::Glyphs(glyphs)) = self.entries.get_mut(&handle) {
            if glyphs.update(device, queue) {
                self.replaced.push(handle);
            }
        }
    }

    pub(super) fn resolve(&mut self, views: &[TextureView]) {
        for handle in self.pending.drain(..) {
            let Some(source @ Source::Material { .. }) = self.entries.get_mut(&handle) else {
                continue;
            };
            if let Source::Material { index, clamp } = *source {
                if let Some(view) = views.get(index) {
                    *source = Source::Shared { view: view.clone(), clamp };
                }
            }
        }
    }

    pub(crate) fn insert(&mut self, handle: i32, width: u32, height: u32, rgba: &[u8]) {
        self.pixels(handle, width, height, rgba, false);
    }

    pub(crate) fn insert_clamped(&mut self, handle: i32, width: u32, height: u32, rgba: &[u8]) {
        self.pixels(handle, width, height, rgba, true);
    }

    fn pixels(&mut self, handle: i32, width: u32, height: u32, rgba: &[u8], clamp: bool) {
        if !self.enabled || handle < 0 {
            return;
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        let image = (len == Some(rgba.len()) && !rgba.is_empty()).then(|| Image::rgba(width, height, rgba.to_vec()));
        self.register(handle, Source::Pixels { image, clamp });
    }

    pub(super) fn shared(&self, handle: i32) -> Option<&TextureView> {
        match self.entries.get(&handle)? {
            Source::Shared { view, .. } => Some(view),
            Source::Glyphs(glyphs) => glyphs.view.as_ref(),
            _ => None,
        }
    }

    pub(super) fn is_glyphs(&self, handle: i32) -> bool {
        self.glyphs == Some(handle)
    }

    pub(super) fn clamp(&self, handle: i32) -> bool {
        matches!(
            self.entries.get(&handle),
            Some(Source::Pixels { clamp: true, .. } | Source::Material { clamp: true, .. } | Source::Shared { clamp: true, .. } | Source::Glyphs(_))
        )
    }

    /// Measure a UI strip once, before the first GPU upload consumes the
    /// pixels. Include one transparent texel on either side for filtering.
    pub(crate) fn visible_rows(&self, handle: i32) -> Option<[f64; 2]> {
        let Source::Pixels { image: Some(image), .. } = self.entries.get(&handle)? else {
            return None;
        };
        let row = image.width as usize * 4;
        let painted = |line: &[u8]| line[3..].iter().step_by(4).any(|&a| a != 0);
        let mut rows = image.base.chunks_exact(row);
        let first = rows.clone().position(painted)?;
        let last = rows.rposition(painted)?;
        let height = f64::from(image.height);
        Some([first.saturating_sub(1) as f64 / height, ((last + 2) as f64 / height).min(1.)])
    }

    pub(super) fn take(&mut self, handle: i32) -> Option<Image> {
        match self.entries.get_mut(&handle)? {
            Source::Pixels { image, .. } => image.take(),
            _ => None,
        }
    }

    pub(super) fn replaced(&mut self) -> impl Iterator<Item = i32> + '_ {
        self.replaced.drain(..)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_bounds_follow_decoded_alpha_and_leave_a_filter_margin() {
        let mut images = Images::default();
        images.enable();
        let mut rgba = vec![0; 512 * 256 * 4];
        rgba[0] = 255;
        images.insert_clamped(7, 512, 256, &rgba);
        assert_eq!(images.visible_rows(7), None);
        for row in 110..146 {
            rgba[(row * 512 + row) * 4 + 3] = 1;
        }
        images.insert_clamped(7, 512, 256, &rgba);
        assert_eq!(images.visible_rows(7), Some([109. / 256., 147. / 256.]));
        assert_eq!(images.take(7).unwrap().base, rgba);
        assert_eq!(images.visible_rows(7), None);
        images.insert_clamped(7, 1, 1, &[255; 4]);
        assert_eq!(images.visible_rows(7), Some([0., 1.]));
    }

    #[test]
    fn classic_retains_no_images_and_native_consumes_each_upload_once() {
        let mut images = Images::default();
        images.insert(0, 1, 1, &[7; 4]);
        images.material(1, 7, false);
        assert!(images.entries.is_empty() && images.pending.is_empty());
        images.enable();
        images.insert(0, 1, 1, &[11; 4]);
        assert_eq!(images.take(0).unwrap().base, [11; 4]);
        assert!(images.take(0).is_none());
        images.insert_clamped(0, 1, 2, &[12; 8]);
        assert_eq!(images.replaced().collect::<Vec<_>>(), [0]);
        assert_eq!(images.take(0).unwrap().height, 2);
        assert!(images.clamp(0));
        assert!(images.replaced().next().is_none());
    }

    #[test]
    fn one_map_image_can_repeat_for_one_handle_and_clamp_for_another() {
        let mut images = Images::default();
        images.enable();
        images.material(4, 2, false);
        images.material(5, 2, true);
        assert_eq!([4, 5].map(|handle| images.clamp(handle)), [false, true]);
        // Still loading: both wait for the same picture.
        images.resolve(&[]);
        assert!(images.shared(4).is_none() && images.shared(5).is_none());
        images.insert(5, 1, 1, &[9; 4]);
        assert!(!images.clamp(5), "a replacement brings its own edges");
    }

    #[test]
    fn replacement_wins_over_pending_map_and_invalid_data_forces_fallback() {
        let mut images = Images::default();
        images.enable();
        images.material(3, 2, false);
        images.insert_clamped(3, 1, 1, &[18; 4]);
        images.resolve(&[]);
        assert_eq!(images.take(3).unwrap().base, [18; 4]);
        images.insert(3, u32::MAX, u32::MAX, &[1; 4]);
        assert!(images.take(3).is_none());
        assert!(images.shared(3).is_none());
    }
}
