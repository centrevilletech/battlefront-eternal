//! Bound the time and outstanding system lookups for addresses supplied to network clients.
use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::{atomic::{AtomicU32, Ordering}, mpsc};
use std::time::Instant;

static ACTIVE: AtomicU32 = AtomicU32::new(0);

struct Lookup;
impl Drop for Lookup {
    fn drop(&mut self) { ACTIVE.fetch_sub(1, Ordering::Relaxed); }
}

pub fn address(value: &str, deadline: Instant) -> io::Result<std::vec::IntoIter<SocketAddr>> {
    let (name, port) = value.rsplit_once(':').ok_or(io::ErrorKind::InvalidInput)?;
    let port = port.parse().map_err(|_| io::ErrorKind::InvalidInput)?;
    host(name, port, deadline)
}

pub fn host(name: &str, port: u16, deadline: Instant) -> io::Result<std::vec::IntoIter<SocketAddr>> {
    host_matching(name, port, deadline, |_| true)
}

pub fn host_matching(name: &str, port: u16, deadline: Instant,
    wanted: impl Fn(&SocketAddr) -> bool + Send + 'static) -> io::Result<std::vec::IntoIter<SocketAddr>> {
    let name = name.strip_prefix('[').and_then(|name| name.strip_suffix(']')).unwrap_or(name);
    if deadline <= Instant::now() { return Err(io::ErrorKind::TimedOut.into()); }
    if let Ok(ip) = name.parse::<IpAddr>() { return Ok(Some(SocketAddr::new(ip, port)).filter(&wanted).into_iter().collect::<Vec<_>>().into_iter()); }
    if name.is_empty() || name.len() > 255 || name.bytes().any(|b| b.is_ascii_control()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    ACTIVE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 8).then_some(n + 1))
        .map_err(|_| io::ErrorKind::WouldBlock)?;
    let permit = Lookup;
    let name = name.to_owned();
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("address lookup".into()).spawn(move || {
        let _permit = permit;
        let result = (name, port).to_socket_addrs().map(|addresses| addresses.filter(wanted).take(16).collect::<Vec<_>>());
        let _ = send.send(result);
    })?;
    receive.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|err| match err {
        mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
        mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
    })?.map(Vec::into_iter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn literal_addresses_and_expired_lookups() {
        let deadline = Instant::now() + Duration::from_secs(3);
        for input in ["127.0.0.1:37", "[::1]:37"] {
            assert_eq!(address(input, deadline).unwrap().next(), input.parse().ok());
        }
        assert!(host("localhost", 37, Instant::now()).is_err());
        assert!(host(&"x".repeat(256), 37, deadline).is_err());
    }
}
