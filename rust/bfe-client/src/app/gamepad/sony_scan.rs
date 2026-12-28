//! HID discovery can open every interface on Windows, even with a vendor filter.
//! Keep one scan in flight. Closing Direct drops the channels without waiting for a driver.
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

const SCAN_EVERY: Duration = Duration::from_secs(2);

type HandedBack = Vec<(u16, u16, bool)>;

pub(super) struct Discovery<T> {
    request: SyncSender<HandedBack>,
    reply: Receiver<Option<T>>,
    next: Instant,
    pending: bool,
}

impl<T: Send + 'static> Discovery<T> {
    pub fn start(mut scan: impl FnMut(HandedBack) -> Option<T> + Send + 'static) -> Option<Self> {
        let (request, jobs) = mpsc::sync_channel(1);
        let (finished, reply) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("PlayStation HID".into())
            .spawn(move || {
                for handed in jobs {
                    let start = Instant::now();
                    let result = scan(handed);
                    crate::app::frame_log::hid_scan(start.elapsed());
                    if finished.send(result).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { request, reply, next: Instant::now(), pending: false })
    }

    pub fn retry_later(&mut self, now: Instant) {
        self.next = now + SCAN_EVERY;
    }

    /// A different controller can take the seat during a scan. Discard the
    /// result in that case and leave discovery idle until the seat is free.
    pub fn poll(&mut self, now: Instant, free: bool, handed: &[(u16, u16, bool)]) -> Result<Option<T>, ()> {
        if self.pending {
            match self.reply.try_recv() {
                Ok(result) => {
                    self.pending = false;
                    return Ok(if free { result } else { None });
                }
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => return Err(()),
            }
        }
        if free && now >= self.next {
            self.request.try_send(handed.to_vec()).map_err(|_| ())?;
            self.pending = true;
            self.retry_later(now);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_scan_cannot_hold_up_frames_or_queue_more_scans() {
        let (started, calls) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        let mut discovery = Discovery::start(move |handed| {
            started.send(handed).unwrap();
            Some(wait.recv_timeout(timeout).is_ok())
        }).unwrap();
        let now = Instant::now();
        let handed = [(1, 2, true)];
        assert_eq!(discovery.poll(now, true, &handed), Ok(None));
        assert_eq!(calls.recv_timeout(timeout).unwrap(), handed);
        // The provider cannot return until all these polls finish, even
        // when several scan deadlines pass. No frame-time threshold needed.
        let later = now + SCAN_EVERY * 4;
        for frame in 1..=500 {
            assert_eq!(discovery.poll(now + Duration::from_millis(16) * frame, true, &[]), Ok(None));
        }
        release.send(()).unwrap();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(released) = discovery.poll(later, true, &[]).unwrap() {
                assert!(released, "the provider timed out waiting for frame polls to finish");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(discovery.poll(later, false, &[]), Ok(None));
        drop(discovery);
        assert_eq!(calls.recv_timeout(timeout), Err(mpsc::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn a_late_result_cannot_take_an_occupied_seat() {
        let mut discovery = Discovery::start(|_| Some(())).unwrap();
        let now = Instant::now();
        assert_eq!(discovery.poll(now, true, &[]), Ok(None));
        let deadline = now + Duration::from_secs(5);
        while discovery.pending {
            assert_eq!(discovery.poll(now, false, &[]), Ok(None));
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(discovery.poll(now + SCAN_EVERY / 2, true, &[]), Ok(None));
        assert!(!discovery.pending);
        assert_eq!(discovery.poll(now + SCAN_EVERY, true, &[]), Ok(None));
        assert!(discovery.pending);
    }
}
