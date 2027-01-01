//! The Host Server screen's view of the hosted server: its status is read on
//! a thread of its own (two loopback requests to the server) at most every
//! two seconds while the screen shows, and turned into the connection facts
//! the screen says in plain words.
use super::host_check::{self, CheckResult};
use bfe_desktop::host::{HostController, HostStatus};
use bfe_shell::screens::{host::{Check, ConnectionFacts, SeenAddress}, HostConfig};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct HostWatch {
    asked: Option<Instant>,
    busy: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<HostStatus>>>,
    /// The check before START has been started during this visit of the screen.
    checked: bool,
    check: Arc<Mutex<Option<CheckResult>>>,
}

impl HostWatch {
    /// Asks for a fresh status when the last one is older than two seconds and
    /// none is on its way.
    pub(super) fn poll(&mut self, controller: &Arc<Mutex<HostController>>) {
        if self.asked.is_some_and(|at| at.elapsed() < EVERY) || self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        self.asked = Some(Instant::now());
        let (controller, busy, latest) = (controller.clone(), self.busy.clone(), self.latest.clone());
        let spawned = std::thread::Builder::new().name("bfe-host-watch".into()).spawn(move || {
            let status = controller.lock().ok().map(|hc| hc.status());
            if let (Some(status), Ok(mut slot)) = (status, latest.lock()) {
                *slot = Some(status);
            }
            busy.store(false, Ordering::Release);
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }

    /// The last status read, if any.
    pub(super) fn latest(&self) -> Option<HostStatus> {
        if let Some(status) = developer_status() {
            return Some(status);
        }
        self.latest.try_lock().ok().and_then(|slot| slot.clone())
    }

    /// Whether this computer hosts a server now, asked at most every two seconds; none until the
    /// first answer.
    pub(super) fn hosting(&mut self, controller: &Arc<Mutex<HostController>>) -> Option<bool> {
        self.poll(controller);
        self.latest().map(|status| status.active || status.starting)
    }

    /// Starts the check before START once per visit of the screen.
    pub(super) fn check(&mut self) {
        if self.checked {
            return;
        }
        self.checked = true;
        if let Ok(mut slot) = self.check.lock() {
            *slot = None;
        }
        if let Some(result) = developer_check() {
            if let Ok(mut slot) = self.check.lock() {
                *slot = Some(result);
            }
            return;
        }
        let slot = self.check.clone();
        let _ = std::thread::Builder::new().name("bfe-host-check".into()).spawn(move || {
            let result = host_check::run(bfe_online::rendezvous::DEFAULT_STUN);
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(result);
            }
        });
    }

    /// The check's result, once it has one.
    pub(super) fn check_result(&self) -> Option<CheckResult> {
        self.check.try_lock().ok().and_then(|slot| slot.clone())
    }

    /// The screen was left: the next visit checks again.
    pub(super) fn leave(&mut self) {
        self.checked = false;
    }
}

// A build made with the `host-stills` feature (never a release) may stand an invented answer in
// for the relay service's (`BFE_DEV_HOST_CHECK` = `own`, `router` or `none`, documentation
// addresses), for pictures of states a test machine cannot produce.
#[cfg(not(feature = "host-stills"))]
fn developer_check() -> Option<CheckResult> {
    None
}

#[cfg(not(feature = "host-stills"))]
fn developer_status() -> Option<HostStatus> {
    None
}

// The same build may stand a running server with two joined players (one direct, one through the
// relay) in for the real one (`BFE_DEV_HOST_STATUS=two`), for a picture of the panel while hosting.
#[cfg(feature = "host-stills")]
fn developer_status() -> Option<HostStatus> {
    if std::env::var("BFE_DEV_HOST_STATUS").ok()? != "two" {
        return None;
    }
    let player = |id: &str, name: &str, kind: &str| {
        serde_json::from_value::<bfe_desktop::host::HostedPlayer>(serde_json::json!({
            "id": id, "name": name, "path": {"kind": kind, "family": "IPv4"}
        }))
        .ok()
    };
    Some(HostStatus {
        active: true,
        status: Some("running".into()),
        port: Some(18461),
        players: [player("a", "amber", "direct"), player("b", "bryn", "relay")].into_iter().flatten().collect(),
        network: Some(bfe_desktop::host::HostNetwork {
            relay_policy: "auto".into(),
            listed: true,
            ipv4: Some(bfe_desktop::host::HostAddress { address: "198.51.100.4".into(), port: 18461, own: false }),
            ipv6: None,
        }),
        ..HostStatus::default()
    })
}

#[cfg(feature = "host-stills")]
fn developer_check() -> Option<CheckResult> {
    let seen = |address: &str, port: u16, own: bool| Some(SeenAddress { address: address.into(), port, own });
    match std::env::var("BFE_DEV_HOST_CHECK").ok()?.as_str() {
        "own" => Some(CheckResult { ipv4: seen("198.51.100.4", 18461, true), ipv6: seen("2001:db8::7", 18461, true) }),
        "router" => Some(CheckResult { ipv4: seen("198.51.100.4", 40211, false), ipv6: None }),
        "none" => Some(CheckResult::default()),
        _ => None,
    }
}

/// What the screen knows about how players reach the host: from the form and
/// the check before hosting (`check` is `None` while it has not been asked for,
/// `Some(None)` while it runs), from the running server once it runs.
pub(super) fn connection_facts(
    config: &HostConfig,
    status: Option<&HostStatus>,
    port: u16,
    check: Option<Option<&CheckResult>>,
) -> ConnectionFacts {
    let running = status.is_some_and(|s| s.active && s.status.as_deref() == Some("running"));
    if !running {
        let (state, result) = match check {
            None => (Check::NeedsNotice, None),
            Some(None) => (Check::Running, None),
            Some(Some(result)) => (Check::Done, Some(result)),
        };
        return ConnectionFacts {
            lan_only: config.lan_only,
            relay_policy: config.relay_policy.clone(),
            port,
            check: state,
            ipv4: result.and_then(|r| r.ipv4.clone()),
            ipv6: result.and_then(|r| r.ipv6.clone()),
            ..ConnectionFacts::default()
        };
    }
    let network = status.and_then(|s| s.network.as_ref()).filter(|_| running);
    let seen = |address: &Option<bfe_desktop::host::HostAddress>| {
        address.as_ref().map(|a| SeenAddress { address: a.address.clone(), port: a.port, own: a.own })
    };
    let lan_only = if running { network.is_none() && config.lan_only } else { config.lan_only };
    ConnectionFacts {
        lan_only,
        relay_policy: match network {
            Some(n) => n.relay_policy.clone(),
            None => config.relay_policy.clone(),
        },
        port: status.and_then(|s| s.port).filter(|_| running).unwrap_or(port),
        running,
        check: Check::Done,
        listed: network.map(|n| n.listed),
        ipv4: network.and_then(|n| seen(&n.ipv4)),
        ipv6: network.and_then(|n| seen(&n.ipv6)),
        players: status
            .filter(|_| running)
            .map(|s| {
                s.players
                    .iter()
                    .map(|p| {
                        let (relayed, ipv6) = p.path().unwrap_or((false, false));
                        let name = if p.name.trim().is_empty() { "A PLAYER".to_string() } else { p.name.to_uppercase() };
                        (name, relayed, ipv6)
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_desktop::host::{HostAddress, HostNetwork, HostedPlayer};

    #[test]
    fn the_running_server_decides_what_the_screen_says() {
        let config = HostConfig { lan_only: false, relay_policy: "auto".into(), ..HostConfig::default() };
        let before = connection_facts(&config, None, 18461, None);
        assert!(!before.running && !before.lan_only && before.port == 18461 && before.check == Check::NeedsNotice);
        assert_eq!(connection_facts(&config, None, 18461, Some(None)).check, Check::Running);
        let found = CheckResult { ipv4: Some(SeenAddress { address: "198.51.100.4".into(), port: 40211, own: false }), ipv6: None };
        let checked = connection_facts(&config, None, 18461, Some(Some(&found)));
        assert_eq!((checked.check, checked.ipv4.clone()), (Check::Done, found.ipv4.clone()));

        let player: HostedPlayer = serde_json::from_value(serde_json::json!({
            "id": "a", "name": "amber", "path": {"kind": "relay", "family": "IPv4"}
        }))
        .unwrap();
        let status = HostStatus {
            active: true,
            status: Some("running".into()),
            port: Some(18471),
            players: vec![player],
            network: Some(HostNetwork {
                relay_policy: "auto".into(),
                listed: true,
                ipv4: Some(HostAddress { address: "198.51.100.4".into(), port: 40211, own: false }),
                ipv6: None,
            }),
            ..HostStatus::default()
        };
        let running = connection_facts(&config, Some(&status), 18461, None);
        assert!(running.running && running.listed == Some(true) && running.port == 18471);
        assert_eq!(running.ipv4.as_ref().map(|a| (a.address.as_str(), a.own)), Some(("198.51.100.4", false)));
        assert_eq!(running.players, vec![("AMBER".to_string(), true, false)]);

        // A server still loading is not described as running.
        let loading = HostStatus { status: Some("loading".into()), ..status };
        assert!(!connection_facts(&config, Some(&loading), 18461, None).running);
    }
}
