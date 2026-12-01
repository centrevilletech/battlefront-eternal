//! HTTP requests share the same bounded system resolver as UDP and signalling.
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use ureq::{Agent, Error, config::{Config, IpFamily}, http::Uri};
use ureq::unversioned::{resolver::{ResolvedSocketAddrs, Resolver}, transport::{DefaultConnector, NextTimeout}};

#[derive(Debug)]
struct AddressResolver {
    // When set, only the addresses it accepts are ever connected to (checked at every resolve, so a
    // name that changes its answer between a check and the connection is caught too).
    accept: Option<fn(&SocketAddr) -> bool>,
}

impl Resolver for AddressResolver {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let host = uri.host().ok_or(Error::HostNotFound)?;
        let port = match uri.scheme_str() {
            Some("https") => uri.port_u16().unwrap_or(443),
            Some("http") => uri.port_u16().unwrap_or(80),
            _ => return Err(Error::BadUri("unsupported HTTP scheme".into())),
        };
        let deadline = Instant::now() + (*timeout.after).min(Duration::from_secs(10));
        let family = config.ip_family();
        let addresses = bfe_transport::resolve::host_matching(host, port, deadline, move |addr| match family {
            IpFamily::Any => true, IpFamily::Ipv4Only => addr.is_ipv4(), IpFamily::Ipv6Only => addr.is_ipv6(),
        }).map_err(|error| if error.kind() == std::io::ErrorKind::TimedOut {
            Error::Timeout(timeout.reason)
        } else { Error::Io(error) })?;
        let mut result = self.empty();
        for addr in addresses {
            if self.accept.is_none_or(|accept| accept(&addr)) { result.push(addr); }
        }
        if result.is_empty() { return Err(Error::HostNotFound); }
        Ok(result)
    }
}

pub fn agent(config: Config) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), AddressResolver { accept: None })
}

/// An agent that connects only to the addresses `accept` takes (a server fetching an address its
/// operator gave never reaches a private or loopback service by a name that resolves there).
pub fn agent_accepting(config: Config, accept: fn(&SocketAddr) -> bool) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), AddressResolver { accept: Some(accept) })
}

/// Whether `base` is plain `http://` to this machine itself: exactly `127.0.0.1`, `localhost` or
/// `[::1]`, then a port or nothing (`http://localhost.example` is not). Only tests and local rigs
/// use plain http; everything else must be `https://`.
pub fn loopback_http(base: &str) -> bool {
    let Some(rest) = base.strip_prefix("http://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = match authority.strip_prefix("[::1]") {
        Some(port) => ("[::1]", port),
        None => authority.find(':').map_or((authority, ""), |at| authority.split_at(at)),
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
        && (port.is_empty() || (port.len() > 1 && port.starts_with(':') && port[1..].bytes().all(|b| b.is_ascii_digit())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_is_loopback_only_by_the_exact_host() {
        for ok in ["http://127.0.0.1", "http://127.0.0.1:18480", "http://localhost:9/v1", "http://[::1]:8080", "http://[::1]"] {
            assert!(loopback_http(ok), "{ok}");
        }
        for bad in ["https://127.0.0.1", "http://localhost.evil.example", "http://127.0.0.1.evil", "http://localhostx",
            "http://[::1].evil", "http://127.0.0.1:", "http://127.0.0.1:80x", "http://evil@127.0.0.1", "http://10.0.0.1"] {
            assert!(!loopback_http(bad), "{bad}");
        }
    }
}
