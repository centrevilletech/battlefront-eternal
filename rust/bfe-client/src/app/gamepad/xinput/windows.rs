//! Probe empty XInput slots off the window thread. The worker also stops
//! vibration if the game stops refreshing it.
use super::{Input, Sample, Slots, VecDeque, SLOTS};
use crate::app::gamepad::rumble::{Motors, SAFETY_BACKSTOP_MS};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Report = (usize, Option<Sample>);

trait Driver: Send + 'static {
    fn read(&self, slot: usize, previous: Option<Sample>) -> Option<Sample>;
    fn write(&self, slot: usize, motors: Motors);
}

#[cfg(windows)]
struct System {
    api: rusty_xinput::XInputHandle,
    ignore: Option<String>,
    except: Option<String>,
}

#[cfg(windows)]
impl Driver for System {
    fn read(&self, slot: usize, previous: Option<Sample>) -> Option<Sample> {
        let pad = self.api.get_state(slot as u32).ok()?.raw.Gamepad;
        // Extended IDs are optional. A PC pad may identify as a generic Xbox
        // controller. Look up the IDs and check Steam's filters once per connection.
        let ids = if let Some(sample) = previous {
            sample.ids
        } else {
            let ids = self
                .api
                .get_capabilities_ex(slot as u32)
                .ok()
                .filter(|c| c.vendor_id != 0)
                .map(|c| (c.vendor_id, c.product_id));
            if !super::permitted(ids, self.ignore.as_deref(), self.except.as_deref()) {
                return None;
            }
            ids
        };
        Some(Sample {
            ids,
            state: super::reading(
                pad.wButtons,
                [pad.bLeftTrigger, pad.bRightTrigger],
                [pad.sThumbLX, pad.sThumbLY, pad.sThumbRX, pad.sThumbRY],
            ),
        })
    }

    fn write(&self, slot: usize, motors: Motors) {
        let _ = self.api.set_state(slot as u32, motors.strong, motors.weak);
    }
}

/// Keep only the latest vibration request. A slow USB query must never block
/// a frame or make the game queue obsolete pulses behind a stop.
#[derive(Default)]
struct Request {
    vibration: Option<(usize, Motors)>,
    shutdown: bool,
}

pub(crate) struct Windows {
    slots: Slots,
    reports: Receiver<Report>,
    request: Arc<Mutex<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl Windows {
    #[cfg(windows)]
    pub fn open(ignore: Option<String>, except: Option<String>) -> Option<Self> {
        // Always load the system DLL, even if the current directory contains a
        // DLL with the same name. The loader's path buffer includes a trailing NUL.
        let path = std::path::PathBuf::from(std::env::var_os("SystemRoot")?)
            .join("System32")
            .join("xinput1_4.dll");
        if !path.is_absolute() || path.to_str()?.encode_utf16().count() >= 260 {
            return None;
        }
        let api = rusty_xinput::XInputHandle::load(path.to_str()?).ok()?;
        Self::start(System {
            api,
            ignore,
            except,
        })
    }

    fn start(driver: impl Driver) -> Option<Self> {
        let (send, reports) = mpsc::sync_channel(64);
        let request = Arc::new(Mutex::new(Request::default()));
        let receive = request.clone();
        let worker = thread::Builder::new()
            .name("XInput".into())
            .spawn(move || run(driver, send, &receive))
            .ok()?;
        Some(Self {
            slots: Slots::default(),
            reports,
            request,
            worker: Some(worker),
        })
    }

    pub fn active(&self) -> bool {
        self.slots.active.is_some()
    }

    pub fn poll(
        &mut self,
        available: bool,
        standard: bool,
        now: Instant,
        out: &mut VecDeque<Input>,
    ) -> Option<&'static str> {
        for (slot, sample) in self.reports.try_iter() {
            self.slots.update(slot, sample, available, now, out);
        }
        self.slots.claim(available, standard, now, out)
    }

    pub fn write(&self, motors: Motors) {
        if let (Some(slot), Some(worker)) = (self.slots.active, &self.worker) {
            self.request.lock().unwrap().vibration = Some((slot, motors));
            worker.thread().unpark();
        }
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.request.lock().unwrap().shutdown = true;
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn run(driver: impl Driver, reports: SyncSender<Report>, request: &Mutex<Request>) {
    let mut next = [Instant::now(); SLOTS];
    let mut sent = [None; SLOTS];
    let mut spinning = None;
    'poll: loop {
        let now = Instant::now();
        for slot in 0..SLOTS {
            if now < next[slot] {
                continue;
            }
            let state = driver.read(slot, sent[slot]);
            if state.is_none() {
                if spinning.is_some_and(|(id, _)| id == slot) {
                    driver.write(slot, Motors::ZERO);
                    spinning = None;
                }
                if sent[slot].is_none() {
                    next[slot] = now + Duration::from_secs(1);
                }
            }
            if state != sent[slot] {
                match reports.try_send((slot, state)) {
                    Ok(()) => sent[slot] = state,
                    // Retry the latest state next poll, including releases.
                    Err(TrySendError::Full(_)) => (),
                    Err(TrySendError::Disconnected(_)) => break 'poll,
                }
            }
        }
        let vibration = {
            let mut request = request.lock().unwrap();
            if request.shutdown {
                break;
            }
            request.vibration.take()
        };
        if let Some((slot, until)) = spinning {
            if Instant::now() >= until || vibration.is_some_and(|(id, _)| id != slot) {
                driver.write(slot, Motors::ZERO);
                spinning = None;
            }
        }
        if let Some((slot, motors)) = vibration.filter(|(id, _)| sent[*id].is_some()) {
            driver.write(slot, motors);
            let backstop = Duration::from_millis(SAFETY_BACKSTOP_MS.into());
            spinning = (!motors.is_zero()).then(|| (slot, Instant::now() + backstop));
        }
        let period = if sent.iter().any(Option::is_some) {
            8
        } else {
            250
        };
        thread::park_timeout(Duration::from_millis(period));
    }
    if let Some((slot, _)) = spinning {
        driver.write(slot, Motors::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::gamepad::{xinput::reading, Key};

    #[cfg(windows)]
    #[test]
    fn the_system_xinput_driver_loads_without_a_controller_attached() {
        let pads = Windows::open(None, None).expect("Windows 10 and 11 include XInput 1.4");
        assert!(!pads.active());
    }

    struct Fake {
        polled: SyncSender<()>,
        motors: mpsc::Sender<(usize, Motors)>,
    }

    impl Driver for Fake {
        fn read(&self, slot: usize, previous: Option<Sample>) -> Option<Sample> {
            if slot != 3 {
                return None;
            }
            // The first report has reached the queue before the second poll.
            if previous.is_some() {
                let _ = self.polled.try_send(());
            }
            Some(Sample {
                ids: Some((0x37d7, 0x2401)),
                state: reading(0x1000, [0; 2], [0; 4]),
            })
        }

        fn write(&self, slot: usize, motors: Motors) {
            self.motors.send((slot, motors)).unwrap();
        }
    }

    #[test]
    fn worker_reads_the_last_slot_and_silences_it_on_a_stall_or_exit() {
        let (polled, ready) = mpsc::sync_channel(1);
        let (motors, received) = mpsc::channel();
        let mut pads = Windows::start(Fake { polled, motors }).unwrap();
        let wait = Duration::from_secs(5);
        ready.recv_timeout(wait).unwrap();
        let mut out = VecDeque::new();
        assert_eq!(
            pads.poll(true, true, Instant::now(), &mut out),
            Some("Flydigi Vader 5 Pro")
        );
        assert!(pads.active());
        assert_eq!(
            out,
            [
                Input::Detached,
                Input::Attached,
                Input::Button(Key::South, true)
            ]
        );
        let pulse = Motors {
            strong: 1200,
            weak: 80,
        };
        pads.write(pulse);
        assert_eq!(received.recv_timeout(wait).unwrap(), (3, pulse));
        assert_eq!(received.recv_timeout(wait).unwrap(), (3, Motors::ZERO));
        pads.write(pulse);
        assert_eq!(received.recv_timeout(wait).unwrap(), (3, pulse));
        drop(pads);
        assert_eq!(received.try_recv().unwrap(), (3, Motors::ZERO));
    }
}
