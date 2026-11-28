//! Moving between menu screens allocates nothing per frame: finding the screen shown on the
//! shell's stack, stepping the move's timeline, popups and reading the curves. Its own test
//! program: the measure covers this thread only, and nothing else runs here.

use bfe_test_alloc::Counting;
use std::hint::black_box;

#[global_allocator]
static GLOBAL: Counting = Counting::new();

/// Moving between menu screens costs nothing per frame: finding the screen shown on the shell's
/// stack, stepping the move's timeline and reading its curves, through a whole move and at rest.
#[test]
fn screen_moves_cost_no_allocation_per_frame() {
    use bfe_shell::screens::{ScreenId, ShellApp};
    use bfe_shell::transition::{self, ScreenMotion};

    let mut app = ShellApp::new(Default::default(), None);
    app.stack = vec![ScreenId::Main];
    let mut motion = ScreenMotion::new();
    let (_, main) = transition::shown(&app);
    motion.observe(0.0, main, true);
    app.stack.push(ScreenId::Singleplayer);
    let mut now = 1.0;
    // This thread only: the test harness's own threads print and allocate meanwhile.
    let allocations = bfe_test_alloc::measure_thread(|| {
        for frame in 0..1000 {
            let (left, screen) = transition::shown(black_box(&app));
            let forward = transition::forward(&app, left);
            black_box(motion.observe(now, screen, forward));
            motion.observe_popup(now, frame % 300 > 150);
            black_box(motion.curves().items_in[3]);
            black_box(motion.leaving_moves());
            black_box(motion.playing(now));
            now += 1.0 / 144.0;
        }
    })
    .1;
    assert_eq!(allocations, 0);
    // The move happened and ended inside the measured frames.
    assert!(motion.moves() >= 2 && motion.leaving_instance().is_none());
}
