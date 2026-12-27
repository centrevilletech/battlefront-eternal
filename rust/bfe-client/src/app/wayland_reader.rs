//! Wayland: keeps reading the compositor's events while the window's thread is busy.
//!
//! The windowing library reads them between two frames. While a frame took seconds (graphics
//! options changed in a battle), a moving mouse filled the compositor's buffer for this client,
//! and GNOME closed the connection: the game ended with "Exit Failure: 1".

use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use rustix::event::{poll, PollFd, PollFlags};
use wayland_client::{backend::Backend, Connection};
use winit::event_loop::OwnedDisplayHandle;

/// Starts the reading thread on a Wayland `display`; it ends with the connection. What it reads
/// waits in libwayland's queues, where the window's thread finds it at its next turn.
pub(crate) fn start(display: OwnedDisplayHandle) {
    let Ok(RawDisplayHandle::Wayland(handle)) = display.display_handle().map(|handle| handle.as_raw()) else {
        return;
    };
    // SAFETY: the pointer is the live `wl_display` of `display`, which the thread keeps until
    // after it has dropped this second view of it (with an event queue of its own).
    let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) });
    let started = std::thread::Builder::new().name("bfe-wayland-read".into()).spawn(move || {
        read_until_closed(&connection);
        drop(connection);
        drop(display);
    });
    if let Err(error) = started {
        eprintln!("wayland events: no reading thread ({error})");
    }
}

fn read_until_closed(connection: &Connection) {
    loop {
        // Waits without a read guard: one held here would hold up the window's own reads.
        let backend = connection.backend();
        match poll(&mut [PollFd::new(&backend.poll_fd(), PollFlags::IN)], None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
        }
        let Some(guard) = connection.prepare_read() else { continue };
        match guard.read() {
            Ok(_) => {}
            // The window's thread read them first.
            Err(wayland_client::backend::WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            // The window's thread meets the same error and ends the game.
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::net::UnixStream, time::Duration};

    // Nothing dispatches the connection here, as while a frame takes long. The compositor's side
    // still sends far more than the socket holds.
    #[test]
    fn events_are_read_while_nothing_dispatches_them() {
        let (client, mut compositor) = UnixStream::pair().unwrap();
        let Ok(connection) = Connection::from_socket(client) else {
            eprintln!("skipped: no libwayland-client here");
            return;
        };
        let reader = std::thread::spawn(move || read_until_closed(&connection));
        compositor.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
        // An event without arguments for an object that is gone: libwayland drops it unseen.
        let event: Vec<u8> = [5000u32, 8 << 16].iter().flat_map(|word| word.to_ne_bytes()).collect();
        let batch = event.repeat(512);
        for _ in 0..1024 {
            compositor.write_all(&batch).expect("the client stopped reading");
        }
        drop(compositor);
        reader.join().unwrap();
    }
}
