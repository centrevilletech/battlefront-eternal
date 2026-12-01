//! Windows: a PlayStation pad read from its input reports (see `sony`), found by its USB
//! maker and product among the system's game pad devices and checked again every two
//! seconds while none is open.
use super::sony::{self, Change, Model, Reader};
use std::time::{Duration, Instant};

const SCAN_EVERY: Duration = Duration::from_secs(2);

struct Open {
    device: hidapi::HidDevice,
    model: Model,
    reader: Reader,
}

pub(super) struct Hid {
    api: hidapi::HidApi,
    pad: Option<Open>,
    next_scan: Instant,
    changes: std::collections::VecDeque<Change>,
    /// The pad left: its releases go first, then the seat hears it is gone.
    detached: bool,
}

/// What the reader has for the seat.
pub(super) enum Event {
    Attached(String),
    Change(Change),
    Detached,
}

impl Hid {
    pub fn open() -> Option<Self> {
        let api = hidapi::HidApi::new_without_enumerate()
            .map_err(|e| eprintln!("PlayStation controller reports unavailable: {e}"))
            .ok()?;
        Some(Self { api, pad: None, next_scan: Instant::now(), changes: Default::default(), detached: false })
    }

    pub fn attached(&self) -> bool {
        self.pad.is_some()
    }

    /// Opens the first PlayStation pad found: its name for the Options pages.
    /// `skip`: a pad Steam (or the player) asked games to leave alone, by maker and product.
    fn scan(&mut self, skip: &dyn Fn(u16, u16) -> bool) -> Option<String> {
        let now = Instant::now();
        if now < self.next_scan {
            return None;
        }
        self.next_scan = now + SCAN_EVERY;
        self.api.reset_devices().ok()?;
        self.api.add_devices(sony::VENDOR, 0).ok()?;
        let (info, model) = self.api.device_list().find_map(|info| {
            let pad = info.usage_page() == 0x01 && info.usage() == 0x05 && !skip(info.vendor_id(), info.product_id());
            sony::model(info.vendor_id(), info.product_id()).filter(|_| pad).map(|m| (info.clone(), m))
        })?;
        let device = info.open_device(&self.api).map_err(|e| eprintln!("PlayStation controller could not be opened: {e}")).ok()?;
        device.set_blocking_mode(false).ok()?;
        let name = info.product_string().filter(|s| !s.trim().is_empty()).map_or_else(
            || match model {
                Model::DualSense => "DualSense Wireless Controller".to_owned(),
                Model::DualShock4 => "DualShock 4 Wireless Controller".to_owned(),
            },
            |s| s.trim().to_owned(),
        );
        self.pad = Some(Open { device, model, reader: Reader::default() });
        Some(name)
    }

    pub fn next(&mut self, skip: &dyn Fn(u16, u16) -> bool) -> Option<Event> {
        if let Some(change) = self.changes.pop_front() {
            return Some(Event::Change(change));
        }
        if std::mem::take(&mut self.detached) {
            return Some(Event::Detached);
        }
        let Some(pad) = self.pad.as_mut() else {
            return self.scan(skip).map(Event::Attached);
        };
        let mut buf = [0u8; 128];
        let mut out = Vec::new();
        // Read every waiting report; a pad sends hundreds a second.
        for _ in 0..64 {
            match pad.device.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(state) = sony::parse(pad.model, &buf[..n]) {
                        pad.reader.feed(&state, &mut out);
                    }
                }
                Err(_) => {
                    pad.reader.release(&mut out);
                    self.changes.extend(out);
                    self.pad = None;
                    self.next_scan = Instant::now() + SCAN_EVERY;
                    self.detached = true;
                    return self.next(skip);
                }
            }
        }
        self.changes.extend(out);
        self.changes.pop_front().map(Event::Change)
    }
}
