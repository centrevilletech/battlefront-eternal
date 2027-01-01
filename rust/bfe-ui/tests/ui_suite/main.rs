//! Offscreen layout and input tests of the game overlay that can share one
//! program, so the generated UI library is linked once for all of them instead
//! of once each. Each file is a module: run one with
//! `cargo test -p bfe-ui --features game --test ui_suite -- <file>::`.
//!
//! Files that mutate the process-wide display language (`bfe_text::set_language`)
//! stay separate programs beside this folder (`hud_layout`, `menu_languages`,
//! `scripts`).
#![cfg(feature = "game")]

mod platform {
    use i_slint_renderer_software::MinimalSoftwareWindow;
    use slint::platform::{self, WindowAdapter};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// Clock source for a test's Slint platform. Each test must choose
    /// explicitly so a real-clock test never inherits a frozen manual clock.
    #[derive(Clone, Copy)]
    pub enum Clock {
        /// Real elapsed wall time starting when `install` is called.
        Real,
        /// Stationary clock advanced only through [`advance`].
        Manual,
    }

    #[derive(Clone, Copy)]
    enum Mode {
        Real { base: Duration, origin: Instant },
        Manual(Duration),
    }

    impl Mode {
        fn now(self) -> Duration {
            match self {
                Self::Real { base, origin } => base + origin.elapsed(),
                Self::Manual(now) => now,
            }
        }
    }

    struct Host;

    thread_local! {
        static MODE: Cell<Mode> = const { Cell::new(Mode::Manual(Duration::ZERO)) };
        static NEXT_WINDOW: Cell<Option<Rc<MinimalSoftwareWindow>>> = {
            platform::set_platform(Box::new(Host)).unwrap();
            const { Cell::new(None) }
        };
    }

    impl platform::Platform for Host {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(NEXT_WINDOW.take().expect("the test page has a window"))
        }
        fn duration_since_start(&self) -> Duration {
            MODE.get().now()
        }
    }

    pub fn install(window: Rc<MinimalSoftwareWindow>, clock: Clock) {
        MODE.with(|mode| {
            let base = mode.get().now();
            mode.set(match clock {
                Clock::Real => Mode::Real {
                    base,
                    origin: Instant::now(),
                },
                Clock::Manual => Mode::Manual(base),
            });
        });
        NEXT_WINDOW.with(|next| next.set(Some(window)));
    }

    pub fn advance(step: Duration) {
        MODE.with(|mode| match mode.get() {
            Mode::Manual(now) => mode.set(Mode::Manual(now + step)),
            Mode::Real { .. } => panic!("advance requires Clock::Manual"),
        });
    }
}

mod countdown_chat;
mod fake_console_layout;
mod language;
mod map_vote;
mod menu_layout;
mod popup_actions;
mod results_chat;
mod results_next;
mod scroll_thumbs;
mod setup_actions;
mod spawn_chat;
mod touch_controls;
