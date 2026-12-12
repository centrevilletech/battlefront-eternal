use super::{Block, Room, Rules};
use bfe_transport::server::address_prefix;
use std::net::IpAddr;

impl Block {
    fn network(&self, address: IpAddr) -> Option<IpAddr> {
        fn mask<const N: usize>(mut bytes: [u8; N], prefix: u8) -> [u8; N] {
            let bits = usize::from(prefix);
            let keep = bits.div_ceil(8);
            bytes[keep..].fill(0);
            if !bits.is_multiple_of(8) {
                bytes[keep - 1] &= u8::MAX << (8 - bits % 8);
            }
            bytes
        }
        match address.to_canonical() {
            IpAddr::V4(ip) if (1..=32).contains(&self.prefix) => {
                Some(IpAddr::V4(mask(ip.octets(), self.prefix).into()))
            }
            IpAddr::V6(ip) if (1..=128).contains(&self.prefix) => {
                Some(IpAddr::V6(mask(ip.octets(), self.prefix).into()))
            }
            _ => None,
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.network(self.address) == Some(self.address) && self.expires != 0
    }
}

impl Rules {
    pub(crate) fn blocked(&self, ip: IpAddr, now: u32) -> bool {
        self.blocked_networks
            .iter()
            .any(|b| b.expires > now && b.network(ip) == Some(b.address))
    }

    pub(crate) fn slot_reserved(&self, id: &str, ordinary: usize, limit: usize) -> bool {
        self.reserved_admin_slots != 0
            && !self.admin(id)
            && ordinary >= limit.saturating_sub(self.reserved_admin_slots)
    }
}

#[derive(Default)]
pub(super) struct Attempts {
    first: f64,
    count: u8,
    resume: f64,
}

const WINDOW: f64 = 60_000.;
const RETRY: f64 = 15_000.;
const LIMIT: usize = 1024;

impl Room {
    /// Only count actual wrong guesses made after the authenticated handshake.
    /// A retry during a hold cannot extend it. Expire entries and cap memory.
    pub(crate) fn password(
        &mut self,
        remote: IpAddr,
        now: f64,
        check: impl FnOnce() -> bool,
    ) -> bool {
        let prefix = address_prefix(remote);
        if self.attempts.get(&prefix).is_some_and(|a| now < a.resume) {
            return false;
        }
        if check() {
            self.attempts.remove(&prefix);
            return true;
        }
        if self.attempts.len() >= LIMIT && !self.attempts.contains_key(&prefix) {
            if now < self.sweep_at {
                return false;
            }
            self.sweep_at = now + 1000.;
            self.attempts
                .retain(|_, a| now < a.resume || now - a.first < WINDOW);
            if self.attempts.len() >= LIMIT {
                // Transport handshake limits still apply if this table fills.
                return false;
            }
        }
        let attempts = self.attempts.entry(prefix).or_default();
        if attempts.count == 0 || now - attempts.first >= WINDOW {
            attempts.first = now;
            attempts.count = 0;
        }
        attempts.count += 1;
        if attempts.count == 5 {
            attempts.resume = now + RETRY;
            attempts.count = 0;
        }
        false
    }
}
