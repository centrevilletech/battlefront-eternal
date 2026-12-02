//! Windows: a PlayStation pad read from its input reports (see `sony`), found by its USB
//! maker and product among the system's game pad devices and checked again every two
//! seconds while none is open. A pad that cannot be opened, gives no report the reader
//! understands within two seconds, or stops answering is handed back (`Event::Failed`):
//! the seat then reads it through the standard path, as before this reader existed.
use super::sony::{self, Change, Model, Reader};
use std::time::{Duration, Instant};

const SCAN_EVERY: Duration = Duration::from_secs(2);
/// How long an opened pad may take to send its first report the reader understands.
const FIRST_REPORT: Duration = Duration::from_secs(2);

struct Open {
    device: hidapi::HidDevice,
    ids: (u16, u16),
    model: Model,
    reader: Reader,
    opened: Instant,
    understood: bool,
}

pub(super) struct Hid {
    api: hidapi::HidApi,
    pad: Option<Open>,
    next_scan: Instant,
    changes: std::collections::VecDeque<Change>,
    /// The pad left or was handed back: its releases go first, then this.
    ending: Option<Event>,
}

/// What the reader has for the seat.
pub(super) enum Event {
    Attached(String),
    Change(Change),
    /// The pad stopped answering (unplugged, or lost while plugged in): maker, product.
    Lost(u16, u16),
    /// This pad is not read here: maker, product, why (for the log).
    Failed(u16, u16, String),
}

impl Hid {
    pub fn open() -> Option<Self> {
        let api = hidapi::HidApi::new()
            .map_err(|e| eprintln!("PlayStation controller reports unavailable, using the standard path: {e}"))
            .ok()?;
        Some(Self { api, pad: None, next_scan: Instant::now(), changes: Default::default(), ending: None })
    }

    /// Opens a PlayStation pad when one is plugged in: its name for the Options pages.
    /// `skip`: a pad Steam (or the player) asked games to leave alone, or one handed back.
    fn scan(&mut self, skip: &dyn Fn(u16, u16) -> bool) -> Option<Event> {
        let now = Instant::now();
        if now < self.next_scan {
            return None;
        }
        self.next_scan = now + SCAN_EVERY;
        self.api.reset_devices().ok()?;
        self.api.add_devices(sony::VENDOR, 0).ok()?;
        let (info, model) = self.api.device_list().find_map(|info| {
            let ids = (info.vendor_id(), info.product_id());
            let pad = info.usage_page() == 0x01 && info.usage() == 0x05 && !skip(ids.0, ids.1);
            sony::model(ids.0, ids.1).filter(|_| pad).map(|m| (info.clone(), m))
        })?;
        let ids = (info.vendor_id(), info.product_id());
        let device = match info.open_device(&self.api).and_then(|d| d.set_blocking_mode(false).map(|()| d)) {
            Ok(device) => device,
            Err(e) => return Some(Event::Failed(ids.0, ids.1, format!("could not be opened ({e})"))),
        };
        let name = info.product_string().filter(|s| !s.trim().is_empty()).map_or_else(
            || match model {
                Model::DualSense => "DualSense Wireless Controller".to_owned(),
                Model::DualShock4 => "DualShock 4 Wireless Controller".to_owned(),
            },
            |s| s.trim().to_owned(),
        );
        self.pad = Some(Open { device, ids, model, reader: Reader::default(), opened: now, understood: false });
        Some(Event::Attached(name))
    }

    /// Ends the open pad with `event`: its held controls are let go first.
    fn end(&mut self, event: Event) -> Option<Event> {
        if let Some(mut pad) = self.pad.take() {
            let mut out = Vec::new();
            pad.reader.release(&mut out);
            self.changes.extend(out);
        }
        self.next_scan = Instant::now() + SCAN_EVERY;
        self.ending = Some(event);
        self.pop()
    }

    fn pop(&mut self) -> Option<Event> {
        self.changes.pop_front().map(Event::Change).or_else(|| self.ending.take())
    }

    /// Stops reading (the player chose the standard path): held controls are let go.
    pub fn close(&mut self) -> Vec<Change> {
        let mut out: Vec<Change> = self.changes.drain(..).collect();
        if let Some(mut pad) = self.pad.take() {
            pad.reader.release(&mut out);
        }
        self.ending = None;
        out
    }

    pub fn next(&mut self, skip: &dyn Fn(u16, u16) -> bool) -> Option<Event> {
        if let Some(event) = self.pop() {
            return Some(event);
        }
        let Some(pad) = self.pad.as_mut() else {
            return self.scan(skip);
        };
        let mut buf = [0u8; 128];
        let mut out = Vec::new();
        // Read every waiting report; a pad sends hundreds a second.
        for _ in 0..64 {
            match pad.device.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(state) = sony::parse(pad.model, &buf[..n]) {
                        pad.understood = true;
                        pad.reader.feed(&state, &mut out);
                    }
                }
                Err(_) => {
                    let (vendor, product) = pad.ids;
                    self.changes.extend(out);
                    return self.end(Event::Lost(vendor, product));
                }
            }
        }
        if !pad.understood && pad.opened.elapsed() > FIRST_REPORT {
            let (vendor, product) = pad.ids;
            return self.end(Event::Failed(vendor, product, "sent no report this reader understands".into()));
        }
        self.changes.extend(out);
        self.pop()
    }
}
