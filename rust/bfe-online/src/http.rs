//! HTTP requests share the same bounded system resolver as UDP and signalling.
use std::time::{Duration, Instant};
use ureq::{Agent, Error, config::{Config, IpFamily}, http::Uri};
use ureq::unversioned::{resolver::{ResolvedSocketAddrs, Resolver}, transport::{DefaultConnector, NextTimeout}};

#[derive(Debug)]
struct AddressResolver;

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
        for addr in addresses { result.push(addr); }
        if result.is_empty() { return Err(Error::HostNotFound); }
        Ok(result)
    }
}

pub fn agent(config: Config) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), AddressResolver)
}
