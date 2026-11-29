//! Long-frame log, off unless `BFE_HITCH_MS=N` is set: for every battle frame whose work takes longer than N
//! milliseconds, one stderr line naming where the time went (the renderer's profile sections, the battle's
//! stages, the shader programs built and the textures made in that frame). Ordinary play pays one relaxed atomic
//! load per marked stage.
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

/// Threshold in microseconds; 0 means off.
static THRESHOLD_US: AtomicU32 = AtomicU32::new(0);
const SLOTS: usize = 64;

struct Frame {
    labels: [&'static str; SLOTS],
    ms: [f32; SLOTS],
    counts: [u32; SLOTS],
    used: usize,
}

impl Frame {
    const fn new() -> Self { Self { labels: [""; SLOTS], ms: [0.; SLOTS], counts: [0; SLOTS], used: 0 } }
    fn add(&mut self, label: &'static str, ms: f32, count: u32) {
        let slot = match self.labels[..self.used].iter().position(|l| *l == label) {
            Some(slot) => slot,
            None if self.used < SLOTS => {
                self.labels[self.used] = label;
                self.ms[self.used] = 0.;
                self.counts[self.used] = 0;
                self.used += 1;
                self.used - 1
            }
            None => return,
        };
        self.ms[slot] += ms;
        self.counts[slot] = self.counts[slot].saturating_add(count);
    }
}

thread_local! { static FRAME: RefCell<Frame> = const { RefCell::new(Frame::new()) }; }

/// Reads `BFE_HITCH_MS` once; a missing, unparsable or non-positive value leaves the log off.
pub fn init_from_env() {
    let ms = std::env::var("BFE_HITCH_MS").ok().and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(0.);
    if ms.is_finite() && ms > 0. {
        THRESHOLD_US.store((ms * 1000.).min(1.0e9) as u32, Ordering::Relaxed);
        eprintln!("hitch log: frames over {ms} ms");
    }
}

#[inline]
pub fn on() -> bool { THRESHOLD_US.load(Ordering::Relaxed) != 0 }

/// Adds `ms` of wall time to `label` in the current frame.
pub fn add(label: &'static str, ms: f64) {
    if on() { FRAME.with(|f| f.borrow_mut().add(label, ms as f32, 1)); }
}

/// Times a stage from now until the guard drops.
pub struct Span { label: &'static str, start: Option<Instant> }
#[must_use]
pub fn span(label: &'static str) -> Span { Span { label, start: on().then(Instant::now) } }
impl Drop for Span {
    fn drop(&mut self) {
        if let Some(start) = self.start { add(self.label, start.elapsed().as_secs_f64() * 1000.); }
    }
}

/// Ends the frame: prints its stages when its work (`work_ms`, from the start of the frame's step to after its
/// swap) or the interval before it ran over the threshold, then clears the record. `tag` names the frame.
pub fn end_frame(work_ms: f64, interval_ms: f64, tag: std::fmt::Arguments<'_>) {
    let threshold = THRESHOLD_US.load(Ordering::Relaxed);
    if threshold == 0 { return; }
    let limit = f64::from(threshold) / 1000.;
    FRAME.with(|f| {
        let mut f = f.borrow_mut();
        if work_ms > limit || interval_ms > limit {
            let mut order: [usize; SLOTS] = [0; SLOTS];
            for (i, o) in order.iter_mut().enumerate() { *o = i; }
            let used = f.used;
            order[..used].sort_by(|a, b| f.ms[*b].total_cmp(&f.ms[*a]));
            let mut line = format!("hitch: {tag} work={work_ms:.1} interval={interval_ms:.1} |");
            for &i in &order[..used] {
                if f.ms[i] < 0.5 && f.counts[i] <= 1 { continue; }
                line.push_str(&format!(" {}={:.1}", f.labels[i], f.ms[i]));
                if f.counts[i] > 1 { line.push_str(&format!("x{}", f.counts[i])); }
            }
            eprintln!("{line}");
        }
        f.used = 0;
    });
}

#[cfg(test)]
mod tests {
    use super::Frame;
    #[test]
    fn stages_sum_by_label_and_a_full_table_drops_new_labels() {
        let mut f = Frame::new();
        f.add("a", 1.0, 1);
        f.add("b", 2.0, 1);
        f.add("a", 0.5, 1);
        assert_eq!(f.used, 2);
        assert!((f.ms[0] - 1.5).abs() < 1e-6);
        assert_eq!(f.counts[0], 2);
        const NAMES: [&str; 70] = ["0"; 70];
        let mut g = Frame::new();
        for (i, _) in NAMES.iter().enumerate() {
            let label: &'static str = Box::leak(i.to_string().into_boxed_str());
            g.add(label, 1.0, 1);
        }
        assert_eq!(g.used, super::SLOTS);
    }
}
