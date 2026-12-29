//! The battle behind the spawn screen. The 2004 look's hologram room hides it completely, so it is not
//! drawn. In the other looks it is darkened behind the screen; on a machine that cannot hold 30 frames a
//! second the battle and the stage over it (body, hologram) are drawn every other frame and that frame kept
//! and shown in between, so the screen's chrome (pointer, picks) keeps twice the rate.
use glow::HasContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backdrop {
    /// Draw the battle (and keep it when the machine is slow).
    Draw,
    /// Show the frame kept from the last draw.
    Reuse,
    /// Nothing shows through: clear only.
    Clear,
}

#[derive(Default)]
pub(super) struct Kept {
    target: Option<(glow::Framebuffer, glow::Renderbuffer, [i32; 2])>,
    valid: bool,
    reused: bool,
    // The usual length of a frame that drew the battle.
    frame_ms: f64,
    slow: bool,
    // Frames in a row the machine looked fast, and how many end a slow spell: twice as many each time
    // it soon turned out slow after all, so the picture does not keep flipping between the two rates.
    calm: u32,
    trust: u32,
}

impl Kept {
    /// This frame's choice, from the look (0: the 2004 room) and the last frame's length.
    pub fn choose(&mut self, look: usize, dt: f64) -> Backdrop {
        if look == 0 {
            self.valid = false;
            return Backdrop::Clear;
        }
        let ms = dt * 1000.;
        // A frame that showed the kept picture is short because it drew nothing: it says nothing of the machine.
        if !self.reused {
            self.frame_ms = if self.frame_ms == 0. { ms } else { self.frame_ms + (ms - self.frame_ms) * 0.1 };
        }
        // Allow for jitter at 30 fps and resume full draws once we can hold it.
        if !self.slow && self.frame_ms > 36. {
            self.slow = true;
            self.calm = 0;
            self.trust = (self.trust * 2).clamp(30, 1800);
        } else if self.slow {
            self.calm = if self.frame_ms < 34. { self.calm + 1 } else { 0 };
            if self.calm >= self.trust {
                self.slow = false;
                self.calm = 0;
            }
        } else {
            // Ten seconds at 60 without trouble: an old hitch counts no more.
            self.calm = self.calm.saturating_add(1);
            if self.calm > 600 {
                self.trust = 0;
            }
        }
        if self.slow && self.valid && !self.reused {
            self.reused = true;
            Backdrop::Reuse
        } else {
            self.reused = false;
            Backdrop::Draw
        }
    }
    pub fn slow(&self) -> bool {
        self.slow
    }
    /// After a draw on a slow machine: copy the canvas's colour.
    pub fn keep(&mut self, gl: &glow::Context, canvas: glow::Framebuffer, size: [i32; 2]) {
        if !self.slow {
            self.valid = false;
            return;
        }
        unsafe {
            if self.target.is_some_and(|t| t.2 != size) {
                self.release(gl);
            }
            if self.target.is_none() {
                let (Ok(fb), Ok(color)) = (gl.create_framebuffer(), gl.create_renderbuffer()) else {
                    return;
                };
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(color));
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, size[0], size[1]);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(color));
                self.target = Some((fb, color, size));
            }
            let (fb, _, _) = self.target.unwrap();
            blit(gl, canvas, fb, size);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(canvas));
        }
        self.valid = true;
    }
    /// Instead of a draw: the kept frame, or a clear, into the canvas, ready for the stage.
    pub fn show(&self, gl: &glow::Context, canvas: glow::Framebuffer, size: [i32; 2], choice: Backdrop) {
        unsafe {
            match (choice, self.target) {
                (Backdrop::Reuse, Some((fb, _, _))) => blit(gl, fb, canvas, size),
                _ => {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(canvas));
                    gl.disable(glow::SCISSOR_TEST);
                    gl.color_mask(true, true, true, true);
                    gl.clear_color(0., 0., 0., 1.);
                    gl.clear(glow::COLOR_BUFFER_BIT);
                }
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(canvas));
            gl.viewport(0, 0, size[0], size[1]);
            gl.depth_mask(true);
            gl.clear(glow::DEPTH_BUFFER_BIT);
        }
    }
    /// The screen closed: the next opening starts from a fresh draw.
    pub fn forget(&mut self) {
        self.valid = false;
        self.reused = false;
    }
    pub fn release(&mut self, gl: &glow::Context) {
        if let Some((fb, color, _)) = self.target.take() {
            unsafe {
                gl.delete_framebuffer(fb);
                gl.delete_renderbuffer(color);
            }
        }
        self.valid = false;
    }
}

unsafe fn blit(gl: &glow::Context, from: glow::Framebuffer, to: glow::Framebuffer, size: [i32; 2]) {
    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from));
    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to));
    gl.disable(glow::SCISSOR_TEST);
    gl.blit_framebuffer(0, 0, size[0], size[1], 0, 0, size[0], size[1], glow::COLOR_BUFFER_BIT, glow::NEAREST);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_machine_keeping_up_at_thirty_shows_each_new_picture() {
        let mut kept = Kept::default();
        let frame = 1. / 30.;
        assert_eq!(kept.choose(2, frame), Backdrop::Draw);
        kept.valid = true;
        assert_eq!(kept.choose(2, frame), Backdrop::Draw);
        for _ in 0..20 {
            kept.choose(2, 0.06);
        }
        assert!(kept.slow());
        for _ in 0..150 {
            kept.choose(2, frame);
        }
        assert!(!kept.slow());
    }

    /// `length` gives a frame's time from whether it and the frame before it drew the battle.
    fn flips(length: impl Fn(bool, bool) -> f64) -> usize {
        let mut kept = Kept::default();
        let (mut dt, mut before, mut flips) = (0.045, true, 0);
        for _ in 0..3600 {
            let was = kept.slow();
            let drew = kept.choose(2, dt) == Backdrop::Draw;
            kept.valid = kept.slow();
            flips += usize::from(kept.slow() != was);
            dt = length(drew, before);
            before = drew;
        }
        flips
    }

    #[test]
    fn a_slow_machine_does_not_flip_between_the_two_rates() {
        // 45 ms with the battle, 5 ms without: alternate frames average 25 ms.
        assert_eq!(flips(|drew, _| if drew { 0.045 } else { 0.005 }), 1);
        // The same machine where the display queue evens the two out.
        let even = flips(|drew, before| if drew && before { 0.045 } else { 0.025 });
        assert!(even <= 15, "{even} changes in 3600 frames");
    }

    #[test]
    fn a_slow_machine_draws_the_world_every_other_frame_and_the_room_never() {
        let mut kept = Kept::default();
        assert_eq!(kept.choose(0, 0.05), Backdrop::Clear);
        // Fast: every frame draws.
        for _ in 0..30 {
            assert_eq!(kept.choose(2, 1. / 120.), Backdrop::Draw);
        }
        // Slow: once a frame is kept, draws and reuses alternate.
        for _ in 0..40 {
            kept.choose(1, 0.06);
        }
        assert!(kept.slow());
        kept.valid = true;
        let a = kept.choose(1, 0.06);
        let b = kept.choose(1, 0.06);
        assert_ne!(a, b);
        assert!([a, b].contains(&Backdrop::Reuse));
    }
}
