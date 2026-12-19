//! Retained post policy and temporal history, ported from Graphics.postSteps,
//! Bloom.steps and Upscaler. The earlier build publishes facts, never ordered steps.
//! Arrays are reserved with the owner; neither planning nor commit allocates.
#[path = "post_chain_layout.rs"]
pub mod layout;
use crate::{math, post, core::Stats};
use layout::{facts as F, state as S, resource as R, program as P, mode as M, aa as A, uniform as U};
use three::{Matrix4, Vector3};

const IDENTITY: [f64; 16] = [1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,1.];
// Graphics.passCamera: OrthographicCamera(-1,1,1,-1,0,1), including signed zero.
const PROJECTION: [f64; 16] = [1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,-2.,0.,-0.,-0.,-1.,1.];

pub struct PostChain {
    pub input: [f64; F::LEN],
    // This is also the published state, so capture/replay needs no JS mirror.
    pub state: [f64; S::LEN],
}
impl Default for PostChain {
    fn default() -> Self {
        let mut this = Self { input: [0.; F::LEN], state: [0.; S::LEN] };
        this.input[F::RESET_FRAME] = -1.; this.input[F::RESET_READ] = -1.;
        this.state[S::RESET_SERIAL] = -1.;
        this.state[S::CURRENT..S::CURRENT+16].copy_from_slice(&IDENTITY);
        this.state[S::PREVIOUS..S::PREVIOUS+16].copy_from_slice(&IDENTITY);
        this.state[S::INVERSE_JITTERED..S::INVERSE_JITTERED+16].copy_from_slice(&IDENTITY);
        this
    }
}
// Every imported dimension/index is bounded before use. Invalid host facts
// cannot turn a long pause or resource transition into a frame-path panic.
fn dimension(x: f64) -> f64 { if x.is_finite() { x.clamp(1., 32768.) } else { 1. } }
fn index(x: f64, max: usize) -> usize { (x as usize).min(max) }
fn matrix(data: &[f64], at: usize) -> [f64; 16] {
    let mut out = [0.; 16]; out.copy_from_slice(&data[at..at+16]); out
}
// Upscaler.halton/jitterAt: the same division and accumulation order in f64.
fn halton(mut i: usize, base: usize) -> f64 {
    let (mut fraction, mut value) = (1., 0.);
    while i > 0 { fraction /= base as f64; value += fraction * (i % base) as f64; i /= base; }
    value
}
impl PostChain {
    /// Both renderers apply contrast around mid-gray, then brightness, in
    /// display space. A zero gain bypasses the arithmetic entirely.
    pub fn set_picture(&mut self, brightness: f64, contrast: f64) {
        let [brightness, contrast] = [brightness, contrast].map(|v| {
            if v.is_finite() { v.clamp(0.5, 1.5) } else { 1. }
        });
        let grade = if brightness == 1. && contrast == 1. {
            [0.; 2]
        } else {
            [brightness * contrast, brightness * (1. - contrast) * 0.5]
        };
        self.input[F::SCENE_GRADE..][..2].copy_from_slice(&grade);
    }

    pub fn scene_grade(&self) -> [f32; 2] {
        [self.input[F::SCENE_GRADE] as f32, self.input[F::SCENE_GRADE + 1] as f32]
    }

    /// When grading, combine the low-quality water overlay with the last
    /// scene pass. Otherwise retain the original blended draw over the blit.
    pub fn fold_underwater_tint(&mut self, tint: Option<[f64; 4]>) -> bool {
        let tint = tint.filter(|_| self.scene_grade() != [0.; 2]);
        self.input[F::UNDERWATER_TINT..][..4].copy_from_slice(&tint.unwrap_or_default());
        tint.is_some()
    }

    pub fn invalidate(&mut self) { self.state[S::VALID] = 0.; self.state[S::PENDING] = 0.; }

    // Upscaler.resize/begin: output resizing and a cut discard history; input
    // scaling alone keeps it. An undrawn frame never flips the history bank.
    pub fn begin(&mut self) {
        let f = &self.input; let s = &mut self.state;
        let (w, h) = (dimension(f[F::INPUT_WIDTH]), dimension(f[F::INPUT_HEIGHT]));
        let (ow, oh) = (dimension(f[F::OUTPUT_WIDTH]), dimension(f[F::OUTPUT_HEIGHT]));
        if f[F::RESET_SERIAL] != s[S::RESET_SERIAL] {
            s[S::VALID] = 0.; s[S::RESET_SERIAL] = f[F::RESET_SERIAL];
            if f[F::RESET_FRAME] >= 0. { s[S::FRAME] = index(f[F::RESET_FRAME], u32::MAX as usize) as f64; }
            if f[F::RESET_READ] >= 0. { s[S::READ] = index(f[F::RESET_READ], 1) as f64; }
        }
        s[S::READ] = index(s[S::READ], 1) as f64;
        s[S::FRAME] = index(s[S::FRAME], u32::MAX as usize) as f64;
        if s[S::OUTPUT_WIDTH] != ow || s[S::OUTPUT_HEIGHT] != oh { s[S::VALID] = 0.; }
        s[S::OUTPUT_WIDTH] = ow; s[S::OUTPUT_HEIGHT] = oh; s[S::PENDING] = 0.;
        let mode = index(f[F::MODE], M::TEMPORAL);
        s[S::TEMPORAL] = (mode == M::TEMPORAL) as u8 as f64;
        // Temporal AA resolves at native size too. Spatial/bilinear need a
        // separate upscale only when the input is smaller than the output:
        // a larger (supersampled) input goes straight to the window through
        // the composite, which averages the input pixels each output pixel
        // covers, with no input-sized image between.
        s[S::UPSCALE] = (mode == M::TEMPORAL || mode != M::OFF && (w < ow || h < oh)) as u8 as f64;
        if mode != M::TEMPORAL { s[S::VALID] = 0.; return; }
        let world = Matrix4 { elements: matrix(f, F::WORLD) };
        let eye = Vector3::new(world.elements[12], world.elements[13], world.elements[14]);
        let mut look = Vector3::new(0., 0., -1.); look.transform_direction(&world);
        let last_eye = Vector3::new(s[S::LAST_EYE], s[S::LAST_EYE+1], s[S::LAST_EYE+2]);
        let last_look = Vector3::new(s[S::LAST_LOOK], s[S::LAST_LOOK+1], s[S::LAST_LOOK+2]);
        if s[S::VALID] != 0. && (eye.distance_to_squared(&last_eye) > 25. || look.dot(&last_look) < 0.77) { s[S::VALID] = 0.; }
        s[S::LAST_EYE..S::LAST_EYE+3].copy_from_slice(&[eye.x,eye.y,eye.z]);
        s[S::LAST_LOOK..S::LAST_LOOK+3].copy_from_slice(&[look.x,look.y,look.z]);
        let projection = matrix(f, F::PROJECTION); let view = matrix(f, F::VIEW);
        let current = math::mul(&projection, &view);
        if s[S::VALID] == 0. { s[S::PREVIOUS..S::PREVIOUS+16].copy_from_slice(&current); }
        s[S::CURRENT..S::CURRENT+16].copy_from_slice(&current);
        // Upscaler.resize scales the Halton period by pixel area. Its f64
        // rounding order matters at the boundaries between phase counts.
        let ratio = ow / w;
        let phases = (8. * ratio * ratio).round().clamp(8., 32.) as usize;
        let i = index(s[S::FRAME], u32::MAX as usize) % phases + 1;
        let (x, y) = (halton(i, 2) - 0.5, halton(i, 3) - 0.5);
        s[S::PHASES] = phases as f64; s[S::JITTER] = x; s[S::JITTER+1] = y;
        s[S::SHIFT] = 2. * x / w; s[S::SHIFT+1] = 2. * y / h;
        // Upscaler.drawMotion used the jittered main projection, before the
        // host restores its camera shells. Compute that inverse only here.
        let mut shifted = projection; shifted[8] -= s[S::SHIFT]; shifted[9] -= s[S::SHIFT+1];
        let mut inverse = Matrix4 { elements: math::mul(&shifted, &view) }; inverse.invert();
        s[S::INVERSE_JITTERED..S::INVERSE_JITTERED+16].copy_from_slice(&inverse.elements);
    }

    /// Extract and spread an isolated luminous layer with the current map's bloom.
    /// Its last pass adds the blurred light to the visible canvas.
    pub fn plan_bloom_overlay(&self, out: &mut [f64]) -> usize {
        out.fill(0.);
        let mut p = Planner { f: &self.input, out, count: 0, at: 0, program: 0, complete: true };
        let glow = hdr_steps(&mut p, &self.input);
        p.step(P::HDR_BLUR, None);
        p.sampler(U::hdr_blur::MAP, glow);
        // Four coincident taps copy this texel at the map's composite strength.
        p.value(U::hdr_blur::OFFSET, &[0., 0.]);
        p.value(U::hdr_blur::WEIGHT, &[self.input[F::HDR_FACTOR].max(0.) * 0.25]);
        if p.complete { p.count } else { 0 }
    }

    // Graphics.postSteps, Bloom.steps and Upscaler.steps. Programs and resource
    // identities were bound at loading/resize; no strings or shells are read.
    pub fn plan(&mut self, out: &mut [f64]) -> usize {
        out.fill(0.);
        if self.input[F::LOOK] != 0. {
            let (count, complete) = look_steps(&self.input, &self.state, out);
            return self.planned(count, complete);
        }
        let f = &self.input; let s = &self.state;
        let mut p = Planner { f, out, count: 0, at: 0, program: 0, complete: true };
        let temporal = s[S::TEMPORAL] != 0.; let upscale = s[S::UPSCALE] != 0.;
        let blur = f[F::SOFT_FOCUS] != 0. && f[F::BLUR_ENABLED] != 0.;
        let bloom = f[F::BLOOM] != 0.; let mode = index(f[F::MODE], M::TEMPORAL);
        let aa = index(f[F::AA], A::FAST); let fxaa = !temporal && aa != A::OFF;
        let speed = if f[F::SPEED_ENABLED] != 0. { f[F::SPEED_AMOUNT].clamp(0., 1.) * 0.085 } else { 0. };
        let turn = f[F::SPEED_TURN].clamp(-2., 2.);
        let (w,h) = (dimension(f[F::INPUT_WIDTH]),dimension(f[F::INPUT_HEIGHT]));
        // Soft focus and bloom share the scene but use independently sized
        // resources: map blur rounds its extent; Bloom.resize rounds up.
        if blur { p.step(P::COPY, Some(R::QUARTER)); p.sampler(U::copy::MAP,R::SCENE); }
        // A 2005 map's own bloom (its HDR effect) takes the place of the 2004 one.
        let hdr = bloom && f[F::HDR] != 0.;
        let mut glow = R::BLOOM;
        if hdr {
            glow = hdr_steps(&mut p, f);
        } else if bloom {
            p.step(P::EXTRACT,Some(R::BLOOM)); p.sampler(U::extract::MAP,R::SCENE); p.value(U::extract::TEXEL,&[1./w,1./h]);
            p.step(P::BLUR,Some(R::SCRATCH)); p.sampler(U::blur::MAP,R::BLOOM); p.value(U::blur::DIRECTION,&[1./p.width(R::BLOOM),0.]);
            p.step(P::BLUR,Some(R::BLOOM)); p.sampler(U::blur::MAP,R::SCRATCH); p.value(U::blur::DIRECTION,&[0.,1./p.height(R::BLOOM)]);
        }
        // Graphics.postSteps elides a composite only when all three effects
        // are visually inactive. Keep its small vehicle-blur threshold.
        let plain = !blur && !bloom && speed.partial_cmp(&0.0001) != Some(std::cmp::Ordering::Greater);
        let direct = upscale && mode == M::BILINEAR && !fxaa && plain;
        let fxaa_source = if fxaa && plain { R::SCENE } else { R::POST };
        if !(fxaa && plain) {
            p.step(P::COMPOSITE,if (fxaa || upscale) && !direct {Some(R::POST)} else {None});
            p.sampler(U::composite::MAP,R::SCENE);
            // A plain, adjusted frame owns no blur or bloom images.
            p.sampler(U::composite::BLURRED, if blur { R::QUARTER } else { R::SCENE });
            p.sampler(U::composite::GLOW, if bloom { glow } else { R::SCENE });
            p.value(U::composite::BLEND,&[if blur { f[F::BLUR_BLEND] } else { 0. }]);
            p.value(U::composite::BLOOM_STRENGTH,&[if bloom && !hdr {0.65} else {0.}]);
            p.value(U::composite::GLOW_ADD,&[if hdr {f[F::HDR_FACTOR].max(0.)} else {0.}]);
            p.value(U::composite::SPEED_BLUR,&[speed]); p.value(U::composite::SPEED_TURN,&[turn]);
        }
        // FXAA reads the original scene for a plain frame. Otherwise its
        // input includes the composite, and an upscale needs its own target.
        if fxaa {
            p.step(if aa == A::FAST {P::FXAA_FAST} else {P::FXAA}, if upscale {Some(R::AA)} else {None});
            p.value(U::fxaa::PROJECTION_MATRIX,&PROJECTION); p.value(U::fxaa::MODEL_VIEW_MATRIX,&IDENTITY);
            p.sampler(U::fxaa::T_DIFFUSE,fxaa_source); p.value(U::fxaa::RESOLUTION,&[1./w,1./h]);
        }
        if upscale && !direct {
            let image = if fxaa {R::AA} else {R::POST};
            if temporal {
                let write = resolve_steps(&mut p, f, s, image);
                p.step(P::SHARPEN,None); p.sampler(U::sharpen::MAP,write); p.value(U::sharpen::SHARPNESS,&[f[F::SHARPNESS]]);
            } else {
                p.step(if mode == M::BILINEAR {P::BILINEAR} else {P::SPATIAL},None); p.sampler(U::spatial::MAP,image);
                if mode != M::BILINEAR { p.value(U::spatial::INPUT_SIZE,&[w,h]); p.value(U::spatial::OUTPUT_SIZE,&[dimension(f[F::OUTPUT_WIDTH]),dimension(f[F::OUTPUT_HEIGHT])]); }
            }
        }
        let (count, complete) = (p.count, p.complete);
        self.planned(count, complete)
    }
    fn planned(&mut self, count: usize, complete: bool) -> usize {
        self.state[S::STEPS] = count as f64;
        self.state[S::PENDING] = (complete && self.state[S::TEMPORAL] != 0.) as u8 as f64;
        count
    }

    // Upscaler.commit runs only after the entire native chain succeeds. A loss
    // or rejected draw leaves the read bank and previous view unchanged.
    // Every planned draw must have run. Refused program handles and context
    // loss cancel the pending bank even before a host error/event arrives.
    pub fn complete(&mut self, drawn: usize, lost: bool) {
        if lost || drawn == 0 || drawn > post::MAX_STEPS || drawn as f64 != self.state[S::STEPS] {
            self.invalidate(); return;
        }
        self.commit();
    }
    fn commit(&mut self) {
        if self.state[S::PENDING] == 0. { return; }
        self.state[S::READ] = (1-index(self.state[S::READ],1)) as f64;
        let current = matrix(&self.state,S::CURRENT);
        self.state[S::PREVIOUS..S::PREVIOUS+16].copy_from_slice(&current);
        self.state[S::VALID] = 1.;
        self.state[S::FRAME] = (index(self.state[S::FRAME],u32::MAX as usize) as u32).wrapping_add(1) as f64;
        self.state[S::PENDING] = 0.;
    }
    // Publish into fixed storage instead of allocating Stats::values each frame.
    pub fn stats(&mut self, stats: Stats) {
        let out = &mut self.state[S::STATS..];
        out[..5].copy_from_slice(&[stats.world_draws as f64,stats.instance_draws as f64,stats.instances as f64,stats.program_switches as f64,stats.gl_calls as f64]);
        for (i,n) in stats.pass_draws.iter().enumerate() { out[5+i] = *n as f64; }
    }
}

/// Bloom passes a 2005 map may ask for: the steps left beside the extract,
/// composite, FXAA and a temporal upscale in a chain of 12.
pub const HDR_PASSES: usize = 6;

// Upscaler.steps' motion and resolve: the frame's `image` into the history
// bank the read bank is not. The read bank stays immutable until the final
// sharpen has succeeded: resolve writes the other bank, never in place.
// Returns the bank it writes.
fn resolve_steps(p: &mut Planner, f: &[f64], s: &[f64], image: usize) -> usize {
    let (w,h) = (dimension(f[F::INPUT_WIDTH]),dimension(f[F::INPUT_HEIGHT]));
    let read = R::HISTORY0 + index(s[S::READ],1); let write = R::HISTORY0 + 1 - index(s[S::READ],1);
    let (current, previous, still) = reprojection(&matrix(s,S::CURRENT), &matrix(s,S::PREVIOUS), &matrix(s,S::INVERSE_JITTERED));
    // Avoid the intermediate write/read when each input pixel is
    // reconstructed at most once. Upscaling keeps the cheaper
    // shared motion image instead of repeating work per output.
    let reconstruct = w >= dimension(f[F::OUTPUT_WIDTH]) && h >= dimension(f[F::OUTPUT_HEIGHT]);
    if !reconstruct {
        p.step(P::MOTION,Some(R::MOTION)); p.sampler(U::motion::DEPTH_MAP,R::DEPTH); p.sampler(U::motion::VELOCITY_MAP,R::VELOCITY);
        p.value(U::motion::CURRENT_FROM_JITTERED,&current);
        p.value(U::motion::PREVIOUS_FROM_JITTERED,&previous);
        p.value(U::motion::CAMERA_STILL,&[still as u8 as f64]);
    }
    p.step(P::RESOLVE,Some(write)); p.sampler(U::resolve::COLOR_MAP,image); p.sampler(U::resolve::MOTION_MAP,if reconstruct {R::VELOCITY} else {R::MOTION}); p.sampler(U::resolve::HISTORY_MAP,read);
    p.sampler(U::resolve::DEPTH_MAP,R::DEPTH); p.sampler(U::resolve::VELOCITY_MAP,R::VELOCITY);
    p.value(U::resolve::CURRENT_FROM_JITTERED,&current); p.value(U::resolve::PREVIOUS_FROM_JITTERED,&previous);
    p.value(U::resolve::CAMERA_STILL,&[still as u8 as f64]);
    p.value(U::resolve::JITTER,&s[S::JITTER..S::JITTER+2]); p.value(U::resolve::RESET,&[if s[S::VALID] != 0. {0.} else {1.}]);
    let jitter = [s[S::JITTER], s[S::JITTER + 1]];
    p.value(U::resolve::NARROW_WEIGHTS, &temporal_weights(jitter, 2.29));
    p.value(U::resolve::WIDE_WEIGHTS, &temporal_weights(jitter, 1.2));
    write
}

// A 2005 mod's look: the post effects of the Shader Patch settings it ships
// (shaders/post-hud/look-*.frag), in place of the game's bloom and the
// composite. The soft focus copy as the game's chain makes it; the look's
// bloom (the scene's first level, four smaller ones, then back up through
// four, each adding the one below it); the combine (soft focus, speed blur,
// bloom, exposure, grading) into an image of the scene's size; then the last
// pass (sharpening, vignette, dither) and the chain's own anti-aliasing and
// present. Under the temporal upscaler the combine is what it resolves, and
// the last pass reads its history in place of its sharpening.
fn look_steps(f: &[f64], s: &[f64], out: &mut [f64]) -> (usize, bool) {
    let mut p = Planner { f, out, count: 0, at: 0, program: 0, complete: true };
    let temporal = s[S::TEMPORAL] != 0.; let upscale = s[S::UPSCALE] != 0.;
    let blur = f[F::SOFT_FOCUS] != 0. && f[F::BLUR_ENABLED] != 0.;
    let mode = index(f[F::MODE], M::TEMPORAL);
    let aa = index(f[F::AA], A::FAST); let fxaa = !temporal && aa != A::OFF;
    let speed = if f[F::SPEED_ENABLED] != 0. { f[F::SPEED_AMOUNT].clamp(0., 1.) * 0.085 } else { 0. };
    let turn = f[F::SPEED_TURN].clamp(-2., 2.);
    let (w,h) = (dimension(f[F::INPUT_WIDTH]),dimension(f[F::INPUT_HEIGHT]));
    let (ow,oh) = (dimension(f[F::OUTPUT_WIDTH]),dimension(f[F::OUTPUT_HEIGHT]));
    if blur { p.step(P::COPY, Some(R::QUARTER)); p.sampler(U::copy::MAP,R::SCENE); }
    let bloom = f[F::LOOK_BLOOM] != 0.;
    // A threshold (0 or more) is the thresholded bloom, added; none, the blended one.
    let threshold = f[F::LOOK_THRESHOLD];
    let added = threshold >= 0.;
    if bloom {
        const LEVELS: [usize; 5] = [R::LOOK_A, R::LOOK_B, R::LOOK_C, R::LOOK_D, R::LOOK_E];
        const UP: [usize; 4] = [R::LOOK_A2, R::LOOK_B2, R::LOOK_C2, R::LOOK_D2];
        p.step(P::LOOK_DOWN0,Some(R::LOOK_A)); p.sampler(U::look_down0::MAP,R::SCENE);
        p.value(U::look_down0::THRESHOLD,&[if added { threshold } else { -1. }]);
        // The levels halve the window, as the look sizes them at the window's size.
        p.value(U::look_down0::GRID,&[ow,oh]);
        for k in 1..LEVELS.len() { p.step(P::LOOK_DOWN,Some(LEVELS[k])); p.sampler(U::look_down::MAP,LEVELS[k - 1]); }
        // Level k + 1 (scale k of lookLevels) brought up onto level k.
        let mut below = R::LOOK_E;
        for k in (0..UP.len()).rev() {
            p.step(P::LOOK_UP,Some(UP[k])); p.sampler(U::look_up::MAP,below); p.sampler(U::look_up::BASE,LEVELS[k]);
            p.value(U::look_up::SCALE,&f[F::LOOK_LEVELS + 3 * k..][..3]);
            below = UP[k];
        }
    }
    let graded = if temporal { R::POST } else { R::LOOK_GRADED };
    p.step(P::LOOK_COMBINE,Some(graded));
    p.sampler(U::look_combine::MAP,R::SCENE); p.sampler(U::look_combine::BLURRED,R::QUARTER); p.sampler(U::look_combine::BLOOM,R::LOOK_A2);
    p.value(U::look_combine::TABLE,&[f[F::LOOK_TABLE]]);
    p.value(U::look_combine::BLEND,&[if blur { f[F::BLUR_BLEND] } else { 0. }]);
    p.value(U::look_combine::SPEED_BLUR,&[speed]); p.value(U::look_combine::SPEED_TURN,&[turn]);
    p.value(U::look_combine::BLOOM_MODE,&[if !bloom { 0. } else if added { 2. } else { 1. }]);
    p.value(U::look_combine::BLOOM_BLEND,&[f[F::LOOK_BLEND]]);
    p.value(U::look_combine::BLOOM_SCALE,&f[F::LOOK_SCALE..][..3]);
    p.value(U::look_combine::EXPOSURE,&[f[F::LOOK_EXPOSURE]]);
    // The look's sharpening peak (below 0; 0: none).
    let sharpen = f[F::LOOK_SHARPEN];
    let peak = if sharpen >= 0. { -1. / (8. - 3. * sharpen.clamp(0., 1.)) } else { 0. };
    let vignette = [f[F::LOOK_VIGNETTE], f[F::LOOK_VIGNETTE + 1]];
    let vignette_on = vignette.iter().all(|v| v.is_finite()) && vignette[0] != vignette[1];
    // The last pass reads its image texel for texel: straight to the window
    // only when that is the window's size (the temporal history is).
    let canvas = !fxaa && !upscale && w == ow && h == oh;
    let (map, target, upscaler) = if temporal {
        (resolve_steps(&mut p, f, s, R::POST), None, f[F::SHARPNESS])
    } else {
        (R::LOOK_GRADED, if canvas { None } else { Some(R::POST) }, -1.)
    };
    p.step(P::LOOK_FINISH,target); p.sampler(U::look_finish::MAP,map);
    p.value(U::look_finish::CAS_PEAK,&[peak]); p.value(U::look_finish::UPSCALER_SHARPNESS,&[upscaler]);
    p.value(U::look_finish::VIGNETTE,&vignette); p.value(U::look_finish::VIGNETTE_ON,&[vignette_on as u8 as f64]);
    if !temporal {
        if fxaa {
            p.step(if aa == A::FAST {P::FXAA_FAST} else {P::FXAA}, if upscale {Some(R::AA)} else {None});
            p.value(U::fxaa::PROJECTION_MATRIX,&PROJECTION); p.value(U::fxaa::MODEL_VIEW_MATRIX,&IDENTITY);
            p.sampler(U::fxaa::T_DIFFUSE,R::POST); p.value(U::fxaa::RESOLUTION,&[1./w,1./h]);
        }
        // The present: the chain's upscale, or, for a scene larger than the
        // window, the spatial present's averaging (smaller, without an
        // upscale: stretched as the composite would).
        let present = if upscale { Some(mode == M::BILINEAR) } else if !fxaa && !canvas { Some(w <= ow && h <= oh) } else { None };
        if let Some(bilinear) = present {
            p.step(if bilinear {P::BILINEAR} else {P::SPATIAL},None); p.sampler(U::spatial::MAP,if fxaa {R::AA} else {R::POST});
            if !bilinear { p.value(U::spatial::INPUT_SIZE,&[w,h]); p.value(U::spatial::OUTPUT_SIZE,&[ow,oh]); }
        }
    }
    (p.count, p.complete)
}

// The 2005 game's bloom: the scene's bright texels into the bloom target,
// then passes back and forth between it and the scratch target, each four
// diagonal taps (pass i + 0.5 texels of what it reads away), weighted
// 0.25 + (most - 1) * i / passes. Returns where the last pass wrote.
fn hdr_steps(p: &mut Planner, f: &[f64]) -> usize {
    p.step(P::HDR_EXTRACT,Some(R::BLOOM)); p.sampler(U::hdr_extract::MAP,R::SCENE);
    p.value(U::hdr_extract::THRESHOLD,&[f[F::HDR_THRESHOLD]]);
    let asked = if f[F::HDR_PASSES].is_finite() { f[F::HDR_PASSES].max(0.).floor() } else { 0. };
    let (mut from, mut to) = (R::BLOOM, R::SCRATCH);
    for i in 0..(asked as usize).min(HDR_PASSES) {
        let (offset, weight) = (i as f64 + 0.5, 0.25 + (f[F::HDR_WEIGHT] - 1.) * i as f64 / asked);
        p.step(P::HDR_BLUR,Some(to)); p.sampler(U::hdr_blur::MAP,from);
        p.value(U::hdr_blur::OFFSET,&[offset / p.width(from), offset / p.height(from)]);
        p.value(U::hdr_blur::WEIGHT,&[weight]);
        std::mem::swap(&mut from, &mut to);
    }
    from
}

// World-space homogeneous division cancels when the next projection divides
// by w. Compose the camera transforms once instead of at every sampled pixel.
fn reprojection(current: &math::Mat4, previous: &math::Mat4, inverse: &math::Mat4) -> (math::Mat4, math::Mat4, bool) {
    (math::mul(current, inverse), math::mul(previous, inverse), current == previous)
}

fn temporal_weights(jitter: [f64; 2], kernel: f64) -> [f64; 9] {
    std::array::from_fn(|i| {
        let x = (i / 3) as f64 - 1. - jitter[0];
        let y = (i % 3) as f64 - 1. - jitter[1];
        (-kernel * (x * x + y * y)).exp()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn temporal_resize_retains_history_and_uses_shared_motion_only_for_upscaling() {
        let mut chain = PostChain::default();
        chain.input[F::MODE] = M::TEMPORAL as f64;
        chain.input[F::OUTPUT_WIDTH] = 1280.; chain.input[F::OUTPUT_HEIGHT] = 720.;
        for program in 0..P::COUNT { chain.input[F::PROGRAMS + program] = program as f64; }
        let mut steps = vec![0.; post::MAX_STEPS * post::STEP];
        for (width, height, motion) in [(1280., 720., false), (640., 360., true), (1920., 1080., false)] {
            chain.input[F::INPUT_WIDTH] = width; chain.input[F::INPUT_HEIGHT] = height;
            chain.begin();
            let bank = chain.state[S::READ];
            let count = chain.plan(&mut steps);
            let rows = &steps[..count * post::STEP];
            assert_eq!(rows.chunks_exact(post::STEP).any(|s| s[post::STEP_PROGRAM] == P::MOTION as f64), motion);
            let resolve = rows.chunks_exact(post::STEP).find(|s| s[post::STEP_PROGRAM] == P::RESOLVE as f64).unwrap();
            assert!(resolve[post::STEP_UNIFORMS] as usize <= post::MAX_UNIFORMS);
            chain.complete(count, false);
            assert_ne!(chain.state[S::READ], bank);
            assert_eq!(chain.state[S::VALID], 1.);
        }
    }
    #[test]
    fn composed_reprojection_preserves_perspective_motion() {
        let uniforms = crate::programs::spec("post-hud/motion").unwrap().uniforms;
        assert_eq!(uniforms[U::motion::CURRENT_FROM_JITTERED], ("currentFromJittered", 16));
        assert_eq!(uniforms[U::motion::PREVIOUS_FROM_JITTERED], ("previousFromJittered", 16));
        assert_eq!(uniforms[U::motion::CAMERA_STILL], ("cameraStill", 1));
        let mut projection = Matrix4::default();
        projection.make_perspective(-0.6,0.6,0.4,-0.4,0.5,300.,three::CoordinateSystem::WebGL);
        let mut view = IDENTITY; view[12]=2.5; view[13]=-1.; view[14]=-10.;
        let current = math::mul(&projection.elements,&view);
        view[12]=2.; view[14]=-9.;
        let previous = math::mul(&projection.elements,&view);
        let mut shifted=current; shifted[8]-=0.001;
        let mut inverse=Matrix4{elements:shifted};inverse.invert();
        let (now,then,still)=reprojection(&current,&previous,&inverse.elements);
        assert!(!still);
        for clip in [[-0.3,0.2,0.6,1.],[0.,0.,1.,1.]] {
            let mut world=math::transform4(&inverse.elements,clip);let w=world[3];
            for value in &mut world {*value/=w;}
            for (a,b) in [(math::transform4(&current,world),math::transform4(&now,clip)),(math::transform4(&previous,world),math::transform4(&then,clip))] {
                for i in 0..2 {assert!((a[i]/a[3]-b[i]/b[3]).abs()<1e-11);}
            }
        }
        assert!(reprojection(&current,&current,&inverse.elements).2);
    }
    #[test]
    fn the_2005_games_own_five_bloom_passes_fit_the_chain_with_its_other_steps() {
        // A map without its own bloom takes the game's 5 passes: with the other steps a
        // frame can ask for, the plan still fits the chain and every step has a name.
        let mut chain = PostChain::default();
        chain.input[F::MODE] = M::SPATIAL as f64;
        for (key, value) in [(F::INPUT_WIDTH, 640.), (F::INPUT_HEIGHT, 360.), (F::OUTPUT_WIDTH, 1280.), (F::OUTPUT_HEIGHT, 720.)] {
            chain.input[key] = value;
        }
        for program in 0..P::COUNT { chain.input[F::PROGRAMS + program] = 100. + program as f64; }
        for (slot, size) in [(R::SCENE, [640., 360.]), (R::BLOOM, [160., 90.]), (R::SCRATCH, [160., 90.])] {
            chain.input[F::RESOURCES + slot * R::STRIDE..][..R::STRIDE].copy_from_slice(&[10. + slot as f64, 20. + slot as f64, size[0], size[1]]);
        }
        chain.input[F::BLOOM] = 1.;
        chain.input[F::HDR] = 1.;
        chain.input[F::HDR_THRESHOLD] = 0.5;
        chain.input[F::HDR_FACTOR] = 1.;
        chain.input[F::HDR_PASSES] = 5.;
        chain.input[F::HDR_WEIGHT] = 1.2;
        let mut steps = vec![0.; post::MAX_STEPS * post::STEP];
        chain.begin();
        let count = chain.plan(&mut steps);
        assert!((8..=post::MAX_STEPS).contains(&count), "{count} steps");
        let programs: Vec<f64> = steps[..count * post::STEP].as_chunks::<{ post::STEP }>().0.iter().map(|r| r[post::STEP_PROGRAM] - 100.).collect();
        assert_eq!(programs.iter().filter(|p| **p == P::HDR_BLUR as f64).count(), 5);
        // Every step the chain can hold has a name (a ninth step once had none).
        for step in 0..post::MAX_STEPS {
            assert_eq!(post::step_name(step), format!("post step {step}"));
        }
    }
    #[test]
    fn a_supersampled_scene_goes_straight_to_the_window_through_the_averaging_composite() {
        // Above the window's size no present needs an input-sized image
        // between the scene and the window: the composite draws the window
        // itself (its read averages what each window pixel covers). Below
        // it, spatial and bilinear keep their upscale step.
        for (mode, input, upscaled) in [
            (M::SPATIAL, [3840., 2108.], false), (M::BILINEAR, [3840., 2108.], false), (M::OFF, [3840., 2108.], false),
            (M::SPATIAL, [1920., 1054.], true), (M::BILINEAR, [1920., 1054.], true),
        ] {
            let mut chain = PostChain::default();
            chain.input[F::MODE] = mode as f64;
            for (key, value) in [(F::INPUT_WIDTH, input[0]), (F::INPUT_HEIGHT, input[1]), (F::OUTPUT_WIDTH, 2560.), (F::OUTPUT_HEIGHT, 1405.)] {
                chain.input[key] = value;
            }
            for program in 0..P::COUNT { chain.input[F::PROGRAMS + program] = 100. + program as f64; }
            for (slot, size) in [(R::SCENE, input), (R::POST, input), (R::BLOOM, [640., 352.]), (R::SCRATCH, [640., 352.])] {
                chain.input[F::RESOURCES + slot * R::STRIDE..][..R::STRIDE].copy_from_slice(&[10. + slot as f64, 20. + slot as f64, size[0], size[1]]);
            }
            chain.input[F::BLOOM] = 1.;
            let mut steps = vec![0.; post::MAX_STEPS * post::STEP];
            chain.begin();
            let count = chain.plan(&mut steps);
            let rows: Vec<&[f64]> = steps[..count * post::STEP].as_chunks::<{ post::STEP }>().0.iter().map(|r| r.as_slice()).collect();
            let composite = rows.iter().find(|r| r[post::STEP_PROGRAM] == 100. + P::COMPOSITE as f64).unwrap();
            let present = rows.iter().any(|r| r[post::STEP_PROGRAM] == 100. + P::SPATIAL as f64 || r[post::STEP_PROGRAM] == 100. + P::BILINEAR as f64);
            assert_eq!(present, upscaled, "mode {mode} input {input:?}");
            assert_eq!(composite[post::STEP_TARGET] == post::TARGET_CANVAS, !upscaled, "mode {mode} input {input:?}");
        }
    }
    #[test]
    fn a_2005_bloom_plans_the_games_passes_in_place_of_the_2004_bloom() {
        let mut chain = PostChain::default();
        chain.input[F::MODE] = M::OFF as f64;
        for (key, value) in [(F::INPUT_WIDTH, 800.), (F::INPUT_HEIGHT, 400.), (F::OUTPUT_WIDTH, 800.), (F::OUTPUT_HEIGHT, 400.)] {
            chain.input[key] = value;
        }
        for program in 0..P::COUNT { chain.input[F::PROGRAMS + program] = 100. + program as f64; }
        for (slot, size) in [(R::SCENE, [800., 400.]), (R::BLOOM, [200., 100.]), (R::SCRATCH, [200., 100.])] {
            chain.input[F::RESOURCES + slot * R::STRIDE..][..R::STRIDE].copy_from_slice(&[10. + slot as f64, 20. + slot as f64, size[0], size[1]]);
        }
        chain.input[F::BLOOM] = 1.;
        chain.input[F::HDR] = 1.;
        chain.input[F::HDR_THRESHOLD] = 0.6;
        chain.input[F::HDR_FACTOR] = 1.5;
        chain.input[F::HDR_PASSES] = 3.;
        chain.input[F::HDR_WEIGHT] = 1.3;
        let mut steps = vec![0.; post::MAX_STEPS * post::STEP];
        chain.begin();
        let count = chain.plan(&mut steps);
        let rows: Vec<&[f64]> = steps[..count * post::STEP].as_chunks::<{ post::STEP }>().0.iter().map(|r| r.as_slice()).collect();
        let uniform = |row: &[f64], slot: usize| row[post::STEP_FIRST + slot * post::UNIFORM + 2..][..2].to_vec();
        let programs: Vec<f64> = rows.iter().map(|r| r[post::STEP_PROGRAM] - 100.).collect();
        let (x, b, c) = (P::HDR_EXTRACT as f64, P::HDR_BLUR as f64, P::COMPOSITE as f64);
        assert_eq!(programs, vec![x, b, b, b, c]);
        assert_eq!(uniform(rows[0], U::hdr_extract::THRESHOLD)[0], 0.6);
        // Back and forth between the two targets, ending in the scratch one.
        let targets: Vec<f64> = rows[..4].iter().map(|r| r[post::STEP_TARGET]).collect();
        assert_eq!(targets, vec![20. + R::BLOOM as f64, 20. + R::SCRATCH as f64, 20. + R::BLOOM as f64, 20. + R::SCRATCH as f64]);
        for (i, row) in rows[1..4].iter().enumerate() {
            let offset = i as f64 + 0.5;
            assert_eq!(uniform(row, U::hdr_blur::OFFSET), vec![offset / 200., offset / 100.]);
            assert!((uniform(row, U::hdr_blur::WEIGHT)[0] - (0.25 + 0.3 * i as f64 / 3.)).abs() < 1e-12);
        }
        assert_eq!(uniform(rows[4], U::composite::GLOW)[0], 10. + R::SCRATCH as f64);
        assert_eq!(uniform(rows[4], U::composite::BLOOM_STRENGTH)[0], 0.);
        assert_eq!(uniform(rows[4], U::composite::GLOW_ADD)[0], 1.5);
        let over = chain.plan_bloom_overlay(&mut steps);
        assert_eq!(over, 5);
        let add = &steps[(over - 1) * post::STEP..over * post::STEP];
        assert_eq!(add[post::STEP_TARGET], post::TARGET_CANVAS);
        assert_eq!(uniform(add, U::hdr_blur::MAP)[0], 10. + R::SCRATCH as f64);
        assert_eq!(uniform(add, U::hdr_blur::OFFSET), [0., 0.]);
        assert_eq!(uniform(add, U::hdr_blur::WEIGHT)[0] * 4., chain.input[F::HDR_FACTOR]);
        // Without the 2005 fact the 2004 bloom plans as before.
        chain.input[F::HDR] = 0.;
        let count = chain.plan(&mut steps);
        let programs: Vec<f64> = steps[..count * post::STEP].as_chunks::<{ post::STEP }>().0.iter().map(|r| r[post::STEP_PROGRAM] - 100.).collect();
        assert_eq!(programs, vec![P::EXTRACT as f64, P::BLUR as f64, P::BLUR as f64, c]);
        let last = &steps[3 * post::STEP..4 * post::STEP];
        assert_eq!(uniform(last, U::composite::BLOOM_STRENGTH)[0], 0.65);
        assert_eq!(uniform(last, U::composite::GLOW_ADD)[0], 0.);
    }
    // A chain with a mod's look: programs 100 + their index, resources'
    // textures 10 + slot and targets 20 + slot, all of the input's size.
    fn look_chain(mode: usize, input: [f64; 2], output: [f64; 2]) -> PostChain {
        let mut chain = PostChain::default();
        chain.input[F::MODE] = mode as f64;
        for (key, value) in [(F::INPUT_WIDTH, input[0]), (F::INPUT_HEIGHT, input[1]), (F::OUTPUT_WIDTH, output[0]), (F::OUTPUT_HEIGHT, output[1]), (F::CANVAS_WIDTH, output[0]), (F::CANVAS_HEIGHT, output[1])] {
            chain.input[key] = value;
        }
        for program in 0..P::COUNT { chain.input[F::PROGRAMS + program] = 100. + program as f64; }
        for slot in 0..R::COUNT {
            chain.input[F::RESOURCES + slot * R::STRIDE..][..R::STRIDE].copy_from_slice(&[10. + slot as f64, 20. + slot as f64, input[0], input[1]]);
        }
        // The game's own bloom is asked for too: the look takes its place.
        chain.input[F::BLOOM] = 1.; chain.input[F::HDR] = 1.; chain.input[F::HDR_PASSES] = 5.;
        chain.input[F::LOOK] = 1.; chain.input[F::LOOK_BLOOM] = 1.; chain.input[F::LOOK_THRESHOLD] = -1.;
        chain.input[F::LOOK_BLEND] = 0.05;
        chain.input[F::LOOK_SCALE..F::LOOK_SCALE + 3].copy_from_slice(&[0.5, 0.6, 0.7]);
        for (i, v) in chain.input[F::LOOK_LEVELS..F::LOOK_LEVELS + 12].iter_mut().enumerate() { *v = 1. + i as f64; }
        chain.input[F::LOOK_EXPOSURE] = 1.25; chain.input[F::LOOK_TABLE] = 77.;
        chain.input[F::LOOK_VIGNETTE..F::LOOK_VIGNETTE + 2].copy_from_slice(&[0.3, 0.9]);
        chain.input[F::LOOK_SHARPEN] = -1.;
        chain
    }
    fn planned(chain: &mut PostChain) -> Vec<Vec<f64>> {
        let mut steps = vec![0.; post::MAX_STEPS * post::STEP];
        chain.begin();
        let count = chain.plan(&mut steps);
        steps[..count * post::STEP].as_chunks::<{ post::STEP }>().0.iter().map(|r| r.to_vec()).collect()
    }
    fn uniform(row: &[f64], slot: usize, n: usize) -> Vec<f64> { row[post::STEP_FIRST + slot * post::UNIFORM + 2..][..n].to_vec() }
    fn programs(rows: &[Vec<f64>]) -> Vec<usize> { rows.iter().map(|r| (r[post::STEP_PROGRAM] - 100.) as usize).collect() }
    #[test]
    fn picture_controls_only_reach_the_last_scene_pass() {
        let output = [800., 400.];
        let mut seen = std::collections::BTreeSet::new();
        for mode in [M::OFF, M::BILINEAR, M::SPATIAL, M::TEMPORAL] {
            for aa in [A::OFF, A::FAST, A::FXAA] {
                for input in [[400., 200.], output, [1600., 800.]] {
                    for (look, bloom) in [(0., 0.), (0., 1.), (1., 1.)] {
                        let mut chain = look_chain(mode, input, output);
                        chain.input[F::LOOK] = look;
                        chain.input[F::BLOOM] = bloom;
                        chain.input[F::AA] = aa as f64;
                        let mut expected = planned(&mut chain);
                        chain.set_picture(1.5, 0.5);
                        let tint = [0.2, 0.5, 0.8, 0.7];
                        assert!(chain.fold_underwater_tint(Some(tint)));
                        let rows = planned(&mut chain);
                        let last = expected.last_mut().unwrap();
                        assert_eq!(last[post::STEP_TARGET], post::TARGET_CANVAS);
                        let kind = (last[post::STEP_PROGRAM] - 100.) as usize;
                        seen.insert(kind);
                        // No extra pass, no change to any input to the final
                        // pass, including the mod's look and temporal banks.
                        let slot = last[post::STEP_UNIFORMS] as usize - 1;
                        let at = post::STEP_FIRST + slot * post::UNIFORM;
                        let water = at - post::UNIFORM;
                        assert_eq!(last[water..water + 6], [(slot - 1) as f64, 4., 0., 0., 0., 0.]);
                        last[water + 2..water + 6].copy_from_slice(&tint);
                        assert_eq!(last[at..at + 4], [slot as f64, 2., 0., 0.]);
                        last[at + 2..at + 4].copy_from_slice(&[0.75, 0.375]);
                        assert_eq!(rows, expected);
                    }
                }
            }
        }
        assert_eq!(seen, [P::COMPOSITE, P::FXAA, P::FXAA_FAST, P::BILINEAR, P::SPATIAL,
            P::SHARPEN, P::LOOK_FINISH].into_iter().collect());
    }

    #[test]
    fn picture_changes_leave_valid_history_in_place_and_reset_exactly() {
        let mut chain = look_chain(M::TEMPORAL, [400., 200.], [800., 400.]);
        for at in [F::WORLD, F::PROJECTION, F::VIEW] {
            chain.input[at..at + 16].copy_from_slice(&IDENTITY);
        }
        assert_eq!(chain.scene_grade(), [0.; 2]);
        let count = planned(&mut chain).len();
        chain.complete(count, false);
        for (brightness, contrast, grade) in [
            (0., 3., [0.75, -0.125]),
            (1., 1., [0.; 2]),
            (f64::NAN, f64::INFINITY, [0.; 2]),
        ] {
            let state = chain.state;
            chain.set_picture(brightness, contrast);
            assert_eq!(chain.scene_grade(), grade);
            assert_eq!(chain.state, state);
            let rows = planned(&mut chain);
            let resolve = &rows[rows.len() - 2];
            assert_eq!(uniform(resolve, U::resolve::RESET, 1), [0.]);
            chain.complete(rows.len(), false);
        }
    }

    #[test]
    fn a_mods_look_plans_its_bloom_combine_and_last_pass_in_place_of_the_games() {
        let mut chain = look_chain(M::OFF, [800., 400.], [800., 400.]);
        let rows = planned(&mut chain);
        let (down, up) = (P::LOOK_DOWN, P::LOOK_UP);
        assert_eq!(programs(&rows), vec![P::LOOK_DOWN0, down, down, down, down, up, up, up, up, P::LOOK_COMBINE, P::LOOK_FINISH]);
        let targets: Vec<f64> = rows.iter().map(|r| r[post::STEP_TARGET] - 20.).collect();
        let expected = [R::LOOK_A, R::LOOK_B, R::LOOK_C, R::LOOK_D, R::LOOK_E, R::LOOK_D2, R::LOOK_C2, R::LOOK_B2, R::LOOK_A2, R::LOOK_GRADED];
        assert_eq!(targets[..10].to_vec(), expected.map(|r| r as f64).to_vec());
        assert_eq!(rows[10][post::STEP_TARGET], post::TARGET_CANVAS);
        // Each level reads the one above it; on the way up, the level below at its scale.
        assert_eq!(uniform(&rows[0], U::look_down0::MAP, 1)[0] - 10., R::SCENE as f64);
        assert_eq!(uniform(&rows[0], U::look_down0::THRESHOLD, 1), [-1.]);
        assert_eq!(uniform(&rows[0], U::look_down0::GRID, 2), [800., 400.]);
        assert_eq!(uniform(&rows[4], U::look_down::MAP, 1)[0] - 10., R::LOOK_D as f64);
        assert_eq!((uniform(&rows[5], U::look_up::MAP, 1)[0] - 10., uniform(&rows[5], U::look_up::BASE, 1)[0] - 10.), (R::LOOK_E as f64, R::LOOK_D as f64));
        assert_eq!(uniform(&rows[5], U::look_up::SCALE, 3), [10., 11., 12.]);
        assert_eq!((uniform(&rows[8], U::look_up::MAP, 1)[0] - 10., uniform(&rows[8], U::look_up::BASE, 1)[0] - 10.), (R::LOOK_B2 as f64, R::LOOK_A as f64));
        assert_eq!(uniform(&rows[8], U::look_up::SCALE, 3), [1., 2., 3.]);
        let combine = &rows[9];
        assert_eq!(uniform(combine, U::look_combine::BLOOM, 1)[0] - 10., R::LOOK_A2 as f64);
        assert_eq!(uniform(combine, U::look_combine::TABLE, 1), [77.]);
        assert_eq!(uniform(combine, U::look_combine::BLOOM_MODE, 1), [1.]);
        assert_eq!(uniform(combine, U::look_combine::BLOOM_BLEND, 1), [0.05]);
        assert_eq!(uniform(combine, U::look_combine::BLOOM_SCALE, 3), [0.5, 0.6, 0.7]);
        assert_eq!(uniform(combine, U::look_combine::EXPOSURE, 1), [1.25]);
        let finish = &rows[10];
        assert_eq!(uniform(finish, U::look_finish::MAP, 1)[0] - 10., R::LOOK_GRADED as f64);
        assert_eq!(uniform(finish, U::look_finish::CAS_PEAK, 1), [0.]);
        assert_eq!(uniform(finish, U::look_finish::UPSCALER_SHARPNESS, 1), [-1.]);
        assert_eq!(uniform(finish, U::look_finish::VIGNETTE, 2), [0.3, 0.9]);
        assert_eq!(uniform(finish, U::look_finish::VIGNETTE_ON, 1), [1.]);
        // The thresholded bloom, added; the look's sharpening; no vignette.
        chain.input[F::LOOK_THRESHOLD] = 0.8; chain.input[F::LOOK_SHARPEN] = 0.5;
        chain.input[F::LOOK_VIGNETTE..F::LOOK_VIGNETTE + 2].copy_from_slice(&[0., 0.]);
        let rows = planned(&mut chain);
        assert_eq!(uniform(&rows[0], U::look_down0::THRESHOLD, 1), [0.8]);
        assert_eq!(uniform(&rows[9], U::look_combine::BLOOM_MODE, 1), [2.]);
        assert_eq!(uniform(&rows[10], U::look_finish::CAS_PEAK, 1), [-1. / 6.5]);
        assert_eq!(uniform(&rows[10], U::look_finish::VIGNETTE_ON, 1), [0.]);
        // Without its bloom: the combine and the last pass.
        chain.input[F::LOOK_BLOOM] = 0.;
        let rows = planned(&mut chain);
        assert_eq!(programs(&rows), vec![P::LOOK_COMBINE, P::LOOK_FINISH]);
        assert_eq!(uniform(&rows[0], U::look_combine::BLOOM_MODE, 1), [0.]);
    }
    #[test]
    fn a_mods_look_keeps_the_chains_anti_aliasing_and_present() {
        // The longest: soft focus, the bloom, FXAA and a spatial upscale.
        let mut chain = look_chain(M::SPATIAL, [640., 360.], [1280., 720.]);
        chain.input[F::SOFT_FOCUS] = 1.; chain.input[F::BLUR_ENABLED] = 1.; chain.input[F::BLUR_BLEND] = 0.4;
        chain.input[F::AA] = A::FXAA as f64;
        let rows = planned(&mut chain);
        assert!(rows.len() <= post::MAX_STEPS);
        let tail: Vec<usize> = programs(&rows)[rows.len() - 4..].to_vec();
        assert_eq!(programs(&rows)[0], P::COPY);
        assert_eq!(tail, vec![P::LOOK_COMBINE, P::LOOK_FINISH, P::FXAA, P::SPATIAL]);
        assert_eq!(uniform(&rows[rows.len() - 4], U::look_combine::BLEND, 1), [0.4]);
        let finish = &rows[rows.len() - 3];
        assert_eq!(finish[post::STEP_TARGET] - 20., R::POST as f64);
        assert_eq!(uniform(&rows[rows.len() - 2], U::fxaa::T_DIFFUSE, 1)[0] - 10., R::POST as f64);
        assert_eq!(rows[rows.len() - 2][post::STEP_TARGET] - 20., R::AA as f64);
        assert_eq!(uniform(&rows[rows.len() - 1], U::spatial::MAP, 1)[0] - 10., R::AA as f64);
        // A scene larger than the window: the spatial present averages it.
        let mut chain = look_chain(M::SPATIAL, [1600., 800.], [800., 400.]);
        let rows = planned(&mut chain);
        let tail: Vec<usize> = programs(&rows)[rows.len() - 2..].to_vec();
        assert_eq!(tail, vec![P::LOOK_FINISH, P::SPATIAL]);
        assert_eq!(uniform(&rows[rows.len() - 1], U::spatial::INPUT_SIZE, 2), [1600., 800.]);
        // Its bloom reads it as the window's size.
        assert_eq!((programs(&rows)[0], uniform(&rows[0], U::look_down0::GRID, 2)), (P::LOOK_DOWN0, vec![800., 400.]));
        // Smaller without an upscale: stretched.
        let mut chain = look_chain(M::OFF, [400., 200.], [800., 400.]);
        let rows = planned(&mut chain);
        assert_eq!(*programs(&rows).last().unwrap(), P::BILINEAR);
        assert_eq!(uniform(&rows[rows.len() - 1], U::spatial::MAP, 1)[0] - 10., R::POST as f64);
    }
    #[test]
    fn under_the_temporal_upscaler_a_mods_look_is_resolved_then_finished_from_the_history() {
        let mut chain = look_chain(M::TEMPORAL, [640., 360.], [1280., 720.]);
        chain.input[F::SHARPNESS] = 0.3;
        let bank = chain.state[S::READ];
        let rows = planned(&mut chain);
        assert!(rows.len() <= post::MAX_STEPS);
        let tail: Vec<usize> = programs(&rows)[rows.len() - 4..].to_vec();
        assert_eq!(tail, vec![P::LOOK_COMBINE, P::MOTION, P::RESOLVE, P::LOOK_FINISH]);
        assert_eq!(rows[rows.len() - 4][post::STEP_TARGET] - 20., R::POST as f64);
        assert_eq!(uniform(&rows[rows.len() - 2], U::resolve::COLOR_MAP, 1)[0] - 10., R::POST as f64);
        let finish = &rows[rows.len() - 1];
        let write = R::HISTORY0 + 1 - bank as usize;
        assert_eq!(uniform(finish, U::look_finish::MAP, 1)[0] - 10., write as f64);
        assert_eq!(finish[post::STEP_TARGET], post::TARGET_CANVAS);
        // No sharpening of its own: the upscaler's.
        assert_eq!(uniform(finish, U::look_finish::UPSCALER_SHARPNESS, 1), [0.3]);
        chain.complete(rows.len(), false);
        assert_ne!(chain.state[S::READ], bank);
    }
    #[test]
    fn temporal_kernel_uses_the_shader_column_order_and_jitter() {
        let weights = temporal_weights([0.25, -0.125], 2.29);
        // Right and top neighbours have different weights for this jitter.
        assert!((weights[7] - (-2.29_f64 * 0.578125).exp()).abs() < 1e-12);
        assert!((weights[5] - (-2.29_f64 * 1.328125).exp()).abs() < 1e-12);
        assert_eq!(temporal_weights([0., 0.], 2.29)[4], 1.);
    }
}

struct Planner<'a> { f: &'a [f64], out: &'a mut [f64], count: usize, at: usize, program: usize, complete: bool }
impl Planner<'_> {
    fn resource(&self,r: usize,field: usize) -> f64 { self.f[F::RESOURCES+r*R::STRIDE+field] }
    fn width(&self,r: usize) -> f64 { dimension(self.resource(r,R::WIDTH)) }
    fn height(&self,r: usize) -> f64 { dimension(self.resource(r,R::HEIGHT)) }
    fn step(&mut self, program: usize, target: Option<usize>) {
        // A short host view clips whole steps, never a uniform or index. The
        // normal owner reserves the maximum steps before play begins.
        if self.count >= post::MAX_STEPS || (self.count+1)*post::STEP > self.out.len() { self.complete = false; return; }
        self.at = self.count * post::STEP; self.count += 1;
        let o = self.at;
        self.out[o+post::STEP_PROGRAM] = self.f[F::PROGRAMS+program];
        self.out[o+post::STEP_TARGET] = target.map_or(post::TARGET_CANVAS,|r|self.resource(r,R::TARGET));
        self.out[o+post::STEP_WIDTH] = target.map_or(dimension(self.f[F::CANVAS_WIDTH]),|r|self.width(r));
        self.out[o+post::STEP_HEIGHT] = target.map_or(dimension(self.f[F::CANVAS_HEIGHT]),|r|self.height(r));
        self.out[o+post::STEP_UNIFORMS] = layout::TYPES[program].len() as f64;
        // Keep the small program kind outside the step record's GPU id. Its
        // declared uniform types come from the same generated shader layout.
        self.program = program;
        // A program can present directly or feed another pass. Explicitly
        // clear its cached grade whenever it switches to an intermediate.
        let (tint, grade) = match program {
            P::COMPOSITE => (U::composite::UNDERWATER_TINT, U::composite::SCENE_GRADE),
            P::FXAA => (U::fxaa::UNDERWATER_TINT, U::fxaa::SCENE_GRADE),
            P::FXAA_FAST => (U::fxaa_fast::UNDERWATER_TINT, U::fxaa_fast::SCENE_GRADE),
            P::BILINEAR => (U::bilinear::UNDERWATER_TINT, U::bilinear::SCENE_GRADE),
            P::SPATIAL => (U::spatial::UNDERWATER_TINT, U::spatial::SCENE_GRADE),
            P::SHARPEN => (U::sharpen::UNDERWATER_TINT, U::sharpen::SCENE_GRADE),
            P::LOOK_FINISH => (U::look_finish::UNDERWATER_TINT, U::look_finish::SCENE_GRADE),
            _ => return,
        };
        if target.is_none() {
            self.value(tint, &self.f[F::UNDERWATER_TINT..][..4]);
            self.value(grade, &self.f[F::SCENE_GRADE..][..2]);
        } else {
            self.value(tint, &[0.; 4]);
            self.value(grade, &[0.; 2]);
        }
    }
    fn value(&mut self,slot: usize,values: &[f64]) {
        if !self.complete { return; }
        let at = self.at+post::STEP_FIRST+slot*post::UNIFORM;
        if at+post::UNIFORM > self.out.len() || slot >= post::MAX_UNIFORMS { self.complete = false; return; }
        // Values stay f64 through the boundary; post.rs performs the same
        // final f32 conversion as its prepacked shader-input callers.
        self.out[at] = slot as f64; self.out[at+1] = layout::TYPES[self.program][slot] as f64;
        self.out[at+2..at+2+values.len()].copy_from_slice(values);
    }
    fn sampler(&mut self,slot: usize,r: usize) { self.value(slot,&[self.resource(r,R::TEXTURE)]); }
}
