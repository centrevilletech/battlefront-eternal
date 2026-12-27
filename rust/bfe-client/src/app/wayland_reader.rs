//! Wayland: keeps reading the compositor's events while the window's thread is busy.
//!
//! The windowing library reads them between two frames. While a frame took seconds (graphics
//! options changed in a battle), a moving mouse filled the compositor's buffer for this client,
//! and GNOME closed the connection: the game ended with "Exit Failure: 1".

use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use rustix::event::{poll, PollFd, PollFlags};
use std::os::unix::net::UnixStream;
use wayland_client::{backend::Backend, Connection};
use winit::event_loop::OwnedDisplayHandle;

/// Dropping the returned socket wakes the reader even if the compositor is idle.
/// Otherwise the reader's own display handle would keep the connection alive on exit.
pub(crate) fn start(display: OwnedDisplayHandle) -> Option<UnixStream> {
    let Ok(RawDisplayHandle::Wayland(handle)) = display.display_handle().map(|handle| handle.as_raw()) else {
        return None;
    };
    let (keep, stop) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("wayland events: no wakeup socket ({error})");
            return None;
        }
    };
    // SAFETY: the pointer is the live wl_display of the owned handle. The tuple drops
    // this borrowed connection (including its private queue) before that handle, even
    // if the thread cannot be started or unwinds.
    let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) });
    let reader = (connection, display);
    let started = std::thread::Builder::new().name("bfe-wayland-read".into()).spawn(move || {
        read_until_closed(&reader.0, &stop);
        drop(reader);
    });
    if let Err(error) = started {
        eprintln!("wayland events: no reading thread ({error})");
        return None;
    }
    Some(keep)
}

fn read_until_closed(connection: &Connection, stop: &UnixStream) {
    let backend = connection.backend();
    let fd = backend.poll_fd();
    loop {
        // Waits without a read guard: one held here would hold up the window's own reads.
        let mut fds = [PollFd::new(&fd, PollFlags::IN), PollFd::new(stop, PollFlags::IN)];
        match poll(&mut fds, None) {
            Ok(_) if !fds[1].revents().is_empty() || !fds[0].revents().contains(PollFlags::IN) => return,
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
        }
        // This private queue has no proxies. Only winit dispatches to application code.
        // A failed prepare on an empty queue must not spin on a broken connection.
        let Some(guard) = connection.prepare_read() else { return };
        match guard.read_without_dispatch() {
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
    use std::{io::Write, time::Duration};

    // Nothing dispatches the connection here, as while a frame takes long. The compositor's side
    // still sends far more than the socket holds.
    #[test]
    fn events_are_read_while_nothing_dispatches_them() {
        let (client, mut compositor) = UnixStream::pair().unwrap();
        let Ok(connection) = Connection::from_socket(client) else {
            eprintln!("skipped: no libwayland-client here");
            return;
        };
        let (_keep, stop) = UnixStream::pair().unwrap();
        let reader = std::thread::spawn(move || read_until_closed(&connection, &stop));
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

    #[test]
    fn closing_the_window_stops_an_idle_reader_before_the_compositor_disconnects() {
        let (client, compositor) = UnixStream::pair().unwrap();
        let Ok(connection) = Connection::from_socket(client) else { return };
        let (keep, stop) = UnixStream::pair().unwrap();
        let (done, exit) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            read_until_closed(&connection, &stop);
            done.send(()).unwrap();
        });
        drop(keep);
        exit.recv_timeout(Duration::from_secs(5)).expect("reader held the display open");
        drop(compositor);
        reader.join().unwrap();
    }
}
