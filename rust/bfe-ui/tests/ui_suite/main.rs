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
    use std::time::Duration;

    struct Host;

    thread_local! {
        static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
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
            NOW.get()
        }
    }

    pub fn install(window: Rc<MinimalSoftwareWindow>) {
        NEXT_WINDOW.with(|next| next.set(Some(window)));
    }

    pub fn advance(step: Duration) {
        NOW.with(|now| now.set(now.get() + step));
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
